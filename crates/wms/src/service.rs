//! Tenant-scoped Warehouse Management (WMS) bin inventory and pick-wave execution.

use std::collections::BTreeMap;

use bomcad_erp_core::{Actor, ErpError, PartId, Permission, PlantId, Unit};
use bomcad_ledger::inventory_service::{
    FlexDec, LedgerCaller, LedgerServiceError, default_plant_for_company, enforce_read,
    enforce_write, parse_date_opt, resolve_company_code,
};
use bomcad_ledger::{StockBucket, StockLedger, UnifiedStockPositionView};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{
    AllocationStrategy, BinLocation, BinSlotKey, BinStockSlot, PickWave, PutawayConfirmationInput,
    ScanSession, WarehouseZone, WaveDemandLine, WaveDemandSource, WmsProjection, plan_wave_picks,
};

pub const PERMS_WMS_WRITE: &[Permission] = &[Permission::PostStock];

/// Verified tenant caller context for warehouse operations.
#[derive(Clone, Copy)]
pub struct WmsCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> WmsCaller<'a> {
    fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful WMS service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct WmsOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

/// Domain errors returned by WMS service operations.
#[derive(Debug, Error)]
pub enum WmsServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for WmsServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::Validation(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type WmsServiceResult<T> = Result<T, WmsServiceError>;

#[derive(Debug, Default, Deserialize)]
pub struct WmsBinsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct WaveDemandInput {
    #[serde(default)]
    pub line_id: Option<String>,
    #[serde(default)]
    pub source_kind: Option<String>,
    #[serde(default)]
    pub order_id: Option<String>,
    pub part_id: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub required_lot_id: Option<String>,
    #[serde(default)]
    pub min_expiry_date: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WavePickBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub wave_id: Option<String>,
    #[serde(default)]
    pub strategy: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default = "default_true")]
    pub persist_wave: bool,
    pub demands: Vec<WaveDemandInput>,
}

fn synthesize_bins_from_stock_ledger(
    db: &TenantDb,
    company: &bomcad_erp_core::CompanyCode,
    plant: &PlantId,
) -> WmsServiceResult<(Vec<BinLocation>, Vec<BinStockSlot>)> {
    let ledger = StockLedger::project(db, company)?;
    let mut bins_map: BTreeMap<String, BinLocation> = BTreeMap::new();
    let mut slots: Vec<BinStockSlot> = Vec::new();
    let now = Utc::now();

    for view in ledger.unified_stock_positions() {
        let UnifiedStockPositionView::Standard {
            position: pos,
            batch_dates,
        } = view
        else {
            continue;
        };
        if &pos.key.plant != plant || pos.available() <= Decimal::ZERO {
            continue;
        }
        let zone = WarehouseZone::required_for_bucket(&pos.key.bucket)
            .unwrap_or(WarehouseZone::ForwardPick);
        let sloc = pos.key.storage_location.as_str();
        let bin_id_str = format!("{sloc}-A01-01");
        bins_map.entry(bin_id_str.clone()).or_insert_with(|| {
            BinLocation::new(
                bin_id_str.clone(),
                plant.clone(),
                pos.key.storage_location.clone(),
                zone,
                "A01",
                1,
                1,
                Decimal::from(10_000),
                Decimal::from(100),
            )
        });
        let received_at = pos
            .layers
            .first()
            .map(|l| l.received_at)
            .unwrap_or(now);
        let expiry_date = batch_dates.as_ref().and_then(|bd| bd.vfdat);
        let key = BinSlotKey::new(
            bin_id_str,
            pos.key.part_id.clone(),
            pos.key.bucket.clone(),
            pos.key.lot_id.clone(),
        );
        slots.push(
            BinStockSlot::new(
                key,
                pos.base_unit,
                pos.on_hand,
                Decimal::ONE,
                Decimal::new(1, 3),
                received_at,
                expiry_date,
            )
            .with_reserved(pos.reserved),
        );
    }

    Ok((bins_map.into_values().collect(), slots))
}

pub fn list_bins(
    db: &TenantDb,
    caller: WmsCaller<'_>,
    query: &WmsBinsQuery,
) -> WmsServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;
    let plant = match query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    if !caller.actor.can_access_scope(&company, Some(&plant)) {
        return Err(WmsServiceError::Forbidden(
            "plant is outside caller scope".into(),
        ));
    }

    let proj = WmsProjection::replay_for_company(db, &company, &plant)
        .map_err(|e| WmsServiceError::Internal(format!("WMS replay error: {e}")))?;

    let (source, bins, slots): (&str, Vec<BinLocation>, Vec<BinStockSlot>) =
        if !proj.bins.is_empty() {
            (
                "wms_projection",
                proj.bins.values().cloned().collect(),
                proj.slots.values().cloned().collect(),
            )
        } else {
            let (b, s) = synthesize_bins_from_stock_ledger(db, &company, &plant)?;
            ("stock_ledger_derived", b, s)
        };

    let mut slots_by_bin: BTreeMap<String, Vec<&BinStockSlot>> = BTreeMap::new();
    for s in &slots {
        slots_by_bin
            .entry(s.key.bin_id.as_str().to_string())
            .or_default()
            .push(s);
    }

    let bin_views: Vec<Value> = bins
        .iter()
        .map(|b| {
            let b_slots = slots_by_bin
                .get(b.bin_id.as_str())
                .cloned()
                .unwrap_or_default();
            json!({
                "bin": b,
                "slot_count": b_slots.len(),
                "slots": b_slots,
            })
        })
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "plant": plant.as_str(),
        "source": source,
        "bin_count": bin_views.len(),
        "bins": bin_views,
    }))
}

pub fn pick_wave(
    db: &TenantDb,
    caller: WmsCaller<'_>,
    req: WavePickBody,
) -> WmsServiceResult<WmsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = match req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write(lcaller, &company, Some(&plant), Permission::PostStock)?;

    let strategy = match req
        .strategy
        .as_deref()
        .map(str::trim)
        .unwrap_or("fefo")
        .to_ascii_lowercase()
        .as_str()
    {
        "fifo" => AllocationStrategy::Fifo,
        "fefo" => AllocationStrategy::Fefo,
        other => {
            return Err(WmsServiceError::Validation(format!(
                "invalid WMS allocation strategy '{other}'; expected 'fefo' or 'fifo'"
            )));
        }
    };
    let planning_date = parse_date_opt(req.planning_date.as_deref(), "planning_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let wave_id = match req
        .wave_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("PICKWAVE-{}", company.as_str()))?;
            format!("PICKWAVE-{}-{seq:04}", planning_date.format("%Y"))
        }
    };

    let mut demand_lines = Vec::with_capacity(req.demands.len());
    for (idx, d) in req.demands.into_iter().enumerate() {
        let pid = PartId::new(d.part_id.trim());
        let qty = d.qty.parse("qty")?;
        let unit = match d.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u)?,
            None => Unit::Ea,
        };
        let oid = d.order_id.unwrap_or_else(|| format!("ORD-{}", idx + 1));
        let source = match d
            .source_kind
            .as_deref()
            .unwrap_or("sales_order")
            .to_ascii_lowercase()
            .as_str()
        {
            "work_order" | "work_order_kit" | "wo" => WaveDemandSource::WorkOrderKit(oid),
            _ => WaveDemandSource::SalesOrder(oid),
        };
        let mut line = WaveDemandLine::new(
            d.line_id.unwrap_or_else(|| format!("L-{}", idx + 1)),
            source,
            pid,
            StockBucket::Unrestricted,
            qty,
            unit,
        );
        if let Some(lot) = d
            .required_lot_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            line = line.with_required_lot(lot);
        }
        if let Some(exp) = parse_date_opt(d.min_expiry_date.as_deref(), "min_expiry_date")? {
            line = line.with_min_expiry_date(exp);
        }
        demand_lines.push(line);
    }

    let draft_wave = PickWave::new_draft(
        &wave_id,
        company.clone(),
        plant.clone(),
        strategy,
        planning_date,
        demand_lines,
    )
    .map_err(|e| WmsServiceError::Validation(format!("invalid pick wave: {e}")))?;

    let proj = WmsProjection::replay_for_company(db, &company, &plant)
        .map_err(|e| WmsServiceError::Internal(format!("WMS replay error: {e}")))?;

    if req.persist_wave {
        let session = ScanSession::new(
            format!("api-{wave_id}"),
            company.clone(),
            plant.clone(),
            caller.actor.clone(),
        );
        if proj.bins.is_empty() {
            let (synth_bins, synth_slots) = synthesize_bins_from_stock_ledger(db, &company, &plant)?;
            for b in &synth_bins {
                let _ = session.register_bin(db, b.clone());
            }
            for s in &synth_slots {
                if let Some(bin) = synth_bins.iter().find(|b| b.bin_id == s.key.bin_id) {
                    let _ = session.confirm_putaway_detailed(
                        db,
                        PutawayConfirmationInput {
                            bin_barcode: bin.barcode.clone(),
                            part_id: s.key.part_id.clone(),
                            bucket: s.key.bucket.clone(),
                            lot_id: s.key.lot_id.clone(),
                            unit: s.unit,
                            qty: s.qty,
                            weight_kg: s.weight_kg,
                            volume_m3: s.volume_m3,
                            received_at: Some(s.received_at),
                            expiry_date: s.expiry_date,
                            is_hazmat: s.is_hazmat,
                        },
                    );
                }
            }
        }
        session
            .create_wave(db, draft_wave)
            .map_err(|e| WmsServiceError::Validation(format!("WMS wave creation failed: {e}")))?;
        let (released, _ev) = session.release_wave(db, &wave_id).map_err(|e| {
            WmsServiceError::Validation(format!("WMS wave FEFO allocation failed: {e}"))
        })?;

        return Ok(WmsOutcome {
            data: json!({
                "wave": released,
                "tasks": released.tasks,
                "strategy": strategy,
                "pick_count": released.tasks.len(),
            }),
            notify_event: Some(json!({
                "kind": "wms.wave_released",
                "company": company.as_str(),
                "plant": plant.as_str(),
                "wave_id": wave_id,
                "strategy": strategy,
                "pick_count": released.tasks.len(),
                "actor": caller.actor.id,
            })),
        });
    }

    let (bins, slots) = if !proj.bins.is_empty() {
        (
            proj.bins.values().cloned().collect(),
            proj.slots.values().cloned().collect(),
        )
    } else {
        synthesize_bins_from_stock_ledger(db, &company, &plant)?
    };
    let tasks = plan_wave_picks(&draft_wave, &bins, &slots)
        .map_err(|e| WmsServiceError::Validation(format!("WMS wave FEFO allocation failed: {e}")))?;

    Ok(WmsOutcome {
        data: json!({
            "wave": draft_wave,
            "tasks": tasks,
            "strategy": strategy,
            "pick_count": tasks.len(),
        }),
        notify_event: None,
    })
}
