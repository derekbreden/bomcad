//! Wave 2 Operations, Stock Ledger, Discrete Bar Remnants, Landed Cost Capitalization,
//! MES Clocking (Setup / Run / Unattended Spindle -> WIP GL), Scrap & Remake, Job Costing,
//! and Mutually Exclusive Qty-Break Quote Matrix routes under `/api/v2/tenants/{tenant}/*`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, CostCenter, Currency, EventEnvelope, EventId, EventStore,
    JournalEntry, LotId, PartId, Permission, PlantId, Qty, SerialNo, StorageLocation,
    Unit, WbsId,
};
use bomcad_ledger::{
    BarRemnantRecord, CutBlanksRequest, InventoryClass, LedgerPolicy, LedgerService,
    MovementRequest, MovementType, PartValuationConfig, ReceiveBarRequest, RemnantLedger,
    RemnantService, RemnantStatus, StockBucket, StockLedger, ValuationMethod,
};
use bomcad_master::{
    CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore, PlantRecord,
    RoutingRecord, WorkCenterRecord, WorkOrderRecord,
};
use bomcad_mes::{ClockAction, MesEngine, MesStation, StationId};
use bomcad_ops::{
    CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation, ScrapAndRemakeInput,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId, compute_job_costing_sheet_with_quote,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{LandedCostCharge, PurchaseOrder, capitalize_landed_cost_to_receipt};
use bomcad_sales::{JobQuoteCostModel, evaluate_qty_break_matrix};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

// ============================================================================
// Shared Helpers
// ============================================================================

fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

fn company_currency(db: &TenantDb, company: &CompanyCode) -> Result<Currency, ApiV2Err> {
    let rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    Ok(rec.map(|c| c.base_currency).unwrap_or(Currency::USD))
}

fn default_plant_for_company(db: &TenantDb, company: &CompanyCode) -> Result<PlantId, ApiV2Err> {
    let plants = list_all_master::<PlantRecord>(db, company)?;
    Ok(plants
        .into_iter()
        .next()
        .map(|p| p.plant_id)
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

fn build_tenant_ledger_policy(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
) -> Result<LedgerPolicy, ApiV2Err> {
    let currency = company_currency(db, company)?;
    let mut policy = LedgerPolicy::new(currency)
        .with_writer(writer_id)
        .with_company_currency(company.clone(), currency);

    let items = list_all_master::<ItemRecord>(db, company)?;
    for item in items {
        let inv_class = match item.kind {
            ItemKind::Manufactured => InventoryClass::FinishedGoods,
            ItemKind::Purchased
            | ItemKind::RawBarStock
            | ItemKind::Service
            | ItemKind::NonInventory
            | ItemKind::Phantom => InventoryClass::Raw,
        };
        let mut cfg = PartValuationConfig::new(
            item.id,
            item.base_unit,
            ValuationMethod::Fifo,
            inv_class,
            currency,
        );
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }

    Ok(policy)
}

fn append_journal_entries_to_db(
    db: &TenantDb,
    actor_id: &str,
    writer_id: &str,
    plant: Option<&PlantId>,
    entries: &[JournalEntry],
) -> Result<(), ApiV2Err> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut envelopes = Vec::with_capacity(entries.len());
    for je in entries {
        je.validate_balanced().map_err(map_erp_err_v2)?;
        envelopes.push(EventEnvelope::new(
            je.company.clone(),
            plant.cloned(),
            actor_id,
            writer_id,
            "journal",
            &je.id,
            "journal.posted",
            serde_json::to_value(je)
                .map_err(|e| ApiV2Err::internal(format!("serializing journal entry: {e}")))?,
        ));
    }
    db.append(&envelopes).map_err(map_erp_err_v2)?;
    Ok(())
}

fn hydrate_ops_engine(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
) -> Result<OpsEngine, ApiV2Err> {
    let currency = company_currency(db, company)?;
    let mut ops = OpsEngine::new(writer_id);
    let calendar = BusinessCalendar::standard_mon_fri("STD");

    let wcs = list_all_master::<WorkCenterRecord>(db, company)?;
    for wc in wcs {
        let _ = ops.register_work_center(WorkCenter {
            id: WorkCenterId::new(wc.id),
            plant: wc.plant_id,
            name: wc.name,
            kind: WorkCenterKind::Cnc,
            daily_capacity_minutes: wc.daily_capacity_minutes.max(1),
            labor_rate_per_hr: wc.labor_rate_per_hr,
            machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
            currency,
            cost_center: None,
            calendar: calendar.clone(),
        });
    }

    let routings = list_all_master::<RoutingRecord>(db, company)?;
    for rt in routings {
        if rt.ops.is_empty() {
            continue;
        }
        for op in &rt.ops {
            let wc_id = WorkCenterId::new(&op.work_center_id);
            if ops.work_center(&wc_id).is_none() {
                let _ = ops.register_work_center(WorkCenter {
                    id: wc_id,
                    plant: rt.plant_id.clone(),
                    name: op.work_center_id.clone(),
                    kind: WorkCenterKind::Cnc,
                    daily_capacity_minutes: 480,
                    labor_rate_per_hr: Decimal::from(65),
                    machine_rate_per_hr: Decimal::from(45),
                    currency,
                    cost_center: None,
                    calendar: calendar.clone(),
                });
            }
        }
        let ops_list = rt
            .ops
            .into_iter()
            .map(|op| RoutingOperation {
                seq: op.op_seq,
                work_center_id: WorkCenterId::new(op.work_center_id),
                description: op.name,
                setup_minutes: op.setup_minutes,
                run_minutes_per_unit: op.run_minutes_per_unit,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            })
            .collect();
        let _ = ops.register_routing(Routing {
            id: RoutingId::new(rt.id),
            part_id: rt.item_id,
            revision: rt.revision,
            plant: rt.plant_id,
            operations: ops_list,
        });
    }

    ops.replay_orders_from_store(db, Some(company))
        .map_err(map_erp_err_v2)?;
    Ok(ops)
}

fn ensure_wo_in_ops(
    db: &TenantDb,
    ops: &mut OpsEngine,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
) -> Result<bomcad_ops::WorkOrder, ApiV2Err> {
    if let Some(existing) = ops.work_order(wo_id) {
        return Ok(existing.clone());
    }
    let stored = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id.as_str()))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("work order '{wo_id}' not found")))?;
    let rec = stored.data;
    if &rec.company != company {
        return Err(ApiV2Err::not_found(format!(
            "work order '{wo_id}' not found in company '{}'",
            company.as_str()
        )));
    }

    let currency = company_currency(db, company)?;
    let routing_id = RoutingId::new(
        rec.routing_id
            .clone()
            .unwrap_or_else(|| format!("RT-{}", rec.item_id.as_str())),
    );
    if ops.routing(&routing_id).is_none() {
        let wc_id = WorkCenterId::new(format!("WC-{}-SHOP", rec.plant_id.as_str()));
        if ops.work_center(&wc_id).is_none() {
            let _ = ops.register_work_center(WorkCenter {
                id: wc_id.clone(),
                plant: rec.plant_id.clone(),
                name: "Shop Work Center".to_string(),
                kind: WorkCenterKind::Cnc,
                daily_capacity_minutes: 480,
                labor_rate_per_hr: Decimal::from(65),
                machine_rate_per_hr: Decimal::from(45),
                currency,
                cost_center: None,
                calendar: BusinessCalendar::standard_mon_fri("STD"),
            });
        }
        let seq = op_seq_hint.unwrap_or(10);
        let _ = ops.register_routing(Routing {
            id: routing_id.clone(),
            part_id: rec.item_id.clone(),
            revision: rec.revision.clone(),
            plant: rec.plant_id.clone(),
            operations: vec![RoutingOperation {
                seq,
                work_center_id: wc_id,
                description: format!("Operation {seq} for {}", rec.item_id.as_str()),
                setup_minutes: Decimal::from(15),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        });
    }

    let created = ops
        .create_work_order(
            db,
            actor,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: rec.company.clone(),
                plant: rec.plant_id.clone(),
                part_id: rec.item_id.clone(),
                revision: rec.revision.clone(),
                planned_qty: Qty::new(rec.qty_ordered, Unit::Ea),
                routing_id,
                wbs_id: rec.wbs_id.clone(),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: rec.start_date,
                planned_due: rec.due_date,
                git_commit: rec.cad_commit.clone(),
                reservations: Vec::new(),
            },
        )
        .map_err(map_erp_err_v2)?;
    let released = ops
        .release_work_order(db, actor, &created.order.id, rec.start_date)
        .map_err(map_erp_err_v2)?;
    Ok(released.order)
}

fn parse_movement_type(raw: &str) -> Result<MovementType, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "101" | "goods_receipt_po" | "gr" | "gr_po" => Ok(MovementType::GoodsReceiptPo),
        "102" | "rev" | "reversal" => Ok(MovementType::Reversal),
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
        other => Err(ApiV2Err::validation(format!(
            "unsupported movement_type '{other}'; expected SAP code (101, 102, 261, 311, 541, 101-SUB, 551, 601, ...) or canonical movement_type"
        ))),
    }
}

fn parse_decimal_opt(raw: Option<&str>, field: &str) -> Result<Option<Decimal>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ApiV2Err::validation(format!("invalid decimal '{s}' for '{field}'"))),
    }
}

fn parse_decimal_req(raw: &str, field: &str) -> Result<Decimal, ApiV2Err> {
    raw.trim()
        .parse::<Decimal>()
        .map_err(|_| ApiV2Err::validation(format!("invalid decimal '{}' for '{field}'", raw.trim())))
}

fn parse_date_opt(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ApiV2Err::validation(format!("invalid date '{s}' for '{field}'; expected YYYY-MM-DD"))
            }),
    }
}

// ============================================================================
// 1. Stock Ledger & Movements
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct StockLedgerQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/ledger/stock?company=&plant=`
pub async fn get_ledger_stock(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<StockLedgerQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !principal.actor.can_access_scope(&company, Some(&pid)) {
            return Err(ApiV2Err::forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let mut positions = Vec::new();
    let mut total_value = Decimal::ZERO;
    let mut unrestricted_value = Decimal::ZERO;
    let mut project_q_value = Decimal::ZERO;
    let mut subcontractor_value = Decimal::ZERO;

    for pos in ledger.positions() {
        if !principal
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
        positions.push(json!({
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
        }));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "plant_filter": plant_filter,
        "position_count": positions.len(),
        "total_value": total_value.to_string(),
        "unrestricted_value": unrestricted_value.to_string(),
        "project_q_stock_value": project_q_value.to_string(),
        "at_subcontractor_value": subcontractor_value.to_string(),
        "positions": positions,
    }))
}

#[derive(Debug, Deserialize)]
pub struct PostMovementBody {
    /// SAP code (`"101"`, `"102"`, `"261"`, `"311"`, `"541"`, `"101-SUB"`, `"551"`, ...) or snake_case MovementType.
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
    /// Convenience shortcut for `541` (`dest_bucket: AtSubcontractor`) or `101-SUB` (`bucket: AtSubcontractor`).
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

fn default_sloc() -> String {
    "MAIN".to_string()
}

fn default_unit_ea() -> String {
    "ea".to_string()
}

/// `POST /api/v2/tenants/{tenant}/ledger/movements`
///
/// Supports `101`, `102` (reversal), `261`, `311`, `541` (`TransferToSubcontractor`),
/// `101-SUB` (`ReceiveFromSubcontractor`), `551` (scrap), `601`, `322`/`321`, and `LC-CAP`.
pub async fn post_ledger_movement(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: PostMovementBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::PostStock)?;

    let mvt_type = parse_movement_type(&req.movement_type)?;
    let posting_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());

    if mvt_type == MovementType::Reversal {
        let orig_id = req.reverses_event_id.ok_or_else(|| {
            ApiV2Err::validation("reversal (102) movement requires 'reverses_event_id'")
        })?;
        let reason = req
            .reason
            .unwrap_or_else(|| "Reversed via /api/v2/ledger/movements".to_string());
        let res = LedgerService::reverse_movement(
            db.as_ref(),
            &principal.actor,
            orig_id,
            reason,
            posting_date,
        )
        .map_err(map_erp_err_v2)?;

        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "ledger.movement_reversed",
                "company": company.as_str(),
                "stock_event_id": res.stock_event_id,
                "actor": principal.actor.id,
            }),
        );

        return created_v2(json!({
            "movement_type": "reversal",
            "sap_code": "102",
            "stock_event_id": res.stock_event_id,
            "journal_event_id": res.journal_events.first().map(|e| e.id),
            "journal_entry": res.journal_entry,
            "base_qty": res.base_qty,
            "total_value": res.total_value,
        }));
    }

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiV2Err::validation("missing required field 'part_id'"))?,
    );
    let qty_val = parse_decimal_req(
        req.qty
            .as_deref()
            .ok_or_else(|| ApiV2Err::validation("missing required field 'qty'"))?,
        "qty",
    )?;
    let unit = Unit::parse(&req.unit).map_err(map_erp_err_v2)?;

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
    if mvt_type == MovementType::ReceiveFromSubcontractor && !bucket.is_at_subcontractor() {
        if let Some(ref vid) = req.vendor_id {
            bucket = StockBucket::AtSubcontractor {
                vendor_id: vid.clone(),
            };
        }
    }

    let movement = MovementRequest {
        movement_type: mvt_type,
        company: company.clone(),
        plant: plant.clone(),
        storage_location: StorageLocation::new(req.storage_location),
        part_id,
        qty: Qty::new(qty_val, unit),
        posting_date,
        occurred_at: None,
        bucket,
        dest_plant: req.dest_plant.map(PlantId::new),
        dest_storage_location: req.dest_storage_location.map(StorageLocation::new),
        dest_bucket,
        unit_cost: parse_decimal_opt(req.unit_cost.as_deref(), "unit_cost")?,
        currency: req.currency,
        fx_rate: parse_decimal_opt(req.fx_rate.as_deref(), "fx_rate")?,
        lot_id: req.lot_id.map(LotId::new),
        serial_no: req.serial_no.map(SerialNo::new),
        reference: req
            .reference
            .unwrap_or_else(|| format!("MVT-{}", mvt_type.sap_code())),
        order_id: req.order_id,
        planned_qty: None,
        wbs_id: req.wbs_id.map(WbsId::new),
        cost_center: req.cost_center.map(CostCenter::new),
        partner_company: None,
        source_plant: None,
        source_storage_location: None,
        consume_reservation: false,
        reason: req.reason,
        git_commit: None,
        correlation_id: None,
        reverses_event_id: None,
        service_fee_total: parse_decimal_opt(req.service_fee_total.as_deref(), "service_fee_total")?,
        dest_inventory_class: req.dest_inventory_class,
        target_layer_id: req.target_layer_id,
    };

    let policy = build_tenant_ledger_policy(&db, &company, "v2-ledger")?;
    let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, movement)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": mvt_type.event_type(),
            "company": company.as_str(),
            "sap_code": mvt_type.sap_code(),
            "stock_event_id": res.stock_event_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "movement_type": mvt_type,
        "sap_code": mvt_type.sap_code(),
        "stock_event_id": res.stock_event_id,
        "journal_event_id": res.journal_events.first().map(|e| e.id),
        "journal_entry": res.journal_entry,
        "base_qty": res.base_qty,
        "total_value": res.total_value,
        "variance": res.variance,
    }))
}

// ============================================================================
// 2. Discrete Bar-Stock Remnants & Saw Kerf
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct RemnantsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub available_only: bool,
}

/// `GET /api/v2/tenants/{tenant}/ledger/remnants`
pub async fn get_ledger_remnants(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<RemnantsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ledger = RemnantLedger::project_from_store(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let remnants: Vec<&BarRemnantRecord> = ledger
        .all()
        .filter(|r| principal.actor.can_access_scope(&r.company, Some(&r.plant)))
        .filter(|r| plant_filter.is_none_or(|pl| r.plant.as_str() == pl))
        .filter(|r| part_filter.is_none_or(|pt| r.part_id.as_str() == pt))
        .filter(|r| !query.available_only || r.status == RemnantStatus::Available)
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "count": remnants.len(),
        "total_remaining_value": ledger.total_remaining_value().to_string(),
        "remnants": remnants,
    }))
}

/// `POST /api/v2/tenants/{tenant}/ledger/remnants/receive`
pub async fn post_receive_remnant(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let mut payload: Value = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    let default_plant = default_plant_for_company(&db, &company)?;
    let currency = company_currency(&db, &company)?;

    if let Some(obj) = payload.as_object_mut() {
        obj.entry("company")
            .or_insert_with(|| Value::String(company.as_str().to_string()));
        obj.entry("plant")
            .or_insert_with(|| Value::String(default_plant.as_str().to_string()));
        obj.entry("currency")
            .or_insert_with(|| serde_json::to_value(currency).unwrap_or(Value::String("USD".into())));
        obj.entry("posting_date")
            .or_insert_with(|| Value::String(Utc::now().date_naive().to_string()));
        obj.entry("reference")
            .or_insert_with(|| Value::String("BAR-RCV".to_string()));
    }

    let req: ReceiveBarRequest = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid remnant receive payload: {e}")))?;
    enforce_tenant_write(&principal, &req.company, Some(&req.plant), Permission::PostStock)?;

    let res = RemnantService::receive_bar(db.as_ref(), &principal.actor, "v2-remnants", req)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "stock.remnant_received",
            "company": res.remnant.company.as_str(),
            "remnant_id": res.remnant.remnant_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "remnant": res.remnant,
        "event_id": res.event.id,
        "journal_event_id": res.journal_event.id,
        "journal_entry": res.journal_entry,
    }))
}

/// `POST /api/v2/tenants/{tenant}/ledger/remnants/cut`
pub async fn post_cut_remnant(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let mut payload: Value = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;

    if let Some(obj) = payload.as_object_mut() {
        obj.entry("company")
            .or_insert_with(|| Value::String(company.as_str().to_string()));
        obj.entry("posting_date")
            .or_insert_with(|| Value::String(Utc::now().date_naive().to_string()));
        obj.entry("reference")
            .or_insert_with(|| Value::String("BAR-CUT".to_string()));
    }

    let req: CutBlanksRequest = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid remnant cut payload: {e}")))?;

    // Determine plant from existing remnant for plant-level RBAC check.
    let ledger =
        RemnantLedger::project_from_store(db.as_ref(), &req.company).map_err(map_erp_err_v2)?;
    let existing_plant = ledger.get(&req.remnant_id).map(|r| r.plant.clone());
    enforce_tenant_write(
        &principal,
        &req.company,
        existing_plant.as_ref(),
        Permission::PostStock,
    )?;

    let res = RemnantService::cut_blanks(db.as_ref(), &principal.actor, "v2-remnants", req)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "stock.remnant_cut",
            "company": res.remnant.company.as_str(),
            "remnant_id": res.remnant.remnant_id,
            "remaining_length_in": res.remnant.remaining_length_in.to_string(),
            "status": res.remnant.status,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "remnant": res.remnant,
        "total_consumed_in": res.total_consumed_in.to_string(),
        "cut_value": res.cut_value,
        "cut_event_id": res.cut_event.id,
        "cut_journal_entry": res.cut_journal_entry,
        "stub_scrapped": res.auto_scrapped_stub,
        "stub_scrap_journal_entry": res.scrap_journal_entry,
    }))
}

// ============================================================================
// 3. Landed Cost Capitalization (DHL / Freight / Tariffs -> 1300 FIFO Layers)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct LandedCostRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default = "default_sloc")]
    pub storage_location: String,
    #[serde(default)]
    pub posting_date: Option<String>,
    /// PO/GR capitalization mode fields:
    #[serde(default)]
    pub po_id: Option<String>,
    #[serde(default)]
    pub gr_id: Option<String>,
    #[serde(default)]
    pub charges: Vec<LandedCostCharge>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<String>,
    /// Direct FIFO-layer capitalization mode fields (when no `po_id` is supplied):
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub amount: Option<String>,
    #[serde(default)]
    pub currency: Option<Currency>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub target_layer_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub reference: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/procure/landed-cost`
///
/// Capitalizes DHL freight, customs brokerage, and tariffs onto `1300` FIFO layers (`DR 1300 / CR 2110`).
pub async fn post_procure_landed_cost(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: LandedCostRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let posting_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());

    if let (Some(po_id), Some(gr_id)) = (
        req.po_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        req.gr_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        let po = PurchaseOrder::replay_from_store_for_company(db.as_ref(), &company, po_id)
            .map_err(map_erp_err_v2)?;
        enforce_tenant_write(
            &principal,
            &po.company,
            Some(&po.plant),
            Permission::PostStock,
        )?;
        let fx = parse_decimal_opt(req.fx_rate_to_functional.as_deref(), "fx_rate_to_functional")?;
        let res = capitalize_landed_cost_to_receipt(
            &po,
            gr_id,
            &req.charges,
            posting_date,
            fx,
            &principal.actor,
            db.as_ref(),
            "v2-landed-cost",
        )
        .map_err(map_erp_err_v2)?;

        // Also capitalize onto open 1300 FIFO stock layers (when matching stock exists) so
        // FIFO cost layers AND GL 1300/2110 reflect the exact landed cost adder.
        let policy = build_tenant_ledger_policy(&db, &po.company, "v2-landed-cost")?;
        let mut fifo_capitalized = Vec::new();
        let mut posted_gl_via_ledger = false;
        for line in &res.capitalized_lines {
            if line.allocated_landed_cost.amount <= Decimal::ZERO {
                continue;
            }
            let bucket = match &line.wbs_id {
                Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
                None => StockBucket::Unrestricted,
            };
            let mut mvt = MovementRequest {
                movement_type: MovementType::LandedCostCapitalization,
                company: po.company.clone(),
                plant: po.plant.clone(),
                storage_location: StorageLocation::new(&req.storage_location),
                part_id: line.part_id.clone(),
                qty: Qty::new(line.quantity_received, Unit::Ea),
                posting_date,
                occurred_at: None,
                bucket,
                dest_plant: None,
                dest_storage_location: None,
                dest_bucket: None,
                unit_cost: None,
                currency: Some(line.allocated_landed_cost.currency),
                fx_rate: fx,
                lot_id: line.lot_id.clone(),
                serial_no: None,
                reference: format!("LC-{po_id}-{gr_id}"),
                order_id: Some(po_id.to_string()),
                planned_qty: None,
                wbs_id: line.wbs_id.clone(),
                cost_center: None,
                partner_company: None,
                source_plant: None,
                source_storage_location: None,
                consume_reservation: false,
                reason: Some(format!("Landed cost capitalization on {po_id}/{gr_id}")),
                git_commit: None,
                correlation_id: None,
                reverses_event_id: None,
                service_fee_total: Some(line.allocated_landed_cost.amount),
                dest_inventory_class: None,
                target_layer_id: req.target_layer_id.clone(),
            };
            if let Ok(item_unit) = db.with_reader(|conn| {
                Ok(MasterStore::get::<ItemRecord>(conn, line.part_id.as_str())?
                    .map(|i| i.data.base_unit))
            }) && let Some(u) = item_unit
            {
                mvt.qty = Qty::new(line.quantity_received, u);
            }
            if let Ok(mvt_res) =
                LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
            {
                posted_gl_via_ledger = true;
                fifo_capitalized.push(json!({
                    "part_id": line.part_id.as_str(),
                    "stock_event_id": mvt_res.stock_event_id,
                    "journal_event_id": mvt_res.journal_events.first().map(|e| e.id),
                    "capitalized_amount": line.allocated_landed_cost.amount.to_string(),
                }));
            }
        }
        if !posted_gl_via_ledger {
            append_journal_entries_to_db(
                &db,
                &principal.actor.id,
                "v2-landed-cost",
                Some(&po.plant),
                std::slice::from_ref(&res.journal_entry),
            )?;
        }

        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "procure.landed_cost_capitalized",
                "company": po.company.as_str(),
                "po_id": po_id,
                "gr_id": gr_id,
                "actor": principal.actor.id,
            }),
        );

        return created_v2(json!({
            "mode": "po_receipt",
            "result": res,
            "fifo_layer_capitalizations": fifo_capitalized,
        }));
    }

    // Direct FIFO layer capitalization mode (DR 1300 / CR 2110).
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::PostStock)?;

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiV2Err::validation(
                    "supply either ('po_id' + 'gr_id' + 'charges') or ('part_id' + 'amount')",
                )
            })?,
    );
    let total_amount = if let Some(amt_str) = req.amount.as_deref() {
        parse_decimal_req(amt_str, "amount")?
    } else if !req.charges.is_empty() {
        req.charges.iter().map(|c| c.amount.amount).sum()
    } else {
        return Err(ApiV2Err::validation(
            "landed cost capitalization requires positive 'amount' or non-empty 'charges'",
        ));
    };

    let policy = build_tenant_ledger_policy(&db, &company, "v2-landed-cost")?;
    let base_unit = policy.part_config_for(&company, &part_id).base_unit;
    let bucket = match req.wbs_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(wbs) => StockBucket::ProjectQStock(WbsId::new(wbs)),
        None => StockBucket::Unrestricted,
    };

    let movement = MovementRequest {
        movement_type: MovementType::LandedCostCapitalization,
        company: company.clone(),
        plant: plant.clone(),
        storage_location: StorageLocation::new(req.storage_location),
        part_id: part_id.clone(),
        qty: Qty::new(Decimal::ONE, base_unit),
        posting_date,
        occurred_at: None,
        bucket,
        dest_plant: None,
        dest_storage_location: None,
        dest_bucket: None,
        unit_cost: None,
        currency: req.currency,
        fx_rate: parse_decimal_opt(req.fx_rate_to_functional.as_deref(), "fx_rate_to_functional")?,
        lot_id: req.lot_id.map(LotId::new),
        serial_no: None,
        reference: req.reference.unwrap_or_else(|| "LANDED-COST".to_string()),
        order_id: None,
        planned_qty: None,
        wbs_id: req.wbs_id.map(WbsId::new),
        cost_center: None,
        partner_company: None,
        source_plant: None,
        source_storage_location: None,
        consume_reservation: false,
        reason: Some("Direct landed cost capitalization to FIFO layer".to_string()),
        git_commit: None,
        correlation_id: None,
        reverses_event_id: None,
        service_fee_total: Some(total_amount),
        dest_inventory_class: None,
        target_layer_id: req.target_layer_id,
    };

    let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, movement)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "stock.landed_cost_capitalized",
            "company": company.as_str(),
            "part_id": part_id.as_str(),
            "amount": total_amount.to_string(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "mode": "direct_fifo_layer",
        "stock_event_id": res.stock_event_id,
        "journal_event_id": res.journal_events.first().map(|e| e.id),
        "journal_entry": res.journal_entry,
        "total_value": res.total_value,
    }))
}

// ============================================================================
// 4. MES Clocking (Setup | Run | UnattendedSpindle + CompleteOperation -> WIP GL)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct MesClockRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub scrap_reason: Option<String>,
    #[serde(default)]
    pub station_name: Option<String>,
    #[serde(flatten)]
    pub clock: ClockAction,
}

fn clock_action_wo_and_seq(action: &ClockAction) -> (&WorkOrderId, u32, Option<&StationId>) {
    match action {
        ClockAction::StartSetup(i) => (&i.work_order_id, i.routing_step_seq, Some(&i.station_id)),
        ClockAction::CompleteSetup(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::StartRun(i) => (&i.work_order_id, i.routing_step_seq, Some(&i.station_id)),
        ClockAction::StartUnattendedSpindle(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::Pause(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::Resume(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::CompleteOperation(i) => (&i.work_order_id, i.routing_step_seq, None),
    }
}

/// `POST /api/v2/tenants/{tenant}/mes/clock`
///
/// Real `Setup | Run | UnattendedSpindle` shop-floor clocking + `CompleteOperation` posting
/// Direct Labor (`5200`) and Machine Overhead (`5210`) into WIP (`1310`) in GL!
pub async fn post_mes_clock(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: MesClockRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (wo_id, op_seq, station_opt) = clock_action_wo_and_seq(&req.clock);
    let mut ops = hydrate_ops_engine(&db, &company, "v2-mes-clock")?;
    let order = ensure_wo_in_ops(
        &db,
        &mut ops,
        &principal.actor,
        &company,
        wo_id,
        Some(op_seq),
    )?;
    enforce_tenant_write(
        &principal,
        &order.company,
        Some(&order.plant),
        Permission::ReleaseProduction,
    )?;

    let mut mes = MesEngine::new("v2-mes-clock");
    mes.replay_from_store(db.as_ref(), Some(&order.company))
        .map_err(map_erp_err_v2)?;

    // Ensure the work order and its routing are registered in MES.
    let routing_opt = ops.routing(&order.routing_id).cloned();
    if mes.work_order(&order.id).is_none() {
        mes.register_work_order(db.as_ref(), &principal.actor, order.clone(), routing_opt.clone())
            .map_err(map_erp_err_v2)?;
    }

    // Auto-register station if supplied and not yet registered in MES.
    if let Some(st_id) = station_opt
        && mes.station(st_id).is_none()
    {
        let wc_id = routing_opt
            .as_ref()
            .and_then(|r| r.operation(op_seq))
            .map(|o| o.work_center_id.clone())
            .unwrap_or_else(|| WorkCenterId::new(format!("WC-{}-SHOP", order.plant.as_str())));
        let station = MesStation::new(
            st_id.clone(),
            order.company.clone(),
            order.plant.clone(),
            wc_id,
            req.station_name
                .clone()
                .unwrap_or_else(|| format!("Station {}", st_id.as_str())),
            true,
        );
        mes.register_station(db.as_ref(), &principal.actor, station)
            .map_err(map_erp_err_v2)?;
    }

    let response_data = match req.clock {
        ClockAction::StartSetup(input) => {
            let out = mes
                .start_setup(db.as_ref(), &principal.actor, input)
                .map_err(map_erp_err_v2)?;
            json!({
                "action": "start_setup",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::CompleteSetup(input) => {
            let out = mes
                .complete_setup(db.as_ref(), &principal.actor, input)
                .map_err(map_erp_err_v2)?;
            json!({
                "action": "complete_setup",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::StartRun(input) => {
            let out = mes
                .start_run(db.as_ref(), &principal.actor, input)
                .map_err(map_erp_err_v2)?;
            json!({
                "action": "start_run",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::StartUnattendedSpindle(input) => {
            let out = mes
                .start_unattended_spindle(db.as_ref(), &principal.actor, input)
                .map_err(map_erp_err_v2)?;
            json!({
                "action": "start_unattended_spindle",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::Pause(input) => {
            let out = mes
                .pause_operation(db.as_ref(), &principal.actor, input)
                .map_err(map_erp_err_v2)?;
            json!({
                "action": "pause",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::Resume(input) => {
            let out = mes
                .resume_operation(db.as_ref(), &principal.actor, input)
                .map_err(map_erp_err_v2)?;
            json!({
                "action": "resume",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::CompleteOperation(input) => {
            let out = mes
                .complete_operation_with_wip_posting(
                    db.as_ref(),
                    &mut ops,
                    &principal.actor,
                    input,
                    req.scrap_reason,
                )
                .map_err(map_erp_err_v2)?;
            // Persist absorbed Direct Labor (5200) & Machine Overhead (5210) -> WIP (1310) into GL!
            append_journal_entries_to_db(
                &db,
                &principal.actor.id,
                "v2-mes-clock",
                Some(&out.work_order.plant),
                &out.journal_entries,
            )?;
            json!({
                "action": "complete_operation",
                "execution": out.execution,
                "work_order": out.work_order,
                "journal_entries": out.journal_entries,
                "mes_event_ids": out.mes_events.iter().map(|e| e.id).collect::<Vec<_>>(),
                "ops_event_ids": out.ops_events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
    };

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mes.clock_recorded",
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "routing_step_seq": op_seq,
            "actor": principal.actor.id,
        }),
    );

    created_v2(response_data)
}

// ============================================================================
// 5. Scrap & Remake + Quoted-vs-Actual Job Costing Sheet
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct ScrapRemakeBody {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    #[serde(flatten)]
    pub input: ScrapAndRemakeInput,
}

/// `POST /api/v2/tenants/{tenant}/ops/scrap-remake`
pub async fn post_ops_scrap_remake(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ScrapRemakeBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-scrap")?;
    let order = ensure_wo_in_ops(
        &db,
        &mut ops,
        &principal.actor,
        &company,
        &req.work_order_id,
        Some(req.input.seq),
    )?;
    enforce_tenant_write(
        &principal,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let out = ops
        .record_scrap_and_remake(db.as_ref(), &principal.actor, &req.work_order_id, req.input)
        .map_err(map_erp_err_v2)?;

    append_journal_entries_to_db(
        &db,
        &principal.actor.id,
        "v2-ops-scrap",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;

    // Mirror updated scrap/remake quantities back to MasterStore WorkOrderRecord if present.
    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, out.order.id.as_str())? {
            stored.data.qty_scrapped = out.order.scrapped_qty;
            stored.data.qty_remake = out.summary.qty_remake;
            stored.data.actual_scrap_cost += out.record.accrued_wip_written_off;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.scrapped_with_remake",
            "company": out.order.company.as_str(),
            "work_order_id": out.order.id.as_str(),
            "scrap_qty": out.record.scrap_qty.to_string(),
            "qty_remake": out.summary.qty_remake.to_string(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": out.order,
        "record": out.record,
        "summary": out.summary,
        "journal_entries": out.journal_entries,
        "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkOrderCostingQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub quoted_revenue: Option<String>,
    #[serde(default)]
    pub quoted_cost: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/ops/work-orders/{id}/costing`
pub async fn get_work_order_costing(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<WorkOrderCostingQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let wo_id = WorkOrderId::new(&wo_id_str);
    let ops = hydrate_ops_engine(&db, &company, "v2-ops-costing")?;

    let quoted_rev_override =
        parse_decimal_opt(query.quoted_revenue.as_deref(), "quoted_revenue")?;
    let quoted_cost_override = parse_decimal_opt(query.quoted_cost.as_deref(), "quoted_cost")?;

    // Check MasterStore WorkOrderRecord for fallback quoted_total or un-replayed WO.
    let master_wo = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &wo_id_str))
        .map_err(map_erp_err_v2)?;

    let wo = if let Some(order) = ops.work_order(&wo_id) {
        order.clone()
    } else if let Some(stored) = master_wo.as_ref() {
        let rec = &stored.data;
        let currency = company_currency(&db, &rec.company)?;
        bomcad_ops::WorkOrder {
            id: wo_id.clone(),
            company: rec.company.clone(),
            plant: rec.plant_id.clone(),
            part_id: rec.item_id.clone(),
            revision: rec.revision.clone(),
            planned_qty: Qty::new(rec.qty_ordered, Unit::Ea),
            completed_qty: rec.qty_completed,
            scrapped_qty: rec.qty_scrapped,
            status: bomcad_ops::WorkOrderStatus::Released,
            routing_id: RoutingId::new(
                rec.routing_id
                    .clone()
                    .unwrap_or_else(|| format!("RT-{}", rec.item_id.as_str())),
            ),
            wbs_id: rec.wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::ZERO,
            planned_start: rec.start_date,
            planned_due: rec.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: rec.cad_commit.clone(),
            reservations: Vec::new(),
            confirmations: Vec::new(),
            wip_material_cost: rec.actual_material_cost,
            wip_labor_cost: rec.actual_labor_cost,
            wip_machine_cost: rec.actual_overhead_cost,
            wip_scrapped_cost: rec.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: rec.actual_material_cost
                + rec.actual_labor_cost
                + rec.actual_overhead_cost,
        }
    } else {
        return Err(ApiV2Err::not_found(format!(
            "work order '{wo_id_str}' not found"
        )));
    };

    if !principal
        .actor
        .can_access_scope(&wo.company, Some(&wo.plant))
    {
        return Err(ApiV2Err::forbidden("work order is outside caller scope"));
    }

    let effective_quoted_rev = quoted_rev_override.or_else(|| {
        master_wo
            .as_ref()
            .and_then(|m| m.data.quoted_total)
    });

    let sheet = compute_job_costing_sheet_with_quote(
        &wo,
        db.as_ref(),
        effective_quoted_rev,
        quoted_cost_override,
    )
    .map_err(map_erp_err_v2)?;

    ok_v2(sheet)
}

// ============================================================================
// 6. Mutually Exclusive Qty-Break Job Quote Matrix (Qty 1 / 5 / 10 / 25)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct QuoteMatrixRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(flatten)]
    pub model: JobQuoteCostModel,
    /// Quantity tiers to evaluate independently (defaults to `[1, 5, 10, 25]`).
    #[serde(default = "default_qty_breaks")]
    pub quantities: Vec<u32>,
}

fn default_qty_breaks() -> Vec<u32> {
    vec![1, 5, 10, 25]
}

/// `POST /api/v2/tenants/{tenant}/sales/quote-matrix`
///
/// Evaluates mutually exclusive quantity-break tiers (e.g. Qty 1 / 5 / 10 / 25) via
/// [`bomcad_sales::evaluate_qty_break_matrix`] — NEVER summing across mutually exclusive tiers.
pub async fn post_sales_quote_matrix(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: QuoteMatrixRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let matrix = evaluate_qty_break_matrix(&req.model, &req.quantities).map_err(map_erp_err_v2)?;
    ok_v2(matrix)
}

// ============================================================================
// 7. Plant Maintenance Breakdowns (Report & Resolve -> TenantDb + APS + SSE)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct ListBreakdownsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub active_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ReportBreakdownRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "breakdown_id", alias = "id")]
    pub order_id: Option<String>,
    #[serde(default)]
    pub equipment_id: Option<String>,
    pub work_center_id: String,
    pub description: String,
    #[serde(default)]
    pub failure_mode: Option<String>,
    #[serde(default, alias = "start_date", alias = "scheduled_start")]
    pub reported_date: Option<NaiveDate>,
    #[serde(default, alias = "end_date", alias = "scheduled_end")]
    pub estimated_repair_end: Option<NaiveDate>,
    #[serde(default)]
    pub estimated_downtime_minutes: Option<u32>,
    #[serde(default)]
    pub duration_hours: Option<Decimal>,
    #[serde(default)]
    pub waiting_for_parts: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ResolveBreakdownRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub resolved_date: Option<NaiveDate>,
    #[serde(default)]
    pub actual_downtime_minutes: Option<u32>,
    #[serde(default)]
    pub root_cause: Option<String>,
    #[serde(default)]
    pub resolution: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/maintenance/breakdowns`
///
/// Lists persisted plant maintenance outages/breakdowns from `proj_pm_outages` filtered by
/// actor company & plant scope.
pub async fn get_maintenance_breakdowns(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListBreakdownsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !principal.actor.can_access_scope(&company, Some(&pid)) {
            return Err(ApiV2Err::forbidden(format!(
                "access denied for plant '{pl}'"
            )));
        }
    }

    let rows = db
        .query_pm_outages(&company, plant_filter, query.active_only.unwrap_or(false))
        .map_err(map_erp_err_v2)?;
    let visible: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            row.plant.trim().is_empty()
                || principal
                    .actor
                    .can_access_scope(&company, Some(&PlantId::new(&row.plant)))
        })
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "breakdowns": visible,
    }))
}

/// `POST /api/v2/tenants/{tenant}/maintenance/breakdowns`
///
/// Human-only endpoint that persists a canonical `pm.breakdown_reported` event into `TenantDb`
/// (atomically updating `proj_pm_outages` and live APS/MD04 capacity hydration) and publishes
/// a per-tenant SSE notification.
pub async fn post_report_breakdown(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ReportBreakdownRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write(
        &principal,
        &company,
        Some(&plant),
        Permission::ReleaseProduction,
    )?;

    let work_center_id = req.work_center_id.trim();
    if work_center_id.is_empty() {
        return Err(ApiV2Err::validation("work_center_id must not be empty"));
    }
    let description = req.description.trim();
    if description.is_empty() {
        return Err(ApiV2Err::validation("description must not be empty"));
    }
    let equipment_id = req
        .equipment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(work_center_id)
        .to_string();

    let reported_date = req
        .reported_date
        .unwrap_or_else(|| Utc::now().date_naive());
    let estimated_repair_end = req.estimated_repair_end.unwrap_or(reported_date);
    if estimated_repair_end < reported_date {
        return Err(ApiV2Err::validation(
            "estimated_repair_end cannot precede reported_date",
        ));
    }

    let downtime_mins = match (req.estimated_downtime_minutes, req.duration_hours) {
        (Some(m), _) => m,
        (None, Some(hrs)) => {
            if hrs < Decimal::ZERO {
                return Err(ApiV2Err::validation("duration_hours cannot be negative"));
            }
            (hrs * Decimal::from(60))
                .round()
                .to_string()
                .parse::<u32>()
                .unwrap_or(480)
        }
        (None, None) => {
            let days = ((estimated_repair_end - reported_date).num_days() + 1).max(1) as u32;
            days.saturating_mul(480)
        }
    };
    let duration_hours = (Decimal::from(downtime_mins) / Decimal::from(60)).round_dp(2);

    let order_id = match req
        .order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("PM-BD-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("PM-BD-{}-{seq:04}", reported_date.format("%Y"))
        }
    };

    let existing = db
        .query_pm_outages(&company, None, false)
        .map_err(map_erp_err_v2)?;
    if existing.iter().any(|o| o.outage_id == order_id) {
        return Err(ApiV2Err::conflict(format!(
            "breakdown order '{order_id}' already exists"
        )));
    }

    let status_str = if req.waiting_for_parts {
        "waiting_parts"
    } else {
        "in_progress"
    };
    let failure_mode = req
        .failure_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unplanned Breakdown");

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        "pm",
        "pm",
        &order_id,
        "pm.breakdown_reported",
        json!({
            "order": {
                "order_id": order_id,
                "company": company.as_str(),
                "plant": plant.as_str(),
                "equipment_id": equipment_id,
                "work_center_id": work_center_id,
                "kind": "breakdown",
                "status": status_str,
                "scheduled_start": reported_date.to_string(),
                "scheduled_end": estimated_repair_end.to_string(),
                "actual_start": reported_date.to_string(),
                "estimated_downtime_minutes": downtime_mins,
                "duration_hours": duration_hours.to_string(),
                "description": description,
                "failure_mode": failure_mode,
                "created_by": principal.actor.id,
            }
        }),
    );

    let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
    let seq = appended.first().and_then(|e| e.seq);
    let event_id = appended.first().map(|e| e.id.to_string());

    state.publish_tenant_event(
        &tenant,
        json!({
            "event": "pm.breakdown_reported",
            "kind": "pm.breakdown_reported",
            "company": company.as_str(),
            "plant": plant.as_str(),
            "order_id": order_id,
            "equipment_id": equipment_id,
            "work_center_id": work_center_id,
            "status": status_str,
            "scheduled_start": reported_date.to_string(),
            "scheduled_end": estimated_repair_end.to_string(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "order_id": order_id,
        "company": company.as_str(),
        "plant": plant.as_str(),
        "equipment_id": equipment_id,
        "work_center_id": work_center_id,
        "status": status_str,
        "active": true,
        "scheduled_start": reported_date.to_string(),
        "scheduled_end": estimated_repair_end.to_string(),
        "estimated_downtime_minutes": downtime_mins,
        "duration_hours": duration_hours.to_string(),
        "description": description,
        "failure_mode": failure_mode,
        "event_id": event_id,
        "seq": seq,
    }))
}

/// `POST /api/v2/tenants/{tenant}/maintenance/breakdowns/{id}/resolve`
///
/// Human-only endpoint that atomically appends `pm.order_completed` + `pm.breakdown_resolved`
/// into `TenantDb` (clearing the outage in `proj_pm_outages` and live APS/MD04 capacity) and
/// publishes a per-tenant SSE notification.
pub async fn post_resolve_breakdown(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, breakdown_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ResolveBreakdownRequest = if body.is_empty() {
        ResolveBreakdownRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    // Reject agent tokens immediately before leaking breakdown existence.
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }

    let id = breakdown_id.trim();
    if id.is_empty() {
        return Err(ApiV2Err::validation("breakdown id must not be empty"));
    }

    let outages = db
        .query_pm_outages(&company, None, false)
        .map_err(map_erp_err_v2)?;
    let Some(existing) = outages.into_iter().find(|o| o.outage_id == id) else {
        return Err(ApiV2Err::not_found(format!(
            "breakdown '{id}' not found for company '{}'",
            company.as_str()
        )));
    };

    let breakdown_plant = if existing.plant.trim().is_empty() {
        default_plant_for_company(&db, &company)?
    } else {
        PlantId::new(&existing.plant)
    };
    enforce_tenant_write(
        &principal,
        &company,
        Some(&breakdown_plant),
        Permission::ReleaseProduction,
    )?;

    if !existing.active {
        return Err(ApiV2Err::conflict(format!(
            "breakdown '{id}' is already resolved"
        )));
    }

    let resolved_date = req.resolved_date.unwrap_or_else(|| Utc::now().date_naive());
    let actual_downtime_minutes = req.actual_downtime_minutes.unwrap_or_else(|| {
        existing
            .duration_hours_str
            .parse::<Decimal>()
            .ok()
            .and_then(|h| (h * Decimal::from(60)).round().to_string().parse::<u32>().ok())
            .unwrap_or(0)
    });
    let resolution = req
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Completed")
        .to_string();

    let ev_completed = EventEnvelope::new(
        company.clone(),
        Some(breakdown_plant.clone()),
        &principal.actor.id,
        "pm",
        "pm",
        id,
        "pm.order_completed",
        json!({
            "order_id": id,
            "completion_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "root_cause": req.root_cause,
        }),
    );
    let ev_resolved = EventEnvelope::new(
        company.clone(),
        Some(breakdown_plant.clone()),
        &principal.actor.id,
        "pm",
        "pm",
        id,
        "pm.breakdown_resolved",
        json!({
            "order_id": id,
            "equipment_id": existing.equipment_id,
            "work_center_id": existing.work_center_id,
            "resolved_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "root_cause": req.root_cause,
            "resolution": resolution,
        }),
    );

    let appended = db
        .append(&[ev_completed, ev_resolved])
        .map_err(map_erp_err_v2)?;
    let last_seq = appended.last().and_then(|e| e.seq);

    state.publish_tenant_event(
        &tenant,
        json!({
            "event": "pm.breakdown_resolved",
            "kind": "pm.breakdown_resolved",
            "company": company.as_str(),
            "plant": breakdown_plant.as_str(),
            "order_id": id,
            "equipment_id": existing.equipment_id,
            "work_center_id": existing.work_center_id,
            "resolved_date": resolved_date.to_string(),
            "actual_downtime_minutes": actual_downtime_minutes,
            "resolution": resolution,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "order_id": id,
        "company": company.as_str(),
        "plant": breakdown_plant.as_str(),
        "equipment_id": existing.equipment_id,
        "work_center_id": existing.work_center_id,
        "status": "resolved",
        "active": false,
        "resolved_date": resolved_date.to_string(),
        "actual_downtime_minutes": actual_downtime_minutes,
        "root_cause": req.root_cause,
        "resolution": resolution,
        "seq": last_seq,
    }))
}
