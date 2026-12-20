//! Live stock ledger balances, movement history, GL reconciliation, and MATDOC posting.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    AccountCode, CostCenter, Currency, EventFilter, EventId, EventStore, LotId, PartId,
    PlantId, Qty, SerialNo, StorageLocation, Unit, WbsId, accounts,
};
use bomcad_master::{
    MasterStore, PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    InventoryClass, LedgerService, MovementRequest, MovementType, StockBucket, StockEventPayload,
    StockLedger, UnifiedStockPositionView,
};

use super::{
    LedgerCaller, LedgerOutcome, LedgerServiceError, LedgerServiceResult, apply_sto_receipt_to_row,
    apply_sto_ship_to_row, build_tenant_ledger_policy, default_plant_for_company, enforce_read,
    enforce_write, parse_date_opt, parse_decimal_opt, parse_decimal_req, resolve_company_code,
    resolve_matching_sto_for_movement, resolve_matching_sto_for_ship,
    resolve_plant_primary_storage_location, sto_remaining_unshipped, trim_non_empty,
};

#[derive(Debug, Default, Deserialize)]
pub struct StockLedgerQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListMovementsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub order_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReconcileLedgerQuery {
    #[serde(default)]
    pub company: Option<String>,
}

fn default_sloc() -> String {
    "MAIN".to_string()
}

fn default_unit_ea() -> String {
    "ea".to_string()
}

#[derive(Debug, Deserialize)]
pub struct PostMovementBody {
    pub movement_type: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default = "default_sloc")]
    pub storage_location: String,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub qty: Option<String>,
    #[serde(default)]
    pub expected_on_hand: Option<String>,
    #[serde(default)]
    pub expected_reserved: Option<String>,
    #[serde(default = "default_unit_ea")]
    pub unit: String,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub bucket: Option<StockBucket>,
    #[serde(default)]
    pub dest_plant: Option<String>,
    #[serde(default)]
    pub dest_storage_location: Option<String>,
    #[serde(default)]
    pub dest_bucket: Option<StockBucket>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub unit_cost: Option<String>,
    #[serde(default)]
    pub currency: Option<Currency>,
    #[serde(default)]
    pub fx_rate: Option<String>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub serial_no: Option<String>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub order_id: Option<String>,
    #[serde(default)]
    pub po_id: Option<String>,
    #[serde(default)]
    pub so_id: Option<String>,
    #[serde(default)]
    pub sto_id: Option<String>,
    #[serde(default)]
    pub source_plant: Option<String>,
    #[serde(default)]
    pub source_storage_location: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub reverses_event_id: Option<EventId>,
    #[serde(default)]
    pub service_fee_total: Option<String>,
    #[serde(default)]
    pub dest_inventory_class: Option<InventoryClass>,
    #[serde(default)]
    pub target_layer_id: Option<String>,
}

pub fn parse_movement_type(raw: &str) -> LedgerServiceResult<MovementType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "101" | "goods_receipt_po" | "gr" | "gr_po" => Ok(MovementType::GoodsReceiptPo),
        "102" | "rev" | "reversal" => Ok(MovementType::Reversal),
        "201" | "internal_use" => Ok(MovementType::InternalUse),
        "261" | "goods_issue_to_order" | "gi" | "gi_wo" => Ok(MovementType::GoodsIssueToOrder),
        "101-wo" | "101_wo" | "goods_receipt_from_order" | "gr_wo" => {
            Ok(MovementType::GoodsReceiptFromOrder)
        }
        "311" | "storage_transfer" => Ok(MovementType::StorageTransfer),
        "301" | "plant_transfer" => Ok(MovementType::PlantTransfer),
        "641" | "sto_ship" => Ok(MovementType::StoShip),
        "101-sto" | "101_sto" | "sto_receive" => Ok(MovementType::StoReceive),
        "601" | "sales_delivery" => Ok(MovementType::SalesDelivery),
        "551" | "scrap" => Ok(MovementType::Scrap),
        "561" | "opening_stock" => Ok(MovementType::OpeningStock),
        "701" | "702" | "cycle_count_adjustment" => Ok(MovementType::CycleCountAdjustment),
        "322" | "move_to_quarantine" => Ok(MovementType::MoveToQuarantine),
        "321" | "release_from_quarantine" => Ok(MovementType::ReleaseFromQuarantine),
        "res" | "reserve" => Ok(MovementType::Reserve),
        "unres" | "unreserve" => Ok(MovementType::Unreserve),
        "541" | "transfer_to_subcontractor" | "subcontract_issue" => {
            Ok(MovementType::TransferToSubcontractor)
        }
        "101-sub" | "101_sub" | "543" | "receive_from_subcontractor" | "subcontract_receive" => {
            Ok(MovementType::ReceiveFromSubcontractor)
        }
        "lc-cap" | "lc_cap" | "landed_cost_capitalization" => {
            Ok(MovementType::LandedCostCapitalization)
        }
        other => Err(LedgerServiceError::Validation(format!(
            "unsupported movement_type '{other}'; expected SAP code (101, 102, 261, 311, 541, 101-SUB, 551, 601, ...) or canonical movement_type"
        ))),
    }
}

pub fn get_stock(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    query: &StockLedgerQuery,
) -> LedgerServiceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(caller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !caller.actor.can_access_scope(&company, Some(&pid)) {
            return Err(LedgerServiceError::Forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ledger = StockLedger::project(db, &company)?;
    let mut positions = Vec::new();
    let mut unified_positions = Vec::new();
    let mut total_value = Decimal::ZERO;
    let mut unrestricted_value = Decimal::ZERO;
    let mut project_q_value = Decimal::ZERO;
    let mut subcontractor_value = Decimal::ZERO;
    let mut remnant_value = Decimal::ZERO;
    let mut remnant_count = 0usize;

    for view in ledger.unified_stock_positions() {
        match view {
            UnifiedStockPositionView::Standard {
                position: pos,
                batch_dates,
            } => {
                if !caller
                    .actor
                    .can_access_scope(&pos.key.company, Some(&pos.key.plant))
                {
                    continue;
                }
                if let Some(pl) = plant_filter
                    && pos.key.plant.as_str() != pl
                {
                    continue;
                }
                if let Some(pt) = part_filter
                    && pos.key.part_id.as_str() != pt
                {
                    continue;
                }
                let val = if pos.key.bucket.is_vendor_consignment_k() {
                    Decimal::ZERO
                } else {
                    pos.total_value()
                };
                total_value += val;
                match &pos.key.bucket {
                    StockBucket::Unrestricted => unrestricted_value += val,
                    StockBucket::ProjectQStock(_) => project_q_value += val,
                    StockBucket::AtSubcontractor { .. } => subcontractor_value += val,
                    StockBucket::Quarantine
                    | StockBucket::InTransit
                    | StockBucket::Blocked
                    | StockBucket::SalesOrderEStock { .. }
                    | StockBucket::VendorConsignmentKStock { .. }
                    | StockBucket::CustomerReturns => {}
                }
                let row = json!({
                    "kind": "standard",
                    "company": pos.key.company.as_str(),
                    "plant": pos.key.plant.as_str(),
                    "storage_location": pos.key.storage_location.as_str(),
                    "part_id": pos.key.part_id.as_str(),
                    "bucket": pos.key.bucket,
                    "lot_id": pos.key.lot_id,
                    "serial_no": pos.key.serial_no,
                    "base_unit": pos.base_unit,
                    "on_hand": pos.on_hand.to_string(),
                    "reserved": pos.reserved.to_string(),
                    "available": pos.available().to_string(),
                    "total_value": val.to_string(),
                    "unit_cost": pos.average_unit_cost().map(|d| d.to_string()),
                    "valuation_method": pos.valuation_method,
                    "layers": pos.layers,
                    "batch_dates": batch_dates,
                });
                positions.push(row.clone());
                unified_positions.push(row);
            }
            UnifiedStockPositionView::BarRemnant { remnant: rem } => {
                if !caller
                    .actor
                    .can_access_scope(&rem.company, Some(&rem.plant))
                {
                    continue;
                }
                if let Some(pl) = plant_filter
                    && rem.plant.as_str() != pl
                {
                    continue;
                }
                if let Some(pt) = part_filter
                    && rem.part_id.as_str() != pt
                {
                    continue;
                }
                remnant_count += 1;
                remnant_value += rem.remaining_value;
                total_value += rem.remaining_value;
                unrestricted_value += rem.remaining_value;
                let row = json!({
                    "kind": "bar_remnant",
                    "remnant_id": rem.remnant_id,
                    "company": rem.company.as_str(),
                    "plant": rem.plant.as_str(),
                    "storage_location": rem.rack_location,
                    "part_id": rem.part_id.as_str(),
                    "bucket": StockBucket::Unrestricted,
                    "lot_id": rem.lot_id,
                    "serial_no": Value::Null,
                    "base_unit": Unit::In,
                    "on_hand": rem.remaining_length_in.to_string(),
                    "reserved": "0",
                    "available": rem.remaining_length_in.to_string(),
                    "total_value": rem.remaining_value.to_string(),
                    "unit_cost": rem.unit_cost_per_in.to_string(),
                    "valuation_method": "fifo",
                    "alloy": rem.alloy,
                    "heat_number": rem.heat_number,
                    "rack_location": rem.rack_location,
                    "status": rem.status,
                    "layers": [],
                });
                positions.push(row.clone());
                unified_positions.push(row);
            }
        }
    }

    Ok(json!({
        "company": company.as_str(),
        "plant_filter": plant_filter,
        "position_count": positions.len(),
        "remnant_count": remnant_count,
        "total_value": total_value.to_string(),
        "unrestricted_value": unrestricted_value.to_string(),
        "remnant_value": remnant_value.to_string(),
        "project_q_stock_value": project_q_value.to_string(),
        "at_subcontractor_value": subcontractor_value.to_string(),
        "positions": positions,
        "unified_positions": unified_positions,
    }))
}

pub fn list_movements(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    query: &ListMovementsQuery,
) -> LedgerServiceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(caller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !caller.actor.can_access_scope(&company, Some(&pid)) {
            return Err(LedgerServiceError::Forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }
    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = query.limit.unwrap_or(100).clamp(1, 1_000);
    let order_filter = query.order_id.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("stock".to_string()),
        ..Default::default()
    })?;

    let reversed_ids: BTreeSet<EventId> = events.iter().filter_map(|e| e.reverses).collect();
    events.sort_by(|a, b| {
        b.seq
            .cmp(&a.seq)
            .then_with(|| b.recorded_at.cmp(&a.recorded_at))
    });

    let mut movements: Vec<Value> = Vec::new();
    let mut deliveries = BTreeMap::<EventId, Vec<usize>>::new();
    for ev in &events {
        if ev.event_type == "stock.batch_dates_recorded" || !ev.event_type.starts_with("stock.") {
            continue;
        }
        let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone()) else {
            continue;
        };
        let primary_key = payload.dest_key.as_ref().or(payload.source_key.as_ref());
        let plant = primary_key
            .map(|k| k.plant.clone())
            .or_else(|| ev.plant.clone())
            .unwrap_or_else(|| PlantId::new(""));
        let sloc = primary_key
            .map(|k| k.storage_location.as_str().to_string())
            .unwrap_or_default();

        if !plant.as_str().is_empty() && !caller.actor.can_access_scope(&company, Some(&plant)) {
            continue;
        }
        if let Some(pl) = plant_filter {
            let matches_plant = plant.as_str() == pl
                || payload
                    .source_key
                    .as_ref()
                    .is_some_and(|k| k.plant.as_str() == pl);
            if !matches_plant {
                continue;
            }
        }
        if let Some(pt) = part_filter
            && payload.part_id.as_str() != pt
        {
            continue;
        }
        if order_filter.is_some() && payload.order_id.as_deref() != order_filter {
            continue;
        }

        let unit_cost = if !payload.base_qty.is_zero() {
            (payload.total_value / payload.base_qty).abs().round_dp(6)
        } else {
            Decimal::ZERO
        };

        let change = match (&payload.source_key, &payload.dest_key) {
            (Some(_), None) => -payload.base_qty.abs(),
            (None, Some(_)) => payload.base_qty.abs(),
            _ => payload.base_qty,
        };
        let issue = match payload.movement_type {
            MovementType::SalesDelivery => Some(ev.id),
            _ if ev.event_type == "stock.rma_restocked" => ev.causation_id,
            _ => None,
        };
        if let Some(id) = issue {
            deliveries.entry(id).or_default().push(movements.len());
        }
        movements.push(json!({
            "id": ev.id.to_string(),
            "seq": ev.seq,
            "date": payload.posting_date.to_string(),
            "recorded_at": ev.recorded_at.to_rfc3339(),
            "movement_type": payload.movement_type,
            "sap_code": payload.sap_code,
            "part_id": payload.part_id.as_str(),
            "plant": plant.as_str(),
            "sloc": sloc,
            "qty": change.to_string(),
            "unit": payload.base_unit,
            "unit_cost": unit_cost.to_string(),
            "total_value": payload.total_value.to_string(),
            "currency": payload.currency,
            "reference": payload.reference,
            "order_id": payload.order_id,
            "lot_id": payload.lot_id,
            "actor": ev.actor_id,
            "reversed": reversed_ids.contains(&ev.id),
            "reason": payload.reason,
        }));
        if movements.len() >= limit {
            break;
        }
    }

    if !deliveries.is_empty() {
        // A return can refer to an issue outside this page of movements.
        let oldest_delivery = events.iter().rfind(|ev| deliveries.contains_key(&ev.id));
        for invoice in db.query(&EventFilter {
            company: Some(company.clone()),
            event_type: Some("books.invoice_recorded".into()),
            since_seq: oldest_delivery.and_then(|ev| ev.seq),
            ..Default::default()
        })? {
            let sale = &invoice.payload["counter_sale"];
            let items = sale["items"].as_array().into_iter().flatten();
            for line in std::iter::once(sale).chain(items) {
                let Ok(issue) = EventId::deserialize(&line["stock_event_id"]) else {
                    continue;
                };
                if let Some(rows) = deliveries.get(&issue) {
                    for &row in rows {
                        movements[row]["counter_receipt"] = json!({
                            "id": &invoice.aggregate_id,
                            "date": invoice.payload["date"],
                            "order_id": sale["pickup"]["order_id"],
                        });
                    }
                }
            }
        }
    }

    Ok(json!({
        "company": company.as_str(),
        "plant_filter": plant_filter,
        "part_filter": part_filter,
        "count": movements.len(),
        "movements": movements,
    }))
}

pub fn reconcile_ledger(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    query: &ReconcileLedgerQuery,
) -> LedgerServiceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(caller, &company)?;

    let ledger = StockLedger::project(db, &company)?;
    let rec = ledger.reconcile();

    let sub_for = |code: &str| {
        rec.subledger_by_account
            .get(&AccountCode::from(code))
            .copied()
            .unwrap_or(Decimal::ZERO)
    };
    let bucket_rows = [
        (
            accounts::INVENTORY_RAW,
            "Raw Material Inventory",
            sub_for(accounts::INVENTORY_RAW),
            rec.gl_raw_1300,
        ),
        (
            accounts::INVENTORY_WIP,
            "Work-in-Process (WIP)",
            sub_for(accounts::INVENTORY_WIP),
            rec.gl_wip_1310,
        ),
        (
            accounts::INVENTORY_AT_SUBCONTRACTOR,
            "At Subcontractor",
            sub_for(accounts::INVENTORY_AT_SUBCONTRACTOR),
            rec.gl_at_subcontractor_1315,
        ),
        (
            accounts::INVENTORY_FG,
            "Finished Goods Inventory",
            sub_for(accounts::INVENTORY_FG),
            rec.gl_fg_1320,
        ),
        (
            accounts::INVENTORY_Q_STOCK,
            "Project Stock (Q-Stock)",
            sub_for(accounts::INVENTORY_Q_STOCK),
            rec.gl_q_stock_1330,
        ),
        (
            accounts::INVENTORY_QUARANTINE,
            "Quality Quarantine Stock",
            sub_for(accounts::INVENTORY_QUARANTINE),
            rec.gl_quarantine_1340,
        ),
        (
            accounts::INTERCOMPANY_IN_TRANSIT,
            "Intercompany In-Transit",
            sub_for(accounts::INTERCOMPANY_IN_TRANSIT),
            rec.gl_in_transit_1390,
        ),
    ];
    let buckets: Vec<Value> = bucket_rows
        .into_iter()
        .map(|(account, label, subledger, gl)| {
            let variance = subledger - gl;
            json!({
                "account": account,
                "label": label,
                "subledger_value": subledger.to_string(),
                "gl_value": gl.to_string(),
                "variance": variance.to_string(),
                "verified": variance.is_zero(),
            })
        })
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "subledger_total": rec.subledger_total_value.to_string(),
        "subledger_stock_value": rec.subledger_stock_value.to_string(),
        "subledger_wip_value": rec.subledger_wip_value.to_string(),
        "gl_total": rec.gl_inventory_total.to_string(),
        "variance": rec.difference.to_string(),
        "verified": rec.is_reconciled,
        "buckets": buckets,
        "reconciliation": rec,
    }))
}

pub fn post_movement(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    req: PostMovementBody,
) -> LedgerServiceResult<LedgerOutcome> {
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
    let mvt_type = parse_movement_type(&req.movement_type)?;
    enforce_write(
        caller,
        &company,
        Some(&plant),
        LedgerService::required_movement_permission(mvt_type),
    )?;
    if (req.expected_on_hand.is_some() || req.expected_reserved.is_some())
        && (!matches!(mvt_type, MovementType::CycleCountAdjustment | MovementType::OpeningStock)
            || req.expected_on_hand.is_none())
    {
        return Err(LedgerServiceError::Validation(
            "A balance check requires a stock count and the previous quantity on hand.".into(),
        ));
    }
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());

    if mvt_type == MovementType::Reversal {
        let orig_id = req.reverses_event_id.ok_or_else(|| {
            LedgerServiceError::Validation(
                "reversal (102) movement requires 'reverses_event_id'".into(),
            )
        })?;
        let reason = req
            .reason
            .unwrap_or_else(|| "Reversed via ledger movements API".to_string());
        let res =
            LedgerService::reverse_movement(db, caller.actor, orig_id, reason, posting_date)?;

        return Ok(LedgerOutcome::with_event(
            json!({
                "movement_type": "reversal",
                "sap_code": "102",
                "stock_event_id": res.stock_event_id,
                "journal_event_id": res.journal_events.first().map(|e| e.id),
                "journal_entry": res.journal_entry,
                "base_qty": res.base_qty,
                "total_value": res.total_value,
            }),
            json!({
                "kind": "ledger.movement_reversed",
                "company": company.as_str(),
                "stock_event_id": res.stock_event_id,
                "actor": caller.actor.id,
            }),
        ));
    }

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| LedgerServiceError::Validation("missing required field 'part_id'".into()))?,
    );
    let qty_val = parse_decimal_req(
        req.qty
            .as_deref()
            .ok_or_else(|| LedgerServiceError::Validation("missing required field 'qty'".into()))?,
        "qty",
    )?;
    let unit = Unit::parse(&req.unit)?;

    let mut bucket = req.bucket.unwrap_or_else(|| {
        if mvt_type == MovementType::ReceiveFromSubcontractor
            && let Some(ref vid) = req.vendor_id
        {
            StockBucket::AtSubcontractor {
                vendor_id: vid.clone(),
            }
        } else if let Some(ref wbs) = req.wbs_id
            && matches!(mvt_type, MovementType::GoodsReceiptPo)
        {
            StockBucket::ProjectQStock(WbsId::new(wbs))
        } else {
            StockBucket::Unrestricted
        }
    });
    let mut dest_bucket = req.dest_bucket;
    if mvt_type == MovementType::TransferToSubcontractor
        && dest_bucket.is_none()
        && let Some(ref vid) = req.vendor_id
    {
        dest_bucket = Some(StockBucket::AtSubcontractor {
            vendor_id: vid.clone(),
        });
    }
    if mvt_type == MovementType::ReceiveFromSubcontractor
        && !bucket.is_at_subcontractor()
        && let Some(ref vid) = req.vendor_id
    {
        bucket = StockBucket::AtSubcontractor {
            vendor_id: vid.clone(),
        };
    }

    let linked_order_id = req
        .order_id
        .or(req.po_id)
        .or(req.so_id)
        .or(req.sto_id)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if mvt_type == MovementType::InternalUse && trim_non_empty(req.reference.as_deref()).is_none() {
        return Err(LedgerServiceError::Validation("Who took the supplies, or what were they used for?".into()));
    }
    let movement_ref = req
        .reference
        .unwrap_or_else(|| format!("MVT-{}", mvt_type.sap_code()));
    let movement_sloc = req.storage_location.trim().to_string();
    let req_dest_plant = trim_non_empty(req.dest_plant.as_deref()).map(PlantId::new);
    let req_dest_sloc = trim_non_empty(req.dest_storage_location.as_deref());

    if mvt_type == MovementType::StoReceive
        && let Some(sto_row) = resolve_matching_sto_for_movement(
            db,
            &company,
            linked_order_id.as_deref(),
            Some(&movement_ref),
        )?
        && sto_row.part_id == part_id.as_str()
    {
        let st_lower = sto_row.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            return Err(LedgerServiceError::Conflict(format!(
                "STO '{}' is already '{}' and cannot receive additional stock",
                sto_row.sto_id, sto_row.status
            )));
        }
        let qty_ordered = sto_row
            .qty_ordered_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_received = sto_row
            .qty_received_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let open_qty = (qty_ordered - qty_received).max(Decimal::ZERO);
        if open_qty > Decimal::ZERO && qty_val > open_qty {
            return Err(LedgerServiceError::Validation(format!(
                "STO '{}' receipt qty ({qty_val}) exceeds open remaining qty ({open_qty}) for part '{}'",
                sto_row.sto_id,
                part_id.as_str()
            )));
        }
    }
    if mvt_type == MovementType::StoShip
        && let Some(sto_row) = resolve_matching_sto_for_movement(
            db,
            &company,
            linked_order_id.as_deref(),
            Some(&movement_ref),
        )?
        && sto_row.part_id == part_id.as_str()
    {
        let st_lower = sto_row.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            return Err(LedgerServiceError::Conflict(format!(
                "STO '{}' is already '{}' and cannot ship additional stock",
                sto_row.sto_id, sto_row.status
            )));
        }
        let remaining_unshipped = sto_remaining_unshipped(&sto_row);
        if remaining_unshipped <= Decimal::ZERO {
            return Err(LedgerServiceError::Conflict(format!(
                "STO '{}' has no remaining unshipped quantity to dispatch",
                sto_row.sto_id
            )));
        }
        if qty_val > remaining_unshipped {
            return Err(LedgerServiceError::Validation(format!(
                "STO '{}' ship qty ({qty_val}) exceeds remaining unshipped qty ({remaining_unshipped}) for part '{}'",
                sto_row.sto_id,
                part_id.as_str()
            )));
        }
    }

    // Pre-validate against MasterStore open order quantities when `order_id` is supplied on
    // `101` (PO GR), `101-WO` (WO FG receipt), or `601` (SO GI) to prevent over-receipt or
    // over-shipment against open execution documents.
    if let Some(ref oid) = linked_order_id {
        match mvt_type {
            MovementType::GoodsReceiptPo => {
                if let Some(po_rec) = db.with_reader(|conn| {
                    Ok(MasterStore::get::<PurchaseOrderRecord>(conn, oid)?.map(|s| s.data))
                })? && po_rec.company == company
                {
                    let open_qty: Decimal = po_rec
                        .lines
                        .iter()
                        .filter(|l| l.item_id == part_id)
                        .map(|l| (l.qty_ordered - l.qty_received).max(Decimal::ZERO))
                        .sum();
                    if open_qty > Decimal::ZERO && qty_val > open_qty {
                        return Err(LedgerServiceError::Validation(format!(
                            "PO '{oid}' goods receipt qty ({qty_val}) exceeds open unreceived qty ({open_qty}) for part '{}'",
                            part_id.as_str()
                        )));
                    }
                }
            }
            MovementType::GoodsReceiptFromOrder => {
                if let Some(wo_rec) = db.with_reader(|conn| {
                    Ok(MasterStore::get::<WorkOrderRecord>(conn, oid)?.map(|s| s.data))
                })? && wo_rec.company == company
                {
                    let open_qty = (wo_rec.qty_ordered - wo_rec.qty_completed).max(Decimal::ZERO);
                    if open_qty > Decimal::ZERO && qty_val > open_qty {
                        return Err(LedgerServiceError::Validation(format!(
                            "WO '{oid}' FG receipt qty ({qty_val}) exceeds open remaining qty ({open_qty})"
                        )));
                    }
                }
            }
            MovementType::SalesDelivery => {
                if let Some(so_rec) = db.with_reader(|conn| {
                    Ok(MasterStore::get::<SalesOrderRecord>(conn, oid)?.map(|s| s.data))
                })? && so_rec.company == company
                {
                    let open_qty: Decimal = so_rec
                        .lines
                        .iter()
                        .filter(|l| l.item_id == part_id)
                        .map(|l| (l.qty_ordered - l.qty_shipped).max(Decimal::ZERO))
                        .sum();
                    if open_qty > Decimal::ZERO && qty_val > open_qty {
                        return Err(LedgerServiceError::Validation(format!(
                            "SO '{oid}' shipment qty ({qty_val}) exceeds open unshipped qty ({open_qty}) for part '{}'",
                            part_id.as_str()
                        )));
                    }
                }
            }
            _ => {}
        }
    }

    let movement = MovementRequest {
        movement_type: mvt_type,
        company: company.clone(),
        plant: plant.clone(),
        storage_location: StorageLocation::new(movement_sloc.clone()),
        part_id: part_id.clone(),
        qty: Qty::new(qty_val, unit),
        posting_date,
        occurred_at: None,
        bucket,
        dest_plant: req_dest_plant.clone(),
        dest_storage_location: req_dest_sloc.as_deref().map(StorageLocation::new),
        dest_bucket,
        unit_cost: parse_decimal_opt(req.unit_cost.as_deref(), "unit_cost")?,
        currency: req.currency,
        fx_rate: parse_decimal_opt(req.fx_rate.as_deref(), "fx_rate")?,
        lot_id: req.lot_id.map(LotId::new),
        serial_no: req.serial_no.map(SerialNo::new),
        reference: movement_ref.clone(),
        order_id: linked_order_id.clone(),
        planned_qty: None,
        wbs_id: req.wbs_id.map(WbsId::new),
        cost_center: req.cost_center.map(CostCenter::new),
        partner_company: None,
        source_plant: trim_non_empty(req.source_plant.as_deref()).map(PlantId::new),
        source_storage_location: trim_non_empty(req.source_storage_location.as_deref())
            .map(StorageLocation::new),
        consume_reservation: false,
        reason: req.reason,
        git_commit: None,
        correlation_id: None,
        reverses_event_id: None,
        service_fee_total: parse_decimal_opt(
            req.service_fee_total.as_deref(),
            "service_fee_total",
        )?,
        dest_inventory_class: req.dest_inventory_class,
        target_layer_id: req.target_layer_id,
    };

    let policy = build_tenant_ledger_policy(db, &company, "ledger-service")?;
    let res = if let Some(observed) = req.expected_on_hand.as_deref() {
        LedgerService::post_observed_count(
            db,
            caller.actor,
            &policy,
            movement,
            parse_decimal_req(observed, "expected_on_hand")?,
            req.expected_reserved
                .as_deref()
                .map(|r| parse_decimal_req(r, "expected_reserved"))
                .transpose()?,
        )?
        .ok_or_else(|| {
            LedgerServiceError::Conflict(
                "Stock changed while you were counting. Check the latest balance and count again."
                    .into(),
            )
        })?
    } else {
        LedgerService::post_movement(db, caller.actor, &policy, movement)?
    };

    let mut order_synced = false;
    if let Some(ref oid) = linked_order_id {
        match mvt_type {
            MovementType::GoodsReceiptPo => {
                let _ = db.with_writer_tx(|tx| {
                    if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, oid)?
                        && stored.data.company == company
                    {
                        let mut rem = qty_val;
                        for line in &mut stored.data.lines {
                            if line.item_id == part_id && rem > Decimal::ZERO {
                                let open = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
                                let take = rem.min(open);
                                if take > Decimal::ZERO {
                                    line.qty_received += take;
                                    rem -= take;
                                }
                            }
                        }
                        if stored
                            .data
                            .lines
                            .iter()
                            .all(|l| l.qty_received >= l.qty_ordered)
                        {
                            stored.data.status = PurchaseOrderStatus::Received;
                        } else if stored.data.lines.iter().any(|l| l.qty_received > Decimal::ZERO) {
                            stored.data.status = PurchaseOrderStatus::PartiallyReceived;
                        }
                        let _ = MasterStore::update(tx, &stored.data, stored.version);
                        order_synced = true;
                    }
                    Ok(())
                });
            }
            MovementType::GoodsReceiptFromOrder => {
                let _ = db.with_writer_tx(|tx| {
                    if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, oid)?
                        && stored.data.company == company
                    {
                        stored.data.qty_completed += qty_val;
                        if stored.data.qty_completed >= stored.data.qty_ordered {
                            stored.data.status = MasterWorkOrderStatus::Completed;
                        } else {
                            stored.data.status = MasterWorkOrderStatus::InProgress;
                        }
                        let _ = MasterStore::update(tx, &stored.data, stored.version);
                        order_synced = true;
                    }
                    Ok(())
                });
            }
            MovementType::SalesDelivery => {
                let _ = db.with_writer_tx(|tx| {
                    if let Some(mut stored) = MasterStore::get::<SalesOrderRecord>(tx, oid)?
                        && stored.data.company == company
                    {
                        let mut rem = qty_val;
                        for line in &mut stored.data.lines {
                            if line.item_id == part_id && rem > Decimal::ZERO {
                                let open = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
                                let take = rem.min(open);
                                if take > Decimal::ZERO {
                                    line.qty_shipped += take;
                                    rem -= take;
                                }
                            }
                        }
                        if stored
                            .data
                            .lines
                            .iter()
                            .all(|l| l.qty_shipped >= l.qty_ordered)
                        {
                            stored.data.status = MasterSalesOrderStatus::Shipped;
                        } else if stored.data.lines.iter().any(|l| l.qty_shipped > Decimal::ZERO) {
                            stored.data.status = MasterSalesOrderStatus::PartiallyShipped;
                        }
                        let _ = MasterStore::update(tx, &stored.data, stored.version);
                        order_synced = true;
                    }
                    Ok(())
                });
            }
            _ => {}
        }
    }
    if mvt_type == MovementType::StoReceive
        && let Some(mut sto_row) = resolve_matching_sto_for_movement(
            db,
            &company,
            linked_order_id.as_deref(),
            Some(&movement_ref),
        )?
        && sto_row.part_id == part_id.as_str()
        && !matches!(
            sto_row.status.trim().to_ascii_lowercase().as_str(),
            "received" | "closed" | "cancelled"
        )
    {
        let seq_num = res
            .stock_events
            .first()
            .and_then(|e| e.seq)
            .unwrap_or(sto_row.updated_seq);
        apply_sto_receipt_to_row(
            &mut sto_row,
            qty_val,
            Some(movement_sloc.as_str()),
            &[res.stock_event_id.to_string()],
            &caller.actor.id,
            seq_num,
        );
        db.upsert_sto(&sto_row)?;
        order_synced = true;
    }
    if mvt_type == MovementType::StoShip
        && let Some(mut sto_row) = resolve_matching_sto_for_ship(
            db,
            &company,
            linked_order_id.as_deref(),
            Some(&movement_ref),
            &plant,
            req_dest_plant.as_ref(),
            &part_id,
        )?
    {
        let seq_num = res
            .stock_events
            .first()
            .and_then(|e| e.seq)
            .unwrap_or(sto_row.updated_seq);
        let resolved_dest_sloc = if let Some(ref explicit) = req_dest_sloc {
            Some(explicit.clone())
        } else {
            let extra_payload: Value =
                serde_json::from_str(&sto_row.payload_json).unwrap_or_else(|_| json!({}));
            let existing_dest = extra_payload
                .get("dest_storage_location")
                .and_then(|v| v.as_str())
                .and_then(|s| trim_non_empty(Some(s)));
            if existing_dest.is_some() {
                existing_dest
            } else {
                let ledger = StockLedger::project(db, &company)?;
                let recv_plant = PlantId::new(&sto_row.receiving_plant);
                Some(
                    resolve_plant_primary_storage_location(&ledger, &recv_plant, Some(&part_id))
                        .as_str()
                        .to_string(),
                )
            }
        };
        apply_sto_ship_to_row(
            &mut sto_row,
            qty_val,
            resolved_dest_sloc.as_deref(),
            &[res.stock_event_id.to_string()],
            &caller.actor.id,
            seq_num,
        );
        db.upsert_sto(&sto_row)?;
        order_synced = true;
    }

    Ok(LedgerOutcome::with_event(
        json!({
            "movement_type": mvt_type,
            "sap_code": mvt_type.sap_code(),
            "stock_event_id": res.stock_event_id,
            "journal_event_id": res.journal_events.first().map(|e| e.id),
            "journal_entry": res.journal_entry,
            "base_qty": res.base_qty,
            "total_value": res.total_value,
            "variance": res.variance,
            "order_synced": order_synced,
        }),
        json!({
            "kind": mvt_type.event_type(),
            "company": company.as_str(),
            "sap_code": mvt_type.sap_code(),
            "stock_event_id": res.stock_event_id,
            "order_synced": order_synced,
            "actor": caller.actor.id,
        }),
    ))
}
