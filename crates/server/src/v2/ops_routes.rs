//! Wave 2 Operations, Stock Ledger, Discrete Bar Remnants, Landed Cost Capitalization,
//! MES Clocking (Setup / Run / Unattended Spindle -> WIP GL), Scrap & Remake, Job Costing,
//! and Mutually Exclusive Qty-Break Quote Matrix routes under `/api/v2/tenants/{tenant}/*`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_docs_pdf::{
    PartyAddress, QtyBreakTier, QuoteLineItem, QuotePdfDoc, QuotePricing, render_quote_pdf,
};
use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, BusinessCalendar, CompanyBranding, CompanyCode, CostCenter,
    Currency, CustomerId, EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod,
    JournalEntry, JournalLine, LotId, PartId, Permission, PlantId, Qty, Revision, Role, SerialNo,
    StorageLocation, Unit, VendorId, WbsId, accounts,
};
use bomcad_ledger::{
    BarRemnantRecord, CutBlanksRequest, InventoryClass, LedgerPolicy, LedgerService,
    MovementRequest, MovementType, PartValuationConfig, ReceiveBarRequest, RemnantLedger,
    RemnantService, RemnantStatus, ReturnRemnantRequest, StockBucket, StockEventPayload,
    StockLedger, UnifiedStockPositionView, ValuationMethod,
};
use bomcad_master::{
    BomRecord, CompanyRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord, ListQuery,
    MasterEntity, MasterStore, PlantRecord, PoExpediteNoteRecord, PoLineRecord, PostalAddress,
    PurchaseOrderRecord, PurchaseOrderStatus, PurchaseRequisitionRecord,
    PurchaseRequisitionStatus, QuoteEstimateRecord, QuoteLineRecord, QuoteMode,
    QuoteQtyBreakOption, QuoteStatus, RoutingRecord, SalesOrderLineRecord, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, ServiceItemRecord, VendorRecord, WorkCenterRecord,
    WorkOrderComponentRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mes::{ClockAction, MesEngine, MesStation, StationId};
use bomcad_ops::{
    CompleteOrderInput, ComponentReservation, CreateWorkOrderInput, KitIssueLine,
    OperationConfirmationInput, OpsEngine, OutsideProcessReceiptInput, OutsideProcessSendInput,
    RemnantReturnInput, Routing, RoutingId, RoutingOperation, ScrapAndRemakeInput, WorkCenter,
    WorkCenterExtensions, WorkCenterId, WorkCenterKind, WorkOrder, WorkOrderId,
    WorkOrderStatus as OpsWorkOrderStatus, compute_job_costing_sheet_with_quote,
};
use bomcad_platform_db::{StoRow, TenantDb};
use bomcad_procure::{
    GoodsReceiptLineInput, GoodsReceiptRequest, LandedCostCharge, PoLine, PoLineUpdate, PoStatus,
    PurchaseOrder, PurchaseOrderUpdate, capitalize_landed_cost_to_receipt,
};
use bomcad_sales::{
    JobQuoteCostModel, JobQuoteCostModelV2, SalesOrder, SalesOrderLine, ShipmentLineInput,
    ShipmentRequest, evaluate_qty_break_matrix, evaluate_qty_break_matrix_v2, ship_sales_order,
};
use bomcad_wms::{
    AllocationStrategy, BinLocation, BinSlotKey, BinStockSlot, PickWave, PutawayConfirmationInput,
    ScanSession, WarehouseZone, WaveDemandLine, WaveDemandSource, WmsProjection, plan_wave_picks,
};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

// ============================================================================
// Shared Helpers
// ============================================================================

/// Enforces non-agent human RBAC requiring ANY permission in `permissions` for `(company, plant)`.
pub(crate) fn enforce_tenant_write_any(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permissions: &[Permission],
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    Authorizer::check_any(&principal.actor, permissions, company, plant).map_err(map_erp_err_v2)
}

/// Read-only PO scope lookup used BEFORE any `EventStore` mirror sync so unauthorized callers
/// fail closed with `403 FORBIDDEN` and write ZERO events to `EventStore`.
fn lookup_po_scope_readonly(
    db: &TenantDb,
    company: &CompanyCode,
    po_id: &str,
) -> Result<(CompanyCode, Option<PlantId>, Option<PurchaseOrderRecord>), ApiV2Err> {
    let master_opt = db
        .with_reader(|conn| Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;
    if let Some(ref m) = master_opt {
        return Ok((m.company.clone(), Some(m.plant_id.clone()), master_opt));
    }
    if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db, company, po_id) {
        return Ok((po.company, Some(po.plant), None));
    }
    Ok((company.clone(), None, None))
}

/// Read-only SO scope lookup used BEFORE `ensure_so_in_event_store` so unauthorized callers
/// fail closed with `403 FORBIDDEN` and write ZERO events to `EventStore`.
fn lookup_so_scope_readonly(
    db: &TenantDb,
    company: &CompanyCode,
    so_id: &str,
) -> Result<(CompanyCode, Option<PlantId>, Option<SalesOrderRecord>), ApiV2Err> {
    let master_opt = db
        .with_reader(|conn| Ok(MasterStore::get::<SalesOrderRecord>(conn, so_id)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;
    if let Some(ref m) = master_opt {
        return Ok((m.company.clone(), Some(m.plant_id.clone()), master_opt));
    }
    if let Ok(so) = SalesOrder::replay_from_store_for_company(db, company, so_id) {
        return Ok((so.company, Some(so.plant), None));
    }
    Ok((company.clone(), None, None))
}

/// Read-only WO scope lookup used BEFORE `ensure_wo_in_ops` so unauthorized callers
/// fail closed with `403 FORBIDDEN` and write ZERO events to `EventStore`.
fn lookup_wo_scope_readonly(
    db: &TenantDb,
    ops: &OpsEngine,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
) -> Result<(CompanyCode, Option<PlantId>), ApiV2Err> {
    if let Some(existing) = ops.work_order(wo_id) {
        return Ok((existing.company.clone(), Some(existing.plant.clone())));
    }
    let master_opt = db
        .with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id.as_str())?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;
    if let Some(m) = master_opt {
        return Ok((m.company, Some(m.plant_id)));
    }
    Ok((company.clone(), None))
}

/// Enforces SAP `MMSTA` (plant-specific material status) and cross-plant material status blocks
/// before procurement (`"PO"`), production (`"WO"`), or sales (`"SO"`) execution.
///
/// - Inspects `PlantMrpSettings.material_status` for `plant_id` first, falling back to
///   `ItemRecord.material_status`.
/// - `"01"` (Blocked for procurement/warehouse) or `"04"` (Blocked for all): blocks `"PO"`.
/// - `"02"` (Blocked for production/task list) or `"04"` (Blocked for all): blocks `"WO"`.
/// - `"04"` (Blocked for all): blocks `"SO"`.
pub(crate) fn check_item_mmsta_block(
    conn: &rusqlite::Connection,
    item_id: &str,
    plant_id: &str,
    action: &str,
) -> Result<(), ApiV2Err> {
    let trimmed_item = item_id.trim();
    if trimmed_item.is_empty() {
        return Ok(());
    }
    let Some(stored) = MasterStore::get::<ItemRecord>(conn, trimmed_item).map_err(map_erp_err_v2)?
    else {
        return Ok(());
    };
    let item = &stored.data;
    let plant_trim = plant_id.trim();
    let plant_status = if !plant_trim.is_empty() {
        item.plant_mrp
            .get(plant_trim)
            .and_then(|s| s.material_status.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let Some(raw_code) = plant_status.or_else(|| {
        item.material_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) else {
        return Ok(());
    };

    let norm_full = raw_code.trim().to_ascii_lowercase();
    let leading_code = raw_code
        .trim()
        .split(|c: char| c.is_whitespace() || c == '-' || c == '—' || c == ':')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();

    let action_upper = action.trim().to_ascii_uppercase();
    let is_blocked_all =
        leading_code == "04" || norm_full == "blocked" || norm_full == "obsolete";
    let blocked = match action_upper.as_str() {
        "PO" => {
            leading_code == "01"
                || is_blocked_all
                || norm_full.contains("blocked for proc")
                || norm_full.contains("procurement block")
        }
        "WO" => {
            leading_code == "02"
                || is_blocked_all
                || norm_full.contains("blocked for prod")
                || norm_full.contains("production block")
        }
        "SO" => is_blocked_all || norm_full.contains("blocked for sales"),
        _ => false,
    };

    if !blocked {
        return Ok(());
    }

    let display_code = if matches!(leading_code.as_str(), "01" | "02" | "04") {
        leading_code.as_str()
    } else {
        raw_code
    };
    let plant_label = if plant_trim.is_empty() {
        "default plant"
    } else {
        plant_trim
    };
    let message = match (action_upper.as_str(), display_code) {
        ("PO", "01") => format!(
            "Material '{}' at plant '{}' is blocked for purchasing (material status MMSTA 01: Blocked for procurement/warehouse). Clear or update the material status before creating or issuing a purchase order.",
            item.id.as_str(),
            plant_label
        ),
        ("WO", "02") => format!(
            "Material '{}' at plant '{}' is blocked for production (material status MMSTA 02: Blocked for production/task list). Clear or update the material status before creating or releasing a work order.",
            item.id.as_str(),
            plant_label
        ),
        (_, "04") => format!(
            "Material '{}' at plant '{}' is blocked for all purchasing, production, and sales (material status MMSTA 04). Clear or update the material status before proceeding.",
            item.id.as_str(),
            plant_label
        ),
        ("PO", code) => format!(
            "Material '{}' at plant '{}' is blocked for purchasing (material status MMSTA '{}'). Clear or update the material status before creating or issuing a purchase order.",
            item.id.as_str(),
            plant_label,
            code
        ),
        ("WO", code) => format!(
            "Material '{}' at plant '{}' is blocked for production (material status MMSTA '{}'). Clear or update the material status before creating or releasing a work order.",
            item.id.as_str(),
            plant_label,
            code
        ),
        (_, code) => format!(
            "Material '{}' at plant '{}' is blocked for sales (material status MMSTA '{}'). Clear or update the material status before proceeding.",
            item.id.as_str(),
            plant_label,
            code
        ),
    };

    Err(ApiV2Err {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: "MATERIAL_STATUS_BLOCKED",
        message,
        details: json!({
            "item_id": item.id.as_str(),
            "plant_id": plant_trim,
            "action": action_upper,
            "material_status": display_code,
            "raw_material_status": raw_code,
        }),
    })
}

pub(crate) fn check_item_mmsta_block_db(
    db: &TenantDb,
    item_id: &str,
    plant_id: &str,
    action: &str,
) -> Result<(), ApiV2Err> {
    db.with_reader(|conn| Ok(check_item_mmsta_block(conn, item_id, plant_id, action)))
        .map_err(map_erp_err_v2)?
}

fn json_value_to_decimal(v: &Value) -> Option<Decimal> {
    match v {
        Value::String(s) => s.trim().parse::<Decimal>().ok(),
        Value::Number(n) => n.to_string().parse::<Decimal>().ok(),
        Value::Object(map) => map
            .get("value")
            .or_else(|| map.get("amount"))
            .and_then(json_value_to_decimal),
        _ => None,
    }
}

/// Parses a configured MTO BOM JSON snapshot (either an `ExplodedBom` object with `lines` or a
/// raw JSON array of component lines) into [`WorkOrderComponentRecord`]s and [`ComponentReservation`]s.
fn build_wo_components_and_reservations_from_configured_bom(
    db: &TenantDb,
    company: &CompanyCode,
    configured_bom: &Value,
    qty_ordered: Decimal,
) -> Result<(Vec<WorkOrderComponentRecord>, Vec<ComponentReservation>), ApiV2Err> {
    let Some(lines) = configured_bom
        .as_array()
        .or_else(|| configured_bom.get("lines").and_then(Value::as_array))
    else {
        return Ok((Vec::new(), Vec::new()));
    };

    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_costs: BTreeMap<&str, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str(), i.standard_unit_cost_6dp))
        .collect();
    let item_names: BTreeMap<&str, String> = items
        .iter()
        .map(|i| {
            let label = if !i.name.trim().is_empty() {
                i.name.trim().to_string()
            } else {
                i.id.as_str().to_string()
            };
            (i.id.as_str(), label)
        })
        .collect();

    let mut aggregated: BTreeMap<String, (String, Decimal, Unit, Decimal)> = BTreeMap::new();
    let mut order_keys: Vec<String> = Vec::new();
    for raw in lines {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(part_str) = obj
            .get("part_id")
            .or_else(|| obj.get("component_item_id"))
            .or_else(|| obj.get("item_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let (req_qty, unit_str_opt) = if let Some(qty_val) = obj.get("qty") {
            let per = json_value_to_decimal(qty_val).unwrap_or(Decimal::ZERO);
            let u = qty_val
                .as_object()
                .and_then(|m| m.get("unit"))
                .and_then(Value::as_str)
                .or_else(|| obj.get("unit").and_then(Value::as_str));
            ((per * qty_ordered).round_dp(4), u)
        } else if let Some(per_val) = obj.get("qty_per") {
            let per = json_value_to_decimal(per_val).unwrap_or(Decimal::ZERO);
            ((per * qty_ordered).round_dp(4), obj.get("unit").and_then(Value::as_str))
        } else if let Some(req_val) = obj.get("qty_required") {
            let total = json_value_to_decimal(req_val).unwrap_or(Decimal::ZERO);
            (total.round_dp(4), obj.get("unit").and_then(Value::as_str))
        } else {
            (Decimal::ZERO, obj.get("unit").and_then(Value::as_str))
        };

        if req_qty <= Decimal::ZERO {
            continue;
        }
        let unit = unit_str_opt
            .and_then(|u| Unit::parse(u).ok())
            .unwrap_or(Unit::Ea);
        let desc = obj
            .get("description")
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| item_names.get(part_str).cloned())
            .unwrap_or_else(|| part_str.to_string());
        let unit_cost = obj
            .get("unit_cost")
            .and_then(json_value_to_decimal)
            .filter(|c| *c >= Decimal::ZERO)
            .or_else(|| item_costs.get(part_str).copied())
            .unwrap_or(Decimal::ZERO);

        if let Some(entry) = aggregated.get_mut(part_str) {
            entry.1 = (entry.1 + req_qty).round_dp(4);
        } else {
            order_keys.push(part_str.to_string());
            aggregated.insert(part_str.to_string(), (desc, req_qty, unit, unit_cost));
        }
    }

    let mut components = Vec::with_capacity(order_keys.len());
    let mut reservations = Vec::with_capacity(order_keys.len());
    for part_str in order_keys {
        if let Some((description, qty_required, unit, unit_standard_cost)) =
            aggregated.remove(&part_str)
        {
            let pid = PartId::new(&part_str);
            components.push(WorkOrderComponentRecord {
                part_id: pid.clone(),
                description,
                qty_required,
                qty_issued: Decimal::ZERO,
                unit,
            });
            reservations.push(ComponentReservation {
                part_id: pid,
                required_qty: Qty::new(qty_required, unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost,
                storage_location: StorageLocation::new("MAIN"),
                backflush: false,
            });
        }
    }
    Ok((components, reservations))
}

fn register_configured_routing_for_wo(
    db: &TenantDb,
    ops: &mut OpsEngine,
    company: &CompanyCode,
    plant: &PlantId,
    part_id: &PartId,
    revision: &Revision,
    configured_routing: Option<&Value>,
) -> Result<RoutingId, ApiV2Err> {
    if let Some(rt_val) = configured_routing
        && let Ok(mut parsed) = serde_json::from_value::<Routing>(rt_val.clone())
        && !parsed.operations.is_empty()
    {
        let currency = company_currency(db, company)?;
        let calendar = BusinessCalendar::standard_mon_fri("STD");
        for op in &parsed.operations {
            if ops.work_center(&op.work_center_id).is_none() {
                let _ = ops.register_work_center(WorkCenter {
                    id: op.work_center_id.clone(),
                    plant: plant.clone(),
                    name: op.work_center_id.as_str().to_string(),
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
        parsed.part_id = part_id.clone();
        parsed.revision = revision.clone();
        parsed.plant = plant.clone();
        let rid = parsed.id.clone();
        if ops.register_routing(parsed).is_ok() {
            return Ok(rid);
        }
    }
    resolve_real_routing_for_wo(db, ops, company, plant, part_id, revision, None, None)
}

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
        let wc_id = WorkCenterId::new(&wc.id);
        let _ = ops.register_work_center(WorkCenter {
            id: wc_id,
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
        let _ = ops.register_work_center_extensions(
            wc.id.clone(),
            WorkCenterExtensions {
                alternate_wc_id: wc.alternate_wc_id,
                machine_count: wc.machine_count.max(1),
                shifts_per_day: wc.shifts_per_day.max(1),
                setup_rate_per_hr: wc.setup_rate_per_hr,
            },
        );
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

fn map_ops_wo_status_to_master(ops: &OpsEngine, order: &WorkOrder) -> MasterWorkOrderStatus {
    if ops.is_order_cancelled(&order.id) {
        return MasterWorkOrderStatus::Cancelled;
    }
    if ops.eco_hold_for(&order.id).is_some() {
        return MasterWorkOrderStatus::OnHold;
    }
    match order.status {
        OpsWorkOrderStatus::Planned => MasterWorkOrderStatus::Planned,
        OpsWorkOrderStatus::Released | OpsWorkOrderStatus::Kitted => {
            MasterWorkOrderStatus::Released
        }
        OpsWorkOrderStatus::InProgress => MasterWorkOrderStatus::InProgress,
        OpsWorkOrderStatus::Completed => MasterWorkOrderStatus::Completed,
        OpsWorkOrderStatus::Closed => MasterWorkOrderStatus::Closed,
    }
}

fn sync_wo_to_master(db: &TenantDb, ops: &OpsEngine, order: &WorkOrder) {
    let status = map_ops_wo_status_to_master(ops, order);
    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, order.id.as_str())? {
            stored.data.qty_completed = order.completed_qty;
            stored.data.qty_scrapped = order.scrapped_qty;
            stored.data.start_date = order.planned_start;
            stored.data.due_date = order.planned_due;
            stored.data.status = status;
            stored.data.actual_material_cost = order.wip_material_cost;
            stored.data.actual_labor_cost = order.wip_labor_cost;
            stored.data.actual_overhead_cost = order.wip_machine_cost;
            stored.data.actual_scrap_cost = order.wip_scrapped_cost;
            for res in &order.reservations {
                if let Some(comp) = stored
                    .data
                    .components
                    .iter_mut()
                    .find(|c| c.part_id == res.part_id)
                {
                    comp.qty_issued = comp.qty_issued.max(res.issued_qty);
                    if comp.qty_required <= Decimal::ZERO && res.required_qty.value > Decimal::ZERO
                    {
                        comp.qty_required = res.required_qty.value;
                    }
                } else {
                    let description = MasterStore::get::<ItemRecord>(tx, res.part_id.as_str())?
                        .map(|item| {
                            if !item.data.name.trim().is_empty() {
                                item.data.name.trim().to_string()
                            } else if !item.data.description.trim().is_empty() {
                                item.data.description.trim().to_string()
                            } else {
                                item.data.id.as_str().to_string()
                            }
                        })
                        .unwrap_or_else(|| res.part_id.as_str().to_string());
                    stored.data.components.push(WorkOrderComponentRecord {
                        part_id: res.part_id.clone(),
                        description,
                        qty_required: res.required_qty.value,
                        qty_issued: res.issued_qty,
                        unit: res.required_qty.unit,
                    });
                }
            }
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });
}

fn resolve_wo_priority_and_rush(
    priority: Option<&str>,
    is_rush: Option<bool>,
    fallback_priority: &str,
    fallback_rush: bool,
) -> (String, bool) {
    if is_rush == Some(true) {
        return ("rush".to_string(), true);
    }
    let clean_prio = priority
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());
    match (clean_prio, is_rush) {
        (Some(p), Some(false)) => (p, false),
        (Some(p), None) => {
            let rush = p == "rush";
            (p, rush)
        }
        (None, Some(false)) => {
            let p = if fallback_priority.eq_ignore_ascii_case("rush") {
                "normal".to_string()
            } else {
                fallback_priority.to_string()
            };
            (p, false)
        }
        (None, None) => (fallback_priority.to_string(), fallback_rush),
        (_, Some(true)) => ("rush".to_string(), true),
    }
}

fn build_wo_components_from_bom(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
) -> Result<Vec<WorkOrderComponentRecord>, ApiV2Err> {
    let boms = list_all_master::<BomRecord>(db, company)?;
    let chosen_bom = bom_id
        .and_then(|bid| boms.iter().find(|b| b.id == bid))
        .or_else(|| boms.iter().find(|b| &b.parent_item_id == part_id));
    let Some(bom) = chosen_bom else {
        return Ok(Vec::new());
    };
    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_names: BTreeMap<&str, String> = items
        .iter()
        .map(|i| {
            let label = if !i.name.trim().is_empty() {
                i.name.trim().to_string()
            } else if !i.description.trim().is_empty() {
                i.description.trim().to_string()
            } else {
                i.id.as_str().to_string()
            };
            (i.id.as_str(), label)
        })
        .collect();

    let base = if bom.base_qty > Decimal::ZERO {
        bom.base_qty
    } else {
        Decimal::ONE
    };
    let mut components = Vec::new();
    for line in &bom.lines {
        if line.is_phantom || line.qty_per <= Decimal::ZERO {
            continue;
        }
        let scrap_mult = Decimal::ONE + (line.component_scrap_pct / Decimal::from(100));
        let req_qty = ((line.qty_per / base) * qty_ordered * scrap_mult).round_dp(4);
        if req_qty <= Decimal::ZERO {
            continue;
        }
        let description = item_names
            .get(line.component_item_id.as_str())
            .cloned()
            .unwrap_or_else(|| line.component_item_id.as_str().to_string());
        components.push(WorkOrderComponentRecord {
            part_id: line.component_item_id.clone(),
            description,
            qty_required: req_qty,
            qty_issued: Decimal::ZERO,
            unit: line.unit,
        });
    }
    Ok(components)
}

fn build_wo_reservations_from_bom(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
) -> Result<Vec<ComponentReservation>, ApiV2Err> {
    let boms = list_all_master::<BomRecord>(db, company)?;
    let chosen_bom = bom_id
        .and_then(|bid| boms.iter().find(|b| b.id == bid))
        .or_else(|| boms.iter().find(|b| &b.parent_item_id == part_id));
    let Some(bom) = chosen_bom else {
        return Ok(Vec::new());
    };
    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_costs: BTreeMap<&str, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str(), i.standard_unit_cost_6dp))
        .collect();

    let base = if bom.base_qty > Decimal::ZERO {
        bom.base_qty
    } else {
        Decimal::ONE
    };
    let mut reservations = Vec::new();
    for line in &bom.lines {
        if line.is_phantom || line.qty_per <= Decimal::ZERO {
            continue;
        }
        let scrap_mult = Decimal::ONE + (line.component_scrap_pct / Decimal::from(100));
        let req_qty = ((line.qty_per / base) * qty_ordered * scrap_mult).round_dp(4);
        if req_qty <= Decimal::ZERO {
            continue;
        }
        let std_cost = item_costs
            .get(line.component_item_id.as_str())
            .copied()
            .unwrap_or(Decimal::ZERO);
        reservations.push(ComponentReservation {
            part_id: line.component_item_id.clone(),
            required_qty: Qty::new(req_qty, line.unit),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: std_cost,
            storage_location: StorageLocation::new("MAIN"),
            backflush: false,
        });
    }
    Ok(reservations)
}

fn resolve_real_routing_for_wo(
    db: &TenantDb,
    ops: &mut OpsEngine,
    company: &CompanyCode,
    plant: &PlantId,
    part_id: &PartId,
    revision: &Revision,
    routing_id_opt: Option<&str>,
    op_seq_hint: Option<u32>,
) -> Result<RoutingId, ApiV2Err> {
    // 1. Prefer explicitly requested routing_id if registered in OpsEngine.
    if let Some(rid_str) = routing_id_opt.map(str::trim).filter(|s| !s.is_empty()) {
        let rid = RoutingId::new(rid_str);
        if ops.routing(&rid).is_some() {
            return Ok(rid);
        }
    }

    // 2. Match any real MasterStore RoutingRecord for this part_id (preferring matching plant + rev).
    let routings = list_all_master::<RoutingRecord>(db, company)?;
    let matched_rt = routings
        .iter()
        .find(|r| &r.item_id == part_id && &r.plant_id == plant && &r.revision == revision)
        .or_else(|| routings.iter().find(|r| &r.item_id == part_id && &r.plant_id == plant))
        .or_else(|| routings.iter().find(|r| &r.item_id == part_id));
    if let Some(rt) = matched_rt
        && !rt.ops.is_empty()
    {
        let rid = RoutingId::new(&rt.id);
        if ops.routing(&rid).is_some() {
            return Ok(rid);
        }
    }

    // 3. Fallback when tenant has no routing yet for this part: prefer a REAL MasterStore
    //    WorkCenter in the same plant (or company) instead of inventing a dummy work center.
    let currency = company_currency(db, company)?;
    let master_wcs = list_all_master::<WorkCenterRecord>(db, company)?;
    let wc_id = if let Some(real_wc) = master_wcs
        .iter()
        .find(|w| &w.plant_id == plant)
        .or_else(|| master_wcs.first())
    {
        let wid = WorkCenterId::new(&real_wc.id);
        if ops.work_center(&wid).is_none() {
            let _ = ops.register_work_center(WorkCenter {
                id: wid.clone(),
                plant: real_wc.plant_id.clone(),
                name: real_wc.name.clone(),
                kind: WorkCenterKind::Cnc,
                daily_capacity_minutes: real_wc.daily_capacity_minutes.max(1),
                labor_rate_per_hr: real_wc.labor_rate_per_hr,
                machine_rate_per_hr: real_wc.machine_overhead_rate_per_hr,
                currency,
                cost_center: None,
                calendar: BusinessCalendar::standard_mon_fri("STD"),
            });
        }
        wid
    } else {
        let wid = WorkCenterId::new(format!("WC-{}-SHOP", plant.as_str()));
        if ops.work_center(&wid).is_none() {
            let _ = ops.register_work_center(WorkCenter {
                id: wid.clone(),
                plant: plant.clone(),
                name: format!("{} Shop Work Center", plant.as_str()),
                kind: WorkCenterKind::Cnc,
                daily_capacity_minutes: 480,
                labor_rate_per_hr: Decimal::from(65),
                machine_rate_per_hr: Decimal::from(45),
                currency,
                cost_center: None,
                calendar: BusinessCalendar::standard_mon_fri("STD"),
            });
        }
        wid
    };

    let fallback_rid = RoutingId::new(
        routing_id_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("RT-{}", part_id.as_str())),
    );
    let seq = op_seq_hint.unwrap_or(10);
    let _ = ops.register_routing(Routing {
        id: fallback_rid.clone(),
        part_id: part_id.clone(),
        revision: revision.clone(),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq,
            work_center_id: wc_id,
            description: format!("Operation {seq} for {}", part_id.as_str()),
            setup_minutes: Decimal::from(15),
            run_minutes_per_unit: Decimal::from(10),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
    });
    Ok(fallback_rid)
}

fn build_wo_reservations_from_components(
    db: &TenantDb,
    company: &CompanyCode,
    components: &[WorkOrderComponentRecord],
) -> Result<Vec<ComponentReservation>, ApiV2Err> {
    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_costs: BTreeMap<&str, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str(), i.standard_unit_cost_6dp))
        .collect();

    let mut reservations = Vec::new();
    let mut seen_parts = BTreeSet::new();
    for comp in components {
        if comp.qty_required <= Decimal::ZERO || !seen_parts.insert(comp.part_id.clone()) {
            continue;
        }
        let std_cost = item_costs
            .get(comp.part_id.as_str())
            .copied()
            .unwrap_or(Decimal::ZERO);
        reservations.push(ComponentReservation {
            part_id: comp.part_id.clone(),
            required_qty: Qty::new(comp.qty_required, comp.unit),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: std_cost,
            storage_location: StorageLocation::new("MAIN"),
            backflush: false,
        });
    }
    Ok(reservations)
}

fn ensure_wo_in_ops(
    db: &TenantDb,
    ops: &mut OpsEngine,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
) -> Result<bomcad_ops::WorkOrder, ApiV2Err> {
    ensure_wo_in_ops_with_release(db, ops, actor, company, wo_id, op_seq_hint, true)
}

fn ensure_wo_in_ops_with_release(
    db: &TenantDb,
    ops: &mut OpsEngine,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
    auto_release: bool,
) -> Result<bomcad_ops::WorkOrder, ApiV2Err> {
    if let Some(existing) = ops.work_order(wo_id).cloned() {
        if ops.routing(&existing.routing_id).is_none() {
            let _ = resolve_real_routing_for_wo(
                db,
                ops,
                company,
                &existing.plant,
                &existing.part_id,
                &existing.revision,
                Some(existing.routing_id.as_str()),
                op_seq_hint,
            )?;
        }
        return Ok(existing);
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
    let routing_id = resolve_real_routing_for_wo(
        db,
        ops,
        company,
        &rec.plant_id,
        &rec.item_id,
        &rec.revision,
        rec.routing_id.as_deref(),
        op_seq_hint,
    )?;
    let reservations = if !rec.components.is_empty() {
        build_wo_reservations_from_components(db, company, &rec.components)?
    } else {
        build_wo_reservations_from_bom(
            db,
            company,
            &rec.item_id,
            rec.bom_id.as_deref(),
            rec.qty_ordered,
        )?
    };
    let item_std_cost = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, rec.item_id.as_str())?
                .map(|i| i.data.standard_unit_cost_6dp)
                .filter(|c| *c > Decimal::ZERO))
        })
        .map_err(map_erp_err_v2)?;

    let sync_actor = Actor::system_admin(&actor.id);
    let created = ops
        .create_work_order(
            db,
            &sync_actor,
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
                standard_unit_cost: item_std_cost,
                planned_start: rec.start_date,
                planned_due: rec.due_date,
                git_commit: rec.cad_commit.clone(),
                reservations,
            },
        )
        .map_err(map_erp_err_v2)?;
    if auto_release {
        let released = ops
            .release_work_order(db, &sync_actor, &created.order.id, rec.start_date)
            .map_err(map_erp_err_v2)?;
        Ok(released.order)
    } else {
        Ok(created.order)
    }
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
                if !principal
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

    ok_v2(json!({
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

#[derive(Debug, Default, Deserialize)]
pub struct ListMovementsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /api/v2/tenants/{tenant}/ledger/movements?company=&plant=&part_id=&limit=100`
///
/// Returns newest-first stock movement history from the append-only `EventStore`.
pub async fn get_ledger_movements(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListMovementsQuery>,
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
    let limit = query.limit.unwrap_or(100).clamp(1, 1_000);

    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("stock".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;

    let reversed_ids: BTreeSet<EventId> = events.iter().filter_map(|e| e.reverses).collect();
    events.sort_by(|a, b| {
        b.seq
            .cmp(&a.seq)
            .then_with(|| b.recorded_at.cmp(&a.recorded_at))
    });

    let mut movements: Vec<Value> = Vec::new();
    for ev in events {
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

        if !plant.as_str().is_empty()
            && !principal.actor.can_access_scope(&company, Some(&plant))
        {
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

        let unit_cost = if !payload.base_qty.is_zero() {
            (payload.total_value / payload.base_qty).abs().round_dp(6)
        } else {
            Decimal::ZERO
        };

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
            "qty": payload.base_qty.to_string(),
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

    ok_v2(json!({
        "company": company.as_str(),
        "plant_filter": plant_filter,
        "part_filter": part_filter,
        "count": movements.len(),
        "movements": movements,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct ReconcileLedgerQuery {
    #[serde(default)]
    pub company: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/ledger/reconcile?company=`
///
/// Proves inventory subledger valuation equals General Ledger accounts `1300..1390` to exact `0.00`.
pub async fn get_ledger_reconcile(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ReconcileLedgerQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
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

    ok_v2(json!({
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

    let linked_order_id = req
        .order_id
        .or(req.po_id)
        .or(req.so_id)
        .or(req.sto_id)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let movement_ref = req
        .reference
        .unwrap_or_else(|| format!("MVT-{}", mvt_type.sap_code()));
    let movement_sloc = req.storage_location.trim().to_string();
    let req_dest_plant = trim_non_empty(req.dest_plant.as_deref()).map(PlantId::new);
    let req_dest_sloc = trim_non_empty(req.dest_storage_location.as_deref());

    if mvt_type == MovementType::StoReceive
        && let Some(sto_row) = resolve_matching_sto_for_movement(
            &db,
            &company,
            linked_order_id.as_deref(),
            Some(&movement_ref),
        )?
        && sto_row.part_id == part_id.as_str()
    {
        let st_lower = sto_row.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            return Err(ApiV2Err::conflict(format!(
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
            return Err(ApiV2Err::validation(format!(
                "STO '{}' receipt qty ({qty_val}) exceeds open remaining qty ({open_qty}) for part '{}'",
                sto_row.sto_id,
                part_id.as_str()
            )));
        }
    }
    if mvt_type == MovementType::StoShip
        && let Some(sto_row) = resolve_matching_sto_for_movement(
            &db,
            &company,
            linked_order_id.as_deref(),
            Some(&movement_ref),
        )?
        && sto_row.part_id == part_id.as_str()
    {
        let st_lower = sto_row.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            return Err(ApiV2Err::conflict(format!(
                "STO '{}' is already '{}' and cannot ship additional stock",
                sto_row.sto_id, sto_row.status
            )));
        }
        let remaining_unshipped = sto_remaining_unshipped(&sto_row);
        if remaining_unshipped <= Decimal::ZERO {
            return Err(ApiV2Err::conflict(format!(
                "STO '{}' has no remaining unshipped quantity to dispatch",
                sto_row.sto_id
            )));
        }
        if qty_val > remaining_unshipped {
            return Err(ApiV2Err::validation(format!(
                "STO '{}' ship qty ({qty_val}) exceeds remaining unshipped qty ({remaining_unshipped}) for part '{}'",
                sto_row.sto_id,
                part_id.as_str()
            )));
        }
    }

    // Pre-validate against MasterStore open order quantities when `order_id` is supplied on
    // `101` (PO GR), `101-WO` (WO FG receipt), or `601` (SO GI) so raw ledger movements NEVER
    // over-receive/over-ship or silently create 2× phantom MRP supply!
    if let Some(ref oid) = linked_order_id {
        match mvt_type {
            MovementType::GoodsReceiptPo => {
                if let Some(po_rec) = db
                    .with_reader(|conn| Ok(MasterStore::get::<PurchaseOrderRecord>(conn, oid)?.map(|s| s.data)))
                    .map_err(map_erp_err_v2)?
                    && po_rec.company == company
                {
                    let open_qty: Decimal = po_rec
                        .lines
                        .iter()
                        .filter(|l| l.item_id == part_id)
                        .map(|l| (l.qty_ordered - l.qty_received).max(Decimal::ZERO))
                        .sum();
                    if open_qty > Decimal::ZERO && qty_val > open_qty {
                        return Err(ApiV2Err::validation(format!(
                            "PO '{oid}' goods receipt qty ({qty_val}) exceeds open unreceived qty ({open_qty}) for part '{}'",
                            part_id.as_str()
                        )));
                    }
                }
            }
            MovementType::GoodsReceiptFromOrder => {
                if let Some(wo_rec) = db
                    .with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, oid)?.map(|s| s.data)))
                    .map_err(map_erp_err_v2)?
                    && wo_rec.company == company
                {
                    let open_qty = (wo_rec.qty_ordered - wo_rec.qty_completed).max(Decimal::ZERO);
                    if open_qty > Decimal::ZERO && qty_val > open_qty {
                        return Err(ApiV2Err::validation(format!(
                            "WO '{oid}' FG receipt qty ({qty_val}) exceeds open remaining qty ({open_qty})"
                        )));
                    }
                }
            }
            MovementType::SalesDelivery => {
                if let Some(so_rec) = db
                    .with_reader(|conn| Ok(MasterStore::get::<SalesOrderRecord>(conn, oid)?.map(|s| s.data)))
                    .map_err(map_erp_err_v2)?
                    && so_rec.company == company
                {
                    let open_qty: Decimal = so_rec
                        .lines
                        .iter()
                        .filter(|l| l.item_id == part_id)
                        .map(|l| (l.qty_ordered - l.qty_shipped).max(Decimal::ZERO))
                        .sum();
                    if open_qty > Decimal::ZERO && qty_val > open_qty {
                        return Err(ApiV2Err::validation(format!(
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
        service_fee_total: parse_decimal_opt(req.service_fee_total.as_deref(), "service_fee_total")?,
        dest_inventory_class: req.dest_inventory_class,
        target_layer_id: req.target_layer_id,
    };

    let policy = build_tenant_ledger_policy(&db, &company, "v2-ledger")?;
    let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, movement)
        .map_err(map_erp_err_v2)?;

    // Mirror open order quantities in MasterStore atomically when `order_id` was supplied on
    // `101` / `101-WO` / `601` to eliminate 2× phantom supply/demand in MRP!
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
            &db,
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
            &principal.actor.id,
            seq_num,
        );
        db.upsert_sto(&sto_row).map_err(map_erp_err_v2)?;
        order_synced = true;
    }
    if mvt_type == MovementType::StoShip
        && let Some(mut sto_row) = resolve_matching_sto_for_ship(
            &db,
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
                let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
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
            &principal.actor.id,
            seq_num,
        );
        db.upsert_sto(&sto_row).map_err(map_erp_err_v2)?;
        order_synced = true;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": mvt_type.event_type(),
            "company": company.as_str(),
            "sap_code": mvt_type.sap_code(),
            "stock_event_id": res.stock_event_id,
            "order_synced": order_synced,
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
        "order_synced": order_synced,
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

    // Auto-register station if supplied and not yet registered in MES, and sign in
    // the authenticated human operator when the kiosk station has no active login.
    if let Some(st_id) = station_opt {
        if mes.station(st_id).is_none() {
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
        if mes.station(st_id).is_some_and(|s| s.active_operator.is_none()) {
            mes.station_login(db.as_ref(), &principal.actor, st_id, Utc::now())
                .map_err(map_erp_err_v2)?;
        }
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
            // Mirror updated completed_qty, scrapped_qty, absorbed labor/overhead, and status to MasterStore!
            sync_wo_to_master(&db, &ops, &out.work_order);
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

fn default_qty_breaks() -> Vec<u32> {
    vec![1, 5, 10, 25]
}

/// `POST /api/v2/tenants/{tenant}/sales/quote-matrix`
///
/// Evaluates mutually exclusive quantity-break tiers (e.g. Qty 1 / 5 / 10 / 25) via
/// [`bomcad_sales::evaluate_qty_break_matrix_v2`] (for V2 cost models with FAI NRE, unattended
/// spindle rates, tooling wear, and multi-step outside processing) OR backward-compatible V1
/// [`bomcad_sales::evaluate_qty_break_matrix`] — NEVER summing across mutually exclusive tiers.
pub async fn post_sales_quote_matrix(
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
    enforce_tenant_read(&principal, &company)?;

    let quantities: Vec<u32> = payload
        .get("quantities")
        .and_then(|v| serde_json::from_value::<Vec<u32>>(v.clone()).ok())
        .filter(|q| !q.is_empty())
        .unwrap_or_else(default_qty_breaks);

    let is_v2 = payload.as_object().is_some_and(|obj| {
        obj.contains_key("outside_process_min_lot_charge")
            || obj.contains_key("material_scrap_factor")
            || obj.contains_key("fai_nre_flat")
            || obj.contains_key("unattended_spindle_minutes_per_pc")
            || obj.contains_key("unattended_spindle_rate_per_hr")
            || obj.contains_key("tooling_cost_per_part")
            || obj.contains_key("extra_outside_processes")
            || obj
                .get("model_version")
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case("v2"))
    });

    if is_v2 {
        // Normalize any V1 alias fields (`outside_process_min_lot`, `scrap_allowance_pct`) if mixed.
        if let Some(obj) = payload.as_object_mut() {
            if !obj.contains_key("outside_process_min_lot_charge")
                && let Some(v) = obj.get("outside_process_min_lot").cloned()
            {
                obj.insert("outside_process_min_lot_charge".to_string(), v);
            }
            if !obj.contains_key("material_scrap_factor") {
                let pct = obj
                    .get("scrap_allowance_pct")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<Decimal>().ok())
                    .unwrap_or(Decimal::ZERO);
                obj.insert(
                    "material_scrap_factor".to_string(),
                    Value::String((pct / Decimal::from(100)).to_string()),
                );
            }
        }
        let model_v2: JobQuoteCostModelV2 = serde_json::from_value(payload)
            .map_err(|e| ApiV2Err::validation(format!("invalid JobQuoteCostModelV2 payload: {e}")))?;
        let matrix =
            evaluate_qty_break_matrix_v2(&model_v2, &quantities).map_err(map_erp_err_v2)?;
        return ok_v2(matrix);
    }

    let model_v1: JobQuoteCostModel = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid JobQuoteCostModel payload: {e}")))?;
    let matrix = evaluate_qty_break_matrix(&model_v1, &quantities).map_err(map_erp_err_v2)?;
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

// ============================================================================
// 8. Section 5 Atomic Execution Routes (MES, Work Orders, Procure, Sales, Quotes, WMS)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum FlexDec {
    Str(String),
    Float(f64),
    Int(i64),
}

impl FlexDec {
    fn parse(&self, field: &str) -> Result<Decimal, ApiV2Err> {
        match self {
            Self::Str(s) => s.trim().parse::<Decimal>().map_err(|_| {
                ApiV2Err::validation(format!("invalid decimal '{}' for '{field}'", s.trim()))
            }),
            Self::Float(f) => {
                if !f.is_finite() {
                    return Err(ApiV2Err::validation(format!(
                        "non-finite number for '{field}'"
                    )));
                }
                Decimal::try_from(*f)
                    .map_err(|_| ApiV2Err::validation(format!("invalid decimal for '{field}'")))
            }
            Self::Int(n) => Ok(Decimal::from(*n)),
        }
    }
}

fn company_branding_ops(db: &TenantDb, company: &CompanyCode) -> Result<CompanyBranding, ApiV2Err> {
    let rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    Ok(match rec {
        Some(c) => CompanyBranding {
            legal_name: if c.legal_name.trim().is_empty() {
                c.company_code.as_str().to_string()
            } else {
                c.legal_name
            },
            street: c.street,
            city: c.city,
            state: c.state,
            postal_code: c.postal_code,
            country_iso2: if c.country_iso2.trim().is_empty() {
                "US".to_string()
            } else {
                c.country_iso2
            },
            phone: c.phone.unwrap_or_default(),
            email: c.email.unwrap_or_default(),
            website: c.website.unwrap_or_default(),
            tax_id: c.tax_id,
            remit_to_note: c.remit_to_note.unwrap_or_default(),
            logo_png_base64: c.logo_base64,
            show_barcode: c.show_barcode,
        },
        None => CompanyBranding::minimal(company.as_str()),
    })
}

fn ops_pdf_response(bytes: Vec<u8>, stem: &str) -> ApiV2Result {
    let safe_stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let filename = format!("{}.pdf", safe_stem.trim_matches('-'));
    let sha = format!("{:x}", Sha256::digest(&bytes));
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("inline; filename=\"{filename}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha_val) = HeaderValue::from_str(&sha) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha_val);
    }
    Ok((StatusCode::OK, resp_headers, bytes).into_response())
}

// ----------------------------------------------------------------------------
// 8.1 GET /mes/executions
// ----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct ListMesExecutionsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
}

async fn get_mes_executions(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListMesExecutionsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut mes = MesEngine::new("v2-mes-read");
    mes.replay_from_store(db.as_ref(), Some(&company))
        .map_err(map_erp_err_v2)?;

    let executions: Vec<Value> = mes
        .executions()
        .values()
        .filter(|ex| principal.actor.can_access_scope(&ex.company, Some(&ex.plant)))
        .filter(|ex| wo_filter.is_none_or(|wo| ex.work_order_id.as_str() == wo))
        .map(|ex| {
            let phase_str = format!("{:?}", ex.active_phase).to_ascii_lowercase();
            let unattended_mins =
                (Decimal::from(ex.unattended_elapsed_secs) / Decimal::from(60)).round_dp(2);
            json!({
                "execution_id": format!("{}:{}", ex.work_order_id.as_str(), ex.routing_step_seq),
                "work_order_id": ex.work_order_id.as_str(),
                "routing_step_seq": ex.routing_step_seq,
                "parent_serial": ex.parent_serial,
                "company": ex.company.as_str(),
                "plant": ex.plant.as_str(),
                "station_id": ex.station_id.as_str(),
                "operator_id": ex.operator_id,
                "phase": phase_str,
                "status": ex.status,
                "good_qty": ex.good_qty.to_string(),
                "scrap_qty": ex.scrap_qty.to_string(),
                "setup_minutes": ex.actual_setup_minutes.to_string(),
                "run_minutes": ex.actual_run_minutes.to_string(),
                "unattended_spindle_minutes": unattended_mins.to_string(),
                "labor_minutes": ex.actual_labor_minutes.to_string(),
                "machine_minutes": ex.actual_machine_minutes.to_string(),
                "started_at": ex.started_at,
                "completed_at": ex.completed_at,
                "efficiency_pct": ex.labor_efficiency_pct.map(|d| d.to_string()),
                "machine_efficiency_pct": ex.machine_efficiency_pct.map(|d| d.to_string()),
            })
        })
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "executions": executions,
    }))
}

// ----------------------------------------------------------------------------
// 8.2 Work Orders: GET/POST /ops/work-orders & atomic lifecycle routes
// ----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct ListWorkOrdersQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateWorkOrderBody {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "plant")]
    plant_id: Option<String>,
    #[serde(alias = "part_id")]
    item_id: String,
    #[serde(default = "default_rev_a_ops")]
    revision: String,
    qty_ordered: FlexDec,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    sales_order_id: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    bom_id: Option<String>,
    #[serde(default)]
    routing_id: Option<String>,
    #[serde(default)]
    cad_commit: Option<String>,
    #[serde(default)]
    quoted_total: Option<FlexDec>,
    #[serde(default = "default_true_ops")]
    auto_release: bool,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub is_rush: Option<bool>,
}

fn default_rev_a_ops() -> String {
    "A".to_string()
}

fn default_true_ops() -> bool {
    true
}

async fn get_ops_work_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListWorkOrdersQuery>,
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
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ops = hydrate_ops_engine(&db, &company, "v2-ops-list")?;
    let master_wos = list_all_master::<WorkOrderRecord>(&db, &company)?;
    let mut merged: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for rec in master_wos {
        if !principal
            .actor
            .can_access_scope(&rec.company, Some(&rec.plant_id))
        {
            continue;
        }
        if let Some(pl) = plant_filter
            && rec.plant_id.as_str() != pl
        {
            continue;
        }
        seen.insert(rec.id.clone());
        let ops_opt = ops.work_order(&WorkOrderId::new(&rec.id));
        let eff_status = ops_opt
            .map(|o| map_ops_wo_status_to_master(&ops, o))
            .unwrap_or(rec.status);
        if let Some(st) = status_filter
            && !eff_status.as_str().eq_ignore_ascii_case(st)
        {
            continue;
        }
        let mut row = serde_json::to_value(&rec).unwrap_or_else(|_| json!({}));
        if let Some(obj) = row.as_object_mut() {
            obj.insert("status".to_string(), json!(eff_status));
            obj.insert("start_date".to_string(), json!(rec.start_date.to_string()));
            obj.insert("due_date".to_string(), json!(rec.due_date.to_string()));
            obj.insert("priority".to_string(), json!(rec.priority));
            obj.insert("is_rush".to_string(), json!(rec.is_rush));
            obj.insert("components".to_string(), json!(rec.components));
            if let Some(o) = ops_opt {
                obj.insert("qty_completed".to_string(), json!(o.completed_qty.to_string()));
                obj.insert("qty_scrapped".to_string(), json!(o.scrapped_qty.to_string()));
                obj.insert(
                    "actual_material_cost".to_string(),
                    json!(o.wip_material_cost.to_string()),
                );
                obj.insert(
                    "actual_labor_cost".to_string(),
                    json!(o.wip_labor_cost.to_string()),
                );
                obj.insert(
                    "actual_overhead_cost".to_string(),
                    json!(o.wip_machine_cost.to_string()),
                );
                obj.insert(
                    "wip_balance".to_string(),
                    json!(o.wip_functional_balance.to_string()),
                );
                obj.insert(
                    "eco_hold".to_string(),
                    json!(ops.eco_hold_for(&o.id)),
                );
            }
        }
        merged.push(row);
    }

    for wo in ops.work_orders().values() {
        if seen.contains(wo.id.as_str()) {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&wo.company, Some(&wo.plant))
        {
            continue;
        }
        if let Some(pl) = plant_filter
            && wo.plant.as_str() != pl
        {
            continue;
        }
        let st = map_ops_wo_status_to_master(&ops, wo);
        if let Some(sf) = status_filter
            && !st.as_str().eq_ignore_ascii_case(sf)
        {
            continue;
        }
        let ops_components: Vec<WorkOrderComponentRecord> = wo
            .reservations
            .iter()
            .map(|r| WorkOrderComponentRecord {
                part_id: r.part_id.clone(),
                description: r.part_id.as_str().to_string(),
                qty_required: r.required_qty.value,
                qty_issued: r.issued_qty,
                unit: r.required_qty.unit,
            })
            .collect();
        merged.push(json!({
            "id": wo.id.as_str(),
            "company": wo.company.as_str(),
            "plant_id": wo.plant.as_str(),
            "item_id": wo.part_id.as_str(),
            "revision": wo.revision.as_str(),
            "qty_ordered": wo.planned_qty.value.to_string(),
            "qty_completed": wo.completed_qty.to_string(),
            "qty_scrapped": wo.scrapped_qty.to_string(),
            "start_date": wo.planned_start.to_string(),
            "due_date": wo.planned_due.to_string(),
            "routing_id": wo.routing_id.as_str(),
            "wbs_id": wo.wbs_id,
            "status": st,
            "priority": "normal",
            "is_rush": false,
            "components": ops_components,
            "actual_material_cost": wo.wip_material_cost.to_string(),
            "actual_labor_cost": wo.wip_labor_cost.to_string(),
            "actual_overhead_cost": wo.wip_machine_cost.to_string(),
            "wip_balance": wo.wip_functional_balance.to_string(),
        }));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "work_orders": merged,
    }))
}

async fn post_ops_create_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateWorkOrderBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req
        .plant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&plant),
        &[Permission::ReleaseProduction, Permission::EditPlanningParams],
    )?;

    let item_str = req.item_id.trim();
    if item_str.is_empty() {
        return Err(ApiV2Err::validation("item_id must not be empty"));
    }
    check_item_mmsta_block_db(&db, item_str, plant.as_str(), "WO")?;
    let qty_ordered = req.qty_ordered.parse("qty_ordered")?;
    if qty_ordered <= Decimal::ZERO {
        return Err(ApiV2Err::validation("qty_ordered must be positive"));
    }
    let today = Utc::now().date_naive();
    let start_date = parse_date_opt(req.start_date.as_deref(), "start_date")?.unwrap_or(today);
    let due_date = parse_date_opt(req.due_date.as_deref(), "due_date")?
        .unwrap_or(start_date + chrono::Duration::days(7));
    if due_date < start_date {
        return Err(ApiV2Err::validation("due_date cannot precede start_date"));
    }

    let wo_id_str = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(explicit) => explicit.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("WO-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("WO-{}-{seq:04}", start_date.format("%Y"))
        }
    };
    let wo_id = WorkOrderId::new(&wo_id_str);
    let part_id = PartId::new(item_str);
    let revision = Revision::new(if req.revision.trim().is_empty() {
        "A"
    } else {
        req.revision.trim()
    });
    let currency = company_currency(&db, &company)?;
    let quoted_total = match req.quoted_total {
        Some(v) => Some(v.parse("quoted_total")?),
        None => None,
    };

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-wo")?;
    let routing_id = resolve_real_routing_for_wo(
        &db,
        &mut ops,
        &company,
        &plant,
        &part_id,
        &revision,
        req.routing_id.as_deref(),
        None,
    )?;
    let reservations = build_wo_reservations_from_bom(
        &db,
        &company,
        &part_id,
        req.bom_id.as_deref(),
        qty_ordered,
    )?;
    let item_std_cost = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?
                .map(|i| i.data.standard_unit_cost_6dp)
                .filter(|c| *c > Decimal::ZERO))
        })
        .map_err(map_erp_err_v2)?;

    let created = ops
        .create_work_order(
            db.as_ref(),
            &principal.actor,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part_id.clone(),
                revision: revision.clone(),
                planned_qty: Qty::new(qty_ordered, Unit::Ea),
                routing_id: routing_id.clone(),
                wbs_id: req.wbs_id.clone().map(WbsId::new),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: item_std_cost,
                planned_start: start_date,
                planned_due: due_date,
                git_commit: req.cad_commit.clone(),
                reservations,
            },
        )
        .map_err(map_erp_err_v2)?;

    let order = if req.auto_release {
        ops.release_work_order(db.as_ref(), &principal.actor, &created.order.id, start_date)
            .map_err(map_erp_err_v2)?
            .order
    } else {
        created.order
    };

    if let Some(qt) = quoted_total
        && qt > Decimal::ZERO
    {
        let _ = ops.link_quoted_revenue(db.as_ref(), &principal.actor, &order.id, qt, None, None);
    }

    let (wo_priority, wo_is_rush) =
        resolve_wo_priority_and_rush(req.priority.as_deref(), req.is_rush, "normal", false);
    let wo_components = build_wo_components_from_bom(
        &db,
        &company,
        &part_id,
        req.bom_id.as_deref(),
        qty_ordered,
    )?;

    let master_rec = WorkOrderRecord {
        id: wo_id_str.clone(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: part_id,
        revision,
        qty_ordered,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: req.sales_order_id,
        wbs_id: req.wbs_id.map(WbsId::new),
        bom_id: req.bom_id,
        routing_id: Some(routing_id.as_str().to_string()),
        start_date,
        due_date,
        status: map_ops_wo_status_to_master(&ops, &order),
        cad_commit: req.cad_commit,
        quoted_total,
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: wo_priority,
        is_rush: wo_is_rush,
        components: wo_components,
    };
    db.with_writer_tx(|tx| {
        if let Some(existing) = MasterStore::get::<WorkOrderRecord>(tx, &master_rec.id)? {
            MasterStore::update(tx, &master_rec, existing.version)?;
        } else {
            MasterStore::create(tx, &master_rec)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.created",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "priority": master_rec.priority,
            "is_rush": master_rec.is_rush,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": order,
        "record": master_rec,
    }))
}

#[derive(Debug, Deserialize)]
struct WorkOrderComponentInput {
    #[serde(alias = "item_id")]
    part_id: String,
    #[serde(default)]
    description: String,
    qty_required: FlexDec,
    #[serde(default)]
    qty_issued: Option<FlexDec>,
    #[serde(default = "default_unit_ea")]
    unit: String,
}

#[derive(Debug, Deserialize)]
struct UpdateWorkOrderComponentsBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    components: Option<Vec<WorkOrderComponentInput>>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    is_rush: Option<bool>,
}

/// `PUT /api/v2/tenants/{tenant}/ops/work-orders/{id}/components`
///
/// SAP `CO02` open work order component & rush/priority maintenance. Rejects completed, closed,
/// or cancelled work orders with HTTP 422.
pub async fn put_work_order_components(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent || !principal.actor.has_permission(Permission::ReleaseProduction) {
        return Err(ApiV2Err::forbidden(
            "Updating work order components requires human ReleaseProduction permission",
        ));
    }
    let req: UpdateWorkOrderComponentsBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &wo_id_str))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("work order '{wo_id_str}' not found")))?;
    if stored.data.company != company {
        return Err(ApiV2Err::not_found(format!(
            "work order '{wo_id_str}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_tenant_write(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        Permission::ReleaseProduction,
    )?;

    let ops = hydrate_ops_engine(&db, &company, "v2-ops-wo-components")?;
    let eff_status = ops
        .work_order(&WorkOrderId::new(&stored.data.id))
        .map(|o| map_ops_wo_status_to_master(&ops, o))
        .unwrap_or(stored.data.status);
    if matches!(
        eff_status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) || matches!(
        stored.data.status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) {
        return Err(ApiV2Err::validation(format!(
            "Work order '{}' cannot be edited because it is already {}.",
            stored.data.id,
            eff_status.as_str()
        )));
    }

    let components_replaced = req.components.is_some();
    let mut server_issued_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
    for c in &stored.data.components {
        let entry = server_issued_by_part
            .entry(c.part_id.as_str().to_string())
            .or_insert(Decimal::ZERO);
        *entry += c.qty_issued;
    }
    if let Some(ops_wo) = ops.work_order(&WorkOrderId::new(&stored.data.id)) {
        for r in &ops_wo.reservations {
            let entry = server_issued_by_part
                .entry(r.part_id.as_str().to_string())
                .or_insert(Decimal::ZERO);
            *entry = (*entry).max(r.issued_qty);
        }
    }

    let mut updated = stored.data;
    if let Some(raw_components) = req.components {
        let items = list_all_master::<ItemRecord>(&db, &company)?;
        let item_names: BTreeMap<&str, String> = items
            .iter()
            .map(|i| {
                let label = if !i.name.trim().is_empty() {
                    i.name.trim().to_string()
                } else {
                    i.id.as_str().to_string()
                };
                (i.id.as_str(), label)
            })
            .collect();

        let mut validated: Vec<(String, String, Decimal, Unit)> =
            Vec::with_capacity(raw_components.len());
        let mut new_required_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
        for (idx, c) in raw_components.iter().enumerate() {
            let _ = &c.qty_issued;
            let pid = c.part_id.trim();
            if pid.is_empty() {
                return Err(ApiV2Err::validation(format!(
                    "component line {} must specify a part_id",
                    idx + 1
                )));
            }
            let qty_required = c.qty_required.parse("qty_required")?;
            if qty_required <= Decimal::ZERO {
                return Err(ApiV2Err::validation(format!(
                    "component '{pid}' qty_required must be positive"
                )));
            }
            let unit = Unit::parse(&c.unit).map_err(map_erp_err_v2)?;
            let description = if !c.description.trim().is_empty() {
                c.description.trim().to_string()
            } else {
                item_names
                    .get(pid)
                    .cloned()
                    .unwrap_or_else(|| pid.to_string())
            };
            *new_required_by_part
                .entry(pid.to_string())
                .or_insert(Decimal::ZERO) += qty_required;
            validated.push((pid.to_string(), description, qty_required, unit));
        }

        // Issued WIP components remain on the work order at or above their issued quantity.
        for (part_id, &server_issued) in &server_issued_by_part {
            if server_issued <= Decimal::ZERO {
                continue;
            }
            let Some(&new_required) = new_required_by_part.get(part_id) else {
                return Err(ApiV2Err::validation(format!(
                    "Component '{part_id}' already has {} issued to work order '{}' and cannot be removed.",
                    server_issued.normalize(),
                    updated.id
                )));
            };
            if new_required < server_issued {
                return Err(ApiV2Err::validation(format!(
                    "Component '{part_id}' required quantity ({}) cannot be reduced below the {} already issued to work order '{}'.",
                    new_required.normalize(),
                    server_issued.normalize(),
                    updated.id
                )));
            }
        }

        let mut remaining_issued = server_issued_by_part;
        let mut parsed = Vec::with_capacity(validated.len());
        for (pid, description, qty_required, unit) in validated {
            let qty_issued = match remaining_issued.get_mut(&pid) {
                Some(rem) if *rem > Decimal::ZERO => {
                    let take = (*rem).min(qty_required);
                    *rem -= take;
                    take
                }
                _ => Decimal::ZERO,
            };
            parsed.push(WorkOrderComponentRecord {
                part_id: PartId::new(pid),
                description,
                qty_required,
                qty_issued,
                unit,
            });
        }
        updated.components = parsed;
    }

    let (next_priority, next_rush) = resolve_wo_priority_and_rush(
        req.priority.as_deref(),
        req.is_rush,
        &updated.priority,
        updated.is_rush,
    );
    updated.priority = next_priority;
    updated.is_rush = next_rush;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        "v2-ops-wo-components",
        "wo",
        &updated.id,
        "wo.components_updated",
        json!({
            "work_order_id": updated.id,
            "priority": updated.priority,
            "is_rush": updated.is_rush,
            "components_replaced": components_replaced,
            "component_count": updated.components.len(),
            "components": updated.components,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.components_updated",
            "company": company.as_str(),
            "work_order_id": updated.id,
            "priority": updated.priority,
            "is_rush": updated.is_rush,
            "actor": principal.actor.id,
        }),
    );

    let mut wo_json = serde_json::to_value(&updated)
        .map_err(|e| ApiV2Err::internal(format!("serializing work order: {e}")))?;
    if let Some(obj) = wo_json.as_object_mut() {
        obj.entry("components".to_string())
            .or_insert_with(|| json!([]));
    }
    ok_v2(json!({
        "work_order": wo_json,
        "record": updated,
    }))
}

#[derive(Debug, Deserialize)]
struct KitLineInput {
    #[serde(alias = "part_id")]
    item_id: String,
    qty: FlexDec,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    unit_cost: Option<FlexDec>,
}

#[derive(Debug, Default, Deserialize)]
struct KitWorkOrderBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default = "default_sloc")]
    storage_location: String,
    #[serde(default)]
    lines: Vec<KitLineInput>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/kit`
async fn post_ops_kit_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: KitWorkOrderBody = if body.is_empty() {
        KitWorkOrderBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-kit")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, None)?;
    enforce_tenant_write(&principal, &order.company, Some(&order.plant), Permission::PostStock)?;

    let issue_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let policy = build_tenant_ledger_policy(&db, &order.company, "v2-ops-kit")?;
    let master_wo_opt: Option<WorkOrderRecord> = db
        .with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, &wo_id_str)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;
    let pre_master_issued: BTreeMap<PartId, Decimal> = master_wo_opt
        .as_ref()
        .map(|m| {
            m.components
                .iter()
                .map(|c| (c.part_id.clone(), c.qty_issued))
                .collect()
        })
        .unwrap_or_default();

    // Determine lines to issue: explicit caller lines OR remaining unissued WO reservations & CO02 components.
    // Lines already fully issued (`qty_issued >= qty_required`) are strictly skipped so repeated
    // `Kit` actions never double-issue previously kitted components.
    let had_any_components = !order.reservations.is_empty()
        || master_wo_opt
            .as_ref()
            .is_some_and(|m| !m.components.is_empty());
    let target_lines: Vec<(PartId, Decimal, Option<LotId>, Option<Decimal>, Unit)> =
        if !req.lines.is_empty() {
            let mut out = Vec::with_capacity(req.lines.len());
            for l in req.lines {
                let pid = PartId::new(l.item_id.trim());
                let q = l.qty.parse("qty")?;
                if q <= Decimal::ZERO {
                    continue;
                }
                let uc = match l.unit_cost {
                    Some(v) => Some(v.parse("unit_cost")?),
                    None => None,
                };
                let unit = policy.part_config_for(&order.company, &pid).base_unit;
                out.push((pid, q, l.lot_id.map(LotId::new), uc, unit));
            }
            out
        } else {
            let mut out = Vec::new();
            let mut seen_parts: BTreeSet<PartId> = BTreeSet::new();
            for r in &order.reservations {
                seen_parts.insert(r.part_id.clone());
                let already_issued = r
                    .issued_qty
                    .max(pre_master_issued.get(&r.part_id).copied().unwrap_or(Decimal::ZERO));
                if already_issued >= r.required_qty.value {
                    continue;
                }
                let rem = (r.required_qty.value - already_issued).max(Decimal::ZERO);
                if rem > Decimal::ZERO {
                    out.push((
                        r.part_id.clone(),
                        rem,
                        None,
                        Some(r.unit_standard_cost),
                        r.required_qty.unit,
                    ));
                }
            }
            if let Some(ref mwo) = master_wo_opt {
                for comp in &mwo.components {
                    if !seen_parts.insert(comp.part_id.clone()) {
                        continue;
                    }
                    if comp.qty_issued >= comp.qty_required {
                        continue;
                    }
                    let rem = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
                    if rem > Decimal::ZERO {
                        let std_cost = db
                            .with_reader(|conn| {
                                Ok(MasterStore::get::<ItemRecord>(conn, comp.part_id.as_str())?
                                    .map(|i| i.data.standard_unit_cost_6dp)
                                    .filter(|c| *c > Decimal::ZERO))
                            })
                            .map_err(map_erp_err_v2)?;
                        out.push((comp.part_id.clone(), rem, None, std_cost, comp.unit));
                    }
                }
            }
            out
        };

    if target_lines.is_empty() {
        let msg = if had_any_components {
            format!("All components on work order '{wo_id_str}' have already been kitted.")
        } else {
            format!("Work order '{wo_id_str}' has no BOM components or explicit kit lines to issue.")
        };
        return Err(ApiV2Err::validation(msg));
    }

    // Post real SAP `261` GoodsIssueToOrder movements for each component line (StockLedger + WIP GL).
    let mut stock_event_ids = Vec::new();
    let mut ledger_jes = Vec::new();
    let mut kit_lines_for_ops = Vec::new();
    let mut kitted_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut any_posted_via_ledger = false;
    let mut all_posted_via_ledger = true;

    let res_parts: BTreeSet<PartId> = order
        .reservations
        .iter()
        .map(|r| r.part_id.clone())
        .collect();

    for (pid, qty, lot_opt, uc_opt, unit) in &target_lines {
        let bucket = match &order.wbs_id {
            Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
            None => StockBucket::Unrestricted,
        };
        let mut mvt = MovementRequest {
            movement_type: MovementType::GoodsIssueToOrder,
            company: order.company.clone(),
            plant: order.plant.clone(),
            storage_location: StorageLocation::new(&req.storage_location),
            part_id: pid.clone(),
            qty: Qty::new(*qty, *unit),
            posting_date: issue_date,
            occurred_at: None,
            bucket,
            dest_plant: None,
            dest_storage_location: None,
            dest_bucket: None,
            unit_cost: *uc_opt,
            currency: Some(order.currency),
            fx_rate: None,
            lot_id: lot_opt.clone(),
            serial_no: None,
            reference: format!("KIT-{wo_id_str}"),
            order_id: Some(wo_id_str.clone()),
            planned_qty: None,
            wbs_id: order.wbs_id.clone(),
            cost_center: None,
            partner_company: None,
            source_plant: None,
            source_storage_location: None,
            consume_reservation: false,
            reason: Some(format!("Kit issue to WO {wo_id_str}")),
            git_commit: None,
            correlation_id: None,
            reverses_event_id: None,
            service_fee_total: None,
            dest_inventory_class: None,
            target_layer_id: None,
        };
        // Try WBS Q-Stock first if WBS-bound, else fallback to Unrestricted.
        let mvt_res = match LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt.clone()) {
            Ok(r) => Ok(r),
            Err(_) if mvt.bucket != StockBucket::Unrestricted => {
                mvt.bucket = StockBucket::Unrestricted;
                LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
            }
            Err(e) => Err(e),
        };

        let mut posted_this_line = false;
        let resolved_uc = match mvt_res {
            Ok(r) => {
                any_posted_via_ledger = true;
                posted_this_line = true;
                stock_event_ids.push(r.stock_event_id);
                let total_amt = r.total_value.amount;
                if let Some(je) = r.journal_entry {
                    ledger_jes.push(je);
                }
                if *qty > Decimal::ZERO && total_amt > Decimal::ZERO {
                    Some((total_amt / *qty).round_dp(6))
                } else {
                    *uc_opt
                }
            }
            Err(_) => {
                all_posted_via_ledger = false;
                *uc_opt
            }
        };

        if res_parts.contains(pid) {
            kit_lines_for_ops.push(KitIssueLine {
                part_id: pid.clone(),
                qty: *qty,
                actual_unit_cost: resolved_uc,
            });
            *kitted_by_part.entry(pid.clone()).or_insert(Decimal::ZERO) += *qty;
        } else if posted_this_line {
            *kitted_by_part.entry(pid.clone()).or_insert(Decimal::ZERO) += *qty;
        }
    }

    if !any_posted_via_ledger && kit_lines_for_ops.is_empty() {
        return Err(ApiV2Err::validation(format!(
            "insufficient stock in StockLedger and no matching BOM reservation for kit lines on WO '{wo_id_str}'"
        )));
    }

    let final_order = if !kit_lines_for_ops.is_empty() {
        let out = ops
            .issue_kit(
                db.as_ref(),
                &principal.actor,
                &wo_id,
                issue_date,
                Some(kit_lines_for_ops),
            )
            .map_err(map_erp_err_v2)?;
        if !all_posted_via_ledger {
            append_journal_entries_to_db(
                &db,
                &principal.actor.id,
                "v2-ops-kit",
                Some(&out.order.plant),
                &out.journal_entries,
            )?;
            ledger_jes.extend(out.journal_entries);
        }
        sync_wo_to_master(&db, &ops, &out.order);
        // Ensure every kitted line (including CO02-added components) has its exact `qty_issued`
        // reflected on `MasterStore::WorkOrderRecord.components` without double-counting.
        if !kitted_by_part.is_empty() {
            let _ = db.with_writer_tx(|tx| {
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, &wo_id_str)? {
                    let mut changed = false;
                    for comp in &mut stored.data.components {
                        if let Some(kitted_qty) = kitted_by_part.get(&comp.part_id) {
                            let expected = pre_master_issued
                                .get(&comp.part_id)
                                .copied()
                                .unwrap_or(Decimal::ZERO)
                                + *kitted_qty;
                            if expected > comp.qty_issued {
                                comp.qty_issued = expected;
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        let _ = MasterStore::update(tx, &stored.data, stored.version);
                    }
                }
                Ok(())
            });
        }
        out.order
    } else {
        // Explicit ad-hoc or CO02 component lines not in ops reservations: update MasterStore WIP + qty_issued.
        let issued_val: Decimal = ledger_jes
            .iter()
            .flat_map(|je| je.lines.iter())
            .filter(|l| l.account.as_str() == "1310")
            .map(|l| l.debit)
            .sum();
        let _ = db.with_writer_tx(|tx| {
            if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, &wo_id_str)? {
                stored.data.actual_material_cost += issued_val;
                if matches!(
                    stored.data.status,
                    MasterWorkOrderStatus::Planned | MasterWorkOrderStatus::Released
                ) {
                    stored.data.status = MasterWorkOrderStatus::InProgress;
                }
                for comp in &mut stored.data.components {
                    if let Some(kitted_qty) = kitted_by_part.get(&comp.part_id) {
                        let expected = pre_master_issued
                            .get(&comp.part_id)
                            .copied()
                            .unwrap_or(Decimal::ZERO)
                            + *kitted_qty;
                        if expected > comp.qty_issued {
                            comp.qty_issued = expected;
                        }
                    }
                }
                let _ = MasterStore::update(tx, &stored.data, stored.version);
            }
            Ok(())
        });
        order
    };

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.kitted",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "stock_event_count": stock_event_ids.len(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": final_order,
        "stock_event_ids": stock_event_ids,
        "journal_entries": ledger_jes,
    }))
}

#[derive(Debug, Deserialize)]
struct WorkOrderRemnantReturnBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    remnant_id: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(alias = "returned_length_in")]
    remaining_length_in: FlexDec,
    #[serde(default)]
    unit_cost_per_in: Option<FlexDec>,
    #[serde(default)]
    rack_location: Option<String>,
    #[serde(default)]
    return_date: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/remnant-return`
async fn post_ops_remnant_return(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: WorkOrderRemnantReturnBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-remnant")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, None)?;
    enforce_tenant_write(&principal, &order.company, Some(&order.plant), Permission::PostStock)?;

    let returned_len = req.remaining_length_in.parse("remaining_length_in")?;
    if returned_len <= Decimal::ZERO {
        return Err(ApiV2Err::validation("remaining_length_in must be positive"));
    }
    let return_date =
        parse_date_opt(req.return_date.as_deref(), "return_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let unit_cost_override = match req.unit_cost_per_in {
        Some(v) => Some(v.parse("unit_cost_per_in")?),
        None => None,
    };

    // Resolve `remnant_id` either explicitly or from prior `stock.remnant_cut` events for this WO.
    let resolved_remnant_id = if let Some(rid) = req
        .remnant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(rid.to_string())
    } else {
        let cut_events = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("remnant".to_string()),
                event_type: Some("stock.remnant_cut".to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        cut_events.into_iter().rev().find_map(|ev| {
            (ev.payload.get("order_id").and_then(Value::as_str) == Some(wo_id_str.as_str()))
                .then(|| ev.payload.get("remnant_id").and_then(Value::as_str).map(ToOwned::to_owned))
                .flatten()
        })
    };

    let mut remnant_result_json = Value::Null;
    let mut posted_gl_via_remnant = false;
    let mut part_for_ops = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new)
        .unwrap_or_else(|| order.part_id.clone());
    let mut ops_unit_cost = unit_cost_override;
    let mut remnant_lot_ref = resolved_remnant_id.clone();

    if let Some(ref rid) = resolved_remnant_id {
        let rem_res = RemnantService::return_remnant(
            db.as_ref(),
            &principal.actor,
            "v2-ops-remnant",
            ReturnRemnantRequest {
                company: order.company.clone(),
                remnant_id: rid.clone(),
                order_id: wo_id_str.clone(),
                returned_length_in: returned_len,
                unit_cost_per_in_override: unit_cost_override,
                posting_date: return_date,
                reference: format!("REM-RET-{wo_id_str}"),
                wbs_id: order.wbs_id.clone(),
                rack_location_override: req.rack_location.clone(),
            },
        )
        .map_err(map_erp_err_v2)?;
        posted_gl_via_remnant = true;
        part_for_ops = rem_res.remnant.part_id.clone();
        ops_unit_cost = Some(rem_res.remnant.unit_cost_per_in);
        remnant_lot_ref = Some(rem_res.remnant.remnant_id.clone());
        remnant_result_json = json!({
            "remnant": rem_res.remnant,
            "returned_length_in": rem_res.returned_length_in.to_string(),
            "credit_value": rem_res.credit_value,
            "journal_entry": rem_res.journal_entry,
        });
    }

    let ops_out = ops
        .record_remnant_return(
            db.as_ref(),
            &principal.actor,
            &wo_id,
            RemnantReturnInput {
                part_id: part_for_ops,
                remnant_lot_id: remnant_lot_ref,
                returned_qty: Qty::new(returned_len, Unit::In),
                unit_cost: ops_unit_cost,
                return_date,
                note: req.notes,
            },
        )
        .map_err(map_erp_err_v2)?;

    if !posted_gl_via_remnant {
        append_journal_entries_to_db(
            &db,
            &principal.actor.id,
            "v2-ops-remnant",
            Some(&ops_out.order.plant),
            &ops_out.journal_entries,
        )?;
    }
    sync_wo_to_master(&db, &ops, &ops_out.order);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.remnant_returned",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "returned_length_in": returned_len.to_string(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": ops_out.order,
        "remnant_return": remnant_result_json,
        "journal_entries": if posted_gl_via_remnant { Vec::new() } else { ops_out.journal_entries },
    }))
}

#[derive(Debug, Deserialize)]
struct OutsideProcessSendBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    op_seq: Option<u32>,
    vendor_id: String,
    qty: FlexDec,
    #[serde(default)]
    transferred_wip_value: Option<FlexDec>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    po_id: Option<String>,
    #[serde(default)]
    process_spec: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/outside-process/send`
async fn post_ops_outside_process_send(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: OutsideProcessSendBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-sub")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, req.op_seq)?;
    enforce_tenant_write(&principal, &order.company, Some(&order.plant), Permission::PostStock)?;

    let qty = req.qty.parse("qty")?;
    let sent_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let op_seq = req.op_seq.unwrap_or_else(|| {
        ops.routing(&order.routing_id)
            .and_then(|r| r.operations.last().map(|o| o.seq))
            .unwrap_or(10)
    });
    let wip_val = match req.transferred_wip_value {
        Some(v) => v.parse("transferred_wip_value")?,
        None => {
            if order.wip_functional_balance > Decimal::ZERO && order.planned_qty.value > Decimal::ZERO {
                ((order.wip_functional_balance / order.planned_qty.value) * qty).round_dp(2)
            } else {
                Decimal::ZERO
            }
        }
    };

    let out = ops
        .send_to_outside_process(
            db.as_ref(),
            &principal.actor,
            OutsideProcessSendInput {
                work_order_id: wo_id.clone(),
                seq: op_seq,
                vendor_id: req.vendor_id.trim().to_string(),
                qty,
                transferred_wip_value: wip_val,
                sent_date,
                po_ref: req.po_id.clone(),
                process_spec: req.process_spec.clone(),
            },
        )
        .map_err(map_erp_err_v2)?;

    append_journal_entries_to_db(
        &db,
        &principal.actor.id,
        "v2-ops-sub",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    sync_wo_to_master(&db, &ops, &out.order);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.outside_process_sent",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "vendor_id": req.vendor_id,
            "sap_code": "541",
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "sap_code": "541",
        "work_order": out.order,
        "journal_entries": out.journal_entries,
        "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
struct OutsideProcessReceiveBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    op_seq: Option<u32>,
    #[serde(default)]
    vendor_id: Option<String>,
    qty: FlexDec,
    #[serde(default)]
    unit_charge: Option<FlexDec>,
    #[serde(default)]
    outside_service_cost: Option<FlexDec>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    cert_ref: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/outside-process/receive`
async fn post_ops_outside_process_receive(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: OutsideProcessReceiveBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-sub")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, req.op_seq)?;
    enforce_tenant_write(&principal, &order.company, Some(&order.plant), Permission::PostStock)?;

    let qty = req.qty.parse("qty")?;
    let received_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let prior = ops.outside_process_records(&wo_id).to_vec();
    let op_seq = req
        .op_seq
        .or_else(|| prior.last().map(|r| r.seq))
        .unwrap_or(10);
    let vendor_id = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| prior.last().map(|r| r.vendor_id.clone()))
        .ok_or_else(|| ApiV2Err::validation("vendor_id is required for outside-process receive"))?;

    let service_cost = if let Some(tot) = req.outside_service_cost {
        tot.parse("outside_service_cost")?
    } else if let Some(uc) = req.unit_charge {
        (uc.parse("unit_charge")? * qty).round_dp(2)
    } else {
        Decimal::ZERO
    };

    let out = ops
        .receive_from_outside_process(
            db.as_ref(),
            &principal.actor,
            OutsideProcessReceiptInput {
                work_order_id: wo_id.clone(),
                seq: op_seq,
                vendor_id: vendor_id.clone(),
                qty_received: qty,
                outside_service_cost: service_cost,
                release_wip_at_subcontractor: None,
                received_date,
                cert_ref: req.cert_ref,
                vendor_invoice_ref: None,
            },
        )
        .map_err(map_erp_err_v2)?;

    append_journal_entries_to_db(
        &db,
        &principal.actor.id,
        "v2-ops-sub",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    sync_wo_to_master(&db, &ops, &out.order);
    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, &wo_id_str)? {
            stored.data.actual_outside_cost += service_cost;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.outside_process_received",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "vendor_id": vendor_id,
            "sap_code": "101-SUB",
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "sap_code": "101-SUB",
        "work_order": out.order,
        "outside_service_cost": service_cost.to_string(),
        "journal_entries": out.journal_entries,
        "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ConfirmWorkOrderBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "op_seq")]
    seq: Option<u32>,
    #[serde(default)]
    actual_setup_minutes: Option<FlexDec>,
    #[serde(default)]
    actual_run_minutes: Option<FlexDec>,
    #[serde(default)]
    actual_labor_minutes: Option<FlexDec>,
    #[serde(default)]
    actual_machine_minutes: Option<FlexDec>,
    #[serde(default)]
    good_qty: Option<FlexDec>,
    #[serde(default)]
    scrap_qty: Option<FlexDec>,
    #[serde(default)]
    scrap_reason: Option<String>,
    #[serde(default)]
    confirmed_at: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/confirm`
async fn post_ops_confirm_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ConfirmWorkOrderBody = if body.is_empty() {
        ConfirmWorkOrderBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-confirm")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, req.seq)?;
    enforce_tenant_write(&principal, &order.company, Some(&order.plant), Permission::PostStock)?;

    let seq = req.seq.unwrap_or_else(|| {
        ops.routing(&order.routing_id)
            .and_then(|r| r.operations.first().map(|o| o.seq))
            .unwrap_or(10)
    });
    let setup_min = match req.actual_setup_minutes {
        Some(v) => v.parse("actual_setup_minutes")?,
        None => Decimal::ZERO,
    };
    let run_min = match req.actual_run_minutes {
        Some(v) => v.parse("actual_run_minutes")?,
        None => Decimal::ZERO,
    };
    let labor_min = match req.actual_labor_minutes {
        Some(v) => v.parse("actual_labor_minutes")?,
        None => setup_min + run_min,
    };
    let machine_min = match req.actual_machine_minutes {
        Some(v) => v.parse("actual_machine_minutes")?,
        None => run_min,
    };
    let good_qty = match req.good_qty {
        Some(v) => v.parse("good_qty")?,
        None => (order.planned_qty.value - order.completed_qty).max(Decimal::ZERO),
    };
    let scrap_qty = match req.scrap_qty {
        Some(v) => v.parse("scrap_qty")?,
        None => Decimal::ZERO,
    };
    let confirmed_at =
        parse_date_opt(req.confirmed_at.as_deref(), "confirmed_at")?.unwrap_or_else(|| Utc::now().date_naive());

    let out = ops
        .confirm_operation(
            db.as_ref(),
            &principal.actor,
            &wo_id,
            OperationConfirmationInput {
                seq,
                actual_setup_minutes: setup_min,
                actual_run_minutes: run_min,
                actual_labor_minutes: labor_min,
                actual_machine_minutes: machine_min,
                good_qty,
                scrap_qty,
                scrap_reason: req.scrap_reason,
                confirmed_at,
            },
        )
        .map_err(map_erp_err_v2)?;

    append_journal_entries_to_db(
        &db,
        &principal.actor.id,
        "v2-ops-confirm",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    sync_wo_to_master(&db, &ops, &out.order);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.operation_confirmed",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "seq": seq,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": out.order,
        "journal_entries": out.journal_entries,
        "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
struct CompleteWorkOrderBody {
    #[serde(default)]
    company: Option<String>,
    good_qty: FlexDec,
    #[serde(default)]
    scrap_qty: Option<FlexDec>,
    #[serde(default)]
    completion_date: Option<String>,
    #[serde(default = "default_sloc")]
    storage_location: String,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    backflush_remaining: Option<bool>,
    #[serde(default)]
    close_when_complete: Option<bool>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/complete`
///
/// Atomically completes production: receives Finished Goods into `StockLedger` (`101-WO`),
/// settles WIP in `OpsEngine::complete_order`, optionally closes the WO when fully completed,
/// and mirrors `qty_completed` & `status` to `MasterStore` so MRP never sees 2× phantom supply!
async fn post_ops_complete_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CompleteWorkOrderBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-complete")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, None)?;
    enforce_tenant_write(&principal, &order.company, Some(&order.plant), Permission::PostStock)?;

    let good_qty = req.good_qty.parse("good_qty")?;
    if good_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation("good_qty must be positive"));
    }
    let scrap_qty = match req.scrap_qty {
        Some(v) => v.parse("scrap_qty")?,
        None => Decimal::ZERO,
    };
    let completion_date = parse_date_opt(req.completion_date.as_deref(), "completion_date")?
        .unwrap_or_else(|| Utc::now().date_naive());

    let out = ops
        .complete_order(
            db.as_ref(),
            &principal.actor,
            &wo_id,
            CompleteOrderInput {
                good_qty,
                completion_date,
                backflush_remaining: req.backflush_remaining.unwrap_or(false),
            },
        )
        .map_err(map_erp_err_v2)?;

    let fg_unit_cost = if good_qty > Decimal::ZERO && out.order.wip_completed_fg_cost > Decimal::ZERO {
        (out.order.wip_completed_fg_cost / out.order.completed_qty.max(good_qty)).round_dp(6)
    } else if out.order.standard_unit_cost > Decimal::ZERO {
        out.order.standard_unit_cost
    } else {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, out.order.part_id.as_str())?
                .map(|i| i.data.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO))
        })
        .map_err(map_erp_err_v2)?
    };

    // Post real `101-WO` Finished Goods receipt into `StockLedger` (which emits the single
    // canonical `DR 1320 FG / CR 1310 WIP` GL entry alongside the FIFO FG layer).
    let policy = build_tenant_ledger_policy(&db, &out.order.company, "v2-ops-complete")?;
    let base_unit = policy
        .part_config_for(&out.order.company, &out.order.part_id)
        .base_unit;
    let bucket = match &out.order.wbs_id {
        Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
        None => StockBucket::Unrestricted,
    };
    let mvt = MovementRequest {
        movement_type: MovementType::GoodsReceiptFromOrder,
        company: out.order.company.clone(),
        plant: out.order.plant.clone(),
        storage_location: StorageLocation::new(req.storage_location),
        part_id: out.order.part_id.clone(),
        qty: Qty::new(good_qty, base_unit),
        posting_date: completion_date,
        occurred_at: None,
        bucket,
        dest_plant: None,
        dest_storage_location: None,
        dest_bucket: None,
        unit_cost: Some(fg_unit_cost),
        currency: Some(out.order.currency),
        fx_rate: None,
        lot_id: req.lot_id.map(LotId::new),
        serial_no: None,
        reference: format!("FG-{wo_id_str}"),
        order_id: Some(wo_id_str.clone()),
        planned_qty: Some(out.order.planned_qty),
        wbs_id: out.order.wbs_id.clone(),
        cost_center: None,
        partner_company: None,
        source_plant: None,
        source_storage_location: None,
        consume_reservation: false,
        reason: Some(format!("Work order {wo_id_str} completion FG receipt")),
        git_commit: out.order.git_commit.clone(),
        correlation_id: None,
        reverses_event_id: None,
        service_fee_total: None,
        dest_inventory_class: Some(InventoryClass::FinishedGoods),
        target_layer_id: None,
    };
    let mvt_res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
        .map_err(map_erp_err_v2)?;

    // Append any non-FG-receipt variance/backflush JEs from OpsEngine without duplicating DR 1320 / CR 1310.
    let extra_jes: Vec<JournalEntry> = out
        .journal_entries
        .into_iter()
        .filter(|je| {
            let is_fg_settle = je
                .lines
                .iter()
                .any(|l| l.account.as_str() == "1320" && l.debit > Decimal::ZERO)
                && je
                    .lines
                    .iter()
                    .any(|l| l.account.as_str() == "1310" && l.credit > Decimal::ZERO);
            !is_fg_settle || mvt_res.journal_entry.is_none()
        })
        .collect();
    append_journal_entries_to_db(
        &db,
        &principal.actor.id,
        "v2-ops-complete",
        Some(&out.order.plant),
        &extra_jes,
    )?;

    let mut final_order = out.order;
    if req.close_when_complete.unwrap_or(false)
        && final_order.status == OpsWorkOrderStatus::Completed
        && let Ok(closed) = ops.close_order(db.as_ref(), &principal.actor, &wo_id, completion_date)
    {
        append_journal_entries_to_db(
            &db,
            &principal.actor.id,
            "v2-ops-complete",
            Some(&closed.order.plant),
            &closed.journal_entries,
        )?;
        final_order = closed.order;
    }

    sync_wo_to_master(&db, &ops, &final_order);
    if scrap_qty > Decimal::ZERO {
        let _ = db.with_writer_tx(|tx| {
            if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, &wo_id_str)? {
                stored.data.qty_scrapped += scrap_qty;
                let _ = MasterStore::update(tx, &stored.data, stored.version);
            }
            Ok(())
        });
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.completed",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "good_qty": good_qty.to_string(),
            "stock_event_id": mvt_res.stock_event_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": final_order,
        "stock_event_id": mvt_res.stock_event_id,
        "fg_journal_entry": mvt_res.journal_entry,
        "extra_journal_entries": extra_jes,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct RescheduleBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    expected_date: Option<String>,
    #[serde(default)]
    requested_date: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CancelBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

async fn post_ops_reschedule_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RescheduleBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-resched")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write_any(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        &[Permission::ReleaseProduction, Permission::EditPlanningParams],
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, None)?;
    enforce_tenant_write_any(
        &principal,
        &order.company,
        Some(&order.plant),
        &[Permission::ReleaseProduction, Permission::EditPlanningParams],
    )?;

    let new_due = parse_date_opt(req.due_date.as_deref().or(req.expected_date.as_deref()), "due_date")?
        .unwrap_or(order.planned_due);
    let new_start = parse_date_opt(req.start_date.as_deref(), "start_date")?
        .unwrap_or_else(|| order.planned_start.min(new_due));
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Rescheduled via API")
        .to_string();

    let out = ops
        .reschedule_work_order(db.as_ref(), &principal.actor, &wo_id, new_start, new_due, reason)
        .map_err(map_erp_err_v2)?;
    sync_wo_to_master(&db, &ops, &out.order);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.rescheduled",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "start_date": new_start.to_string(),
            "due_date": new_due.to_string(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "work_order": out.order }))
}

async fn post_ops_cancel_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CancelBody = if body.is_empty() {
        CancelBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-cancel")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(&db, &ops, &company, &wo_id)?;
    enforce_tenant_write_any(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        &[Permission::ReleaseProduction, Permission::EditPlanningParams],
    )?;
    let order = ensure_wo_in_ops(&db, &mut ops, &principal.actor, &company, &wo_id, None)?;
    enforce_tenant_write_any(
        &principal,
        &order.company,
        Some(&order.plant),
        &[Permission::ReleaseProduction, Permission::EditPlanningParams],
    )?;

    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancelled via API")
        .to_string();
    let out = ops
        .cancel_work_order(
            db.as_ref(),
            &principal.actor,
            &wo_id,
            Utc::now().date_naive(),
            reason,
        )
        .map_err(map_erp_err_v2)?;
    sync_wo_to_master(&db, &ops, &out.order);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.cancelled",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "work_order": out.order }))
}

#[derive(Debug, Default, Deserialize)]
struct WorkOrderAvailabilityQuery {
    #[serde(default)]
    company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ReleaseWorkOrderBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    allow_missing_parts_override: bool,
    #[serde(default)]
    override_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct WorkOrderComponentAvailability {
    part_id: String,
    description: String,
    unit: String,
    qty_required: String,
    qty_issued: String,
    qty_remaining: String,
    on_hand: String,
    available: String,
    shortfall: String,
    is_available: bool,
    status: String, // "available" | "partial" | "short"
    incoming_qty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_po_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_po_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Serialize)]
struct WorkOrderAvailabilityReport {
    work_order_id: String,
    company: String,
    plant_id: String,
    status: String,
    all_available: bool,
    missing_count: usize,
    total_components: usize,
    components: Vec<WorkOrderComponentAvailability>,
    missing_parts: Vec<WorkOrderComponentAvailability>,
}

fn is_non_stock_po_line_category(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "non_stock" | "n" | "service" | "d")
}

fn evaluate_work_order_availability(
    db: &TenantDb,
    company: &CompanyCode,
    wo: &WorkOrderRecord,
    ops: Option<&OpsEngine>,
) -> Result<WorkOrderAvailabilityReport, ApiV2Err> {
    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_by_id: BTreeMap<&str, &ItemRecord> = items.iter().map(|i| (i.id.as_str(), i)).collect();

    // Resolve WO components: explicit CO02 components -> OpsEngine reservations -> BOM fallback.
    let components: Vec<WorkOrderComponentRecord> = if !wo.components.is_empty() {
        wo.components.clone()
    } else if let Some(ops_wo) = ops.and_then(|o| o.work_order(&WorkOrderId::new(&wo.id)))
        && !ops_wo.reservations.is_empty()
    {
        ops_wo
            .reservations
            .iter()
            .map(|r| {
                let desc = item_by_id
                    .get(r.part_id.as_str())
                    .map(|i| {
                        if !i.name.trim().is_empty() {
                            i.name.clone()
                        } else {
                            i.id.as_str().to_string()
                        }
                    })
                    .unwrap_or_else(|| r.part_id.as_str().to_string());
                WorkOrderComponentRecord {
                    part_id: r.part_id.clone(),
                    description: desc,
                    qty_required: r.required_qty.value,
                    qty_issued: r.issued_qty,
                    unit: r.required_qty.unit,
                }
            })
            .collect()
    } else {
        build_wo_components_from_bom(db, company, &wo.item_id, wo.bom_id.as_deref(), wo.qty_ordered)?
    };

    let ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;

    // Collect incoming open PO supply per component at this plant (MasterStore + EventStore fallback).
    let master_pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    let mut incoming_qty_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut earliest_po_by_part: BTreeMap<String, (Option<NaiveDate>, String)> = BTreeMap::new();
    let mut seen_po_ids: BTreeSet<String> = BTreeSet::new();

    let mut record_open_po_supply = |part_key: &str, open_qty: Decimal, arrival: Option<NaiveDate>, po_id: &str| {
        if open_qty <= Decimal::ZERO {
            return;
        }
        *incoming_qty_by_part
            .entry(part_key.to_string())
            .or_insert(Decimal::ZERO) += open_qty;
        match earliest_po_by_part.get_mut(part_key) {
            None => {
                earliest_po_by_part.insert(part_key.to_string(), (arrival, po_id.to_string()));
            }
            Some((cur_date, cur_id)) => {
                let is_earlier = match (*cur_date, arrival) {
                    (None, Some(_)) => true,
                    (Some(c), Some(n)) => n < c || (n == c && po_id < cur_id.as_str()),
                    (None, None) => po_id < cur_id.as_str(),
                    (Some(_), None) => false,
                };
                if is_earlier {
                    *cur_date = arrival;
                    *cur_id = po_id.to_string();
                }
            }
        }
    };

    for po in &master_pos {
        seen_po_ids.insert(po.id.clone());
        if po.plant_id != wo.plant_id {
            continue;
        }
        if !matches!(
            po.status,
            PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
        ) {
            continue;
        }
        for line in &po.lines {
            if is_non_stock_po_line_category(&line.item_category) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            let arrival = line
                .vendor_confirmed_date
                .or(line.vendor_promise_date)
                .or(po.vendor_confirmed_date)
                .or(po.expected_date);
            record_open_po_supply(line.item_id.as_str(), open_qty, arrival, &po.id);
        }
    }

    // Also include any open EventStore-only POs that do not have a MasterStore record yet.
    if let Ok(po_events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    }) {
        let agg_ids: BTreeSet<String> = po_events.into_iter().map(|e| e.aggregate_id).collect();
        for po_id in agg_ids {
            if seen_po_ids.contains(&po_id) {
                continue;
            }
            if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db, company, &po_id)
                && po.plant == wo.plant_id
                && matches!(
                    po.status,
                    bomcad_procure::PoStatus::Approved | bomcad_procure::PoStatus::PartiallyReceived
                )
            {
                for line in &po.lines {
                    let open_qty = line.open_qty();
                    record_open_po_supply(
                        line.part_id.as_str(),
                        open_qty,
                        line.expected_delivery,
                        &po.id,
                    );
                }
            }
        }
    }

    let mut comp_rows = Vec::with_capacity(components.len());
    let mut missing_parts = Vec::new();
    for comp in &components {
        let remaining = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
        let is_non_inv = item_by_id.get(comp.part_id.as_str()).is_some_and(|it| {
            matches!(it.kind, ItemKind::Service | ItemKind::NonInventory)
        });
        let summary = ledger.summary_filtered(&comp.part_id, Some(&wo.plant_id), None);
        let wbs_avail = wo
            .wbs_id
            .as_ref()
            .and_then(|wbs| summary.q_stock_by_wbs.get(wbs).copied())
            .unwrap_or(Decimal::ZERO);
        let on_hand = summary.total_on_hand;
        let available = (summary.available + wbs_avail).max(Decimal::ZERO);
        let shortfall = if is_non_inv || remaining <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            (remaining - available).max(Decimal::ZERO)
        };
        let is_available = shortfall <= Decimal::ZERO;
        let status = if is_available {
            "available"
        } else if available > Decimal::ZERO {
            "partial"
        } else {
            "short"
        };
        let incoming_qty = incoming_qty_by_part
            .get(comp.part_id.as_str())
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (next_po_date, next_po_id) = match earliest_po_by_part.get(comp.part_id.as_str()) {
            Some((dt, pid)) => (*dt, Some(pid.clone())),
            None => (None, None),
        };
        let row = WorkOrderComponentAvailability {
            part_id: comp.part_id.as_str().to_string(),
            description: comp.description.clone(),
            unit: comp.unit.to_string(),
            qty_required: comp.qty_required.normalize().to_string(),
            qty_issued: comp.qty_issued.normalize().to_string(),
            qty_remaining: remaining.normalize().to_string(),
            on_hand: on_hand.normalize().to_string(),
            available: available.normalize().to_string(),
            shortfall: shortfall.normalize().to_string(),
            is_available,
            status: status.to_string(),
            incoming_qty: incoming_qty.normalize().to_string(),
            next_po_id,
            next_po_date,
        };
        if !is_available {
            missing_parts.push(row.clone());
        }
        comp_rows.push(row);
    }

    let missing_count = missing_parts.len();
    Ok(WorkOrderAvailabilityReport {
        work_order_id: wo.id.clone(),
        company: company.as_str().to_string(),
        plant_id: wo.plant_id.as_str().to_string(),
        status: wo.status.as_str().to_string(),
        all_available: missing_count == 0,
        missing_count,
        total_components: comp_rows.len(),
        components: comp_rows,
        missing_parts,
    })
}

fn load_wo_record_or_ops_snapshot(
    db: &TenantDb,
    ops: &OpsEngine,
    company: &CompanyCode,
    wo_id_str: &str,
) -> Result<(WorkOrderRecord, Option<u64>), ApiV2Err> {
    if let Some(stored) = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id_str))
        .map_err(map_erp_err_v2)?
    {
        if &stored.data.company != company {
            return Err(ApiV2Err::not_found(format!(
                "work order '{wo_id_str}' not found in company '{}'",
                company.as_str()
            )));
        }
        return Ok((stored.data, Some(stored.version)));
    }
    if let Some(order) = ops.work_order(&WorkOrderId::new(wo_id_str)) {
        if &order.company != company {
            return Err(ApiV2Err::not_found(format!(
                "work order '{wo_id_str}' not found in company '{}'",
                company.as_str()
            )));
        }
        let rec = WorkOrderRecord {
            id: order.id.0.clone(),
            company: order.company.clone(),
            plant_id: order.plant.clone(),
            item_id: order.part_id.clone(),
            revision: order.revision.clone(),
            qty_ordered: order.planned_qty.value,
            qty_completed: order.completed_qty,
            qty_scrapped: order.scrapped_qty,
            qty_remake: ops.qty_remake(&order.id),
            sales_order_id: None,
            wbs_id: order.wbs_id.clone(),
            bom_id: None,
            routing_id: Some(order.routing_id.as_str().to_string()),
            start_date: order.planned_start,
            due_date: order.planned_due,
            status: map_ops_wo_status_to_master(ops, order),
            cad_commit: order.git_commit.clone(),
            quoted_total: None,
            actual_material_cost: order.wip_material_cost,
            actual_labor_cost: order.wip_labor_cost,
            actual_overhead_cost: order.wip_machine_cost,
            actual_outside_cost: Decimal::ZERO,
            actual_scrap_cost: order.wip_scrapped_cost,
            priority: "normal".to_string(),
            is_rush: false,
            components: Vec::new(),
        };
        return Ok((rec, None));
    }
    Err(ApiV2Err::not_found(format!(
        "work order '{wo_id_str}' not found"
    )))
}

/// `GET /api/v2/tenants/{tenant}/ops/work-orders/{id}/availability`
///
/// Checks live `StockLedger` availability and earliest open PO arrivals for every component on
/// the work order (using explicit CO02 components, OpsEngine reservations, or BOM fallback).
async fn get_ops_work_order_availability(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<WorkOrderAvailabilityQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ops = hydrate_ops_engine(&db, &company, "v2-ops-availability")?;
    let (wo_rec, _) = load_wo_record_or_ops_snapshot(&db, &ops, &company, &wo_id_str)?;
    if !principal
        .actor
        .can_access_scope(&wo_rec.company, Some(&wo_rec.plant_id))
    {
        return Err(ApiV2Err::forbidden("work order is outside caller scope"));
    }

    let report = evaluate_work_order_availability(&db, &company, &wo_rec, Some(&ops))?;
    ok_v2(report)
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/release`
///
/// Runs a live ATP missing-parts check before releasing a `Planned` work order. Returns `422`
/// with structured `missing_parts` details if any component is short unless
/// `allow_missing_parts_override: true` is explicitly passed.
async fn post_ops_release_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ReleaseWorkOrderBody = if body.is_empty() {
        ReleaseWorkOrderBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(&wo_id_str);

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-release")?;
    let (mut wo_rec, master_ver_opt) =
        load_wo_record_or_ops_snapshot(&db, &ops, &company, &wo_id_str)?;
    enforce_tenant_write_any(
        &principal,
        &wo_rec.company,
        Some(&wo_rec.plant_id),
        &[Permission::ReleaseProduction, Permission::EditPlanningParams],
    )?;

    let ops_status = ops
        .work_order(&wo_id)
        .map(|o| map_ops_wo_status_to_master(&ops, o));
    let eff_status = ops_status.unwrap_or(wo_rec.status);
    if eff_status != MasterWorkOrderStatus::Planned || wo_rec.status != MasterWorkOrderStatus::Planned
    {
        let current = if eff_status != MasterWorkOrderStatus::Planned {
            eff_status
        } else {
            wo_rec.status
        };
        return Err(ApiV2Err::validation(format!(
            "Work order '{}' cannot be released because its current status is '{}'. Only planned work orders can be released.",
            wo_rec.id,
            current.as_str()
        )));
    }

    check_item_mmsta_block_db(&db, wo_rec.item_id.as_str(), wo_rec.plant_id.as_str(), "WO")?;

    let availability = evaluate_work_order_availability(&db, &company, &wo_rec, Some(&ops))?;
    if availability.missing_count > 0 && !req.allow_missing_parts_override {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "MISSING_PARTS",
            message: format!(
                "Cannot release work order '{}': {} component(s) are short of available stock. Receive incoming supply or confirm missing-parts override to release anyway.",
                wo_rec.id, availability.missing_count
            ),
            details: json!({
                "work_order_id": wo_rec.id,
                "all_available": false,
                "missing_count": availability.missing_count,
                "missing_parts": availability.missing_parts,
                "components": availability.components,
            }),
        });
    }

    let release_date = parse_date_opt(req.release_date.as_deref(), "release_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let _ = ensure_wo_in_ops_with_release(
        &db,
        &mut ops,
        &principal.actor,
        &company,
        &wo_id,
        None,
        false,
    )?;
    let out = ops
        .release_work_order(db.as_ref(), &principal.actor, &wo_id, release_date)
        .map_err(map_erp_err_v2)?;

    wo_rec.status = MasterWorkOrderStatus::Released;
    if let Some(ver) = master_ver_opt {
        db.with_writer_tx(|tx| {
            MasterStore::update(tx, &wo_rec, ver)?;
            Ok(())
        })
        .map_err(map_erp_err_v2)?;
    }

    let missing_parts_override = availability.missing_count > 0 && req.allow_missing_parts_override;
    let override_reason = req
        .override_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.released",
            "company": company.as_str(),
            "work_order_id": wo_rec.id,
            "release_date": release_date.to_string(),
            "missing_parts_override": missing_parts_override,
            "override_reason": override_reason,
            "actor": principal.actor.id,
        }),
    );

    let mut updated_availability = availability;
    updated_availability.status = MasterWorkOrderStatus::Released.as_str().to_string();

    ok_v2(json!({
        "work_order": out.order,
        "record": wo_rec,
        "availability": updated_availability,
        "missing_parts_override": missing_parts_override,
    }))
}

// ----------------------------------------------------------------------------
// 8.3 Procurement Atomic Execution: PO issue/expedite/receive/reschedule/cancel & PR->PO
// ----------------------------------------------------------------------------

fn sync_master_receipts_into_po(
    db: &TenantDb,
    po: &mut PurchaseOrder,
    master_rec: &PurchaseOrderRecord,
    actor_id: &str,
) -> Result<(), ApiV2Err> {
    if matches!(
        po.status,
        PoStatus::Cancelled | PoStatus::Closed | PoStatus::Received | PoStatus::Invoiced
    ) {
        return Ok(());
    }
    let mut sync_lines = Vec::new();
    for ml in &master_rec.lines {
        if ml.qty_received <= Decimal::ZERO {
            continue;
        }
        if let Some(pl) = po.lines.iter().find(|l| l.line_no == ml.line_no) {
            let delta = (ml.qty_received - pl.received_qty).min(pl.open_qty());
            if delta > Decimal::ZERO {
                sync_lines.push(GoodsReceiptLineInput {
                    po_line_no: pl.line_no,
                    quantity_received: delta,
                    lot_id: None,
                    storage_location: Some("MAIN".to_string()),
                });
            }
        }
    }
    if sync_lines.is_empty() {
        return Ok(());
    }
    let sync_actor = Actor::system_admin(actor_id);
    if po.status == PoStatus::Draft {
        po.approve(&sync_actor, db, "v2-procure-sync")
            .map_err(map_erp_err_v2)?;
    }
    let mut seq = po.receipts.len() + 1;
    let gr_id = loop {
        let cand = format!("GR-SYNC-{}-{seq:03}", po.id);
        if !po.receipts.iter().any(|r| r.gr_id == cand) {
            break cand;
        }
        seq += 1;
    };
    let _ = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id,
                receipt_date: Utc::now().date_naive(),
                delivery_note: Some("Synced prior receipt from Books/MasterStore".to_string()),
                fx_rate_to_functional: None,
                lines: sync_lines,
            },
            &sync_actor,
            db,
            "v2-procure-sync",
        )
        .map_err(map_erp_err_v2)?;
    Ok(())
}

pub(crate) fn ensure_po_in_event_store(
    db: &TenantDb,
    actor: &Actor,
    company: &CompanyCode,
    po_id: &str,
) -> Result<(PurchaseOrder, Option<PurchaseOrderRecord>), ApiV2Err> {
    let master_opt = db
        .with_reader(|conn| Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;

    if let Ok(mut po) = PurchaseOrder::replay_from_store_for_company(db, company, po_id) {
        if let Some(ref master_rec) = master_opt {
            if po.status == PoStatus::Draft
                && !matches!(
                    master_rec.status,
                    PurchaseOrderStatus::Draft | PurchaseOrderStatus::Cancelled
                )
            {
                let sync_actor = Actor::system_admin(&actor.id);
                let _ = po.approve(&sync_actor, db, "v2-procure-sync");
            }
            sync_master_receipts_into_po(db, &mut po, master_rec, &actor.id)?;
        }
        return Ok((po, master_opt));
    }

    let Some(rec) = master_opt.clone() else {
        return Err(ApiV2Err::not_found(format!(
            "purchase order '{po_id}' not found"
        )));
    };
    if &rec.company != company {
        return Err(ApiV2Err::not_found(format!(
            "purchase order '{po_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    Authorizer::check(actor, Permission::WriteDraft, company, Some(&rec.plant_id))
        .map_err(map_erp_err_v2)?;

    let lines: Vec<PoLine> = rec
        .lines
        .iter()
        .map(|l| PoLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: if l.description.trim().is_empty() {
                l.item_id.as_str().to_string()
            } else {
                l.description.clone()
            },
            ordered_qty: l.qty_ordered,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            unit_price: l.unit_cost,
            weight_kg_per_unit: None,
            wbs_id: l.wbs_id.clone(),
            expected_delivery: l
                .vendor_confirmed_date
                .or(l.vendor_promise_date)
                .or(rec.vendor_confirmed_date)
                .or(rec.expected_date),
        })
        .collect();
    let sync_actor = Actor::system_admin(&actor.id);
    let mut po = PurchaseOrder::draft(
        &rec.id,
        rec.company.clone(),
        rec.plant_id.clone(),
        rec.vendor_id.clone(),
        rec.currency,
        rec.currency,
        Decimal::ONE,
        None,
        lines,
        &sync_actor,
        db,
        "v2-procure",
    )
    .map_err(map_erp_err_v2)?;
    if rec.status != PurchaseOrderStatus::Draft {
        let _ = po.approve(&sync_actor, db, "v2-procure");
    }
    sync_master_receipts_into_po(db, &mut po, &rec, &actor.id)?;
    if rec.status == PurchaseOrderStatus::Cancelled
        && po.lines.iter().all(|l| l.received_qty.is_zero())
    {
        let _ = po.cancel(
            "Synced cancelled status from MasterStore",
            &sync_actor,
            db,
            "v2-procure-sync",
        );
    }
    Ok((po, master_opt))
}

#[derive(Debug, Deserialize)]
struct ReceivePoLineBody {
    po_line_no: u32,
    quantity_received: FlexDec,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default)]
    force_direct_expense: bool,
}

#[derive(Debug, Deserialize)]
struct ReceivePoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    receipt_id: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default = "default_sloc")]
    storage_location: String,
    #[serde(default)]
    delivery_note: Option<String>,
    #[serde(default)]
    force_direct_expense: bool,
    lines: Vec<ReceivePoLineBody>,
}

/// `POST /api/v2/tenants/{tenant}/procure/purchase-orders/{id}/receive`
///
/// Atomic SAP `101` Goods Receipt: posts FIFO inventory layer + `DR 1300 / CR 2110 GR/IR` via
/// [`LedgerService::post_movement`], records `po.received` via [`PurchaseOrder::receive_goods`],
/// and updates `MasterStore::PurchaseOrderRecord` line `qty_received` & `status` (zero 2× supply!).
async fn post_procure_receive_po(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, po_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &default_company, None, Permission::PostStock)?;

    let req: ReceivePoBody = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (scope_company, scope_plant, pre_master) =
        lookup_po_scope_readonly(&db, &company, &po_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    if let Some(ref m) = pre_master
        && matches!(
            m.status,
            PurchaseOrderStatus::Draft | PurchaseOrderStatus::Cancelled
        )
    {
        return Err(ApiV2Err::bad_request(
            "PO must be approved/issued before receiving goods",
        ));
    }

    let (mut po, master_opt) = ensure_po_in_event_store(&db, &principal.actor, &company, &po_id)?;
    enforce_tenant_write(&principal, &po.company, Some(&po.plant), Permission::PostStock)?;

    if matches!(
        po.status,
        bomcad_procure::PoStatus::Draft | bomcad_procure::PoStatus::Cancelled
    ) {
        let master_is_receivable = master_opt.as_ref().is_some_and(|m| {
            !matches!(
                m.status,
                PurchaseOrderStatus::Draft | PurchaseOrderStatus::Cancelled
            )
        });
        if po.status == bomcad_procure::PoStatus::Draft && master_is_receivable {
            let sync_actor = Actor::system_admin(&principal.actor.id);
            po.approve(&sync_actor, db.as_ref(), "v2-procure-sync")
                .map_err(map_erp_err_v2)?;
        } else {
            return Err(ApiV2Err::bad_request(
                "PO must be approved/issued before receiving goods",
            ));
        }
    }

    let receipt_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let gr_id = match req
        .receipt_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("GR-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("GR-{}-{seq:04}", receipt_date.format("%Y"))
        }
    };

    let mut gr_lines = Vec::with_capacity(req.lines.len());
    for l in &req.lines {
        gr_lines.push(GoodsReceiptLineInput {
            po_line_no: l.po_line_no,
            quantity_received: l.quantity_received.parse("quantity_received")?,
            lot_id: l.lot_id.clone().map(LotId::new),
            storage_location: Some(
                l.storage_location
                    .clone()
                    .unwrap_or_else(|| req.storage_location.clone()),
            ),
        });
    }

    // 1. Validate & record `po.received` in event store first (enforces open qty & idempotency).
    let (receipt, po_je) = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: gr_id.clone(),
                receipt_date,
                delivery_note: req.delivery_note,
                fx_rate_to_functional: None,
                lines: gr_lines,
            },
            &principal.actor,
            db.as_ref(),
            "v2-procure",
        )
        .map_err(map_erp_err_v2)?;

    // 2. Post matching `101` StockLedger receipt for stock lines, OR direct GL journal for
    //    non-stock/service lines (`DR 1310 WIP / CR 2110 GR/IR` + WO `actual_outside_cost` when
    //    assigned to a Work Order via `work_order_id` and not overridden to direct expense, else
    //    `DR expense_account / CR 2110 GR/IR`).
    let policy = build_tenant_ledger_policy(&db, &po.company, "v2-procure")?;
    let mut stock_event_ids = Vec::new();
    let mut journal_entries = Vec::new();
    let mut non_stock_gl_entries = Vec::new();
    let mut non_stock_receipts = Vec::new();
    let mut non_stock_expensed = false;
    let mut wo_outside_cost_deltas: BTreeMap<String, Decimal> = BTreeMap::new();
    let force_direct_by_line: BTreeMap<u32, bool> = req
        .lines
        .iter()
        .map(|l| (l.po_line_no, req.force_direct_expense || l.force_direct_expense))
        .collect();
    for gl in &receipt.lines {
        let master_line = master_opt.as_ref().and_then(|m| {
            m.lines
                .iter()
                .find(|ml| ml.line_no == gl.po_line_no)
                .or_else(|| m.lines.iter().find(|ml| ml.item_id == gl.part_id))
        });
        let category_lower = master_line
            .map(|ml| ml.item_category.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if is_non_stock_po_line_category(&category_lower) {
            non_stock_expensed = true;
            let force_direct = force_direct_by_line
                .get(&gl.po_line_no)
                .copied()
                .unwrap_or(req.force_direct_expense);
            let linked_wo_id: Option<String> = master_line
                .and_then(|ml| ml.work_order_id.as_deref())
                .or_else(|| {
                    master_opt
                        .as_ref()
                        .filter(|m| m.is_subcontract)
                        .and_then(|m| m.parent_wo_id.as_deref())
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let configured_expense = master_line
                .and_then(|ml| ml.expense_account.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let use_wip = linked_wo_id.is_some() && !force_direct;
            let debit_acct = if use_wip {
                accounts::INVENTORY_WIP
            } else {
                configured_expense.unwrap_or(if category_lower == "service" || category_lower == "d" {
                    accounts::OUTSIDE_SERVICES_EXPENSE
                } else {
                    accounts::OFFICE_SHOP_SUPPLIES
                })
            };
            let linked_pr_id = resolve_pr_id_for_po_line(&db, &po.company, &po.id, gl.po_line_no)?;
            let tx_amount =
                (gl.quantity_received * gl.unit_price).round_dp(po.currency.minor_units());
            let mut posted_je_id: Option<String> = None;
            if tx_amount > Decimal::ZERO {
                let dr_memo = if use_wip && let Some(ref wo_id) = linked_wo_id {
                    format!(
                        "Direct WO {} non-stock/service WIP receipt PO {} line {} ({})",
                        wo_id,
                        po.id,
                        gl.po_line_no,
                        gl.part_id.as_str()
                    )
                } else {
                    format!(
                        "Non-stock receipt PO {} line {} ({})",
                        po.id,
                        gl.po_line_no,
                        gl.part_id.as_str()
                    )
                };
                let mut dr_line = JournalLine::debit(debit_acct, tx_amount, po.currency, dr_memo)
                    .with_functional(po.functional_currency, po.fx_rate_to_functional);
                if let Some(wbs) = master_line
                    .and_then(|ml| ml.wbs_id.clone())
                    .or_else(|| gl.wbs_id.clone())
                {
                    dr_line.wbs = Some(wbs);
                }
                if let Some(cc) = master_line
                    .and_then(|ml| ml.cost_center.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    dr_line.cost_center = Some(CostCenter::new(cc));
                }
                let cr_line = JournalLine::credit(
                    accounts::GR_IR_CLEARING,
                    tx_amount,
                    po.currency,
                    format!(
                        "GR/IR clearing for non-stock PO {} line {}",
                        po.id, gl.po_line_no
                    ),
                )
                .with_functional(po.functional_currency, po.fx_rate_to_functional);
                let je_id = format!("JE-GR-NS-{}-L{}", gr_id, gl.po_line_no);
                let je = JournalEntry {
                    id: je_id.clone(),
                    company: po.company.clone(),
                    posting_date: receipt_date,
                    document_date: receipt_date,
                    period: FiscalPeriod::from_date(receipt_date),
                    reference: format!("GR:{gr_id}"),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![dr_line, cr_line],
                    posted_by: principal.actor.id.clone(),
                };
                append_journal_entries_to_db(
                    &db,
                    &principal.actor.id,
                    "v2-procure",
                    Some(&po.plant),
                    std::slice::from_ref(&je),
                )?;
                posted_je_id = Some(je_id);
                non_stock_gl_entries.push(je.clone());
                journal_entries.push(je);
                if use_wip && let Some(ref wo_id) = linked_wo_id {
                    *wo_outside_cost_deltas
                        .entry(wo_id.clone())
                        .or_insert(Decimal::ZERO) += tx_amount;
                }
            }
            let ns_receipt_payload = json!({
                "po_id": po.id,
                "pr_id": linked_pr_id,
                "gr_id": gr_id,
                "line_no": gl.po_line_no,
                "part_id": gl.part_id.as_str(),
                "description": master_line.map(|ml| ml.description.as_str()).unwrap_or(""),
                "work_order_id": linked_wo_id,
                "expense_account": debit_acct,
                "configured_expense_account": configured_expense,
                "cost_center": master_line.and_then(|ml| ml.cost_center.as_deref()),
                "qty_received": gl.quantity_received.normalize().to_string(),
                "unit_price": gl.unit_price.normalize().to_string(),
                "amount": tx_amount.normalize().to_string(),
                "currency": po.currency.as_str(),
                "journal_entry_id": posted_je_id,
                "receipt_date": receipt_date.to_string(),
                "received_by": principal.actor.id,
            });
            let ns_agg_id = linked_pr_id.as_deref().unwrap_or(&po.id);
            let ns_ev = EventEnvelope::new(
                po.company.clone(),
                Some(po.plant.clone()),
                &principal.actor.id,
                "v2-procure",
                "procure_non_stock_pr",
                ns_agg_id,
                "procure.non_stock_received",
                ns_receipt_payload.clone(),
            );
            db.append(&[ns_ev]).map_err(map_erp_err_v2)?;
            non_stock_receipts.push(ns_receipt_payload);
            continue;
        }

        let bucket = match &gl.wbs_id {
            Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
            None => StockBucket::Unrestricted,
        };
        let mvt = MovementRequest {
            movement_type: MovementType::GoodsReceiptPo,
            company: po.company.clone(),
            plant: po.plant.clone(),
            storage_location: StorageLocation::new(
                gl.storage_location
                    .as_deref()
                    .unwrap_or(&req.storage_location),
            ),
            part_id: gl.part_id.clone(),
            qty: Qty::new(gl.quantity_received, gl.unit),
            posting_date: receipt_date,
            occurred_at: None,
            bucket,
            dest_plant: None,
            dest_storage_location: None,
            dest_bucket: None,
            unit_cost: Some(gl.unit_price),
            currency: Some(po.currency),
            fx_rate: Some(po.fx_rate_to_functional),
            lot_id: gl.lot_id.clone(),
            serial_no: None,
            reference: format!("GR:{gr_id}"),
            order_id: Some(po.id.clone()),
            planned_qty: None,
            wbs_id: gl.wbs_id.clone(),
            cost_center: None,
            partner_company: None,
            source_plant: None,
            source_storage_location: None,
            consume_reservation: false,
            reason: Some(format!("PO {} line {} goods receipt", po.id, gl.po_line_no)),
            git_commit: None,
            correlation_id: None,
            reverses_event_id: None,
            service_fee_total: None,
            dest_inventory_class: None,
            target_layer_id: None,
        };
        let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
            .map_err(map_erp_err_v2)?;
        stock_event_ids.push(res.stock_event_id);
        if let Some(je) = res.journal_entry {
            journal_entries.push(je);
        }
    }

    // 3. Mirror updated `qty_received` & `status` to MasterStore::PurchaseOrderRecord atomically!
    let master_status = match po.status {
        bomcad_procure::PoStatus::Draft => PurchaseOrderStatus::Draft,
        bomcad_procure::PoStatus::Approved => PurchaseOrderStatus::Issued,
        bomcad_procure::PoStatus::PartiallyReceived => PurchaseOrderStatus::PartiallyReceived,
        bomcad_procure::PoStatus::Received | bomcad_procure::PoStatus::Invoiced => {
            PurchaseOrderStatus::Received
        }
        bomcad_procure::PoStatus::Closed => PurchaseOrderStatus::Closed,
        bomcad_procure::PoStatus::Cancelled => PurchaseOrderStatus::Cancelled,
    };
    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
            for pl in &mut stored.data.lines {
                if let Some(updated_line) = po.lines.iter().find(|l| l.line_no == pl.line_no) {
                    pl.qty_received = pl.qty_received.max(updated_line.received_qty);
                }
            }
            let all_received = !stored.data.lines.is_empty()
                && stored
                    .data
                    .lines
                    .iter()
                    .all(|l| l.qty_received >= l.qty_ordered);
            let any_received = stored
                .data
                .lines
                .iter()
                .any(|l| l.qty_received > Decimal::ZERO);
            stored.data.status = if all_received {
                PurchaseOrderStatus::Received
            } else if any_received {
                PurchaseOrderStatus::PartiallyReceived
            } else {
                master_status
            };
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        for (wo_id, outside_delta) in &wo_outside_cost_deltas {
            if let Some(mut wo_stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)?
                && wo_stored.data.company == po.company
            {
                wo_stored.data.actual_outside_cost += *outside_delta;
                let _ = MasterStore::update(tx, &wo_stored.data, wo_stored.version);
            }
        }
        Ok(())
    });

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.received",
            "company": company.as_str(),
            "po_id": po.id,
            "gr_id": gr_id,
            "status": master_status,
            "non_stock_expensed": non_stock_expensed,
            "actor": principal.actor.id,
        }),
    );

    let wo_wip_charged: BTreeMap<String, String> = wo_outside_cost_deltas
        .iter()
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect();

    created_v2(json!({
        "purchase_order": po,
        "receipt": receipt,
        "stock_event_ids": stock_event_ids,
        "journal_entries": journal_entries,
        "non_stock_gl_entries": non_stock_gl_entries,
        "non_stock_receipts": non_stock_receipts,
        "gr_ir_preview_journal": po_je,
        "non_stock_expensed": non_stock_expensed,
        "work_order_wip_charged": wo_wip_charged,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct IssuePoBody {
    #[serde(default)]
    company: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/procure/purchase-orders/{id}/issue`
///
/// Transitions a `Draft` Purchase Order to `Issued` (`Approved` in EventStore) so shortage/draft
/// purchase orders immediately enter live MD04 MRP supply.
async fn post_procure_issue_po(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, po_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: IssuePoBody = if body.is_empty() {
        IssuePoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(&db, &company, &po_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::ApprovePo,
    )?;

    let (mut po, master_opt) = ensure_po_in_event_store(&db, &principal.actor, &company, &po_id)?;
    enforce_tenant_write(&principal, &po.company, Some(&po.plant), Permission::ApprovePo)?;

    let master_is_draft = master_opt
        .as_ref()
        .map(|m| m.status == PurchaseOrderStatus::Draft)
        .unwrap_or(false);
    let event_is_draft = po.status == bomcad_procure::PoStatus::Draft;
    if !master_is_draft && !event_is_draft {
        let cur = master_opt
            .as_ref()
            .map(|m| m.status.as_str())
            .unwrap_or("issued");
        return Err(ApiV2Err::validation(format!(
            "Purchase order '{}' cannot be issued from status '{}' — only draft purchase orders can be issued.",
            po.id, cur
        )));
    }

    // Enforce SAP MMSTA purchasing blocks (`01`/`04`) on all stock lines before issuing.
    if let Some(ref mpo) = master_opt {
        for ml in &mpo.lines {
            if !is_non_stock_po_line_category(&ml.item_category) {
                check_item_mmsta_block_db(&db, ml.item_id.as_str(), mpo.plant_id.as_str(), "PO")?;
            }
        }
    } else {
        for pl in &po.lines {
            check_item_mmsta_block_db(&db, pl.part_id.as_str(), po.plant.as_str(), "PO")?;
        }
    }

    if event_is_draft {
        po.approve(&principal.actor, db.as_ref(), "v2-procure")
            .map_err(map_erp_err_v2)?;
    }

    let updated_master = db
        .with_writer_tx(|tx| {
            if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
                stored.data.status = PurchaseOrderStatus::Issued;
                MasterStore::update(tx, &stored.data, stored.version)?;
                return Ok(Some(stored.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.issued",
            "company": company.as_str(),
            "po_id": po.id,
            "status": "issued",
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "purchase_order": po,
        "record": updated_master,
        "status": "issued",
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ExpeditePoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    required_date: Option<String>,
    #[serde(default, alias = "confirmed_date", alias = "expected_date")]
    vendor_confirmed_date: Option<String>,
    #[serde(default, alias = "status")]
    vendor_ack_status: Option<String>,
    #[serde(default)]
    carrier: Option<String>,
    #[serde(default, alias = "tracking_no")]
    tracking_number: Option<String>,
    #[serde(default, alias = "reason")]
    note: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/procure/purchase-orders/{id}/expedite`
///
/// Tracks vendor confirmation / expedite dates, acknowledgment status
/// (`unconfirmed | confirmed | expedited | in_transit | at_risk`), carrier/tracking metadata,
/// updates open line `vendor_promise_date`, and appends a timestamped [`PoExpediteNoteRecord`].
async fn post_procure_expedite_po(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, po_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ExpeditePoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(&db, &company, &po_id)?;
    enforce_tenant_write_any(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        &[
            Permission::ApprovePo,
            Permission::ManageProcurementMaster,
            Permission::EditPlanningParams,
        ],
    )?;

    let (mut po, _) = ensure_po_in_event_store(&db, &principal.actor, &company, &po_id)?;
    enforce_tenant_write_any(
        &principal,
        &po.company,
        Some(&po.plant),
        &[
            Permission::ApprovePo,
            Permission::ManageProcurementMaster,
            Permission::EditPlanningParams,
        ],
    )?;

    if matches!(
        po.status,
        bomcad_procure::PoStatus::Closed | bomcad_procure::PoStatus::Cancelled
    ) {
        return Err(ApiV2Err::validation(format!(
            "Purchase order '{}' cannot be expedited because it is already closed or cancelled.",
            po.id
        )));
    }

    let required_dt = parse_date_opt(req.required_date.as_deref(), "required_date")?;
    let confirmed_dt =
        parse_date_opt(req.vendor_confirmed_date.as_deref(), "vendor_confirmed_date")?;
    let ack_status = match req
        .vendor_ack_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let norm = raw.to_ascii_lowercase();
            if !matches!(
                norm.as_str(),
                "unconfirmed"
                    | "confirmed"
                    | "expedited"
                    | "expedite_requested"
                    | "in_transit"
                    | "at_risk"
            ) {
                return Err(ApiV2Err::validation(format!(
                    "Invalid vendor acknowledgment status '{raw}'. Expected one of: unconfirmed, confirmed, expedited, expedite_requested, in_transit, at_risk."
                )));
            }
            Some(norm)
        }
        None => None,
    };

    if let Some(conf_dt) = confirmed_dt
        && po.lines.iter().any(|l| l.open_qty() > Decimal::ZERO)
    {
        let resched_reason = req
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Vendor expedite confirmation")
            .to_string();
        po.reschedule_all_lines(
            conf_dt,
            resched_reason,
            &principal.actor,
            db.as_ref(),
            "v2-procure",
        )
        .map_err(map_erp_err_v2)?;
    }

    let author = if !principal.display_name.trim().is_empty() {
        principal.display_name.trim().to_string()
    } else {
        principal.actor.id.clone()
    };

    let (updated_master, created_note) = db
        .with_writer_tx(|tx| {
            let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? else {
                return Ok((None, None));
            };
            if let Some(req_dt) = required_dt {
                stored.data.required_date = Some(req_dt);
                for line in &mut stored.data.lines {
                    if line.qty_ordered > line.qty_received {
                        line.required_date = Some(req_dt);
                    }
                }
            }
            if let Some(conf_dt) = confirmed_dt {
                stored.data.vendor_confirmed_date = Some(conf_dt);
                stored.data.expected_date = Some(conf_dt);
                for line in &mut stored.data.lines {
                    if line.qty_ordered > line.qty_received {
                        line.vendor_promise_date = Some(conf_dt);
                        line.vendor_confirmed_date = Some(conf_dt);
                    }
                }
            }
            if let Some(ref ack) = ack_status {
                stored.data.vendor_ack_status = Some(ack.clone());
            }
            if let Some(ref c) = req.carrier {
                let trimmed = c.trim();
                stored.data.carrier = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
            if let Some(ref t) = req.tracking_number {
                let trimmed = t.trim();
                stored.data.tracking_number = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }

            let note_text = req
                .note
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    let mut parts = Vec::new();
                    if let Some(ref st) = ack_status {
                        parts.push(format!("Status: {st}"));
                    }
                    if let Some(dt) = confirmed_dt {
                        parts.push(format!("Vendor confirmed date: {dt}"));
                    }
                    if let Some(dt) = required_dt {
                        parts.push(format!("Required date: {dt}"));
                    }
                    if let Some(ref c) = stored.data.carrier {
                        parts.push(format!("Carrier: {c}"));
                    }
                    if let Some(ref t) = stored.data.tracking_number {
                        parts.push(format!("Tracking: {t}"));
                    }
                    if parts.is_empty() {
                        "Expedite update recorded".to_string()
                    } else {
                        parts.join(" · ")
                    }
                });
            let note_seq = stored.data.expedite_notes.len() + 1;
            let exp_note = PoExpediteNoteRecord {
                id: format!("EXP-{}-{note_seq:03}", stored.data.id),
                created_at: Utc::now().to_rfc3339(),
                author: author.clone(),
                note: note_text,
                confirmed_date: confirmed_dt,
                status: ack_status.clone(),
            };
            stored.data.expedite_notes.push(exp_note.clone());
            MasterStore::update(tx, &stored.data, stored.version)?;
            Ok((Some(stored.data), Some(exp_note)))
        })
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.expedited",
            "company": company.as_str(),
            "po_id": po.id,
            "vendor_confirmed_date": confirmed_dt.map(|d| d.to_string()),
            "vendor_ack_status": ack_status,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "purchase_order": po,
        "record": updated_master,
        "expedite_note": created_note,
    }))
}

async fn post_procure_reschedule_po(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, po_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RescheduleBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(&db, &company, &po_id)?;
    enforce_tenant_write_any(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        &[
            Permission::ApprovePo,
            Permission::ManageProcurementMaster,
            Permission::EditPlanningParams,
        ],
    )?;

    let (mut po, _) = ensure_po_in_event_store(&db, &principal.actor, &company, &po_id)?;
    enforce_tenant_write_any(
        &principal,
        &po.company,
        Some(&po.plant),
        &[
            Permission::ApprovePo,
            Permission::ManageProcurementMaster,
            Permission::EditPlanningParams,
        ],
    )?;

    let new_date = parse_date_opt(
        req.expected_date.as_deref().or(req.due_date.as_deref()),
        "expected_date",
    )?
    .ok_or_else(|| ApiV2Err::validation("expected_date or due_date is required"))?;
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Rescheduled via API")
        .to_string();

    po.reschedule_all_lines(new_date, reason, &principal.actor, db.as_ref(), "v2-procure")
        .map_err(map_erp_err_v2)?;

    let updated_master = db
        .with_writer_tx(|tx| {
            if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
                stored.data.expected_date = Some(new_date);
                stored.data.vendor_confirmed_date = Some(new_date);
                for line in &mut stored.data.lines {
                    if line.qty_ordered > line.qty_received {
                        line.vendor_promise_date = Some(new_date);
                        line.vendor_confirmed_date = Some(new_date);
                    }
                }
                MasterStore::update(tx, &stored.data, stored.version)?;
                return Ok(Some(stored.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.rescheduled",
            "company": company.as_str(),
            "po_id": po.id,
            "expected_date": new_date.to_string(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "purchase_order": po, "record": updated_master }))
}

async fn post_procure_cancel_po(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, po_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CancelBody = if body.is_empty() {
        CancelBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(&db, &company, &po_id)?;
    enforce_tenant_write(
        &principal,
        &scope_company,
        scope_plant.as_ref(),
        Permission::ApprovePo,
    )?;

    let (mut po, _) = ensure_po_in_event_store(&db, &principal.actor, &company, &po_id)?;
    enforce_tenant_write(&principal, &po.company, Some(&po.plant), Permission::ApprovePo)?;

    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancelled via API")
        .to_string();
    po.cancel(reason, &principal.actor, db.as_ref(), "v2-procure")
        .map_err(map_erp_err_v2)?;

    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
            stored.data.status = PurchaseOrderStatus::Cancelled;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.cancelled",
            "company": company.as_str(),
            "po_id": po.id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "purchase_order": po }))
}

#[derive(Debug, Deserialize)]
struct CreatePoLineInput {
    #[serde(default)]
    line_no: Option<u32>,
    #[serde(alias = "part_id")]
    item_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(alias = "unit_price")]
    unit_cost: FlexDec,
    #[serde(default = "default_unit_ea")]
    unit: String,
    #[serde(alias = "ordered_qty", alias = "qty")]
    qty_ordered: FlexDec,
    #[serde(default)]
    require_mtr_cert: bool,
    #[serde(default)]
    item_category: Option<String>,
    #[serde(default)]
    expense_account: Option<String>,
    #[serde(default)]
    cost_center: Option<String>,
    #[serde(default)]
    vendor_promise_date: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    required_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreatePoBody {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "plant")]
    plant_id: Option<String>,
    vendor_id: String,
    #[serde(default)]
    order_date: Option<String>,
    #[serde(default)]
    expected_date: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    is_subcontract: bool,
    #[serde(default)]
    parent_wo_id: Option<String>,
    lines: Vec<CreatePoLineInput>,
}

/// `POST /api/v2/tenants/{tenant}/procure/purchase-orders`
///
/// Creates a native Purchase Order (Draft or Issued), enforcing SAP `MMSTA` blocks (`01`/`04`)
/// on stock lines, deriving currency from request -> vendor -> company, and syncing both
/// `MasterStore` and `EventStore`.
async fn post_procure_create_po(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreatePoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req
        .plant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    let status_norm = req
        .status
        .as_deref()
        .map(str::trim)
        .unwrap_or("issued")
        .to_ascii_lowercase();
    let is_draft = status_norm == "draft";
    if is_draft {
        enforce_tenant_write_any(
            &principal,
            &company,
            Some(&plant),
            &[
                Permission::ApprovePo,
                Permission::ManageProcurementMaster,
                Permission::EditPlanningParams,
            ],
        )?;
    } else {
        enforce_tenant_write(&principal, &company, Some(&plant), Permission::ApprovePo)?;
    }

    let vendor_trim = req.vendor_id.trim();
    if vendor_trim.is_empty() {
        return Err(ApiV2Err::validation("vendor_id must not be empty"));
    }
    if req.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "purchase order must contain at least one line",
        ));
    }
    let vendor_id = VendorId::new(vendor_trim);
    let functional_currency = company_currency(&db, &company)?;
    let vendor_currency = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<VendorRecord>(conn, vendor_id.as_str())?
                && s.data.company == company
            {
                return Ok(Some(s.data.currency));
            }
            if let Some(s) = MasterStore::get_by_code::<VendorRecord>(
                conn,
                company.as_str(),
                vendor_id.as_str(),
            )? {
                return Ok(Some(s.data.currency));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;
    let po_currency = match req
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => Currency::new(code).map_err(map_erp_err_v2)?,
        None => vendor_currency.unwrap_or(functional_currency),
    };

    let order_date = parse_date_opt(req.order_date.as_deref(), "order_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let expected_date = parse_date_opt(req.expected_date.as_deref(), "expected_date")?;
    let po_id = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(explicit) => explicit.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("PO-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("PO-{}-{seq:04}", order_date.format("%Y"))
        }
    };

    let mut po_lines = Vec::with_capacity(req.lines.len());
    let mut master_lines = Vec::with_capacity(req.lines.len());
    for (idx, line) in req.lines.iter().enumerate() {
        let item_trim = line.item_id.trim();
        let cat = line
            .item_category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "stock".to_string());
        let is_non_stock = is_non_stock_po_line_category(&cat);
        if !is_non_stock {
            if item_trim.is_empty() {
                return Err(ApiV2Err::validation(format!(
                    "stock PO line {} must specify an item_id",
                    idx + 1
                )));
            }
            check_item_mmsta_block_db(&db, item_trim, plant.as_str(), "PO")?;
        }
        let qty_ordered = line.qty_ordered.parse("qty_ordered")?;
        if qty_ordered <= Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "PO line {} qty_ordered must be positive",
                idx + 1
            )));
        }
        let unit_cost = line.unit_cost.parse("unit_cost")?;
        if unit_cost < Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "PO line {} unit_cost cannot be negative",
                idx + 1
            )));
        }
        let unit = Unit::parse(&line.unit).map_err(map_erp_err_v2)?;
        let line_no = line.line_no.unwrap_or(((idx + 1) * 10) as u32);
        let promise_dt =
            parse_date_opt(line.vendor_promise_date.as_deref(), "vendor_promise_date")?;
        let req_dt = parse_date_opt(line.required_date.as_deref(), "required_date")?;
        let part_id = PartId::new(if item_trim.is_empty() {
            "NON-STOCK"
        } else {
            item_trim
        });
        let desc = line
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| part_id.as_str().to_string());
        let wbs_id = line
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new);

        po_lines.push(PoLine {
            line_no,
            part_id: part_id.clone(),
            description: desc.clone(),
            ordered_qty: qty_ordered,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit,
            unit_price: unit_cost,
            weight_kg_per_unit: None,
            wbs_id: wbs_id.clone(),
            expected_delivery: promise_dt.or(expected_date),
        });
        master_lines.push(PoLineRecord {
            line_no,
            item_id: part_id,
            description: desc,
            unit_cost,
            unit,
            qty_ordered,
            qty_received: Decimal::ZERO,
            require_mtr_cert: line.require_mtr_cert,
            item_category: cat,
            expense_account: line
                .expense_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            cost_center: line
                .cost_center
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            vendor_promise_date: promise_dt.or(expected_date),
            work_order_id: line
                .work_order_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            wbs_id,
            required_date: req_dt,
            vendor_confirmed_date: None,
        });
    }

    let mut po = PurchaseOrder::draft(
        &po_id,
        company.clone(),
        plant.clone(),
        vendor_id.clone(),
        po_currency,
        functional_currency,
        Decimal::ONE,
        None,
        po_lines,
        &principal.actor,
        db.as_ref(),
        "v2-procure",
    )
    .map_err(map_erp_err_v2)?;
    if !is_draft {
        po.approve(&principal.actor, db.as_ref(), "v2-procure")
            .map_err(map_erp_err_v2)?;
    }

    let master_po = PurchaseOrderRecord {
        id: po_id.clone(),
        company: company.clone(),
        plant_id: plant,
        vendor_id,
        order_date,
        expected_date,
        currency: po_currency,
        is_subcontract: req.is_subcontract,
        parent_wo_id: req
            .parent_wo_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        status: if is_draft {
            PurchaseOrderStatus::Draft
        } else {
            PurchaseOrderStatus::Issued
        },
        lines: master_lines,
        landed_cost_charges: Vec::new(),
        required_date: expected_date,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };
    db.with_writer_tx(|tx| MasterStore::create(tx, &master_po))
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.created",
            "company": company.as_str(),
            "po_id": po_id,
            "status": master_po.status.as_str(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "purchase_order": po,
        "record": master_po,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct PatchPoLineBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "unit_price")]
    unit_cost: Option<FlexDec>,
    #[serde(default, alias = "ordered_qty", alias = "qty")]
    qty_ordered: Option<FlexDec>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    cost_center: Option<String>,
    #[serde(default)]
    expense_account: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

/// `PATCH /api/v2/tenants/{tenant}/procure/purchase-orders/{id}/lines/{line_no}`
///
/// Updates `unit_cost`, `qty_ordered`, `description`, `cost_center`, `expense_account`, or
/// `work_order_id` on an open (`Draft`, `Issued`, or `PartiallyReceived` with zero receipts on
/// that line for price edits) PO line, syncing both `EventStore` and `MasterStore`.
async fn patch_procure_po_line(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, po_id, line_no)): AxumPath<(String, String, u32)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: PatchPoLineBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, &po_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("purchase order '{po_id}' not found")))?;
    if stored.data.company != company {
        return Err(ApiV2Err::not_found(format!(
            "purchase order '{po_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    if stored.data.status == PurchaseOrderStatus::Draft {
        enforce_tenant_write_any(
            &principal,
            &company,
            Some(&stored.data.plant_id),
            &[
                Permission::ApprovePo,
                Permission::ManageProcurementMaster,
                Permission::EditPlanningParams,
            ],
        )?;
    } else {
        enforce_tenant_write(
            &principal,
            &company,
            Some(&stored.data.plant_id),
            Permission::ApprovePo,
        )?;
    }

    if matches!(
        stored.data.status,
        PurchaseOrderStatus::Received | PurchaseOrderStatus::Closed | PurchaseOrderStatus::Cancelled
    ) {
        return Err(ApiV2Err::validation(format!(
            "Purchase order '{}' cannot be edited because its status is '{}'.",
            po_id,
            stored.data.status.as_str()
        )));
    }

    let existing_line = stored
        .data
        .lines
        .iter()
        .find(|l| l.line_no == line_no)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Line {line_no} not found on purchase order '{po_id}'"
            ))
        })?;

    let next_unit_cost = match &req.unit_cost {
        Some(v) => {
            let parsed = v.parse("unit_cost")?;
            if parsed < Decimal::ZERO {
                return Err(ApiV2Err::validation("unit_cost cannot be negative"));
            }
            if existing_line.qty_received > Decimal::ZERO && parsed != existing_line.unit_cost {
                return Err(ApiV2Err::validation(format!(
                    "PO '{}' line {} already has goods receipts ({} received); unit_cost cannot be changed retroactively.",
                    po_id, line_no, existing_line.qty_received
                )));
            }
            Some(parsed)
        }
        None => None,
    };
    let next_qty_ordered = match &req.qty_ordered {
        Some(v) => {
            let parsed = v.parse("qty_ordered")?;
            if parsed <= Decimal::ZERO {
                return Err(ApiV2Err::validation("qty_ordered must be positive"));
            }
            if parsed < existing_line.qty_received {
                return Err(ApiV2Err::validation(format!(
                    "qty_ordered ({parsed}) cannot be less than already received quantity ({}) on PO '{}' line {}.",
                    existing_line.qty_received, po_id, line_no
                )));
            }
            Some(parsed)
        }
        None => None,
    };
    let next_description = req
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if next_unit_cost.is_none()
        && next_qty_ordered.is_none()
        && next_description.is_none()
        && req.cost_center.is_none()
        && req.expense_account.is_none()
        && req.work_order_id.is_none()
    {
        return Err(ApiV2Err::validation(
            "provide at least one line field to update (unit_cost, qty_ordered, description, cost_center, expense_account, or work_order_id)",
        ));
    }

    let (mut po, _) = ensure_po_in_event_store(&db, &principal.actor, &company, &po_id)?;
    if next_unit_cost.is_some() || next_qty_ordered.is_some() || next_description.is_some() {
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("PO line updated before receipt")
            .to_string();
        po.update(
            PurchaseOrderUpdate {
                line_updates: vec![PoLineUpdate {
                    line_no,
                    ordered_qty: next_qty_ordered,
                    unit_price: next_unit_cost,
                    expected_delivery: None,
                    description: next_description.clone(),
                    wbs_id: None,
                }],
                add_lines: Vec::new(),
                remove_line_nos: Vec::new(),
                fx_rate_to_functional: None,
                reason,
            },
            &principal.actor,
            db.as_ref(),
            "v2-procure",
        )
        .map_err(map_erp_err_v2)?;
    }

    let (updated_master, updated_line) = db
        .with_writer_tx(|tx| {
            let mut cur = MasterStore::get::<PurchaseOrderRecord>(tx, &po_id)?
                .ok_or_else(|| bomcad_erp_core::ErpError::NotFound(format!("PO '{po_id}'")))?;
            let line = cur
                .data
                .lines
                .iter_mut()
                .find(|l| l.line_no == line_no)
                .ok_or_else(|| {
                    bomcad_erp_core::ErpError::NotFound(format!("PO '{po_id}' line {line_no}"))
                })?;
            if let Some(uc) = next_unit_cost {
                line.unit_cost = uc;
            }
            if let Some(q) = next_qty_ordered {
                line.qty_ordered = q;
            }
            if let Some(ref desc) = next_description {
                line.description = desc.clone();
            }
            if let Some(ref cc) = req.cost_center {
                let t = cc.trim();
                line.cost_center = (!t.is_empty()).then(|| t.to_string());
            }
            if let Some(ref ea) = req.expense_account {
                let t = ea.trim();
                line.expense_account = (!t.is_empty()).then(|| t.to_string());
            }
            if let Some(ref wo) = req.work_order_id {
                let t = wo.trim();
                line.work_order_id = (!t.is_empty()).then(|| t.to_string());
            }
            let updated_line_clone = line.clone();
            MasterStore::update(tx, &cur.data, cur.version)?;
            Ok((cur.data, updated_line_clone))
        })
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "po.line_updated",
            "company": company.as_str(),
            "po_id": po_id,
            "line_no": line_no,
            "unit_cost": updated_line.unit_cost.to_string(),
            "qty_ordered": updated_line.qty_ordered.to_string(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "purchase_order": po,
        "record": updated_master,
        "line": updated_line,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ConvertRequisitionsBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    requisition_ids: Vec<String>,
    #[serde(default)]
    vendor_id: Option<String>,
    #[serde(default)]
    order_date: Option<String>,
    #[serde(default)]
    expected_date: Option<String>,
    #[serde(default)]
    currency: Option<String>,
}

async fn convert_requisitions_to_po_inner(
    state: Arc<V2State>,
    tenant: String,
    headers: HeaderMap,
    req: ConvertRequisitionsBody,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    if req.requisition_ids.is_empty() {
        return Err(ApiV2Err::validation(
            "requisition_ids must contain at least one requisition",
        ));
    }

    let mut req_records = Vec::new();
    for rid in &req.requisition_ids {
        let stored = db
            .with_reader(|conn| MasterStore::get::<PurchaseRequisitionRecord>(conn, rid.trim()))
            .map_err(map_erp_err_v2)?
            .ok_or_else(|| ApiV2Err::not_found(format!("requisition '{rid}' not found")))?;
        if stored.data.company != company {
            return Err(ApiV2Err::not_found(format!(
                "requisition '{rid}' not found in company '{}'",
                company.as_str()
            )));
        }
        if matches!(
            stored.data.status,
            PurchaseRequisitionStatus::Converted | PurchaseRequisitionStatus::Cancelled
        ) {
            return Err(ApiV2Err::conflict(format!(
                "requisition '{rid}' is already {:?}",
                stored.data.status
            )));
        }
        req_records.push(stored);
    }

    let plant = req_records[0].data.plant_id.clone();
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::ApprovePo)?;

    // Enforce SAP MMSTA purchasing blocks (`01`/`04`) on stock requisitions and block conversion
    // if a linked one-time vendor request is still pending approval.
    let otv_map = load_one_time_vendor_requests(&db, &company)?;
    let ns_meta_map = load_non_stock_pr_meta_map(&db, &company)?;
    for stored in &req_records {
        let pr = &stored.data;
        if let Some(pending_otv) =
            find_pending_otv_for_pr(&otv_map, &pr.id, ns_meta_map.get(&pr.id))
        {
            return Err(ApiV2Err::validation(format!(
                "Requisition '{}' cannot be converted to a purchase order while one-time vendor request '{}' ({}) is still pending approval.",
                pr.id, pending_otv.id, pending_otv.vendor_name
            )));
        }
        if !is_non_stock_po_line_category(&pr.item_category) {
            check_item_mmsta_block_db(&db, pr.item_id.as_str(), pr.plant_id.as_str(), "PO")?;
        }
    }

    let vendor_id = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new)
        .or_else(|| req_records.iter().find_map(|r| r.data.preferred_vendor_id.clone()))
        .ok_or_else(|| {
            ApiV2Err::validation("vendor_id is required when requisitions have no preferred_vendor_id")
        })?;

    let order_date =
        parse_date_opt(req.order_date.as_deref(), "order_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let expected_date = parse_date_opt(req.expected_date.as_deref(), "expected_date")?
        .or_else(|| req_records.iter().map(|r| r.data.needed_date).min())
        .unwrap_or(order_date + chrono::Duration::days(14));

    let functional_currency = company_currency(&db, &company)?;
    let req_or_pr_currency_str = req
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            req_records.iter().find_map(|r| {
                r.data
                    .currency
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        });
    let vendor_currency = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<VendorRecord>(conn, vendor_id.as_str())?
                && s.data.company == company
            {
                return Ok(Some(s.data.currency));
            }
            if let Some(s) = MasterStore::get_by_code::<VendorRecord>(
                conn,
                company.as_str(),
                vendor_id.as_str(),
            )? {
                return Ok(Some(s.data.currency));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;
    let currency = match req_or_pr_currency_str {
        Some(code) => Currency::new(code).map_err(map_erp_err_v2)?,
        None => vendor_currency.unwrap_or(functional_currency),
    };

    let po_seq = db
        .next_sequence(&format!("PO-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let po_id = format!("PO-{}-{po_seq:04}", order_date.format("%Y"));

    let mut po_lines = Vec::with_capacity(req_records.len());
    let mut master_lines = Vec::with_capacity(req_records.len());
    let mut pr_conversion_events = Vec::new();
    for (idx, stored) in req_records.iter().enumerate() {
        let pr = &stored.data;
        let ns_meta = ns_meta_map.get(&pr.id);
        let item_opt = db
            .with_reader(|conn| Ok(MasterStore::get::<ItemRecord>(conn, pr.item_id.as_str())?.map(|s| s.data)))
            .map_err(map_erp_err_v2)?;
        let is_non_stock =
            is_non_stock_po_line_category(&pr.item_category) || ns_meta.is_some();
        let unit_cost = pr
            .estimated_unit_cost
            .filter(|c| *c >= Decimal::ZERO)
            .or_else(|| {
                if !is_non_stock {
                    item_opt.as_ref().map(|i| i.standard_unit_cost_6dp)
                } else {
                    item_opt
                        .as_ref()
                        .map(|i| i.standard_unit_cost_6dp)
                        .filter(|c| *c > Decimal::ZERO)
                }
            })
            .unwrap_or(Decimal::ZERO);
        let require_mtr_cert = item_opt
            .as_ref()
            .and_then(|i| i.plant_mrp.get(pr.plant_id.as_str()))
            .is_some_and(|s| s.require_mtr_cert);
        let desc = pr
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| ns_meta.map(|m| m.description.clone()))
            .or_else(|| item_opt.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| pr.item_id.as_str().to_string());
        let item_category = if is_non_stock && pr.item_category.trim().is_empty() {
            "non_stock".to_string()
        } else if pr.item_category.trim().is_empty() {
            "stock".to_string()
        } else {
            pr.item_category.trim().to_ascii_lowercase()
        };
        let expense_account = pr
            .expense_account
            .clone()
            .or_else(|| ns_meta.map(|m| m.expense_account.clone()));
        let cost_center = pr
            .cost_center
            .clone()
            .or_else(|| ns_meta.and_then(|m| m.cost_center.clone()));
        let work_order_id = pr
            .work_order_id
            .clone()
            .or_else(|| ns_meta.and_then(|m| m.work_order_id.clone()));
        let line_no = ((idx + 1) * 10) as u32;
        po_lines.push(PoLine {
            line_no,
            part_id: pr.item_id.clone(),
            description: desc.clone(),
            ordered_qty: pr.qty,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: pr.unit,
            unit_price: unit_cost,
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(expected_date),
        });
        master_lines.push(PoLineRecord {
            line_no,
            item_id: pr.item_id.clone(),
            description: desc,
            unit_cost,
            unit: pr.unit,
            qty_ordered: pr.qty,
            qty_received: Decimal::ZERO,
            require_mtr_cert,
            item_category: item_category.clone(),
            expense_account: expense_account.clone(),
            cost_center: cost_center.clone(),
            vendor_promise_date: Some(expected_date),
            work_order_id: work_order_id.clone(),
            wbs_id: None,
            required_date: Some(pr.needed_date),
            vendor_confirmed_date: None,
        });
        if is_non_stock {
            pr_conversion_events.push(EventEnvelope::new(
                company.clone(),
                Some(pr.plant_id.clone()),
                &principal.actor.id,
                "v2-procure",
                "procure_non_stock_pr",
                &pr.id,
                "procure.non_stock_pr_converted",
                json!({
                    "pr_id": pr.id,
                    "po_id": po_id,
                    "line_no": line_no,
                    "vendor_id": vendor_id.as_str(),
                    "item_category": item_category,
                    "expense_account": expense_account,
                    "cost_center": cost_center,
                    "work_order_id": work_order_id,
                    "converted_by": principal.actor.id,
                }),
            ));
        }
    }

    let mut po = PurchaseOrder::draft(
        &po_id,
        company.clone(),
        plant.clone(),
        vendor_id.clone(),
        currency,
        functional_currency,
        Decimal::ONE,
        None,
        po_lines,
        &principal.actor,
        db.as_ref(),
        "v2-procure",
    )
    .map_err(map_erp_err_v2)?;
    let _ = po.approve(&principal.actor, db.as_ref(), "v2-procure");

    let master_po = PurchaseOrderRecord {
        id: po_id.clone(),
        company: company.clone(),
        plant_id: plant,
        vendor_id,
        order_date,
        expected_date: Some(expected_date),
        currency,
        is_subcontract: false,
        parent_wo_id: None,
        status: PurchaseOrderStatus::Issued,
        lines: master_lines,
        landed_cost_charges: Vec::new(),
        required_date: req_records.iter().map(|r| r.data.needed_date).min(),
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &master_po)?;
        for stored in &req_records {
            let mut updated_pr = stored.data.clone();
            updated_pr.status = PurchaseRequisitionStatus::Converted;
            updated_pr.converted_po_id = Some(po_id.clone());
            MasterStore::update(tx, &updated_pr, stored.version)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    if !pr_conversion_events.is_empty() {
        db.append(&pr_conversion_events).map_err(map_erp_err_v2)?;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "procure.requisitions_converted",
            "company": company.as_str(),
            "po_id": po_id,
            "requisition_ids": req.requisition_ids,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "purchase_order": po,
        "record": master_po,
        "converted_requisition_ids": req.requisition_ids,
    }))
}

/// `POST /api/v2/tenants/{tenant}/procure/requisitions/convert-to-po`
async fn post_procure_convert_requisitions_to_po(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &default_company, None, Permission::ApprovePo)?;

    let req: ConvertRequisitionsBody = parse_json_body(&body)?;
    convert_requisitions_to_po_inner(state, tenant, headers, req).await
}

/// `POST /api/v2/tenants/{tenant}/procure/requisitions/{id}/convert-to-po`
async fn post_procure_convert_single_requisition_to_po(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, req_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &default_company, None, Permission::ApprovePo)?;

    let mut req: ConvertRequisitionsBody = if body.is_empty() {
        ConvertRequisitionsBody::default()
    } else {
        parse_json_body(&body)?
    };
    if req.requisition_ids.is_empty() {
        req.requisition_ids.push(req_id);
    }
    convert_requisitions_to_po_inner(state, tenant, headers, req).await
}

// ----------------------------------------------------------------------------
// 8.4 Sales Orders Atomic Execution: ship, reschedule, cancel
// ----------------------------------------------------------------------------

fn so_line_fulfillment_plant(line: &SalesOrderLineRecord, fallback_plant: &PlantId) -> PlantId {
    line.configuration_json
        .as_ref()
        .and_then(|v| v.get("fulfillment_plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .unwrap_or_else(|| fallback_plant.clone())
}

fn effective_so_line_plant(
    master_so: Option<&SalesOrderRecord>,
    fallback_plant: &PlantId,
    line_no: u32,
) -> PlantId {
    master_so
        .and_then(|so| so.lines.iter().find(|l| l.line_no == line_no))
        .map(|line| so_line_fulfillment_plant(line, fallback_plant))
        .unwrap_or_else(|| fallback_plant.clone())
}

fn ensure_so_in_event_store(
    db: &TenantDb,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    so_id: &str,
) -> Result<(SalesOrder, Option<SalesOrderRecord>), ApiV2Err> {
    let master_opt = db
        .with_reader(|conn| Ok(MasterStore::get::<SalesOrderRecord>(conn, so_id)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;

    if let Ok(mut so) = SalesOrder::replay_from_store_for_company(db, company, so_id) {
        if let Some(ref rec) = master_opt
            && !rec.lines.is_empty()
            && !matches!(
                so.status,
                bomcad_sales::SalesOrderStatus::Cancelled | bomcad_sales::SalesOrderStatus::Closed
            )
        {
            let master_desc = |ml: &SalesOrderLineRecord| -> String {
                if ml.description.trim().is_empty() {
                    ml.item_id.as_str().to_string()
                } else {
                    ml.description.clone()
                }
            };
            let lines_differ = so.lines.len() != rec.lines.len()
                || rec.lines.iter().any(|ml| {
                    let Some(sl) = so.lines.iter().find(|sl| sl.line_no == ml.line_no) else {
                        return true;
                    };
                    let expected_desc = master_desc(ml);
                    let expected_plant = Some(so_line_fulfillment_plant(ml, &rec.plant_id));
                    let expected_promised = ml.requested_date.or(rec.requested_date);
                    sl.part_id != ml.item_id
                        || sl.ordered_qty != ml.qty_ordered
                        || sl.description != expected_desc
                        || sl.net_unit_price != ml.unit_price
                        || sl.unit != ml.unit
                        || sl.source_plant != expected_plant
                        || sl.promised_date != expected_promised
                        || sl.wbs_id != ml.wbs_id
                        || sl.shipped_qty < ml.qty_shipped
                });
            if lines_differ {
                let synced_lines: Vec<SalesOrderLine> = rec
                    .lines
                    .iter()
                    .map(|ml| {
                        let existing = so.lines.iter().find(|sl| sl.line_no == ml.line_no);
                        let same_part = existing.is_some_and(|e| e.part_id == ml.item_id);
                        SalesOrderLine {
                            line_no: ml.line_no,
                            part_id: ml.item_id.clone(),
                            description: master_desc(ml),
                            ordered_qty: ml.qty_ordered,
                            allocated_qty: if same_part {
                                existing.map_or(Decimal::ZERO, |e| e.allocated_qty)
                            } else {
                                Decimal::ZERO
                            },
                            shipped_qty: existing
                                .map_or(ml.qty_shipped, |e| e.shipped_qty.max(ml.qty_shipped)),
                            invoiced_qty: existing.map_or(Decimal::ZERO, |e| e.invoiced_qty),
                            unit: ml.unit,
                            list_unit_price: ml.unit_price,
                            discount_pct: Decimal::ZERO,
                            net_unit_price: ml.unit_price,
                            line_total: (ml.qty_ordered * ml.unit_price).round_dp(2),
                            commodity_code: if same_part {
                                existing.and_then(|e| e.commodity_code.clone())
                            } else {
                                None
                            },
                            wbs_id: ml.wbs_id.clone(),
                            source_plant: Some(so_line_fulfillment_plant(ml, &rec.plant_id)),
                            fulfillment_path: if same_part {
                                existing.and_then(|e| e.fulfillment_path)
                            } else {
                                None
                            },
                            promised_date: ml.requested_date.or(rec.requested_date),
                        }
                    })
                    .collect();
                let synced_status = if so.status == bomcad_sales::SalesOrderStatus::PartiallyShipped
                    && synced_lines.iter().all(|l| l.open_to_ship().is_zero())
                {
                    if synced_lines
                        .iter()
                        .all(|l| l.invoiced_qty >= l.ordered_qty)
                    {
                        Some(bomcad_sales::SalesOrderStatus::Invoiced)
                    } else {
                        Some(bomcad_sales::SalesOrderStatus::Shipped)
                    }
                } else {
                    None
                };
                so.sync_lines(
                    synced_lines,
                    synced_status,
                    &Actor::system_admin(&actor.id),
                    db,
                    "v2-sales",
                )
                .map_err(map_erp_err_v2)?;
            }
        }
        return Ok((so, master_opt));
    }

    let Some(rec) = master_opt.clone() else {
        return Err(ApiV2Err::not_found(format!(
            "sales order '{so_id}' not found"
        )));
    };
    if &rec.company != company {
        return Err(ApiV2Err::not_found(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    let lines: Vec<SalesOrderLine> = rec
        .lines
        .iter()
        .map(|l| SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: if l.description.trim().is_empty() {
                l.item_id.as_str().to_string()
            } else {
                l.description.clone()
            },
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: l.wbs_id.clone(),
            source_plant: Some(so_line_fulfillment_plant(l, &rec.plant_id)),
            fulfillment_path: None,
            promised_date: l.requested_date.or(rec.requested_date),
        })
        .collect();
    let sync_actor = Actor::system_admin(&actor.id);
    let so = SalesOrder::create(
        &rec.id,
        rec.company.clone(),
        rec.plant_id.clone(),
        rec.customer_id.clone(),
        None,
        rec.customer_po.clone(),
        rec.currency,
        rec.currency,
        Decimal::ONE,
        rec.order_date,
        rec.requested_date.unwrap_or(rec.order_date),
        lines,
        None,
        &sync_actor,
        db,
        "v2-sales",
    )
    .map_err(map_erp_err_v2)?;
    Ok((so, master_opt))
}

#[derive(Debug, Deserialize)]
struct ShipSoLineBody {
    #[serde(alias = "so_line_no")]
    line_no: u32,
    #[serde(alias = "quantity")]
    quantity_shipped: FlexDec,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default)]
    serial_nos: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ShipSoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    shipment_id: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default)]
    carrier: Option<String>,
    #[serde(default)]
    tracking_no: Option<String>,
    lines: Vec<ShipSoLineBody>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/ship`
///
/// Atomic SAP `601` Goods Issue + COGS (`DR 5000 / CR 1320`) via [`bomcad_sales::ship_sales_order`]
/// + synchronous `MasterStore::SalesOrderRecord` `qty_shipped` & `status` update!
async fn post_sales_ship_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    // Authorize human `PostStock` BEFORE parsing/validating the JSON payload so non-shipping roles
    // (such as `QualityInspector`, `SalesRep`, or `Agent`) always receive 403 rather than 422.
    if principal.is_agent || !principal.actor.has_permission(Permission::PostStock) {
        return Err(ApiV2Err::forbidden(
            "Shipping a sales order requires human PostStock permission",
        ));
    }
    let req: ShipSoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let (scope_company, scope_plant, scope_master_opt) =
        lookup_so_scope_readonly(&db, &company, &so_id)?;
    if req.lines.is_empty() {
        enforce_tenant_write(
            &principal,
            &scope_company,
            scope_plant.as_ref(),
            Permission::PostStock,
        )?;
    } else {
        let mut checked_plants: BTreeSet<PlantId> = BTreeSet::new();
        for l in &req.lines {
            let Some(ref fallback) = scope_plant else {
                enforce_tenant_write(&principal, &scope_company, None, Permission::PostStock)?;
                break;
            };
            let line_plant =
                effective_so_line_plant(scope_master_opt.as_ref(), fallback, l.line_no);
            if checked_plants.insert(line_plant.clone()) {
                enforce_tenant_write(
                    &principal,
                    &scope_company,
                    Some(&line_plant),
                    Permission::PostStock,
                )?;
            }
        }
    }

    let (mut so, master_so_opt) = ensure_so_in_event_store(&db, &principal.actor, &company, &so_id)?;
    if req.lines.is_empty() {
        enforce_tenant_write(&principal, &so.company, Some(&so.plant), Permission::PostStock)?;
    } else {
        let mut verified_plants: BTreeSet<PlantId> = BTreeSet::new();
        for l in &req.lines {
            let line_plant = effective_so_line_plant(master_so_opt.as_ref(), &so.plant, l.line_no);
            if verified_plants.insert(line_plant.clone()) {
                enforce_tenant_write(
                    &principal,
                    &so.company,
                    Some(&line_plant),
                    Permission::PostStock,
                )?;
            }
        }
    }

    // Unified fail-closed shipment guard powered by `evaluate_sales_order_diagnostics`
    // (same credit/AR+open-SO exposure, delivery block, ship-to, item status/discontinuation,
    // and open ECO hold truth as the Sales Order Diagnostics panel).
    let so_record_for_diag = master_so_opt.clone().unwrap_or_else(|| SalesOrderRecord {
        id: so.id.clone(),
        company: so.company.clone(),
        plant_id: so.plant.clone(),
        customer_id: so.customer_id.clone(),
        customer_po: so.customer_po.clone(),
        order_date: so.order_date,
        requested_date: Some(so.requested_delivery_date),
        currency: so.currency,
        payment_terms_days: 30,
        bill_to: None,
        ship_to: None,
        status: match so.status {
            bomcad_sales::SalesOrderStatus::Created | bomcad_sales::SalesOrderStatus::Allocated => {
                MasterSalesOrderStatus::Confirmed
            }
            bomcad_sales::SalesOrderStatus::PartiallyShipped => {
                MasterSalesOrderStatus::PartiallyShipped
            }
            bomcad_sales::SalesOrderStatus::Shipped => MasterSalesOrderStatus::Shipped,
            bomcad_sales::SalesOrderStatus::Invoiced => MasterSalesOrderStatus::Invoiced,
            bomcad_sales::SalesOrderStatus::Closed => MasterSalesOrderStatus::Closed,
            bomcad_sales::SalesOrderStatus::Cancelled => MasterSalesOrderStatus::Cancelled,
        },
        lines: so
            .lines
            .iter()
            .map(|l| SalesOrderLineRecord {
                line_no: l.line_no,
                item_id: l.part_id.clone(),
                description: l.description.clone(),
                qty_ordered: l.ordered_qty,
                qty_shipped: l.shipped_qty,
                unit: l.unit,
                unit_price: l.net_unit_price,
                requested_date: l.promised_date,
                wbs_id: l.wbs_id.clone(),
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            })
            .collect(),
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    });
    let full_diag = crate::v2::sales_workbench_routes::evaluate_sales_order_diagnostics(
        &db,
        company.as_str(),
        &so_record_for_diag,
    )?;
    let is_line_scoped_blocker =
        |b: &crate::v2::sales_workbench_routes::SalesOrderBlocker| -> bool {
            matches!(
                b.code.as_str(),
                "STOCK_SHORTAGE"
                    | "STOCK_PARTIAL_SHORTAGE"
                    | "MATERIAL_STATUS_BLOCKED"
                    | "ITEM_INACTIVE"
                    | "ITEM_DISCONTINUED"
                    | "ENGINEERING_ECO_HOLD"
                    | "UNCATALOGED_SKU"
                    | "CONFIGURED_VARIANT_CLASH"
                    | "INVALID_UNIT_PRICE"
                    | "BELOW_MARGIN_FLOOR"
            ) || (b.code == "INVALID_REQUESTED_DATE" && b.title.contains(" on line "))
        };
    let active_blockers: Vec<crate::v2::sales_workbench_routes::SalesOrderBlocker> =
        if req.lines.is_empty() {
            full_diag
                .blockers
                .iter()
                .filter(|b| b.severity.eq_ignore_ascii_case("error"))
                .cloned()
                .collect()
        } else {
            let mut req_qty_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
            for l in &req.lines {
                let qty = l.quantity_shipped.parse("quantity_shipped")?;
                if qty <= Decimal::ZERO {
                    return Err(ApiV2Err::validation(format!(
                        "shipment line {} quantity_shipped must be greater than zero",
                        l.line_no
                    )));
                }
                *req_qty_by_line.entry(l.line_no).or_insert(Decimal::ZERO) += qty;
            }

            let mut ship_scoped_so = so_record_for_diag.clone();
            ship_scoped_so
                .lines
                .retain(|line| req_qty_by_line.contains_key(&line.line_no));
            for line in &mut ship_scoped_so.lines {
                if let Some(&ship_qty) = req_qty_by_line.get(&line.line_no) {
                    let current_open = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
                    if ship_qty <= current_open {
                        line.qty_shipped = line.qty_ordered - ship_qty;
                    } else {
                        line.qty_ordered = line.qty_shipped + ship_qty;
                    }
                }
            }
            let ship_diag = crate::v2::sales_workbench_routes::evaluate_sales_order_diagnostics(
                &db,
                company.as_str(),
                &ship_scoped_so,
            )?;

            let mut combined: Vec<crate::v2::sales_workbench_routes::SalesOrderBlocker> = full_diag
                .blockers
                .iter()
                .filter(|b| b.severity.eq_ignore_ascii_case("error") && !is_line_scoped_blocker(b))
                .cloned()
                .collect();
            combined.extend(
                ship_diag
                    .blockers
                    .into_iter()
                    .filter(|b| b.severity.eq_ignore_ascii_case("error") && is_line_scoped_blocker(b)),
            );
            combined
        };
    if !active_blockers.is_empty() {
        let error_summaries: Vec<String> = active_blockers
            .iter()
            .map(|b| format!("[{}] {}: {}", b.department, b.title, b.detail))
            .collect();
        let message = format!(
            "Shipment blocked for sales order '{}': {}",
            so.id,
            error_summaries.join(" | ")
        );
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "SHIPMENT_BLOCKED",
            message,
            details: json!({
                "sales_order_id": so.id,
                "can_ship": false,
                "blockers": active_blockers,
            }),
        });
    }

    let ship_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let shipment_id = match req
        .shipment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("SHP-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("SHP-{}-{seq:04}", ship_date.format("%Y"))
        }
    };

    if req.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "shipment must contain at least one line",
        ));
    }

    let ledger = StockLedger::project(db.as_ref(), &so.company).map_err(map_erp_err_v2)?;
    let mut avail_by_plant_part_bucket: BTreeMap<
        (PlantId, PartId, StockBucket, Option<LotId>),
        BTreeMap<StorageLocation, Decimal>,
    > = BTreeMap::new();
    for pos in ledger.positions() {
        let avail = pos.available();
        if avail <= Decimal::ZERO {
            continue;
        }
        *avail_by_plant_part_bucket
            .entry((
                pos.key.plant.clone(),
                pos.key.part_id.clone(),
                pos.key.bucket.clone(),
                None,
            ))
            .or_default()
            .entry(pos.key.storage_location.clone())
            .or_insert(Decimal::ZERO) += avail;
        if let Some(ref lot) = pos.key.lot_id {
            *avail_by_plant_part_bucket
                .entry((
                    pos.key.plant.clone(),
                    pos.key.part_id.clone(),
                    pos.key.bucket.clone(),
                    Some(lot.clone()),
                ))
                .or_default()
                .entry(pos.key.storage_location.clone())
                .or_insert(Decimal::ZERO) += avail;
        }
    }

    let header_sloc = req
        .storage_location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(StorageLocation::new);

    let mut plant_groups: Vec<(PlantId, Vec<ShipmentLineInput>)> = Vec::new();
    for l in &req.lines {
        let line_plant = effective_so_line_plant(master_so_opt.as_ref(), &so.plant, l.line_no);
        let ship_qty = l.quantity_shipped.parse("quantity_shipped")?;
        let line_lot = l
            .lot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new);
        let explicit_line_sloc = l
            .storage_location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(StorageLocation::new);

        let so_line_opt = so.lines.iter().find(|sl| sl.line_no == l.line_no);
        let resolved_sloc = if let Some(explicit) = explicit_line_sloc {
            explicit
        } else if let Some(so_line) = so_line_opt {
            let bucket = match &so_line.wbs_id {
                Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
                None => StockBucket::Unrestricted,
            };
            let key = (
                line_plant.clone(),
                so_line.part_id.clone(),
                bucket,
                line_lot.clone(),
            );
            let sloc_map = avail_by_plant_part_bucket.get(&key);
            let best_stocked = |require_full_qty: bool| -> Option<StorageLocation> {
                sloc_map.and_then(|m| {
                    m.iter()
                        .filter(|(_, avail)| {
                            if require_full_qty {
                                **avail >= ship_qty
                            } else {
                                **avail > Decimal::ZERO
                            }
                        })
                        .max_by(|(sl_a, qty_a), (sl_b, qty_b)| {
                            qty_a.cmp(qty_b).then_with(|| sl_b.cmp(sl_a))
                        })
                        .map(|(sl, _)| sl.clone())
                })
            };
            if let Some(ref hdr) = header_sloc {
                let hdr_avail = sloc_map
                    .and_then(|m| m.get(hdr))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                if hdr_avail > Decimal::ZERO {
                    hdr.clone()
                } else {
                    best_stocked(true).unwrap_or_else(|| hdr.clone())
                }
            } else {
                best_stocked(true)
                    .or_else(|| best_stocked(false))
                    .unwrap_or_else(|| StorageLocation::new("MAIN"))
            }
        } else {
            header_sloc
                .clone()
                .unwrap_or_else(|| StorageLocation::new("MAIN"))
        };

        if let Some(so_line) = so_line_opt {
            let bucket = match &so_line.wbs_id {
                Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
                None => StockBucket::Unrestricted,
            };
            for lot_key in [None, line_lot.clone()] {
                if let Some(m) = avail_by_plant_part_bucket.get_mut(&(
                    line_plant.clone(),
                    so_line.part_id.clone(),
                    bucket.clone(),
                    lot_key,
                )) && let Some(bal) = m.get_mut(&resolved_sloc)
                {
                    *bal = (*bal - ship_qty).max(Decimal::ZERO);
                }
            }
        }

        let input = ShipmentLineInput {
            so_line_no: l.line_no,
            quantity: ship_qty,
            storage_location: resolved_sloc,
            lot_id: line_lot,
            serial_nos: l.serial_nos.iter().map(SerialNo::new).collect(),
            source_bucket: None,
            consume_reservation: false,
        };
        if let Some((_, group_lines)) = plant_groups.iter_mut().find(|(p, _)| *p == line_plant) {
            group_lines.push(input);
        } else {
            plant_groups.push((line_plant, vec![input]));
        }
    }

    let policy = build_tenant_ledger_policy(&db, &so.company, "v2-sales")?;
    let carrier = req
        .carrier
        .unwrap_or_else(|| "Standard Freight".to_string());
    let tracking_no = req.tracking_no;
    let total_groups = plant_groups.len();
    let group_shipment_id = |idx: usize| -> String {
        if total_groups == 1 || idx == 0 {
            shipment_id.clone()
        } else {
            format!("{shipment_id}-{}", idx + 1)
        }
    };

    // Validate multi-plant shipments against a company snapshot before committing any plant group.
    if total_groups > 1 {
        let company_snapshot = db
            .query(&EventFilter {
                company: Some(so.company.clone()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        let sandbox = bomcad_erp_core::InMemoryEventStore::new();
        sandbox.append(&company_snapshot).map_err(map_erp_err_v2)?;
        let mut sandbox_so = so.clone();
        for (idx, (ship_plant, ship_lines)) in plant_groups.iter().enumerate() {
            ship_sales_order(
                &mut sandbox_so,
                ShipmentRequest {
                    shipment_id: group_shipment_id(idx),
                    ship_date,
                    ship_from_plant: Some(ship_plant.clone()),
                    carrier: carrier.clone(),
                    tracking_no: tracking_no.clone(),
                    lines: ship_lines.clone(),
                },
                &policy,
                &principal.actor,
                &sandbox,
                "v2-sales",
            )
            .map_err(map_erp_err_v2)?;
        }
    }

    let mut shipments = Vec::with_capacity(total_groups);
    for (idx, (ship_plant, ship_lines)) in plant_groups.into_iter().enumerate() {
        let shp = ship_sales_order(
            &mut so,
            ShipmentRequest {
                shipment_id: group_shipment_id(idx),
                ship_date,
                ship_from_plant: Some(ship_plant),
                carrier: carrier.clone(),
                tracking_no: tracking_no.clone(),
                lines: ship_lines,
            },
            &policy,
            &principal.actor,
            db.as_ref(),
            "v2-sales",
        )
        .map_err(map_erp_err_v2)?;
        shipments.push(shp);
    }

    let master_status = match so.status {
        bomcad_sales::SalesOrderStatus::Created | bomcad_sales::SalesOrderStatus::Allocated => {
            MasterSalesOrderStatus::Confirmed
        }
        bomcad_sales::SalesOrderStatus::PartiallyShipped => {
            MasterSalesOrderStatus::PartiallyShipped
        }
        bomcad_sales::SalesOrderStatus::Shipped => MasterSalesOrderStatus::Shipped,
        bomcad_sales::SalesOrderStatus::Invoiced => MasterSalesOrderStatus::Invoiced,
        bomcad_sales::SalesOrderStatus::Closed => MasterSalesOrderStatus::Closed,
        bomcad_sales::SalesOrderStatus::Cancelled => MasterSalesOrderStatus::Cancelled,
    };
    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<SalesOrderRecord>(tx, &so.id)? {
            for sl in &mut stored.data.lines {
                if let Some(updated) = so.lines.iter().find(|l| l.line_no == sl.line_no) {
                    sl.qty_shipped = updated.shipped_qty;
                }
            }
            stored.data.status = master_status;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.shipped",
            "company": company.as_str(),
            "sales_order_id": so.id,
            "shipment_id": shipment_id,
            "status": master_status,
            "actor": principal.actor.id,
        }),
    );

    let primary_shipment = shipments
        .first()
        .cloned()
        .ok_or_else(|| ApiV2Err::internal("shipment execution produced no shipment record"))?;
    let mut payload = json!({
        "sales_order": so,
        "shipment": primary_shipment,
    });
    if shipments.len() > 1
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert(
            "shipments".to_string(),
            serde_json::to_value(&shipments).unwrap_or(Value::Null),
        );
    }
    created_v2(payload)
}

async fn post_sales_reschedule_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RescheduleBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("sales order '{so_id}' not found")))?;
    if stored.data.company != company {
        return Err(ApiV2Err::not_found(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        &[
            Permission::WriteSales,
            Permission::EditPlanningParams,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
    )?;

    let new_date = parse_date_opt(
        req.requested_date.as_deref().or(req.due_date.as_deref()),
        "requested_date",
    )?
    .ok_or_else(|| ApiV2Err::validation("requested_date or due_date is required"))?;

    let mut updated = stored.data;
    updated.requested_date = Some(new_date);
    for l in &mut updated.lines {
        l.requested_date = Some(new_date);
    }
    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        "v2-sales",
        "so",
        &so_id,
        "so.rescheduled",
        json!({
            "sales_order_id": so_id,
            "new_requested_date": new_date.to_string(),
            "reason": req.reason.unwrap_or_else(|| "Rescheduled via API".to_string()),
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.rescheduled",
            "company": company.as_str(),
            "sales_order_id": updated.id,
            "requested_date": new_date.to_string(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "sales_order": updated }))
}

async fn post_sales_cancel_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CancelBody = if body.is_empty() {
        CancelBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("sales order '{so_id}' not found")))?;
    if stored.data.company != company {
        return Err(ApiV2Err::not_found(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        &[
            Permission::WriteSales,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
    )?;

    if stored.data.lines.iter().any(|l| l.qty_shipped > Decimal::ZERO) {
        return Err(ApiV2Err::validation(format!(
            "sales order '{so_id}' already has shipped quantities and cannot be cancelled"
        )));
    }

    let mut updated = stored.data;
    updated.status = MasterSalesOrderStatus::Cancelled;
    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        "v2-sales",
        "so",
        &so_id,
        "so.cancelled",
        json!({
            "sales_order_id": so_id,
            "reason": req.reason.unwrap_or_else(|| "Cancelled via API".to_string()),
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.cancelled",
            "company": company.as_str(),
            "sales_order_id": updated.id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "sales_order": updated }))
}

// ----------------------------------------------------------------------------
// 8.5 Sales Quotes: GET/POST /sales/quotes, /award, /pdf
// ----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct ListSalesQuotesQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateSalesQuoteBody {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    company: Option<String>,
    customer_id: String,
    title: String,
    #[serde(default)]
    quote_date: Option<String>,
    #[serde(default)]
    valid_until: Option<String>,
    #[serde(default)]
    mode: Option<QuoteMode>,
    #[serde(default)]
    lines: Vec<QuoteLineRecord>,
    #[serde(default)]
    qty_options: Vec<QuoteQtyBreakOption>,
    #[serde(default)]
    tax_amount: Option<FlexDec>,
    #[serde(default)]
    notes: Option<String>,
}

async fn get_sales_quotes(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListSalesQuotesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let cust_filter = query
        .customer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let quotes: Vec<QuoteEstimateRecord> = list_all_master::<QuoteEstimateRecord>(&db, &company)?
        .into_iter()
        .filter(|q| cust_filter.is_none_or(|cid| q.customer_id.as_str() == cid))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "quotes": quotes,
    }))
}

async fn post_sales_quote(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateSalesQuoteBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::WriteSales,
            Permission::ConfigureQuote,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
    )?;

    if req.customer_id.trim().is_empty() {
        return Err(ApiV2Err::validation("customer_id must not be empty"));
    }
    if req.title.trim().is_empty() {
        return Err(ApiV2Err::validation("title must not be empty"));
    }

    let today = Utc::now().date_naive();
    let quote_date = parse_date_opt(req.quote_date.as_deref(), "quote_date")?.unwrap_or(today);
    let valid_until = parse_date_opt(req.valid_until.as_deref(), "valid_until")?
        .or_else(|| Some(quote_date + chrono::Duration::days(30)));
    let quote_id = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("QT-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("QT-{}-{seq:04}", quote_date.format("%Y"))
        }
    };
    let mode = req.mode.unwrap_or_else(|| {
        if !req.qty_options.is_empty() {
            QuoteMode::MutuallyExclusiveQtyBreaks
        } else {
            QuoteMode::StandardLines
        }
    });
    let tax_amount = match req.tax_amount {
        Some(v) => v.parse("tax_amount")?,
        None => Decimal::ZERO,
    };

    let quote = QuoteEstimateRecord {
        id: quote_id.clone(),
        company: company.clone(),
        customer_id: CustomerId::new(req.customer_id.trim()),
        quote_date,
        valid_until,
        title: req.title.trim().to_string(),
        mode,
        lines: req.lines,
        qty_options: req.qty_options,
        tax_amount,
        status: QuoteStatus::Sent,
        converted_invoice_ids: Vec::new(),
        converted_so_id: None,
        approval_token: None,
        approved_at: None,
        notes: req.notes,
    };

    db.with_writer_tx(|tx| MasterStore::create(tx, &quote))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        "v2-sales",
        "quote",
        &quote_id,
        "quote.created",
        serde_json::to_value(&quote)
            .map_err(|e| ApiV2Err::internal(format!("serializing quote: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "quote.created",
            "company": company.as_str(),
            "quote_id": quote_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({ "quote": quote }))
}

#[derive(Debug, Deserialize)]
struct AwardSalesQuoteBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    selected_qty: FlexDec,
    #[serde(default)]
    customer_po: Option<String>,
    #[serde(default)]
    create_work_order: bool,
    #[serde(default)]
    deposit_pct: Option<FlexDec>,
    #[serde(default)]
    part_id: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/quotes/{id}/award`
///
/// Awards a persisted quote: creates a real [`SalesOrderRecord`] (+ `so.created`), optionally
/// launches a real [`WorkOrderRecord`] (+ `wo.created` + `wo.quote_linked`), and optionally
/// records a balanced Customer Deposit (`Dr 1100 Cash / Cr 2400 Unearned Revenue`).
async fn post_sales_award_quote(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: AwardSalesQuoteBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&plant),
        &[
            Permission::WriteSales,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
    )?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, &quote_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("quote '{quote_id}' not found")))?;
    let mut quote = stored.data;
    if quote.company != company {
        return Err(ApiV2Err::not_found(format!(
            "quote '{quote_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    if quote.status == QuoteStatus::Converted && quote.converted_so_id.is_some() {
        return Err(ApiV2Err::conflict(format!(
            "quote '{quote_id}' was already awarded to SO '{}'",
            quote.converted_so_id.as_deref().unwrap_or("")
        )));
    }

    let selected_qty = req.selected_qty.parse("selected_qty")?;
    if selected_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation("selected_qty must be positive"));
    }

    // Fail closed if the quote's customer does not exist in Master Data (never create orphaned orders).
    let customer = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<CustomerRecord>(conn, quote.customer_id.as_str())?
                && s.data.company == company
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            if let Some(s) = MasterStore::get_by_code::<CustomerRecord>(
                conn,
                company.as_str(),
                quote.customer_id.as_str(),
            )? && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::validation(format!(
                "Cannot award quote '{}': customer '{}' was not found in Master Data. Create or select a valid customer before awarding.",
                quote.id,
                quote.customer_id.as_str()
            ))
        })?;

    let resolve_catalog_part = |raw_id: &str, line_label: &str| -> Result<PartId, ApiV2Err> {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return Err(ApiV2Err::validation(format!(
                "Cannot award quote '{quote_id}': {line_label} must reference a real item SKU from the item catalog."
            )));
        }
        let resolved = db
            .with_reader(|conn| {
                if let Some(s) = MasterStore::get::<ItemRecord>(conn, trimmed)?
                    && s.data.company == company
                    && !s.status.eq_ignore_ascii_case("archived")
                {
                    return Ok(Some(s.data.id));
                }
                if let Some(s) = MasterStore::get_by_code::<ItemRecord>(conn, company.as_str(), trimmed)?
                    && !s.status.eq_ignore_ascii_case("archived")
                {
                    return Ok(Some(s.data.id));
                }
                if let Some(s) = MasterStore::get::<ServiceItemRecord>(conn, trimmed)?
                    && s.data.company == company
                    && !s.status.eq_ignore_ascii_case("archived")
                {
                    return Ok(Some(PartId::new(s.data.id)));
                }
                if let Some(s) =
                    MasterStore::get_by_code::<ServiceItemRecord>(conn, company.as_str(), trimmed)?
                    && !s.status.eq_ignore_ascii_case("archived")
                {
                    return Ok(Some(PartId::new(s.data.id)));
                }
                Ok(None)
            })
            .map_err(map_erp_err_v2)?;
        resolved.ok_or_else(|| {
            ApiV2Err::validation(format!(
                "Cannot award quote '{quote_id}': item '{}' on {line_label} does not exist in the item catalog. Create the item or select a valid SKU before awarding.",
                trimmed
            ))
        })
    };

    let currency = company_currency(&db, &company)?;
    let today = Utc::now().date_naive();

    // Resolve line pricing from selected qty-break tier OR standard lines, strictly validating real SKUs.
    let mut lead_days: i64 = 14;
    let mut so_master_lines: Vec<SalesOrderLineRecord> = Vec::new();
    let mut order_total = Decimal::ZERO;

    if !quote.qty_options.is_empty() {
        let opt = quote
            .qty_options
            .iter_mut()
            .find(|o| o.qty == selected_qty)
            .ok_or_else(|| {
                ApiV2Err::validation(format!(
                    "selected_qty '{selected_qty}' does not match any quantity break option on quote '{quote_id}'"
                ))
            })?;
        opt.selected = true;
        if let Some(ld) = opt.lead_time_days {
            lead_days = ld.max(1) as i64;
        }
        let first_ql = quote.lines.first();
        let is_mto = first_ql.is_some_and(|l| {
            l.is_configured_mto
                || l.configured_sku
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty())
        });
        let raw_item_id = req
            .part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                first_ql.and_then(|l| l.item_id.as_ref().map(|p| p.as_str().to_string()))
            })
            .or_else(|| {
                first_ql.and_then(|l| {
                    l.configured_sku
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
            })
            .ok_or_else(|| {
                ApiV2Err::validation(format!(
                    "Cannot award quote '{}': a valid catalog part_id is required to convert quantity-break option '{}' into a sales order.",
                    quote.id, opt.label
                ))
            })?;
        let item_id = if is_mto {
            resolve_catalog_part(&raw_item_id, "selected quantity-break option")
                .unwrap_or_else(|_| PartId::new(&raw_item_id))
        } else {
            resolve_catalog_part(&raw_item_id, "selected quantity-break option")?
        };
        let eff_unit_price = if opt.total_price > Decimal::ZERO && selected_qty > Decimal::ZERO {
            (opt.total_price / selected_qty).round_dp(6)
        } else {
            opt.unit_price
        };
        order_total = if opt.total_price > Decimal::ZERO {
            opt.total_price
        } else {
            (selected_qty * opt.unit_price + opt.setup_fee).round_dp(2)
        };
        so_master_lines.push(SalesOrderLineRecord {
            line_no: 10,
            item_id: item_id.clone(),
            description: format!("{} ({})", quote.title, opt.label),
            qty_ordered: selected_qty,
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: eff_unit_price,
            requested_date: Some(today + chrono::Duration::days(lead_days)),
            wbs_id: None,
            configuration_json: first_ql.and_then(|l| l.configuration_json.clone()),
            configured_sku: first_ql
                .and_then(|l| l.configured_sku.clone())
                .or_else(|| is_mto.then(|| item_id.as_str().to_string())),
            configured_file_id: first_ql.and_then(|l| l.configured_file_id.clone()),
            is_configured_mto: is_mto,
            configured_bom_json: first_ql.and_then(|l| l.configured_bom_json.clone()),
            configured_routing_json: first_ql.and_then(|l| l.configured_routing_json.clone()),
        });
    } else if !quote.lines.is_empty() {
        for l in &quote.lines {
            let is_mto = l.is_configured_mto
                || l.configured_sku
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
            let raw_item_id = l
                .item_id
                .as_ref()
                .map(|p| p.as_str().trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    l.configured_sku
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
                .or_else(|| {
                    req.part_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
                .ok_or_else(|| {
                    ApiV2Err::validation(format!(
                        "Cannot award quote '{}': line {} is missing a valid catalog item SKU.",
                        quote.id, l.line_no
                    ))
                })?;
            let item_id = if is_mto {
                resolve_catalog_part(&raw_item_id, &format!("line {}", l.line_no))
                    .unwrap_or_else(|_| PartId::new(&raw_item_id))
            } else {
                resolve_catalog_part(&raw_item_id, &format!("line {}", l.line_no))?
            };
            let ext = (l.qty * l.unit_price).round_dp(2);
            order_total += ext;
            so_master_lines.push(SalesOrderLineRecord {
                line_no: l.line_no,
                item_id: item_id.clone(),
                description: l.description.clone(),
                qty_ordered: l.qty,
                qty_shipped: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_price,
                requested_date: Some(today + chrono::Duration::days(lead_days)),
                wbs_id: None,
                configuration_json: l.configuration_json.clone(),
                configured_sku: l
                    .configured_sku
                    .clone()
                    .or_else(|| is_mto.then(|| item_id.as_str().to_string())),
                configured_file_id: l.configured_file_id.clone(),
                is_configured_mto: is_mto,
                configured_bom_json: l.configured_bom_json.clone(),
                configured_routing_json: l.configured_routing_json.clone(),
            });
        }
    } else {
        return Err(ApiV2Err::validation(format!(
            "quote '{quote_id}' has neither qty_options nor lines to award"
        )));
    }

    let so_seq = db
        .next_sequence(&format!("SO-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let so_id = format!("SO-{}-{so_seq:04}", today.format("%Y"));

    let canonical_customer_id = customer.id.clone();
    let customer_opt = Some(customer);

    let requested_date = today + chrono::Duration::days(lead_days);
    let so_record = SalesOrderRecord {
        id: so_id.clone(),
        company: company.clone(),
        plant_id: plant.clone(),
        customer_id: canonical_customer_id.clone(),
        customer_po: req.customer_po.clone(),
        order_date: today,
        requested_date: Some(requested_date),
        currency,
        payment_terms_days: customer_opt
            .as_ref()
            .map(|c| c.payment_terms_days)
            .filter(|&d| d > 0)
            .unwrap_or(30),
        bill_to: customer_opt
            .as_ref()
            .and_then(|c| c.billing_address.clone()),
        ship_to: customer_opt
            .as_ref()
            .and_then(|c| c.shipping_address.clone()),
        status: MasterSalesOrderStatus::Confirmed,
        lines: so_master_lines.clone(),
        delivery_block: customer_opt
            .as_ref()
            .and_then(|c| c.delivery_block.clone()),
        billing_block: customer_opt
            .as_ref()
            .and_then(|c| c.billing_block.clone()),
        credit_status: customer_opt
            .as_ref()
            .and_then(|c| c.credit_hold.then(|| "blocked".to_string())),
        partners: None,
        notes: Vec::new(),
    };

    let so_domain_lines: Vec<SalesOrderLine> = so_master_lines
        .iter()
        .map(|l| SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: l.description.clone(),
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(plant.clone()),
            fulfillment_path: None,
            promised_date: Some(requested_date),
        })
        .collect();

    let domain_so = SalesOrder::create(
        &so_id,
        company.clone(),
        plant.clone(),
        canonical_customer_id,
        Some(quote.id.clone()),
        req.customer_po.clone(),
        currency,
        currency,
        Decimal::ONE,
        today,
        requested_date,
        so_domain_lines,
        None,
        &principal.actor,
        db.as_ref(),
        "v2-sales",
    )
    .map_err(map_erp_err_v2)?;

    // Optional Work Order creation linked to the awarded Sales Order & quoted revenue.
    let mut created_wo_json = Value::Null;
    if req.create_work_order
        && let Some(first_line) = so_master_lines.first()
    {
        let wo_seq = db
            .next_sequence(&format!("WO-{}", company.as_str()))
            .map_err(map_erp_err_v2)?;
        let wo_id_str = format!("WO-{}-{wo_seq:04}", today.format("%Y"));
        let wo_id = WorkOrderId::new(&wo_id_str);
        let mut ops = hydrate_ops_engine(&db, &company, "v2-sales-award")?;
        let rev = Revision::new("A");
        let routing_id = register_configured_routing_for_wo(
            &db,
            &mut ops,
            &company,
            &plant,
            &first_line.item_id,
            &rev,
            first_line.configured_routing_json.as_ref(),
        )?;
        let (wo_components, reservations) = if let Some(ref cfg_bom) = first_line.configured_bom_json
        {
            let (c, r) = build_wo_components_and_reservations_from_configured_bom(
                &db,
                &company,
                cfg_bom,
                first_line.qty_ordered,
            )?;
            if !c.is_empty() {
                (c, r)
            } else {
                (
                    build_wo_components_from_bom(
                        &db,
                        &company,
                        &first_line.item_id,
                        None,
                        first_line.qty_ordered,
                    )?,
                    build_wo_reservations_from_bom(
                        &db,
                        &company,
                        &first_line.item_id,
                        None,
                        first_line.qty_ordered,
                    )?,
                )
            }
        } else {
            (
                build_wo_components_from_bom(
                    &db,
                    &company,
                    &first_line.item_id,
                    None,
                    first_line.qty_ordered,
                )?,
                build_wo_reservations_from_bom(
                    &db,
                    &company,
                    &first_line.item_id,
                    None,
                    first_line.qty_ordered,
                )?,
            )
        };
        let created = ops
            .create_work_order(
                db.as_ref(),
                &principal.actor,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant: plant.clone(),
                    part_id: first_line.item_id.clone(),
                    revision: rev.clone(),
                    planned_qty: Qty::new(first_line.qty_ordered, first_line.unit),
                    routing_id: routing_id.clone(),
                    wbs_id: None,
                    currency,
                    functional_currency: currency,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: None,
                    planned_start: today,
                    planned_due: requested_date,
                    git_commit: None,
                    reservations,
                },
            )
            .map_err(map_erp_err_v2)?;
        let can_release_wo = enforce_tenant_write(
            &principal,
            &company,
            Some(&plant),
            Permission::ReleaseProduction,
        )
        .is_ok();
        let wo_order = if can_release_wo {
            ops.release_work_order(db.as_ref(), &principal.actor, &created.order.id, today)
                .map_err(map_erp_err_v2)?
                .order
        } else {
            created.order
        };
        let _ = ops.link_quoted_revenue(
            db.as_ref(),
            &principal.actor,
            &wo_order.id,
            order_total,
            None,
            Some(quote.id.clone()),
        );
        let wo_rec = WorkOrderRecord {
            id: wo_id_str.clone(),
            company: company.clone(),
            plant_id: plant.clone(),
            item_id: first_line.item_id.clone(),
            revision: rev,
            qty_ordered: first_line.qty_ordered,
            qty_completed: Decimal::ZERO,
            qty_scrapped: Decimal::ZERO,
            qty_remake: Decimal::ZERO,
            sales_order_id: Some(so_id.clone()),
            wbs_id: None,
            bom_id: None,
            routing_id: Some(routing_id.as_str().to_string()),
            start_date: today,
            due_date: requested_date,
            status: map_ops_wo_status_to_master(&ops, &wo_order),
            cad_commit: None,
            quoted_total: Some(order_total),
            actual_material_cost: Decimal::ZERO,
            actual_labor_cost: Decimal::ZERO,
            actual_overhead_cost: Decimal::ZERO,
            actual_outside_cost: Decimal::ZERO,
            actual_scrap_cost: Decimal::ZERO,
            priority: "normal".to_string(),
            is_rush: false,
            components: wo_components,
        };
        db.with_writer_tx(|tx| MasterStore::create(tx, &wo_rec))
            .map_err(map_erp_err_v2)?;
        created_wo_json = json!(wo_rec);
    }

    // Optional Customer Deposit (`Dr 1100 Cash / Cr 2400 Customer Deposits / Unearned Revenue`).
    let mut deposit_json = Value::Null;
    if let Some(pct_flex) = req.deposit_pct {
        let pct = pct_flex.parse("deposit_pct")?;
        if pct < Decimal::ZERO || pct > Decimal::from(100) {
            return Err(ApiV2Err::validation("deposit_pct must be between 0 and 100"));
        }
        if pct > Decimal::ZERO && order_total > Decimal::ZERO {
            let dep_amt = (order_total * pct / Decimal::from(100)).round_dp(2);
            if dep_amt > Decimal::ZERO {
                let dep_seq = db
                    .next_sequence(&format!("DEP-{}", company.as_str()))
                    .map_err(map_erp_err_v2)?;
                let dep_id = format!("DEP-{}-{dep_seq:04}", today.format("%Y"));
                let je = JournalEntry {
                    id: format!("JE-{dep_id}"),
                    company: company.clone(),
                    posting_date: today,
                    document_date: today,
                    period: FiscalPeriod::from_date(today),
                    reference: format!("QUOTE-AWARD:{}:{}", quote.id, so_id),
                    source_event_id: None,
                    reverses_entry_id: None,
                    posted_by: principal.actor.id.clone(),
                    lines: vec![
                        JournalLine::debit(
                            "1100",
                            dep_amt,
                            currency,
                            format!("Customer deposit ({pct}%) on quote {} / SO {}", quote.id, so_id),
                        ),
                        JournalLine::credit(
                            "2400",
                            dep_amt,
                            currency,
                            format!("Unearned customer deposit ({pct}%) on SO {}", so_id),
                        ),
                    ],
                };
                append_journal_entries_to_db(
                    &db,
                    &principal.actor.id,
                    "v2-sales-award",
                    Some(&plant),
                    std::slice::from_ref(&je),
                )?;
                deposit_json = json!({
                    "deposit_id": dep_id,
                    "amount": dep_amt.to_string(),
                    "account": "2400",
                    "journal_entry": je,
                });
            }
        }
    }

    quote.status = QuoteStatus::Converted;
    quote.converted_so_id = Some(so_id.clone());
    quote.approved_at = Some(Utc::now());

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &so_record)?;
        MasterStore::update(tx, &quote, stored.version)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "quote.awarded",
            "company": company.as_str(),
            "quote_id": quote.id,
            "sales_order_id": so_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "quote": quote,
        "sales_order": domain_so,
        "sales_order_record": so_record,
        "work_order": created_wo_json,
        "deposit": deposit_json,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct QuotePdfQuery {
    #[serde(default)]
    company: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/sales/quotes/{id}/pdf`
async fn get_sales_quote_pdf(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<QuotePdfQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, &quote_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("quote '{quote_id}' not found")))?;
    let quote = stored.data;
    if quote.company != company {
        return Err(ApiV2Err::not_found(format!(
            "quote '{quote_id}' not found in company '{}'",
            company.as_str()
        )));
    }

    let branding = company_branding_ops(&db, &company)?;
    let currency = company_currency(&db, &company)?;
    let customer = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CustomerRecord>(conn, quote.customer_id.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?
        .map(|c| {
            let addr = c.billing_address.as_ref().or(c.shipping_address.as_ref());
            PartyAddress {
                name: c.name,
                attention: None,
                street: addr.map(|a| a.street.clone()).unwrap_or_default(),
                city: addr.map(|a| a.city.clone()).unwrap_or_default(),
                state: addr.map(|a| a.state.clone()).unwrap_or_default(),
                postal_code: addr.map(|a| a.postal_code.clone()).unwrap_or_default(),
                country_iso2: addr
                    .map(|a| a.country_iso2.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "US".to_string()),
                tax_id: c.exemption_cert_no,
                email: c.email,
                phone: c.phone,
            }
        })
        .unwrap_or_else(|| PartyAddress {
            name: quote.customer_id.as_str().to_string(),
            attention: None,
            street: String::new(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: "US".to_string(),
            tax_id: None,
            email: None,
            phone: None,
        });

    let pricing = if !quote.qty_options.is_empty() {
        let part_num = quote
            .lines
            .first()
            .and_then(|l| l.item_id.as_ref())
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| quote.id.clone());
        let tiers: Vec<QtyBreakTier> = quote
            .qty_options
            .iter()
            .map(|o| QtyBreakTier {
                quantity: o.qty,
                unit_price: o.unit_price,
                setup_nre_fee: o.setup_fee,
                lead_time: o
                    .lead_time_days
                    .map(|d| format!("{d} business days"))
                    .unwrap_or_else(|| "10 business days".to_string()),
                notes: Some(o.label.clone()),
            })
            .collect();
        QuotePricing::QtyBreakMatrix {
            part_number: part_num,
            part_description: quote.title.clone(),
            revision: None,
            material_spec: None,
            finish_spec: None,
            setup_nre_amount: quote.qty_options.first().map(|o| o.setup_fee),
            setup_nre_note: None,
            tiers,
        }
    } else {
        let lines: Vec<QuoteLineItem> = quote
            .lines
            .iter()
            .map(|l| QuoteLineItem {
                line_no: l.line_no,
                item_code: l.item_id.as_ref().map(|p| p.as_str().to_string()),
                description: l.description.clone(),
                quantity: l.qty,
                unit: l.unit.to_string(),
                unit_price: l.unit_price,
                taxable: l.taxable,
            })
            .collect();
        QuotePricing::LineItems {
            lines,
            tax_rate_pct: None,
            tax_amount: quote.tax_amount,
            discount_amount: Decimal::ZERO,
        }
    };

    let doc = QuotePdfDoc {
        quote_number: quote.id.clone(),
        quote_date: quote.quote_date,
        valid_until: quote
            .valid_until
            .unwrap_or(quote.quote_date + chrono::Duration::days(30)),
        currency,
        branding,
        customer,
        service_or_property_address: None,
        project_title: Some(quote.title.clone()),
        payment_terms: Some("Net 30".to_string()),
        pricing,
        scope_notes: quote.notes.into_iter().collect(),
        terms_and_conditions: Vec::new(),
        include_acceptance_signature: true,
        page_size_a4: false,
    };

    let bytes = render_quote_pdf(&doc)
        .map_err(|e| ApiV2Err::validation(format!("quote PDF rendering failed: {e}")))?;
    ops_pdf_response(bytes, &format!("quote-{}", quote.id))
}

// ----------------------------------------------------------------------------
// 8.6 Live FEFO Warehouse Management (`GET /wms/bins`, `POST /wms/waves/pick`)
// ----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct WmsBinsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
}

fn synthesize_bins_from_stock_ledger(
    db: &TenantDb,
    company: &CompanyCode,
    plant: &PlantId,
) -> Result<(Vec<BinLocation>, Vec<BinStockSlot>), ApiV2Err> {
    let ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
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
                Decimal::from(10000),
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

/// `GET /api/v2/tenants/{tenant}/wms/bins`
async fn get_wms_bins(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<WmsBinsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;
    let plant = match query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    if !principal.actor.can_access_scope(&company, Some(&plant)) {
        return Err(ApiV2Err::forbidden("plant is outside caller scope"));
    }

    let proj = WmsProjection::replay_for_company(db.as_ref(), &company, &plant)
        .map_err(|e| ApiV2Err::internal(format!("WMS replay error: {e}")))?;

    let (source, bins, slots): (&str, Vec<BinLocation>, Vec<BinStockSlot>) = if !proj.bins.is_empty() {
        (
            "wms_projection",
            proj.bins.values().cloned().collect(),
            proj.slots.values().cloned().collect(),
        )
    } else {
        let (b, s) = synthesize_bins_from_stock_ledger(&db, &company, &plant)?;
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

    ok_v2(json!({
        "company": company.as_str(),
        "plant": plant.as_str(),
        "source": source,
        "bin_count": bin_views.len(),
        "bins": bin_views,
    }))
}

#[derive(Debug, Deserialize)]
struct WaveDemandInput {
    #[serde(default)]
    line_id: Option<String>,
    #[serde(default)]
    source_kind: Option<String>,
    #[serde(default)]
    order_id: Option<String>,
    part_id: String,
    qty: FlexDec,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    required_lot_id: Option<String>,
    #[serde(default)]
    min_expiry_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WavePickBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    wave_id: Option<String>,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    planning_date: Option<String>,
    #[serde(default = "default_true_ops")]
    persist_wave: bool,
    demands: Vec<WaveDemandInput>,
}

/// `POST /api/v2/tenants/{tenant}/wms/waves/pick`
///
/// Plans an outbound pick wave using live FEFO / FIFO allocation via [`bomcad_wms::plan_wave_picks`]
/// and persists `wms.wave_created` + `wms.wave_released` via [`ScanSession`] when requested.
async fn post_wms_wave_pick(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: WavePickBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::PostStock)?;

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
            return Err(ApiV2Err::validation(format!(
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
            let seq = db
                .next_sequence(&format!("WAVE-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("WAVE-{}-{seq:04}", planning_date.format("%Y"))
        }
    };

    let mut demand_lines = Vec::with_capacity(req.demands.len());
    for (idx, d) in req.demands.into_iter().enumerate() {
        let pid = PartId::new(d.part_id.trim());
        let qty = d.qty.parse("qty")?;
        let unit = match d.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u).map_err(map_erp_err_v2)?,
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
        if let Some(lot) = d.required_lot_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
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
    .map_err(|e| ApiV2Err::validation(format!("invalid pick wave: {e}")))?;

    let proj = WmsProjection::replay_for_company(db.as_ref(), &company, &plant)
        .map_err(|e| ApiV2Err::internal(format!("WMS replay error: {e}")))?;

    if req.persist_wave {
        let session = ScanSession::new(
            format!("api-{}", wave_id),
            company.clone(),
            plant.clone(),
            principal.actor.clone(),
        );
        if proj.bins.is_empty() {
            let (synth_bins, synth_slots) =
                synthesize_bins_from_stock_ledger(&db, &company, &plant)?;
            for b in &synth_bins {
                let _ = session.register_bin(db.as_ref(), b.clone());
            }
            for s in &synth_slots {
                if let Some(bin) = synth_bins.iter().find(|b| b.bin_id == s.key.bin_id) {
                    let _ = session.confirm_putaway_detailed(
                        db.as_ref(),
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
            .create_wave(db.as_ref(), draft_wave)
            .map_err(|e| ApiV2Err::validation(format!("WMS wave creation failed: {e}")))?;
        let (released, _ev) = session
            .release_wave(db.as_ref(), &wave_id)
            .map_err(|e| ApiV2Err::validation(format!("WMS wave FEFO allocation failed: {e}")))?;

        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "wms.wave_released",
                "company": company.as_str(),
                "plant": plant.as_str(),
                "wave_id": wave_id,
                "strategy": strategy,
                "pick_count": released.tasks.len(),
                "actor": principal.actor.id,
            }),
        );

        return created_v2(json!({
            "wave": released,
            "tasks": released.tasks,
            "strategy": strategy,
            "pick_count": released.tasks.len(),
        }));
    }

    let (bins, slots) = if !proj.bins.is_empty() {
        (
            proj.bins.values().cloned().collect(),
            proj.slots.values().cloned().collect(),
        )
    } else {
        synthesize_bins_from_stock_ledger(&db, &company, &plant)?
    };
    let tasks = plan_wave_picks(&draft_wave, &bins, &slots)
        .map_err(|e| ApiV2Err::validation(format!("WMS wave FEFO allocation failed: {e}")))?;

    created_v2(json!({
        "wave": draft_wave,
        "tasks": tasks,
        "strategy": strategy,
        "pick_count": tasks.len(),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ReleaseMtoWoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    auto_release: Option<bool>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    is_rush: Option<bool>,
}

/// `POST /api/v2/tenants/{tenant}/ops/sales-orders/{id}/lines/{line_no}/release-mto-wo`
///
/// 1-click Make-To-Order Work Order creation/release for a configured MTO sales order line.
/// Hydrates components from `line.configured_bom_json` (falling back to static BOM) and routing
/// from `line.configured_routing_json`, persists in `MasterStore`, and appends `wo.created`
/// (plus `wo.released` when caller holds `Permission::ReleaseProduction`) to `EventStore`.
async fn post_ops_release_mto_wo(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id, line_no)): AxumPath<(String, String, u32)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ReleaseMtoWoBody = if body.is_empty() {
        ReleaseMtoWoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let so_stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("sales order '{so_id}' not found")))?;
    let so = so_stored.data;
    if so.company != company {
        return Err(ApiV2Err::not_found(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }

    let can_release = enforce_tenant_write(
        &principal,
        &company,
        Some(&so.plant_id),
        Permission::ReleaseProduction,
    )
    .is_ok();
    if !can_release {
        enforce_tenant_write(&principal, &company, Some(&so.plant_id), Permission::WriteSales)?;
    }

    let line = so
        .lines
        .iter()
        .find(|l| l.line_no == line_no)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Line {line_no} not found on sales order '{so_id}'"
            ))
        })?;

    let configured_sku_opt = line
        .configured_sku
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !line.is_configured_mto && configured_sku_opt.is_none() {
        return Err(ApiV2Err::validation(format!(
            "Sales order '{}' line {} is not a configured MTO line.",
            so.id, line_no
        )));
    }

    let part_id_str = configured_sku_opt.unwrap_or_else(|| line.item_id.as_str());
    let part_id = PartId::new(part_id_str);
    check_item_mmsta_block_db(&db, part_id.as_str(), so.plant_id.as_str(), "WO")?;

    let today = Utc::now().date_naive();
    let start_date = parse_date_opt(req.start_date.as_deref(), "start_date")?.unwrap_or(today);
    let raw_due = parse_date_opt(req.due_date.as_deref(), "due_date")?
        .or(line.requested_date)
        .or(so.requested_date)
        .unwrap_or(start_date + chrono::Duration::days(14));
    let due_date = raw_due.max(start_date);

    let wo_seq = db
        .next_sequence(&format!("WO-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let wo_id_str = format!("WO-{}-{wo_seq:04}", start_date.format("%Y"));
    let wo_id = WorkOrderId::new(&wo_id_str);
    let rev = Revision::new("A");
    let currency = company_currency(&db, &company)?;

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-mto")?;
    let routing_id = register_configured_routing_for_wo(
        &db,
        &mut ops,
        &company,
        &so.plant_id,
        &part_id,
        &rev,
        line.configured_routing_json.as_ref(),
    )?;

    let (wo_components, reservations) = if let Some(ref cfg_bom) = line.configured_bom_json {
        let (c, r) = build_wo_components_and_reservations_from_configured_bom(
            &db,
            &company,
            cfg_bom,
            line.qty_ordered,
        )?;
        if !c.is_empty() {
            (c, r)
        } else {
            (
                build_wo_components_from_bom(&db, &company, &part_id, None, line.qty_ordered)?,
                build_wo_reservations_from_bom(&db, &company, &part_id, None, line.qty_ordered)?,
            )
        }
    } else {
        (
            build_wo_components_from_bom(&db, &company, &part_id, None, line.qty_ordered)?,
            build_wo_reservations_from_bom(&db, &company, &part_id, None, line.qty_ordered)?,
        )
    };

    let created = ops
        .create_work_order(
            db.as_ref(),
            &principal.actor,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: company.clone(),
                plant: so.plant_id.clone(),
                part_id: part_id.clone(),
                revision: rev.clone(),
                planned_qty: Qty::new(line.qty_ordered, line.unit),
                routing_id: routing_id.clone(),
                wbs_id: line.wbs_id.clone(),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: start_date,
                planned_due: due_date,
                git_commit: None,
                reservations,
            },
        )
        .map_err(map_erp_err_v2)?;

    let should_release = can_release && req.auto_release.unwrap_or(true);
    let order = if should_release {
        ops.release_work_order(db.as_ref(), &principal.actor, &created.order.id, start_date)
            .map_err(map_erp_err_v2)?
            .order
    } else {
        created.order
    };

    let line_total = (line.qty_ordered * line.unit_price).round_dp(2);
    if line_total > Decimal::ZERO {
        let _ = ops.link_quoted_revenue(
            db.as_ref(),
            &principal.actor,
            &order.id,
            line_total,
            None,
            None,
        );
    }

    let (wo_priority, wo_is_rush) =
        resolve_wo_priority_and_rush(req.priority.as_deref(), req.is_rush, "normal", false);

    let wo_rec = WorkOrderRecord {
        id: wo_id_str.clone(),
        company: company.clone(),
        plant_id: so.plant_id.clone(),
        item_id: part_id,
        revision: rev,
        qty_ordered: line.qty_ordered,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: Some(so.id.clone()),
        wbs_id: line.wbs_id.clone(),
        bom_id: None,
        routing_id: Some(routing_id.as_str().to_string()),
        start_date,
        due_date,
        status: map_ops_wo_status_to_master(&ops, &order),
        cad_commit: None,
        quoted_total: (line_total > Decimal::ZERO).then_some(line_total),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: wo_priority,
        is_rush: wo_is_rush,
        components: wo_components,
    };

    db.with_writer_tx(|tx| MasterStore::create(tx, &wo_rec))
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.created",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "sales_order_id": so.id,
            "line_no": line_no,
            "status": wo_rec.status.as_str(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "work_order": wo_rec,
        "record": wo_rec,
        "ops_work_order": order,
        "sales_order_id": so.id,
        "line_no": line_no,
    }))
}

#[derive(Debug, Deserialize)]
struct SplitWorkOrderBody {
    #[serde(default)]
    company: Option<String>,
    split_qty: FlexDec,
    #[serde(default, alias = "priority")]
    new_priority: Option<String>,
    #[serde(default, alias = "is_rush")]
    new_is_rush: Option<bool>,
    #[serde(default, alias = "due_date")]
    new_due_date: Option<String>,
    #[serde(default)]
    new_start_date: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/work-orders/{id}/split`
///
/// Splits an open work order (`0 < split_qty < remaining_qty`): decrements the original WO's
/// `qty_ordered` (proportionally scaling unissued component `qty_required`), creates child
/// `WO-xxxx-S1` (incrementing suffix if needed) with optional Rush priority / earlier due date,
/// persists both in `MasterStore`, and appends `wo.created` + `wo.components_updated` + `wo.split`
/// into `EventStore`.
async fn post_ops_split_work_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id_str)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent || !principal.actor.has_permission(Permission::ReleaseProduction) {
        return Err(ApiV2Err::forbidden(
            "Splitting a work order requires human ReleaseProduction permission",
        ));
    }
    let req: SplitWorkOrderBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let orig_stored = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &wo_id_str))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("work order '{wo_id_str}' not found")))?;
    if orig_stored.data.company != company {
        return Err(ApiV2Err::not_found(format!(
            "work order '{wo_id_str}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_tenant_write(
        &principal,
        &company,
        Some(&orig_stored.data.plant_id),
        Permission::ReleaseProduction,
    )?;

    let mut ops = hydrate_ops_engine(&db, &company, "v2-ops-split")?;
    let orig_wo_id = WorkOrderId::new(&wo_id_str);
    let eff_status = ops
        .work_order(&orig_wo_id)
        .map(|o| map_ops_wo_status_to_master(&ops, o))
        .unwrap_or(orig_stored.data.status);
    if matches!(
        eff_status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) || matches!(
        orig_stored.data.status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) {
        return Err(ApiV2Err::validation(format!(
            "Work order '{}' cannot be split because it is already {}.",
            orig_stored.data.id,
            eff_status.as_str()
        )));
    }

    let split_qty = req.split_qty.parse("split_qty")?;
    let completed_qty = ops
        .work_order(&orig_wo_id)
        .map(|o| o.completed_qty)
        .unwrap_or(Decimal::ZERO)
        .max(orig_stored.data.qty_completed);
    let remaining_qty = (orig_stored.data.qty_ordered - completed_qty).max(Decimal::ZERO);
    if split_qty <= Decimal::ZERO || split_qty >= remaining_qty {
        return Err(ApiV2Err::validation(format!(
            "split_qty ({split_qty}) must be greater than 0 and less than remaining open quantity ({remaining_qty}) on work order '{}'.",
            orig_stored.data.id
        )));
    }

    let orig_qty = orig_stored.data.qty_ordered;
    let parent_new_qty = (orig_qty - split_qty).normalize();

    let (child_priority, child_is_rush) = resolve_wo_priority_and_rush(
        req.new_priority.as_deref(),
        req.new_is_rush,
        &orig_stored.data.priority,
        orig_stored.data.is_rush,
    );
    let child_due_date =
        parse_date_opt(req.new_due_date.as_deref(), "new_due_date")?.unwrap_or(orig_stored.data.due_date);
    let child_start_date = parse_date_opt(req.new_start_date.as_deref(), "new_start_date")?
        .unwrap_or_else(|| orig_stored.data.start_date.min(child_due_date));
    if child_due_date < child_start_date {
        return Err(ApiV2Err::validation(
            "new_due_date cannot precede new_start_date",
        ));
    }

    // Allocate child ID `WO-xxxx-S1`, `-S2`, ... avoiding collisions in both stores.
    let child_id_str = db
        .with_reader(|conn| {
            let mut idx: u32 = 1;
            loop {
                let cand = format!("{}-S{idx}", orig_stored.data.id);
                let in_master = MasterStore::get::<WorkOrderRecord>(conn, &cand)?.is_some();
                let in_ops = ops.work_order(&WorkOrderId::new(&cand)).is_some();
                if !in_master && !in_ops {
                    return Ok(cand);
                }
                idx += 1;
            }
        })
        .map_err(map_erp_err_v2)?;

    // Resolve parent components and split per-assembly requirements while protecting issued WIP.
    let mut base_components = if !orig_stored.data.components.is_empty() {
        orig_stored.data.components.clone()
    } else {
        build_wo_components_from_bom(
            &db,
            &company,
            &orig_stored.data.item_id,
            orig_stored.data.bom_id.as_deref(),
            orig_qty,
        )?
    };
    if let Some(ops_wo) = ops.work_order(&orig_wo_id) {
        for res in &ops_wo.reservations {
            if let Some(comp) = base_components
                .iter_mut()
                .find(|c| c.part_id == res.part_id)
            {
                comp.qty_issued = comp.qty_issued.max(res.issued_qty);
            } else if res.required_qty.value > Decimal::ZERO || res.issued_qty > Decimal::ZERO {
                let description = db
                    .with_reader(|conn| {
                        Ok(
                            MasterStore::get::<ItemRecord>(conn, res.part_id.as_str())?.map(
                                |item| {
                                    if !item.data.name.trim().is_empty() {
                                        item.data.name.trim().to_string()
                                    } else if !item.data.description.trim().is_empty() {
                                        item.data.description.trim().to_string()
                                    } else {
                                        item.data.id.as_str().to_string()
                                    }
                                },
                            ),
                        )
                    })
                    .map_err(map_erp_err_v2)?
                    .unwrap_or_else(|| res.part_id.as_str().to_string());
                base_components.push(WorkOrderComponentRecord {
                    part_id: res.part_id.clone(),
                    description,
                    qty_required: res.required_qty.value,
                    qty_issued: res.issued_qty,
                    unit: res.required_qty.unit,
                });
            }
        }
    }

    let mut parent_components = Vec::with_capacity(base_components.len());
    let mut child_components = Vec::with_capacity(base_components.len());
    for comp in base_components {
        let qty_per_assembly = if orig_qty > Decimal::ZERO {
            comp.qty_required / orig_qty
        } else {
            Decimal::ZERO
        };
        let child_req = (qty_per_assembly * split_qty).round_dp(6).normalize();
        let new_parent_req = (comp.qty_required - child_req).round_dp(6).normalize();
        if new_parent_req < comp.qty_issued {
            return Err(ApiV2Err::validation(format!(
                "Cannot split {} units off work order '{}': component '{}' already has {} {} issued to WIP, exceeding the reduced parent requirement ({} {}). Return excess kitted stock before splitting.",
                split_qty.normalize(),
                orig_stored.data.id,
                comp.part_id.as_str(),
                comp.qty_issued.normalize(),
                comp.unit.code(),
                new_parent_req.normalize(),
                comp.unit.code(),
            )));
        }
        if new_parent_req > Decimal::ZERO {
            parent_components.push(WorkOrderComponentRecord {
                part_id: comp.part_id.clone(),
                description: comp.description.clone(),
                qty_required: new_parent_req,
                qty_issued: comp.qty_issued,
                unit: comp.unit,
            });
        }
        if child_req > Decimal::ZERO {
            child_components.push(WorkOrderComponentRecord {
                part_id: comp.part_id,
                description: comp.description,
                qty_required: child_req,
                qty_issued: Decimal::ZERO,
                unit: comp.unit,
            });
        }
    }

    let currency = company_currency(&db, &company)?;
    let child_wo_id = WorkOrderId::new(&child_id_str);
    let child_routing_id = resolve_real_routing_for_wo(
        &db,
        &mut ops,
        &company,
        &orig_stored.data.plant_id,
        &orig_stored.data.item_id,
        &orig_stored.data.revision,
        orig_stored.data.routing_id.as_deref(),
        None,
    )?;
    let child_reservations =
        build_wo_reservations_from_components(&db, &company, &child_components)?;
    let item_std_cost = db
        .with_reader(|conn| {
            Ok(
                MasterStore::get::<ItemRecord>(conn, orig_stored.data.item_id.as_str())?
                    .map(|i| i.data.standard_unit_cost_6dp)
                    .filter(|c| *c > Decimal::ZERO),
            )
        })
        .map_err(map_erp_err_v2)?;

    let created_child = ops
        .create_work_order(
            db.as_ref(),
            &principal.actor,
            CreateWorkOrderInput {
                id: child_wo_id.clone(),
                company: company.clone(),
                plant: orig_stored.data.plant_id.clone(),
                part_id: orig_stored.data.item_id.clone(),
                revision: orig_stored.data.revision.clone(),
                planned_qty: Qty::new(split_qty, Unit::Ea),
                routing_id: child_routing_id.clone(),
                wbs_id: orig_stored.data.wbs_id.clone(),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: item_std_cost,
                planned_start: child_start_date,
                planned_due: child_due_date,
                git_commit: orig_stored.data.cad_commit.clone(),
                reservations: child_reservations,
            },
        )
        .map_err(map_erp_err_v2)?;

    let should_release_child = matches!(
        eff_status,
        MasterWorkOrderStatus::Released | MasterWorkOrderStatus::InProgress
    );
    let child_ops_order = if should_release_child {
        ops.release_work_order(
            db.as_ref(),
            &principal.actor,
            &created_child.order.id,
            child_start_date,
        )
        .map_err(map_erp_err_v2)?
        .order
    } else {
        created_child.order
    };

    let mut parent_rec = orig_stored.data.clone();
    parent_rec.qty_ordered = parent_new_qty;
    parent_rec.components = parent_components;

    let child_rec = WorkOrderRecord {
        id: child_id_str.clone(),
        company: company.clone(),
        plant_id: parent_rec.plant_id.clone(),
        item_id: parent_rec.item_id.clone(),
        revision: parent_rec.revision.clone(),
        qty_ordered: split_qty,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: parent_rec.sales_order_id.clone(),
        wbs_id: parent_rec.wbs_id.clone(),
        bom_id: parent_rec.bom_id.clone(),
        routing_id: Some(child_routing_id.as_str().to_string()),
        start_date: child_start_date,
        due_date: child_due_date,
        status: map_ops_wo_status_to_master(&ops, &child_ops_order),
        cad_commit: parent_rec.cad_commit.clone(),
        quoted_total: None,
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: child_priority,
        is_rush: child_is_rush,
        components: child_components,
    };

    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &parent_rec, orig_stored.version)?;
        MasterStore::create(tx, &child_rec)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let split_reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Work order split")
        .to_string();
    let mut parent_events = Vec::new();
    if !parent_rec.components.is_empty() {
        parent_events.push(EventEnvelope::new(
            company.clone(),
            Some(parent_rec.plant_id.clone()),
            &principal.actor.id,
            "v2-ops-split",
            "wo",
            &parent_rec.id,
            "wo.components_updated",
            json!({
                "work_order_id": parent_rec.id,
                "priority": parent_rec.priority,
                "is_rush": parent_rec.is_rush,
                "components_replaced": true,
                "component_count": parent_rec.components.len(),
                "components": parent_rec.components,
            }),
        ));
    }
    parent_events.push(EventEnvelope::new(
        company.clone(),
        Some(parent_rec.plant_id.clone()),
        &principal.actor.id,
        "v2-ops-split",
        "wo",
        &parent_rec.id,
        "wo.split",
        json!({
            "parent_work_order_id": parent_rec.id,
            "child_work_order_id": child_rec.id,
            "original_qty": orig_qty.normalize().to_string(),
            "parent_new_qty": parent_new_qty.normalize().to_string(),
            "split_qty": split_qty.normalize().to_string(),
            "child_priority": child_rec.priority,
            "child_is_rush": child_rec.is_rush,
            "child_due_date": child_rec.due_date.to_string(),
            "reason": split_reason,
        }),
    ));
    db.append(&parent_events).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "wo.split",
            "company": company.as_str(),
            "parent_work_order_id": parent_rec.id,
            "child_work_order_id": child_rec.id,
            "split_qty": split_qty.normalize().to_string(),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "parent_work_order": parent_rec,
        "child_work_order": child_rec,
        "split_qty": split_qty.normalize().to_string(),
        "ops_child_work_order": child_ops_order,
    }))
}

#[derive(Debug, Deserialize)]
struct ConvertEstimateLineInput {
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    description: Option<String>,
    qty: FlexDec,
    unit_price: FlexDec,
}

#[derive(Debug, Deserialize)]
struct ConvertEstimateToSalesOrderBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    customer_name: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    requested_ship_date: Option<String>,
    #[serde(default)]
    customer_po: Option<String>,
    #[serde(default)]
    lines: Vec<ConvertEstimateLineInput>,
}

/// `POST /api/v2/tenants/{tenant}/ops/estimates/{estimate_id}/convert-to-sales-order`
///
/// Converts a Books Estimate into a catalog-backed [`SalesOrderRecord`] (`201 Created`),
/// auto-ensuring a valid `ItemKind::Service` catalog item (`"SVC-EST-GENERAL"` or an existing
/// company service item) whenever an estimate line references `"SERVICE"`, an empty SKU, or
/// an uncataloged SKU so converted orders never trigger `UNCATALOGED_SKU` in V.02 diagnostics.
async fn post_ops_convert_estimate_to_sales_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, estimate_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent
        || principal.actor.roles.is_empty()
        || principal.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        return Err(ApiV2Err::forbidden(
            "automated agents cannot convert estimates to sales orders directly; human authorization is required",
        ));
    }

    let est_id = estimate_id.trim().to_string();
    if est_id.is_empty() {
        return Err(ApiV2Err::validation("estimate_id cannot be empty"));
    }

    let req: ConvertEstimateToSalesOrderBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => {
            let plants = list_all_master::<PlantRecord>(&db, &company)?;
            plants
                .into_iter()
                .next()
                .map(|p| p.plant_id)
                .unwrap_or_else(|| PlantId::new("P100"))
        }
    };

    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&plant),
        &[
            Permission::WriteSales,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
    )?;

    let currency = match req.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(code) => Currency::new(code).map_err(map_erp_err_v2)?,
        None => company_currency(&db, &company)?,
    };

    let today = Utc::now().date_naive();
    let requested_date = parse_date_opt(req.requested_ship_date.as_deref(), "requested_ship_date")?
        .unwrap_or(today + chrono::Duration::days(14));

    let existing_quote = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, &est_id))
        .map_err(map_erp_err_v2)?
        .filter(|s| s.data.company == company && !s.status.eq_ignore_ascii_case("archived"));
    if let Some(ref sq) = existing_quote
        && sq.data.status == QuoteStatus::Converted
        && let Some(ref prev_so) = sq.data.converted_so_id
    {
        return Err(ApiV2Err::conflict(format!(
            "estimate '{est_id}' was already converted to sales order '{prev_so}'"
        )));
    }

    // Resolve customer from MasterStore (by ID, code, mirrored quote, or customer_name).
    let raw_customer_hint = req
        .customer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing_quote
                .as_ref()
                .map(|q| q.data.customer_id.as_str().to_string())
                .filter(|s| !s.trim().is_empty())
        });
    let customer_name_hint = req
        .customer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut resolved_customer: Option<CustomerRecord> = if let Some(ref cid) = raw_customer_hint {
        db.with_reader(|conn| {
            if let Some(s) = MasterStore::get::<CustomerRecord>(conn, cid)?
                && s.data.company == company
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            if let Some(s) = MasterStore::get_by_code::<CustomerRecord>(conn, company.as_str(), cid)?
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?
    } else {
        None
    };

    if resolved_customer.is_none()
        && let Some(cname) = customer_name_hint
    {
        let all_customers = list_all_master::<CustomerRecord>(&db, &company)?;
        resolved_customer = all_customers
            .into_iter()
            .find(|c| c.name.trim().eq_ignore_ascii_case(cname));
    }

    let canonical_customer_id = resolved_customer
        .as_ref()
        .map(|c| c.id.clone())
        .or_else(|| raw_customer_hint.map(CustomerId::new))
        .unwrap_or_else(|| CustomerId::new("CUST-001"));

    // Resolve catalog items & auto-ensure a valid ItemKind::Service item when lines use empty/SERVICE/uncataloged SKUs.
    let existing_items = list_all_master::<ItemRecord>(&db, &company)?;
    let mut items_by_id: BTreeMap<String, PartId> = BTreeMap::new();
    let mut items_by_sku: BTreeMap<String, PartId> = BTreeMap::new();
    let mut existing_service_item: Option<PartId> = None;
    for item in &existing_items {
        items_by_id.insert(item.id.as_str().to_ascii_uppercase(), item.id.clone());
        if !item.sku.trim().is_empty() {
            items_by_sku.insert(item.sku.trim().to_ascii_uppercase(), item.id.clone());
        }
        if item.id.as_str().eq_ignore_ascii_case("SVC-EST-GENERAL") {
            existing_service_item = Some(item.id.clone());
        } else if existing_service_item.is_none() && item.kind == ItemKind::Service {
            existing_service_item = Some(item.id.clone());
        }
    }

    let mut ensured_service_item_id: Option<PartId> = None;
    let mut ensure_catalog_service_item = || -> Result<PartId, ApiV2Err> {
        if let Some(ref cached) = ensured_service_item_id {
            return Ok(cached.clone());
        }
        if let Some(ref existing) = existing_service_item {
            ensured_service_item_id = Some(existing.clone());
            return Ok(existing.clone());
        }
        let created_id = db
            .with_writer_tx(|tx| {
                let candidate_id = match MasterStore::get::<ItemRecord>(tx, "SVC-EST-GENERAL")? {
                    None => "SVC-EST-GENERAL".to_string(),
                    Some(stored)
                        if stored.data.company == company
                            && !stored.status.eq_ignore_ascii_case("archived") =>
                    {
                        return Ok(stored.data.id);
                    }
                    Some(_) => format!("SVC-EST-{}", company.as_str()),
                };
                if let Some(stored) = MasterStore::get::<ItemRecord>(tx, &candidate_id)?
                    && stored.data.company == company
                    && !stored.status.eq_ignore_ascii_case("archived")
                {
                    return Ok(stored.data.id);
                }
                let svc_part = PartId::new(&candidate_id);
                let svc_item = ItemRecord {
                    id: svc_part.clone(),
                    company: company.clone(),
                    sku: candidate_id.clone(),
                    name: "General Estimate Service".to_string(),
                    description: "Catalog service item auto-ensured for converted Books estimates"
                        .to_string(),
                    kind: ItemKind::Service,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::ZERO,
                    default_sell_price: Decimal::ZERO,
                    revenue_account: Some(AccountCode::from("4050")),
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: BTreeMap::new(),
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                };
                MasterStore::create(tx, &svc_item)?;
                Ok(svc_part)
            })
            .map_err(map_erp_err_v2)?;
        ensured_service_item_id = Some(created_id.clone());
        Ok(created_id)
    };

    // Normalize lines from request body (or fallback to mirrored QuoteEstimateRecord lines).
    struct NormalizedEstLine {
        raw_item_id: String,
        description: String,
        qty: Decimal,
        unit: Unit,
        unit_price: Decimal,
    }
    let normalized_inputs: Vec<NormalizedEstLine> = if !req.lines.is_empty() {
        let mut out = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.iter().enumerate() {
            let qty = line.qty.parse(&format!("lines[{idx}].qty"))?;
            if qty <= Decimal::ZERO {
                return Err(ApiV2Err::validation(format!(
                    "lines[{idx}].qty must be positive"
                )));
            }
            let unit_price = line
                .unit_price
                .parse(&format!("lines[{idx}].unit_price"))?
                .round_dp(2);
            if unit_price < Decimal::ZERO {
                return Err(ApiV2Err::validation(format!(
                    "lines[{idx}].unit_price cannot be negative"
                )));
            }
            let raw_item_id = line
                .item_id
                .as_deref()
                .or(line.part_id.as_deref())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let description = line
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("From Estimate {est_id} (Line {})", idx + 1));
            out.push(NormalizedEstLine {
                raw_item_id,
                description,
                qty,
                unit: Unit::Ea,
                unit_price,
            });
        }
        out
    } else if let Some(ref sq) = existing_quote
        && !sq.data.lines.is_empty()
    {
        sq.data
            .lines
            .iter()
            .map(|l| NormalizedEstLine {
                raw_item_id: l
                    .item_id
                    .as_ref()
                    .map(|p| p.as_str().trim().to_string())
                    .unwrap_or_default(),
                description: l.description.clone(),
                qty: l.qty.max(Decimal::ONE),
                unit: l.unit,
                unit_price: l.unit_price.round_dp(2),
            })
            .collect()
    } else {
        return Err(ApiV2Err::validation(format!(
            "estimate '{est_id}' requires at least one line to convert to a sales order"
        )));
    };

    let mut so_master_lines: Vec<SalesOrderLineRecord> = Vec::with_capacity(normalized_inputs.len());
    for (idx, line) in normalized_inputs.into_iter().enumerate() {
        let raw_upper = line.raw_item_id.to_ascii_uppercase();
        let catalog_part = if !raw_upper.is_empty() && raw_upper != "SERVICE" {
            items_by_id
                .get(&raw_upper)
                .or_else(|| items_by_sku.get(&raw_upper))
                .cloned()
        } else {
            None
        };
        let item_id = match catalog_part {
            Some(found) => found,
            None => ensure_catalog_service_item()?,
        };
        so_master_lines.push(SalesOrderLineRecord {
            line_no: (idx + 1) as u32,
            item_id,
            description: line.description,
            qty_ordered: line.qty,
            qty_shipped: Decimal::ZERO,
            unit: line.unit,
            unit_price: line.unit_price,
            requested_date: Some(requested_date),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        });
    }
    drop(ensure_catalog_service_item);

    let so_seq = db
        .next_sequence(&format!("SO-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let so_id = format!("SO-{}-{so_seq:04}", today.format("%Y"));
    let customer_po = req
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| Some(est_id.clone()));

    let so_record = SalesOrderRecord {
        id: so_id.clone(),
        company: company.clone(),
        plant_id: plant.clone(),
        customer_id: canonical_customer_id.clone(),
        customer_po: customer_po.clone(),
        order_date: today,
        requested_date: Some(requested_date),
        currency,
        payment_terms_days: resolved_customer
            .as_ref()
            .map(|c| c.payment_terms_days)
            .filter(|&d| d > 0)
            .unwrap_or(30),
        bill_to: resolved_customer
            .as_ref()
            .and_then(|c| c.billing_address.clone()),
        ship_to: resolved_customer
            .as_ref()
            .and_then(|c| c.shipping_address.clone()),
        status: MasterSalesOrderStatus::Confirmed,
        lines: so_master_lines.clone(),
        delivery_block: resolved_customer
            .as_ref()
            .and_then(|c| c.delivery_block.clone()),
        billing_block: resolved_customer
            .as_ref()
            .and_then(|c| c.billing_block.clone()),
        credit_status: resolved_customer
            .as_ref()
            .and_then(|c| c.credit_hold.then(|| "blocked".to_string())),
        partners: None,
        notes: Vec::new(),
    };

    let so_domain_lines: Vec<SalesOrderLine> = so_master_lines
        .iter()
        .map(|l| SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: l.description.clone(),
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(plant.clone()),
            fulfillment_path: None,
            promised_date: Some(requested_date),
        })
        .collect();

    let domain_so = SalesOrder::create(
        &so_id,
        company.clone(),
        plant.clone(),
        canonical_customer_id.clone(),
        Some(est_id.clone()),
        customer_po,
        currency,
        currency,
        Decimal::ONE,
        today,
        requested_date,
        so_domain_lines,
        None,
        &principal.actor,
        db.as_ref(),
        "v2-ops-estimates",
    )
    .map_err(map_erp_err_v2)?;

    let service_item_id_str = ensured_service_item_id
        .as_ref()
        .map(|p| p.as_str().to_string());

    let est_converted_ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        "v2-ops-estimates",
        "books_estimate",
        &est_id,
        "books.estimate_converted",
        json!({
            "estimate_id": &est_id,
            "sales_order_id": &so_id,
            "customer_id": canonical_customer_id.as_str(),
            "service_item_id": &service_item_id_str,
        }),
    );
    db.append(&[est_converted_ev]).map_err(map_erp_err_v2)?;

    let mirrored_quote_lines: Vec<QuoteLineRecord> = so_master_lines
        .iter()
        .map(|l| QuoteLineRecord {
            line_no: l.line_no,
            item_id: Some(l.item_id.clone()),
            description: l.description.clone(),
            qty: l.qty_ordered,
            unit: l.unit,
            unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            taxable: true,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        })
        .collect();

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &so_record)?;
        if let Some(mut sq) = MasterStore::get::<QuoteEstimateRecord>(tx, &est_id)? {
            if sq.data.company == company {
                sq.data.status = QuoteStatus::Converted;
                sq.data.converted_so_id = Some(so_id.clone());
                if sq.data.approved_at.is_none() {
                    sq.data.approved_at = Some(Utc::now());
                }
                MasterStore::update(tx, &sq.data, sq.version)?;
            }
        } else {
            let quote_rec = QuoteEstimateRecord {
                id: est_id.clone(),
                company: company.clone(),
                customer_id: canonical_customer_id.clone(),
                quote_date: today,
                valid_until: Some(requested_date),
                title: format!("Estimate {est_id}"),
                mode: QuoteMode::StandardLines,
                lines: mirrored_quote_lines.clone(),
                qty_options: Vec::new(),
                tax_amount: Decimal::ZERO,
                status: QuoteStatus::Converted,
                converted_invoice_ids: Vec::new(),
                converted_so_id: Some(so_id.clone()),
                approval_token: None,
                approved_at: Some(Utc::now()),
                notes: customer_name_hint.map(|n| format!("Customer: {n}")),
            };
            MasterStore::create(tx, &quote_rec)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "quote.awarded",
            "company": company.as_str(),
            "quote_id": &est_id,
            "estimate_id": &est_id,
            "sales_order_id": &so_id,
            "service_item_id": &service_item_id_str,
            "actor": &principal.actor.id,
        }),
    );

    created_v2(json!({
        "sales_order": so_record,
        "sales_order_record": so_record,
        "domain_sales_order": domain_so,
        "service_item_id": service_item_id_str,
        "estimate_id": est_id,
    }))
}

// ============================================================================
// 9. Wave 2 Foundation 6: Non-Stock Procurement (ME51N), One-Time Vendor
//    Request & Approval, Buyer Queue, Non-Stock Trace, Multi-Plant Stock,
//    and Expedite Stock Transfers
// ============================================================================

const NON_STOCK_PR_PERMS: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::EditEngineeringMaster,
    Permission::ManageProcurementMaster,
    Permission::Admin,
];

const OTV_REQUEST_PERMS: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::EditEngineeringMaster,
    Permission::ManageProcurementMaster,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

const OTV_DECISION_PERMS: &[Permission] = &[
    Permission::ManageProcurementMaster,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

const EXPEDITE_TRANSFER_PERMS: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::PostStock,
    Permission::ManageProcurementMaster,
    Permission::Admin,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum FlexAddress {
    Structured(PostalAddress),
    Text(String),
}

impl FlexAddress {
    fn to_postal_address(&self) -> PostalAddress {
        match self {
            Self::Structured(p) => p.clone(),
            Self::Text(s) => PostalAddress {
                street: s.trim().to_string(),
                ..Default::default()
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NonStockPrMeta {
    pr_id: String,
    company: String,
    plant_id: String,
    description: String,
    quantity: String,
    unit: String,
    estimated_unit_cost: String,
    estimated_total: String,
    needed_by_date: String,
    expense_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_order_id: Option<String>,
    urgency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    justification: Option<String>,
    requested_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preferred_vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    one_time_vendor_request_id: Option<String>,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OneTimeVendorRequestRecord {
    id: String,
    company: String,
    vendor_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tax_id: Option<String>,
    #[serde(default = "default_payment_terms_30")]
    payment_terms_days: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<FlexAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    justification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    linked_pr_id: Option<String>,
    status: String,
    requested_by: String,
    requested_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejection_reason: Option<String>,
}

fn default_payment_terms_30() -> u16 {
    30
}

fn trim_non_empty(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn load_non_stock_pr_meta_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, NonStockPrMeta>, ApiV2Err> {
    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("procure_non_stock_pr".to_string()),
            event_type: Some("procure.non_stock_pr_created".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    events.sort_by(|a, b| {
        a.seq
            .unwrap_or(u64::MAX)
            .cmp(&b.seq.unwrap_or(u64::MAX))
            .then(a.occurred_at.cmp(&b.occurred_at))
            .then(a.id.cmp(&b.id))
    });
    let mut out = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<NonStockPrMeta>(ev.payload) {
            out.insert(meta.pr_id.clone(), meta);
        }
    }
    Ok(out)
}

fn load_one_time_vendor_requests(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, OneTimeVendorRequestRecord>, ApiV2Err> {
    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("one_time_vendor_request".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    events.sort_by(|a, b| {
        a.seq
            .unwrap_or(u64::MAX)
            .cmp(&b.seq.unwrap_or(u64::MAX))
            .then(a.occurred_at.cmp(&b.occurred_at))
            .then(a.id.cmp(&b.id))
    });
    let mut out: BTreeMap<String, OneTimeVendorRequestRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "vendor.one_time_requested" => {
                if let Ok(rec) = serde_json::from_value::<OneTimeVendorRequestRecord>(ev.payload) {
                    out.insert(rec.id.clone(), rec);
                }
            }
            "vendor.one_time_approved" => {
                if let Some(rec) = out.get_mut(&ev.aggregate_id) {
                    rec.status = "approved".to_string();
                    rec.approved_by = ev
                        .payload
                        .get("approved_by")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.actor_id.clone()));
                    rec.approved_at = ev
                        .payload
                        .get("approved_at")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.occurred_at.to_rfc3339()));
                    rec.approved_vendor_id = ev
                        .payload
                        .get("approved_vendor_id")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                }
            }
            "vendor.one_time_rejected" => {
                if let Some(rec) = out.get_mut(&ev.aggregate_id) {
                    rec.status = "rejected".to_string();
                    rec.rejected_by = ev
                        .payload
                        .get("rejected_by")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.actor_id.clone()));
                    rec.rejected_at = ev
                        .payload
                        .get("rejected_at")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.occurred_at.to_rfc3339()));
                    rec.rejection_reason = ev
                        .payload
                        .get("reason")
                        .or_else(|| ev.payload.get("rejection_reason"))
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn find_otv_for_pr<'a>(
    otv_map: &'a BTreeMap<String, OneTimeVendorRequestRecord>,
    pr_id: &str,
    meta: Option<&NonStockPrMeta>,
) -> Option<&'a OneTimeVendorRequestRecord> {
    if let Some(otv_id) = meta.and_then(|m| m.one_time_vendor_request_id.as_deref())
        && let Some(rec) = otv_map.get(otv_id)
    {
        return Some(rec);
    }
    otv_map
        .values()
        .find(|r| r.linked_pr_id.as_deref() == Some(pr_id))
}

fn find_pending_otv_for_pr<'a>(
    otv_map: &'a BTreeMap<String, OneTimeVendorRequestRecord>,
    pr_id: &str,
    meta: Option<&NonStockPrMeta>,
) -> Option<&'a OneTimeVendorRequestRecord> {
    if let Some(otv_id) = meta.and_then(|m| m.one_time_vendor_request_id.as_deref())
        && let Some(rec) = otv_map.get(otv_id)
        && rec.status == "pending"
    {
        return Some(rec);
    }
    otv_map
        .values()
        .find(|r| r.status == "pending" && r.linked_pr_id.as_deref() == Some(pr_id))
}

fn resolve_pr_id_for_po_line(
    db: &TenantDb,
    company: &CompanyCode,
    po_id: &str,
    line_no: u32,
) -> Result<Option<String>, ApiV2Err> {
    let conv_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("procure_non_stock_pr".to_string()),
            event_type: Some("procure.non_stock_pr_converted".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    for ev in &conv_events {
        let ev_po = ev.payload.get("po_id").and_then(|v| v.as_str());
        let ev_line = ev.payload.get("line_no").and_then(|v| v.as_u64());
        if ev_po == Some(po_id) && ev_line == Some(u64::from(line_no)) {
            if let Some(pr_id) = ev.payload.get("pr_id").and_then(|v| v.as_str()) {
                return Ok(Some(pr_id.to_string()));
            }
            return Ok(Some(ev.aggregate_id.clone()));
        }
    }
    let prs = list_all_master::<PurchaseRequisitionRecord>(db, company)?;
    let matching: Vec<&PurchaseRequisitionRecord> = prs
        .iter()
        .filter(|pr| pr.converted_po_id.as_deref() == Some(po_id))
        .collect();
    if matching.len() == 1 {
        return Ok(Some(matching[0].id.clone()));
    }
    if line_no >= 10 && line_no % 10 == 0 {
        let idx = ((line_no / 10) - 1) as usize;
        if let Some(pr) = matching.get(idx) {
            return Ok(Some(pr.id.clone()));
        }
    }
    Ok(None)
}

#[derive(Debug, Deserialize)]
struct InlineOneTimeVendorInput {
    #[serde(alias = "vendor_name")]
    name: String,
    #[serde(default)]
    contact_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    phone: Option<String>,
    #[serde(default)]
    tax_id: Option<String>,
    #[serde(default)]
    payment_terms_days: Option<u16>,
    #[serde(default)]
    address: Option<FlexAddress>,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateNonStockPrBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "plant")]
    plant_id: Option<String>,
    description: String,
    #[serde(alias = "qty")]
    quantity: FlexDec,
    #[serde(default)]
    unit: Option<String>,
    estimated_unit_cost: FlexDec,
    #[serde(alias = "needed_date")]
    needed_by_date: String,
    expense_account: String,
    #[serde(default)]
    cost_center: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
    #[serde(default)]
    urgency: Option<String>,
    #[serde(default)]
    justification: Option<String>,
    #[serde(default)]
    preferred_vendor_id: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    one_time_vendor: Option<InlineOneTimeVendorInput>,
}

/// `POST /api/v2/tenants/{tenant}/procure/requisitions/non-stock`
///
/// End-to-end Non-Stock Purchase Requisition (`ME51N`): validates Chart-of-Accounts expense
/// account and optional Work Order, creates a real `PurchaseRequisitionRecord`, records
/// `procure.non_stock_pr_created` metadata, and optionally opens a linked pending
/// One-Time Vendor Request.
async fn post_procure_create_non_stock_pr(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write_any(&principal, &default_company, None, NON_STOCK_PR_PERMS)?;

    let req: CreateNonStockPrBody = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant_id = match trim_non_empty(req.plant_id.as_deref()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(&db, &company)?,
    };
    enforce_tenant_write_any(&principal, &company, Some(&plant_id), NON_STOCK_PR_PERMS)?;

    let description = req.description.trim().to_string();
    if description.is_empty() {
        return Err(ApiV2Err::validation(
            "A description is required for a non-stock purchase requisition.",
        ));
    }
    let quantity = req.quantity.parse("quantity")?;
    if quantity <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Quantity must be greater than zero.",
        ));
    }
    let estimated_unit_cost = req.estimated_unit_cost.parse("estimated_unit_cost")?;
    if estimated_unit_cost <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Estimated unit cost must be greater than zero.",
        ));
    }
    let unit_raw = trim_non_empty(req.unit.as_deref()).unwrap_or_else(|| "EA".to_string());
    let unit = Unit::parse(&unit_raw).map_err(|_| {
        ApiV2Err::validation(format!(
            "Unsupported unit '{unit_raw}'; use a standard unit such as EA, HR, SET, KG, or FT."
        ))
    })?;
    let needed_by_date = NaiveDate::parse_from_str(req.needed_by_date.trim(), "%Y-%m-%d")
        .map_err(|_| {
            ApiV2Err::validation(format!(
                "Invalid needed_by_date '{}'; expected YYYY-MM-DD.",
                req.needed_by_date.trim()
            ))
        })?;

    let expense_account = req.expense_account.trim().to_string();
    if expense_account.is_empty() {
        return Err(ApiV2Err::validation(
            "An expense account is required for a non-stock purchase requisition.",
        ));
    }
    let (coa_populated, acct_opt) = db
        .with_reader(|conn| {
            let all = MasterStore::list_accounts(conn, company.as_str(), true)?;
            let found = MasterStore::get_account(conn, company.as_str(), &expense_account)?;
            Ok((!all.is_empty(), found))
        })
        .map_err(map_erp_err_v2)?;
    if coa_populated {
        match acct_opt {
            None => {
                return Err(ApiV2Err::validation(format!(
                    "Expense account '{expense_account}' was not found in the Chart of Accounts for company '{}'.",
                    company.as_str()
                )));
            }
            Some(acct) if !acct.is_active => {
                return Err(ApiV2Err::validation(format!(
                    "Expense account '{expense_account}' ({}) is deactivated and cannot be used on a requisition.",
                    acct.name
                )));
            }
            Some(_) => {}
        }
    }

    let cost_center = trim_non_empty(req.cost_center.as_deref());
    let work_order_id = trim_non_empty(req.work_order_id.as_deref());
    if let Some(ref wo_id) = work_order_id {
        let wo_in_master = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id)?
                    .is_some_and(|s| s.data.company == company))
            })
            .map_err(map_erp_err_v2)?;
        let wo_in_events = if wo_in_master {
            true
        } else {
            !db.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("wo".to_string()),
                aggregate_id: Some(wo_id.clone()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?
            .is_empty()
        };
        if !wo_in_events {
            return Err(ApiV2Err::validation(format!(
                "Work order '{wo_id}' was not found in company '{}'.",
                company.as_str()
            )));
        }
    }

    let urgency = trim_non_empty(req.urgency.as_deref())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "routine".to_string());
    if !matches!(urgency.as_str(), "routine" | "urgent" | "line_down") {
        return Err(ApiV2Err::validation(format!(
            "Unsupported urgency '{urgency}'; expected 'routine', 'urgent', or 'line_down'."
        )));
    }
    let justification = trim_non_empty(req.justification.as_deref());
    let preferred_vendor_id = trim_non_empty(req.preferred_vendor_id.as_deref());

    let vendor_currency = if let Some(ref vid) = preferred_vendor_id {
        db.with_reader(|conn| {
            if let Some(s) = MasterStore::get::<VendorRecord>(conn, vid)?
                && s.data.company == company
            {
                return Ok(Some(s.data.currency));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?
    } else {
        None
    };
    let currency = match trim_non_empty(req.currency.as_deref()) {
        Some(code) => Currency::new(&code).map_err(map_erp_err_v2)?,
        None => match vendor_currency {
            Some(c) => c,
            None => company_currency(&db, &company)?,
        },
    };

    // Validate inline one-time vendor before allocating sequences or mutating state.
    let inline_otv_valid = if preferred_vendor_id.is_none() {
        if let Some(otv) = req.one_time_vendor {
            let vname = otv.name.trim().to_string();
            if vname.is_empty() {
                return Err(ApiV2Err::validation(
                    "One-time vendor name cannot be empty.",
                ));
            }
            Some((vname, otv))
        } else {
            None
        }
    } else {
        None
    };

    let pr_seq = db
        .next_sequence(&format!("PR-NS-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let pr_id = format!("PR-NS-{pr_seq:04}");
    let now_iso = Utc::now().to_rfc3339();

    let otv_record = if let Some((vname, otv)) = inline_otv_valid {
        let otv_seq = db
            .next_sequence(&format!("OTVR-{}", company.as_str()))
            .map_err(map_erp_err_v2)?;
        let otv_id = format!("OTVR-{otv_seq:04}");
        Some(OneTimeVendorRequestRecord {
            id: otv_id,
            company: company.as_str().to_string(),
            vendor_name: vname,
            contact_name: trim_non_empty(otv.contact_name.as_deref()),
            email: trim_non_empty(otv.email.as_deref()),
            phone: trim_non_empty(otv.phone.as_deref()),
            tax_id: trim_non_empty(otv.tax_id.as_deref()),
            payment_terms_days: otv.payment_terms_days.unwrap_or(30),
            address: otv.address,
            justification: justification.clone(),
            notes: trim_non_empty(otv.notes.as_deref()),
            linked_pr_id: Some(pr_id.clone()),
            status: "pending".to_string(),
            requested_by: principal.actor.id.clone(),
            requested_at: now_iso.clone(),
            approved_by: None,
            approved_at: None,
            approved_vendor_id: None,
            rejected_by: None,
            rejected_at: None,
            rejection_reason: None,
        })
    } else {
        None
    };

    let pr_rec = PurchaseRequisitionRecord {
        id: pr_id.clone(),
        company: company.clone(),
        plant_id: plant_id.clone(),
        item_id: PartId::new("NON-STOCK"),
        qty: quantity,
        unit,
        needed_date: needed_by_date,
        source_planned_order_id: None,
        preferred_vendor_id: preferred_vendor_id.as_deref().map(VendorId::new),
        buyer: None,
        status: PurchaseRequisitionStatus::Open,
        converted_po_id: None,
        item_category: "non_stock".to_string(),
        description: Some(description.clone()),
        expense_account: Some(expense_account.clone()),
        cost_center: cost_center.clone(),
        work_order_id: work_order_id.clone(),
        estimated_unit_cost: Some(estimated_unit_cost),
        currency: Some(currency.as_str().to_string()),
    };

    let estimated_total = (quantity * estimated_unit_cost).round_dp(currency.minor_units());
    let non_stock_meta = NonStockPrMeta {
        pr_id: pr_id.clone(),
        company: company.as_str().to_string(),
        plant_id: plant_id.as_str().to_string(),
        description,
        quantity: quantity.normalize().to_string(),
        unit: unit.code().to_string(),
        estimated_unit_cost: estimated_unit_cost.normalize().to_string(),
        estimated_total: estimated_total.normalize().to_string(),
        needed_by_date: needed_by_date.to_string(),
        expense_account,
        cost_center,
        work_order_id,
        urgency,
        justification,
        requested_by: principal.actor.id.clone(),
        preferred_vendor_id,
        one_time_vendor_request_id: otv_record.as_ref().map(|r| r.id.clone()),
        created_at: now_iso,
    };

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &pr_rec)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let mut events = Vec::new();
    if let Some(ref otv) = otv_record {
        events.push(EventEnvelope::new(
            company.clone(),
            Some(plant_id.clone()),
            &principal.actor.id,
            "v2-procure",
            "one_time_vendor_request",
            &otv.id,
            "vendor.one_time_requested",
            serde_json::to_value(otv)
                .map_err(|e| ApiV2Err::internal(format!("serializing one-time vendor request: {e}")))?,
        ));
    }
    events.push(EventEnvelope::new(
        company.clone(),
        Some(plant_id.clone()),
        &principal.actor.id,
        "v2-procure",
        "procure_non_stock_pr",
        &pr_id,
        "procure.non_stock_pr_created",
        serde_json::to_value(&non_stock_meta)
            .map_err(|e| ApiV2Err::internal(format!("serializing non-stock PR metadata: {e}")))?,
    ));
    db.append(&events).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "procure.non_stock_pr_created",
            "company": company.as_str(),
            "pr_id": pr_id,
            "one_time_vendor_request_id": otv_record.as_ref().map(|r| r.id.as_str()),
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "requisition": pr_rec,
        "non_stock_meta": non_stock_meta,
        "one_time_vendor_request": otv_record,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct OneTimeVendorListQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/procure/one-time-vendor-requests`
async fn get_procure_one_time_vendor_requests(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<OneTimeVendorListQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let status_filter = trim_non_empty(query.status.as_deref()).map(|s| s.to_ascii_lowercase());
    if let Some(ref st) = status_filter
        && !matches!(st.as_str(), "pending" | "approved" | "rejected")
    {
        return Err(ApiV2Err::validation(format!(
            "Unsupported status filter '{st}'; expected 'pending', 'approved', or 'rejected'."
        )));
    }

    let otv_map = load_one_time_vendor_requests(&db, &company)?;
    let requests: Vec<OneTimeVendorRequestRecord> = otv_map
        .into_values()
        .filter(|r| {
            status_filter
                .as_deref()
                .is_none_or(|st| r.status.eq_ignore_ascii_case(st))
        })
        .collect();
    let total = requests.len();

    ok_v2(json!({
        "company": company.as_str(),
        "requests": requests,
        "total": total,
    }))
}

#[derive(Debug, Deserialize)]
struct CreateOneTimeVendorRequestBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(alias = "name")]
    vendor_name: String,
    #[serde(default)]
    contact_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    phone: Option<String>,
    #[serde(default)]
    tax_id: Option<String>,
    #[serde(default)]
    payment_terms_days: Option<u16>,
    #[serde(default)]
    address: Option<FlexAddress>,
    #[serde(default)]
    justification: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    linked_pr_id: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/procure/one-time-vendor-requests`
async fn post_procure_create_one_time_vendor_request(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write_any(&principal, &default_company, None, OTV_REQUEST_PERMS)?;

    let req: CreateOneTimeVendorRequestBody = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, OTV_REQUEST_PERMS)?;

    let vendor_name = req.vendor_name.trim().to_string();
    if vendor_name.is_empty() {
        return Err(ApiV2Err::validation(
            "Vendor name is required for a one-time vendor request.",
        ));
    }

    let linked_pr_id = trim_non_empty(req.linked_pr_id.as_deref());
    if let Some(ref pr_id) = linked_pr_id {
        let exists = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<PurchaseRequisitionRecord>(conn, pr_id)?
                    .is_some_and(|s| s.data.company == company))
            })
            .map_err(map_erp_err_v2)?;
        if !exists {
            return Err(ApiV2Err::validation(format!(
                "Linked purchase requisition '{pr_id}' was not found in company '{}'.",
                company.as_str()
            )));
        }
    }

    let otv_seq = db
        .next_sequence(&format!("OTVR-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let otv_id = format!("OTVR-{otv_seq:04}");
    let record = OneTimeVendorRequestRecord {
        id: otv_id.clone(),
        company: company.as_str().to_string(),
        vendor_name,
        contact_name: trim_non_empty(req.contact_name.as_deref()),
        email: trim_non_empty(req.email.as_deref()),
        phone: trim_non_empty(req.phone.as_deref()),
        tax_id: trim_non_empty(req.tax_id.as_deref()),
        payment_terms_days: req.payment_terms_days.unwrap_or(30),
        address: req.address,
        justification: trim_non_empty(req.justification.as_deref()),
        notes: trim_non_empty(req.notes.as_deref()),
        linked_pr_id,
        status: "pending".to_string(),
        requested_by: principal.actor.id.clone(),
        requested_at: Utc::now().to_rfc3339(),
        approved_by: None,
        approved_at: None,
        approved_vendor_id: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        "v2-procure",
        "one_time_vendor_request",
        &otv_id,
        "vendor.one_time_requested",
        serde_json::to_value(&record)
            .map_err(|e| ApiV2Err::internal(format!("serializing one-time vendor request: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "vendor.one_time_requested",
            "company": company.as_str(),
            "request_id": otv_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "request": record,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ApproveOneTimeVendorBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    vendor_id: Option<String>,
    #[serde(default)]
    vendor_code: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    payment_terms_days: Option<u16>,
    #[serde(default)]
    default_expense_account: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/procure/one-time-vendor-requests/{id}/approve`
async fn post_procure_approve_one_time_vendor_request(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, req_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write_any(&principal, &default_company, None, OTV_DECISION_PERMS)?;

    let req: ApproveOneTimeVendorBody = if body.is_empty() {
        ApproveOneTimeVendorBody::default()
    } else {
        parse_json_body(&body)?
    };
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, OTV_DECISION_PERMS)?;

    let otv_map = load_one_time_vendor_requests(&db, &company)?;
    let mut otv = otv_map
        .get(req_id.trim())
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("One-time vendor request '{req_id}' was not found.")))?;
    if otv.status != "pending" {
        return Err(ApiV2Err::conflict(format!(
            "One-time vendor request '{}' is already '{}' and cannot be approved.",
            otv.id, otv.status
        )));
    }

    let vendor_id_str = match trim_non_empty(req.vendor_id.as_deref()) {
        Some(id) => id,
        None => {
            let seq = db
                .next_sequence(&format!("OTV-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("OTV-{seq:04}")
        }
    };
    let vendor_exists = db
        .with_reader(|conn| Ok(MasterStore::get::<VendorRecord>(conn, &vendor_id_str)?.is_some()))
        .map_err(map_erp_err_v2)?;
    if vendor_exists {
        return Err(ApiV2Err::conflict(format!(
            "Vendor '{vendor_id_str}' already exists."
        )));
    }

    let vendor_code = trim_non_empty(req.vendor_code.as_deref()).unwrap_or_else(|| vendor_id_str.clone());
    let currency = match trim_non_empty(req.currency.as_deref()) {
        Some(code) => Currency::new(&code).map_err(map_erp_err_v2)?,
        None => company_currency(&db, &company)?,
    };

    let vendor = VendorRecord {
        id: VendorId::new(&vendor_id_str),
        company: company.clone(),
        code: vendor_code,
        name: otv.vendor_name.clone(),
        email: otv.email.clone(),
        phone: otv.phone.clone(),
        address: otv.address.as_ref().map(FlexAddress::to_postal_address),
        currency,
        payment_terms_days: req.payment_terms_days.unwrap_or(otv.payment_terms_days),
        tax_id_tin: otv.tax_id.clone(),
        legal_entity_type: Some("one_time_vendor".to_string()),
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: trim_non_empty(req.default_expense_account.as_deref())
            .map(AccountCode::new),
        is_subcontractor: false,
        intercompany_partner: None,
    };

    let mut updated_pr_id: Option<String> = None;
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &vendor)?;
        if let Some(ref pr_id) = otv.linked_pr_id
            && let Some(mut stored_pr) = MasterStore::get::<PurchaseRequisitionRecord>(tx, pr_id)?
            && stored_pr.data.company == company
        {
            stored_pr.data.preferred_vendor_id = Some(vendor.id.clone());
            MasterStore::update(tx, &stored_pr.data, stored_pr.version)?;
            updated_pr_id = Some(pr_id.clone());
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let approved_at = Utc::now().to_rfc3339();
    otv.status = "approved".to_string();
    otv.approved_by = Some(principal.actor.id.clone());
    otv.approved_at = Some(approved_at.clone());
    otv.approved_vendor_id = Some(vendor_id_str.clone());

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        "v2-procure",
        "one_time_vendor_request",
        &otv.id,
        "vendor.one_time_approved",
        json!({
            "request_id": otv.id,
            "approved_vendor_id": vendor_id_str,
            "approved_by": principal.actor.id,
            "approved_at": approved_at,
            "updated_pr_id": updated_pr_id,
            "notes": trim_non_empty(req.notes.as_deref()),
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "vendor.one_time_approved",
            "company": company.as_str(),
            "request_id": otv.id,
            "vendor_id": vendor.id.as_str(),
            "updated_pr_id": updated_pr_id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "request": otv,
        "vendor": vendor,
        "updated_pr_id": updated_pr_id,
    }))
}

#[derive(Debug, Deserialize)]
struct RejectOneTimeVendorBody {
    #[serde(default)]
    company: Option<String>,
    reason: String,
}

/// `POST /api/v2/tenants/{tenant}/procure/one-time-vendor-requests/{id}/reject`
async fn post_procure_reject_one_time_vendor_request(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, req_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write_any(&principal, &default_company, None, OTV_DECISION_PERMS)?;

    let req: RejectOneTimeVendorBody = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, OTV_DECISION_PERMS)?;

    let reason = req.reason.trim().to_string();
    if reason.is_empty() {
        return Err(ApiV2Err::validation(
            "A rejection reason is required when rejecting a one-time vendor request.",
        ));
    }

    let otv_map = load_one_time_vendor_requests(&db, &company)?;
    let mut otv = otv_map
        .get(req_id.trim())
        .cloned()
        .ok_or_else(|| ApiV2Err::not_found(format!("One-time vendor request '{req_id}' was not found.")))?;
    if otv.status != "pending" {
        return Err(ApiV2Err::conflict(format!(
            "One-time vendor request '{}' is already '{}' and cannot be rejected.",
            otv.id, otv.status
        )));
    }

    let rejected_at = Utc::now().to_rfc3339();
    otv.status = "rejected".to_string();
    otv.rejected_by = Some(principal.actor.id.clone());
    otv.rejected_at = Some(rejected_at.clone());
    otv.rejection_reason = Some(reason.clone());

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        "v2-procure",
        "one_time_vendor_request",
        &otv.id,
        "vendor.one_time_rejected",
        json!({
            "request_id": otv.id,
            "rejected_by": principal.actor.id,
            "rejected_at": rejected_at,
            "reason": reason,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "vendor.one_time_rejected",
            "company": company.as_str(),
            "request_id": otv.id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "request": otv,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct BuyerQueueQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/procure/buyer-queue`
///
/// Unified Buyer Approval Queue aggregating open Purchase Requisitions (enriched with non-stock
/// metadata and pending one-time vendor blocks), Draft Purchase Orders awaiting issue, and
/// pending One-Time Vendor Requests.
async fn get_procure_buyer_queue(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<BuyerQueueQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let plant_filter = trim_non_empty(query.plant.as_deref());
    if let Some(ref pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !principal.actor.can_access_scope(&company, Some(&pid)) {
            return Err(ApiV2Err::forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let all_prs = list_all_master::<PurchaseRequisitionRecord>(&db, &company)?;
    let all_pos = list_all_master::<PurchaseOrderRecord>(&db, &company)?;
    let all_vendors = list_all_master::<VendorRecord>(&db, &company)?;
    let all_items = list_all_master::<ItemRecord>(&db, &company)?;
    let ns_meta_map = load_non_stock_pr_meta_map(&db, &company)?;
    let otv_map = load_one_time_vendor_requests(&db, &company)?;

    let vendor_names: BTreeMap<String, String> = all_vendors
        .iter()
        .map(|v| (v.id.as_str().to_string(), v.name.clone()))
        .collect();
    let item_costs: BTreeMap<String, Decimal> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();

    let mut prs_by_po: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pr in &all_prs {
        if let Some(ref po_id) = pr.converted_po_id {
            prs_by_po.entry(po_id.clone()).or_default().push(pr.id.clone());
        }
    }

    let mut open_requisitions = Vec::new();
    let mut non_stock_pr_count = 0usize;
    let mut total_queue_value = Decimal::ZERO;

    for pr in &all_prs {
        if !matches!(
            pr.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) || pr.converted_po_id.is_some()
        {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&pr.plant_id))
        {
            continue;
        }
        if let Some(ref pl) = plant_filter
            && pr.plant_id.as_str() != pl
        {
            continue;
        }
        let meta = ns_meta_map.get(&pr.id);
        let is_non_stock =
            is_non_stock_po_line_category(&pr.item_category) || meta.is_some();
        if is_non_stock {
            non_stock_pr_count += 1;
        }
        let unit_cost = pr
            .estimated_unit_cost
            .or_else(|| {
                if !is_non_stock {
                    item_costs.get(pr.item_id.as_str()).copied()
                } else {
                    None
                }
            })
            .unwrap_or(Decimal::ZERO);
        let estimated_total = (unit_cost * pr.qty).round_dp(2);
        total_queue_value += estimated_total;

        let pending_otv = find_pending_otv_for_pr(&otv_map, &pr.id, meta);
        let pending_otv_id = pending_otv.map(|r| r.id.clone());
        let ready_to_convert = pending_otv.is_none();
        let preferred_vendor_name = pr
            .preferred_vendor_id
            .as_ref()
            .and_then(|vid| vendor_names.get(vid.as_str()).cloned());

        open_requisitions.push(json!({
            "id": pr.id,
            "pr_id": pr.id,
            "company": pr.company.as_str(),
            "plant_id": pr.plant_id.as_str(),
            "item_id": pr.item_id.as_str(),
            "description": pr
                .description
                .as_deref()
                .or_else(|| meta.map(|m| m.description.as_str())),
            "qty": pr.qty.normalize().to_string(),
            "unit": pr.unit.code(),
            "needed_date": pr.needed_date.to_string(),
            "status": pr.status.as_str(),
            "item_category": pr.item_category,
            "preferred_vendor_id": pr.preferred_vendor_id.as_ref().map(VendorId::as_str),
            "preferred_vendor_name": preferred_vendor_name,
            "is_non_stock": is_non_stock,
            "expense_account": pr
                .expense_account
                .as_deref()
                .or_else(|| meta.map(|m| m.expense_account.as_str())),
            "cost_center": pr
                .cost_center
                .as_deref()
                .or_else(|| meta.and_then(|m| m.cost_center.as_deref())),
            "work_order_id": pr
                .work_order_id
                .as_deref()
                .or_else(|| meta.and_then(|m| m.work_order_id.as_deref())),
            "urgency": meta.map(|m| m.urgency.as_str()).unwrap_or("routine"),
            "justification": meta.and_then(|m| m.justification.as_deref()),
            "requested_by": meta.map(|m| m.requested_by.as_str()),
            "estimated_unit_cost": unit_cost.normalize().to_string(),
            "estimated_total": estimated_total.normalize().to_string(),
            "pending_one_time_vendor_request_id": pending_otv_id,
            "ready_to_convert": ready_to_convert,
            "requisition": pr,
        }));
    }

    let mut draft_purchase_orders = Vec::new();
    for po in &all_pos {
        if po.status != PurchaseOrderStatus::Draft {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&po.plant_id))
        {
            continue;
        }
        if let Some(ref pl) = plant_filter
            && po.plant_id.as_str() != pl
        {
            continue;
        }
        let total_value = po
            .lines
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + (l.qty_ordered * l.unit_cost))
            .round_dp(po.currency.minor_units());
        total_queue_value += total_value;
        let is_non_stock = po
            .lines
            .iter()
            .any(|l| is_non_stock_po_line_category(&l.item_category));
        let mut linked_wos: BTreeSet<String> = BTreeSet::new();
        if let Some(ref wo) = po.parent_wo_id {
            linked_wos.insert(wo.clone());
        }
        for l in &po.lines {
            if let Some(ref wo) = l.work_order_id {
                linked_wos.insert(wo.clone());
            }
        }
        let linked_pr_ids = prs_by_po.get(&po.id).cloned().unwrap_or_default();
        let vendor_name = vendor_names.get(po.vendor_id.as_str()).cloned();

        draft_purchase_orders.push(json!({
            "id": po.id,
            "po_id": po.id,
            "company": po.company.as_str(),
            "plant_id": po.plant_id.as_str(),
            "vendor_id": po.vendor_id.as_str(),
            "vendor_name": vendor_name,
            "order_date": po.order_date.to_string(),
            "expected_date": po.expected_date.map(|d| d.to_string()),
            "currency": po.currency.as_str(),
            "status": po.status.as_str(),
            "line_count": po.lines.len(),
            "total_value": total_value.normalize().to_string(),
            "is_non_stock": is_non_stock,
            "linked_pr_ids": linked_pr_ids,
            "linked_work_order_ids": linked_wos.into_iter().collect::<Vec<_>>(),
            "purchase_order": po,
        }));
    }

    let pending_one_time_vendors: Vec<OneTimeVendorRequestRecord> = otv_map
        .into_values()
        .filter(|r| r.status == "pending")
        .collect();

    let summary = json!({
        "open_pr_count": open_requisitions.len(),
        "non_stock_pr_count": non_stock_pr_count,
        "draft_po_count": draft_purchase_orders.len(),
        "pending_vendor_count": pending_one_time_vendors.len(),
        "total_queue_value": total_queue_value.round_dp(2).normalize().to_string(),
    });

    ok_v2(json!({
        "company": company.as_str(),
        "open_requisitions": open_requisitions,
        "draft_purchase_orders": draft_purchase_orders,
        "pending_one_time_vendors": pending_one_time_vendors,
        "summary": summary,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct NonStockTraceQuery {
    #[serde(default)]
    company: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/procure/non-stock/{pr_id}/trace`
///
/// Full auditable chain for a Non-Stock Purchase Requisition:
/// `PR -> One-Time Vendor -> Vendor -> Purchase Order -> Goods Receipts -> Balanced GL -> Work Order`.
async fn get_procure_non_stock_trace(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, pr_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<NonStockTraceQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let pr_trim = pr_id.trim().to_string();
    let requisition = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<PurchaseRequisitionRecord>(conn, &pr_trim)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let ns_meta_map = load_non_stock_pr_meta_map(&db, &company)?;
    let non_stock_meta = ns_meta_map.get(&pr_trim).cloned();

    if requisition.is_none() && non_stock_meta.is_none() {
        return Err(ApiV2Err::not_found(format!(
            "Non-stock requisition '{pr_trim}' was not found in company '{}'.",
            company.as_str()
        )));
    }

    let otv_map = load_one_time_vendor_requests(&db, &company)?;
    let one_time_vendor_request = find_otv_for_pr(&otv_map, &pr_trim, non_stock_meta.as_ref()).cloned();

    // Resolve PO linkage from requisition or conversion event.
    let conv_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("procure_non_stock_pr".to_string()),
            aggregate_id: Some(pr_trim.clone()),
            event_type: Some("procure.non_stock_pr_converted".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let converted_po_id = requisition
        .as_ref()
        .and_then(|r| r.converted_po_id.clone())
        .or_else(|| {
            conv_events
                .last()
                .and_then(|ev| ev.payload.get("po_id").and_then(|v| v.as_str()))
                .map(ToOwned::to_owned)
        });
    let converted_line_no = conv_events
        .last()
        .and_then(|ev| ev.payload.get("line_no").and_then(|v| v.as_u64()))
        .map(|n| n as u32);

    let purchase_order = if let Some(ref po_id) = converted_po_id {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?
    } else {
        None
    };

    let vendor_id = purchase_order
        .as_ref()
        .map(|po| po.vendor_id.as_str().to_string())
        .or_else(|| {
            requisition
                .as_ref()
                .and_then(|r| r.preferred_vendor_id.as_ref())
                .map(|v| v.as_str().to_string())
        })
        .or_else(|| {
            one_time_vendor_request
                .as_ref()
                .and_then(|o| o.approved_vendor_id.clone())
        });
    let vendor = if let Some(ref vid) = vendor_id {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<VendorRecord>(conn, vid)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?
    } else {
        None
    };

    let all_ns_receipt_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("procure_non_stock_pr".to_string()),
            event_type: Some("procure.non_stock_received".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut receipts = Vec::new();
    let mut target_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut qty_received_total = Decimal::ZERO;
    for ev in &all_ns_receipt_events {
        let ev_pr = ev.payload.get("pr_id").and_then(|v| v.as_str());
        let ev_po = ev.payload.get("po_id").and_then(|v| v.as_str());
        let ev_line = ev.payload.get("line_no").and_then(|v| v.as_u64()).map(|n| n as u32);
        let matches_pr = ev_pr == Some(pr_trim.as_str())
            || ev.aggregate_id == pr_trim
            || (converted_po_id.as_deref().is_some()
                && ev_po == converted_po_id.as_deref()
                && (converted_line_no.is_none() || ev_line == converted_line_no));
        if matches_pr {
            if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                target_je_ids.insert(je_id.to_string());
            }
            if let Some(q) = ev
                .payload
                .get("qty_received")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<Decimal>().ok())
            {
                qty_received_total += q;
            }
            receipts.push(ev.payload.clone());
        }
    }

    let mut journal_entries: Vec<JournalEntry> = Vec::new();
    if !target_je_ids.is_empty() {
        let je_events = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("journal".to_string()),
                event_type: Some("journal.posted".to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        for ev in je_events {
            if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload)
                && target_je_ids.contains(&je.id)
            {
                journal_entries.push(je);
            }
        }
    }

    let wo_id = requisition
        .as_ref()
        .and_then(|r| r.work_order_id.clone())
        .or_else(|| non_stock_meta.as_ref().and_then(|m| m.work_order_id.clone()))
        .or_else(|| {
            purchase_order.as_ref().and_then(|po| {
                po.lines
                    .iter()
                    .find(|l| converted_line_no.is_none_or(|n| l.line_no == n))
                    .and_then(|l| l.work_order_id.clone())
            })
        });
    let work_order = if let Some(ref wid) = wo_id {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<WorkOrderRecord>(conn, wid)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?
    } else {
        None
    };

    let qty_ordered = requisition
        .as_ref()
        .map(|r| r.qty)
        .or_else(|| {
            non_stock_meta
                .as_ref()
                .and_then(|m| m.quantity.parse::<Decimal>().ok())
        })
        .unwrap_or(Decimal::ZERO);
    let total_gl_posted: Decimal = journal_entries
        .iter()
        .flat_map(|je| je.lines.iter())
        .map(|l| l.debit)
        .sum();
    let gl_balanced = journal_entries
        .iter()
        .all(|je| je.validate_balanced().is_ok());

    let pr_status_str = requisition
        .as_ref()
        .map(|r| r.status.as_str())
        .unwrap_or("open");
    let stage = if pr_status_str == "cancelled" {
        "cancelled"
    } else if pr_status_str == "rejected" {
        "rejected"
    } else if one_time_vendor_request
        .as_ref()
        .is_some_and(|o| o.status == "pending")
    {
        "pending_vendor_approval"
    } else if purchase_order.is_none() {
        "open_requisition"
    } else if qty_received_total >= qty_ordered && qty_ordered > Decimal::ZERO && !journal_entries.is_empty() {
        "received_and_posted"
    } else if qty_received_total > Decimal::ZERO {
        "partially_received"
    } else {
        "ordered"
    };

    let status_summary = json!({
        "stage": stage,
        "pr_status": pr_status_str,
        "one_time_vendor_status": one_time_vendor_request.as_ref().map(|o| o.status.as_str()),
        "vendor_id": vendor.as_ref().map(|v| v.id.as_str()),
        "po_id": purchase_order.as_ref().map(|po| po.id.as_str()),
        "po_status": purchase_order.as_ref().map(|po| po.status.as_str()),
        "qty_ordered": qty_ordered.normalize().to_string(),
        "qty_received": qty_received_total.normalize().to_string(),
        "receipt_count": receipts.len(),
        "journal_entry_count": journal_entries.len(),
        "total_gl_posted": total_gl_posted.normalize().to_string(),
        "gl_balanced": gl_balanced,
        "work_order_id": work_order.as_ref().map(|w| w.id.as_str()),
        "work_order_actual_outside_cost": work_order.as_ref().map(|w| w.actual_outside_cost.normalize().to_string()),
        "complete": stage == "received_and_posted",
    });

    ok_v2(json!({
        "pr_id": pr_trim,
        "requisition": requisition,
        "non_stock_meta": non_stock_meta,
        "one_time_vendor_request": one_time_vendor_request,
        "vendor": vendor,
        "purchase_order": purchase_order,
        "receipts": receipts,
        "journal_entries": journal_entries,
        "work_order": work_order,
        "status_summary": status_summary,
    }))
}

// ----------------------------------------------------------------------------
// 9.2 Unified Multi-Plant Stock & Expedite Inter-Plant Stock Transfers
// ----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct MultiPlantStockQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    shortages_only: Option<bool>,
}

#[derive(Debug, Default, Clone)]
struct PlantPartMetrics {
    unrestricted: Decimal,
    quarantined: Decimal,
    reserved: Decimal,
    ledger_in_transit_in: Decimal,
    sto_in_transit_in: Decimal,
    sto_in_transit_out: Decimal,
    open_po_qty: Decimal,
    open_demand_qty: Decimal,
}

/// `GET /api/v2/tenants/{tenant}/ops/multi-plant-stock`
///
/// Unified live multi-plant stock matrix across all active plants, open Stock Transfer Orders,
/// open Purchase Orders, and open Work Order / Sales Order demands, with deterministic transfer
/// recommendations whenever one plant is short and a sibling plant holds surplus available stock.
async fn get_ops_multi_plant_stock(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<MultiPlantStockQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let part_filter = trim_non_empty(query.part_id.as_deref());
    let shortages_only = query.shortages_only.unwrap_or(false);

    let plant_records = list_all_master::<PlantRecord>(&db, &company)?;
    let mut plant_names: BTreeMap<String, String> = BTreeMap::new();
    for pl in &plant_records {
        if principal.actor.can_access_scope(&company, Some(&pl.plant_id)) {
            plant_names.insert(pl.plant_id.as_str().to_string(), pl.name.clone());
        }
    }

    let items = list_all_master::<ItemRecord>(&db, &company)?;
    let mut item_names: BTreeMap<String, String> = BTreeMap::new();
    let mut items_by_id: BTreeMap<String, &ItemRecord> = BTreeMap::new();
    let mut part_ids: BTreeSet<String> = BTreeSet::new();
    for item in &items {
        let pid = item.id.as_str().to_string();
        item_names.insert(pid.clone(), item.name.clone());
        items_by_id.insert(pid.clone(), item);
        if part_filter.as_deref().is_none_or(|f| f == pid)
            && !matches!(item.kind, ItemKind::Service | ItemKind::NonInventory)
        {
            part_ids.insert(pid);
        }
    }
    if let Some(ref pf) = part_filter {
        part_ids.insert(pf.clone());
    }

    let mut metrics: BTreeMap<(String, String), PlantPartMetrics> = BTreeMap::new();

    // 1. Live StockLedger balances across all plants in actor scope.
    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    for pos in ledger.positions() {
        if !principal
            .actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        let pid = pos.key.part_id.as_str().to_string();
        if part_filter.as_deref().is_some_and(|f| f != pid) {
            continue;
        }
        let pl_id = pos.key.plant.as_str().to_string();
        plant_names
            .entry(pl_id.clone())
            .or_insert_with(|| pl_id.clone());
        part_ids.insert(pid.clone());
        let entry = metrics.entry((pid, pl_id)).or_default();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                entry.unrestricted += pos.on_hand;
                entry.reserved += pos.reserved;
            }
            StockBucket::Quarantine => {
                entry.quarantined += pos.on_hand;
            }
            StockBucket::InTransit => {
                entry.ledger_in_transit_in += pos.on_hand;
            }
            _ => {}
        }
    }

    // 2. Open Stock Transfer Orders (`proj_stos`).
    let sto_rows = db.list_stos(&company, None, None).map_err(map_erp_err_v2)?;
    let mut active_transfers = Vec::new();
    for sto in &sto_rows {
        let st_lower = sto.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            continue;
        }
        if part_filter.as_deref().is_some_and(|f| f != sto.part_id) {
            continue;
        }
        let sup_pid = PlantId::new(&sto.supplying_plant);
        let rec_pid = PlantId::new(&sto.receiving_plant);
        let sup_ok = principal.actor.can_access_scope(&company, Some(&sup_pid));
        let rec_ok = principal.actor.can_access_scope(&company, Some(&rec_pid));
        if !sup_ok && !rec_ok {
            continue;
        }
        let qty_ordered = sto
            .qty_ordered_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_in_transit = sto
            .qty_in_transit_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_received = sto
            .qty_received_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let open_qty = (qty_ordered - qty_received).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let effective_in_transit = qty_in_transit.min(open_qty);
        let unshipped = (open_qty - effective_in_transit).max(Decimal::ZERO);
        part_ids.insert(sto.part_id.clone());
        if rec_ok {
            plant_names
                .entry(sto.receiving_plant.clone())
                .or_insert_with(|| sto.receiving_plant.clone());
            let rec_entry = metrics
                .entry((sto.part_id.clone(), sto.receiving_plant.clone()))
                .or_default();
            rec_entry.sto_in_transit_in += effective_in_transit;
            rec_entry.open_po_qty += unshipped;
        }
        if sup_ok {
            plant_names
                .entry(sto.supplying_plant.clone())
                .or_insert_with(|| sto.supplying_plant.clone());
            let sup_entry = metrics
                .entry((sto.part_id.clone(), sto.supplying_plant.clone()))
                .or_default();
            sup_entry.sto_in_transit_out += effective_in_transit;
            sup_entry.open_demand_qty += unshipped;
        }

        let extra: Value = serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
        active_transfers.push(json!({
            "sto_id": sto.sto_id,
            "transfer_id": sto.sto_id,
            "supplying_plant": sto.supplying_plant,
            "from_plant_id": sto.supplying_plant,
            "receiving_plant": sto.receiving_plant,
            "to_plant_id": sto.receiving_plant,
            "part_id": sto.part_id,
            "qty_ordered": qty_ordered.normalize().to_string(),
            "qty_in_transit": effective_in_transit.normalize().to_string(),
            "qty_received": qty_received.normalize().to_string(),
            "open_qty": open_qty.normalize().to_string(),
            "due_date": sto.due_date,
            "status": sto.status,
            "priority": extra.get("priority").and_then(|v| v.as_str()).unwrap_or("normal"),
            "dest_storage_location": extra.get("dest_storage_location").and_then(|v| v.as_str()),
            "linked_work_order_id": extra.get("linked_work_order_id").and_then(|v| v.as_str()),
            "linked_sales_order_id": extra.get("linked_sales_order_id").and_then(|v| v.as_str()),
            "notes": extra.get("notes").and_then(|v| v.as_str()),
            "updated_at": sto.updated_at,
        }));
    }

    // 3. Open Purchase Orders (stock lines only).
    let pos = list_all_master::<PurchaseOrderRecord>(&db, &company)?;
    for po in &pos {
        if !matches!(
            po.status,
            PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
        ) {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&po.plant_id))
        {
            continue;
        }
        let pl_id = po.plant_id.as_str().to_string();
        for line in &po.lines {
            if is_non_stock_po_line_category(&line.item_category) {
                continue;
            }
            let pid = line.item_id.as_str().to_string();
            if part_filter.as_deref().is_some_and(|f| f != pid) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(pid.clone());
                metrics.entry((pid, pl_id.clone())).or_default().open_po_qty += open_qty;
            }
        }
    }

    // 4. Open Work Order component demand (`MasterStore` components or replayed `OpsEngine` reservations).
    let mut ops_replay = OpsEngine::new("v2-multi-plant-stock");
    let _ = ops_replay.replay_orders_from_store(db.as_ref(), Some(&company));
    let wos = list_all_master::<WorkOrderRecord>(&db, &company)?;
    let mut seen_wos: BTreeSet<String> = BTreeSet::new();
    for wo in &wos {
        seen_wos.insert(wo.id.clone());
        if !matches!(
            wo.status,
            MasterWorkOrderStatus::Planned
                | MasterWorkOrderStatus::Released
                | MasterWorkOrderStatus::InProgress
                | MasterWorkOrderStatus::OnHold
        ) {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&wo.plant_id))
        {
            continue;
        }
        let pl_id = wo.plant_id.as_str().to_string();
        if !wo.components.is_empty() {
            for comp in &wo.components {
                let pid = comp.part_id.as_str().to_string();
                if part_filter.as_deref().is_some_and(|f| f != pid) {
                    continue;
                }
                let open_req = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
                if open_req > Decimal::ZERO {
                    plant_names
                        .entry(pl_id.clone())
                        .or_insert_with(|| pl_id.clone());
                    part_ids.insert(pid.clone());
                    metrics
                        .entry((pid, pl_id.clone()))
                        .or_default()
                        .open_demand_qty += open_req;
                }
            }
        } else if let Some(ops_wo) = ops_replay.work_orders().get(&WorkOrderId::new(&wo.id)) {
            for res in &ops_wo.reservations {
                let pid = res.part_id.as_str().to_string();
                if part_filter.as_deref().is_some_and(|f| f != pid) {
                    continue;
                }
                let open_req = res.remaining_qty();
                if open_req > Decimal::ZERO {
                    plant_names
                        .entry(pl_id.clone())
                        .or_insert_with(|| pl_id.clone());
                    part_ids.insert(pid.clone());
                    metrics
                        .entry((pid, pl_id.clone()))
                        .or_default()
                        .open_demand_qty += open_req;
                }
            }
        }
    }
    for ops_wo in ops_replay.work_orders().values() {
        if seen_wos.contains(ops_wo.id.as_str()) {
            continue;
        }
        if matches!(
            map_ops_wo_status_to_master(&ops_replay, ops_wo),
            MasterWorkOrderStatus::Completed
                | MasterWorkOrderStatus::Closed
                | MasterWorkOrderStatus::Cancelled
        ) {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&ops_wo.plant))
        {
            continue;
        }
        let pl_id = ops_wo.plant.as_str().to_string();
        for res in &ops_wo.reservations {
            let pid = res.part_id.as_str().to_string();
            if part_filter.as_deref().is_some_and(|f| f != pid) {
                continue;
            }
            let open_req = res.remaining_qty();
            if open_req > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(pid.clone());
                metrics
                    .entry((pid, pl_id.clone()))
                    .or_default()
                    .open_demand_qty += open_req;
            }
        }
    }

    // 5. Open Sales Order demand.
    let sos = list_all_master::<SalesOrderRecord>(&db, &company)?;
    for so in &sos {
        if !matches!(
            so.status,
            MasterSalesOrderStatus::Confirmed
                | MasterSalesOrderStatus::InProduction
                | MasterSalesOrderStatus::PartiallyShipped
        ) {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&so.plant_id))
        {
            continue;
        }
        let pl_id = so.plant_id.as_str().to_string();
        for line in &so.lines {
            let pid = line.item_id.as_str().to_string();
            if part_filter.as_deref().is_some_and(|f| f != pid) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            if open_qty > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(pid.clone());
                metrics
                    .entry((pid, pl_id.clone()))
                    .or_default()
                    .open_demand_qty += open_qty;
            }
        }
    }

    let plants_json: Vec<Value> = plant_names
        .iter()
        .map(|(plant_id, name)| json!({ "plant_id": plant_id, "name": name }))
        .collect();

    let mut parts_json = Vec::new();
    for pid in &part_ids {
        let mut total_unrestricted = Decimal::ZERO;
        let mut total_quarantined = Decimal::ZERO;
        let mut total_in_transit = Decimal::ZERO;
        let mut by_plant = Vec::with_capacity(plant_names.len());
        let mut deficits: Vec<(String, Decimal)> = Vec::new();
        let mut surpluses: Vec<(String, Decimal)> = Vec::new();
        let mut has_shortage = false;

        for (pl_id, pl_name) in &plant_names {
            let m = metrics
                .get(&(pid.clone(), pl_id.clone()))
                .cloned()
                .unwrap_or_default();
            let safety_stock = items_by_id
                .get(pid)
                .and_then(|item| item.plant_mrp.get(pl_id))
                .map(|cfg| cfg.safety_stock.max(Decimal::ZERO))
                .unwrap_or(Decimal::ZERO);
            let in_transit_in = m.ledger_in_transit_in.max(m.sto_in_transit_in);
            let available = (m.unrestricted - m.reserved).max(Decimal::ZERO);
            let net_atp = available + in_transit_in + m.open_po_qty - m.open_demand_qty - safety_stock;

            total_unrestricted += m.unrestricted;
            total_quarantined += m.quarantined;
            total_in_transit += in_transit_in;

            if net_atp < Decimal::ZERO {
                has_shortage = true;
                deficits.push((pl_id.clone(), -net_atp));
            } else if available > Decimal::ZERO && net_atp > Decimal::ZERO {
                let transferable = available.min(net_atp);
                if transferable > Decimal::ZERO {
                    surpluses.push((pl_id.clone(), transferable));
                }
            }

            by_plant.push(json!({
                "plant_id": pl_id,
                "plant_name": pl_name,
                "unrestricted": m.unrestricted.normalize().to_string(),
                "quarantined": m.quarantined.normalize().to_string(),
                "reserved": m.reserved.normalize().to_string(),
                "safety_stock": safety_stock.normalize().to_string(),
                "in_transit_in": in_transit_in.normalize().to_string(),
                "in_transit_out": m.sto_in_transit_out.normalize().to_string(),
                "open_po_qty": m.open_po_qty.normalize().to_string(),
                "open_demand_qty": m.open_demand_qty.normalize().to_string(),
                "available": available.normalize().to_string(),
                "net_atp": net_atp.normalize().to_string(),
            }));
        }

        if shortages_only && !has_shortage {
            continue;
        }

        deficits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        surpluses.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

        let mut transfer_recommendations = Vec::new();
        for (to_plant_id, shortage_qty) in &deficits {
            let mut remaining = *shortage_qty;
            for (from_plant_id, donor_avail) in &mut surpluses {
                if remaining <= Decimal::ZERO {
                    break;
                }
                if *donor_avail <= Decimal::ZERO || from_plant_id == to_plant_id {
                    continue;
                }
                let transferable_snapshot = *donor_avail;
                let suggested = remaining.min(*donor_avail);
                *donor_avail -= suggested;
                remaining -= suggested;
                transfer_recommendations.push(json!({
                    "from_plant_id": from_plant_id,
                    "to_plant_id": to_plant_id,
                    "transferable_qty": transferable_snapshot.normalize().to_string(),
                    "shortage_qty": shortage_qty.normalize().to_string(),
                    "suggested_transfer_qty": suggested.normalize().to_string(),
                }));
            }
        }

        let name = item_names
            .get(pid)
            .cloned()
            .unwrap_or_else(|| pid.clone());
        parts_json.push(json!({
            "part_id": pid,
            "name": name,
            "total_unrestricted": total_unrestricted.normalize().to_string(),
            "total_quarantined": total_quarantined.normalize().to_string(),
            "total_in_transit": total_in_transit.normalize().to_string(),
            "by_plant": by_plant,
            "transfer_recommendations": transfer_recommendations,
        }));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "plants": plants_json,
        "parts": parts_json,
        "active_transfers": active_transfers,
    }))
}

fn resolve_plant_primary_storage_location(
    ledger: &StockLedger,
    plant: &PlantId,
    part_id: Option<&PartId>,
) -> StorageLocation {
    let pick_best = |totals: BTreeMap<String, Decimal>| -> Option<StorageLocation> {
        totals
            .into_iter()
            .filter(|(sloc, qty)| !sloc.trim().is_empty() && *qty > Decimal::ZERO)
            .max_by(|(a_sloc, a_qty), (b_sloc, b_qty)| {
                a_qty.cmp(b_qty).then_with(|| b_sloc.cmp(a_sloc))
            })
            .map(|(sloc, _)| StorageLocation::new(sloc))
    };

    if let Some(target_part) = part_id {
        let mut by_part_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
        for pos in ledger.positions() {
            if pos.key.plant == *plant
                && pos.key.part_id == *target_part
                && pos.key.bucket == StockBucket::Unrestricted
                && pos.on_hand > Decimal::ZERO
            {
                *by_part_sloc
                    .entry(pos.key.storage_location.as_str().trim().to_string())
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
        }
        if let Some(sloc) = pick_best(by_part_sloc) {
            return sloc;
        }
    }

    let mut by_unrestricted_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut by_any_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
    for pos in ledger.positions() {
        if pos.key.plant != *plant || pos.on_hand <= Decimal::ZERO {
            continue;
        }
        let sloc = pos.key.storage_location.as_str().trim().to_string();
        if sloc.is_empty() {
            continue;
        }
        if pos.key.bucket == StockBucket::Unrestricted {
            *by_unrestricted_sloc.entry(sloc.clone()).or_insert(Decimal::ZERO) += pos.on_hand;
        }
        if pos.key.bucket != StockBucket::InTransit {
            *by_any_sloc.entry(sloc).or_insert(Decimal::ZERO) += pos.on_hand;
        }
    }

    pick_best(by_unrestricted_sloc)
        .or_else(|| pick_best(by_any_sloc))
        .unwrap_or_else(|| StorageLocation::new("MAIN"))
}

fn is_sto_dest_sloc_valid_for_plant(
    ledger: &StockLedger,
    receiving_plant: &PlantId,
    supplying_plant: &PlantId,
    candidate: &str,
) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut recv_has_candidate = false;
    let mut recv_has_other = false;
    let mut sup_has_candidate = false;
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO || pos.key.bucket == StockBucket::InTransit {
            continue;
        }
        let sloc = pos.key.storage_location.as_str().trim();
        if pos.key.plant == *receiving_plant {
            if sloc == trimmed {
                recv_has_candidate = true;
            } else if !sloc.is_empty() {
                recv_has_other = true;
            }
        } else if pos.key.plant == *supplying_plant && sloc == trimmed {
            sup_has_candidate = true;
        }
    }
    if recv_has_candidate {
        return true;
    }
    !(recv_has_other && sup_has_candidate)
}

fn extract_sto_candidate_ids(order_id: Option<&str>, reference: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |val: &str| {
        let trimmed = val.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    };
    for raw in [order_id, reference].into_iter().flatten() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(stripped) = trimmed
            .strip_prefix("STO:")
            .or_else(|| trimmed.strip_prefix("sto:"))
        {
            push_unique(stripped);
        }
        push_unique(trimmed);
    }
    out
}

fn resolve_matching_sto_for_movement(
    db: &TenantDb,
    company: &CompanyCode,
    order_id: Option<&str>,
    reference: Option<&str>,
) -> Result<Option<StoRow>, ApiV2Err> {
    for candidate in extract_sto_candidate_ids(order_id, reference) {
        if let Some(row) = db.get_sto(&candidate).map_err(map_erp_err_v2)?
            && row.company == *company
        {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

fn sto_remaining_unshipped(sto: &StoRow) -> Decimal {
    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    (qty_ordered - qty_received - qty_in_transit).max(Decimal::ZERO)
}

fn resolve_matching_sto_for_ship(
    db: &TenantDb,
    company: &CompanyCode,
    order_id: Option<&str>,
    reference: Option<&str>,
    supplying_plant: &PlantId,
    receiving_plant: Option<&PlantId>,
    part_id: &PartId,
) -> Result<Option<StoRow>, ApiV2Err> {
    if let Some(row) = resolve_matching_sto_for_movement(db, company, order_id, reference)?
        && row.part_id == part_id.as_str()
        && !matches!(
            row.status.trim().to_ascii_lowercase().as_str(),
            "received" | "closed" | "cancelled"
        )
    {
        return Ok(Some(row));
    }
    let Some(recv_plant) = receiving_plant else {
        return Ok(None);
    };
    let rows = db
        .list_stos(company, Some(recv_plant.as_str()), None)
        .map_err(map_erp_err_v2)?;
    let mut candidates: Vec<StoRow> = rows
        .into_iter()
        .filter(|row| {
            let st_lower = row.status.trim().to_ascii_lowercase();
            !matches!(st_lower.as_str(), "received" | "closed" | "cancelled")
                && row.supplying_plant == supplying_plant.as_str()
                && row.receiving_plant == recv_plant.as_str()
                && row.part_id == part_id.as_str()
                && sto_remaining_unshipped(row) > Decimal::ZERO
        })
        .collect();
    if candidates.len() == 1 {
        return Ok(candidates.pop());
    }
    Ok(None)
}

fn apply_sto_ship_to_row(
    sto: &mut StoRow,
    ship_qty: Decimal,
    dest_sloc: Option<&str>,
    ship_movement_ids: &[String],
    actor_id: &str,
    updated_seq: u64,
) {
    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);

    let remaining_open = (qty_ordered - qty_received).max(Decimal::ZERO);
    let new_in_transit = (qty_in_transit + ship_qty).min(remaining_open);
    let now_iso = Utc::now().to_rfc3339();

    sto.qty_in_transit_str = new_in_transit.normalize().to_string();
    sto.status = "in_transit".to_string();
    sto.updated_seq = updated_seq;
    sto.updated_at = now_iso.clone();

    let mut payload_val: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload_val.as_object_mut() {
        obj.insert("qty_in_transit".to_string(), json!(sto.qty_in_transit_str));
        obj.insert("status".to_string(), json!(sto.status));
        obj.insert("dispatched".to_string(), json!(true));
        if let Some(sloc) = dest_sloc.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("dest_storage_location".to_string(), json!(sloc));
        }
        obj.insert("shipped_by".to_string(), json!(actor_id));
        obj.insert("shipped_at".to_string(), json!(now_iso));
        if !ship_movement_ids.is_empty() {
            for field in ["movement_ids", "ship_movement_ids"] {
                let mut existing_ids: Vec<String> = obj
                    .get(field)
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                for mid in ship_movement_ids {
                    if !existing_ids.iter().any(|x| x == mid) {
                        existing_ids.push(mid.clone());
                    }
                }
                obj.insert(field.to_string(), json!(existing_ids));
            }
        }
    }
    sto.payload_json = serde_json::to_string(&payload_val).unwrap_or_else(|_| "{}".to_string());
}

fn apply_sto_receipt_to_row(
    sto: &mut StoRow,
    receive_qty: Decimal,
    dest_sloc: Option<&str>,
    receipt_movement_ids: &[String],
    actor_id: &str,
    updated_seq: u64,
) {
    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);

    let new_received = qty_received + receive_qty;
    let remaining_open = (qty_ordered - new_received).max(Decimal::ZERO);
    let new_in_transit = (qty_in_transit - receive_qty)
        .max(Decimal::ZERO)
        .min(remaining_open);
    let new_status = if new_received >= qty_ordered {
        "received"
    } else {
        "partially_received"
    };
    let now_iso = Utc::now().to_rfc3339();

    sto.qty_received_str = new_received.normalize().to_string();
    sto.qty_in_transit_str = new_in_transit.normalize().to_string();
    sto.status = new_status.to_string();
    sto.updated_seq = updated_seq;
    sto.updated_at = now_iso.clone();

    let mut payload_val: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload_val.as_object_mut() {
        obj.insert("qty_received".to_string(), json!(sto.qty_received_str));
        obj.insert("qty_in_transit".to_string(), json!(sto.qty_in_transit_str));
        obj.insert("status".to_string(), json!(sto.status));
        if let Some(sloc) = dest_sloc.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("dest_storage_location".to_string(), json!(sloc));
        }
        obj.insert("received_by".to_string(), json!(actor_id));
        obj.insert("received_at".to_string(), json!(now_iso));
        if !receipt_movement_ids.is_empty() {
            let mut existing_ids: Vec<String> = obj
                .get("receipt_movement_ids")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            for mid in receipt_movement_ids {
                if !existing_ids.iter().any(|x| x == mid) {
                    existing_ids.push(mid.clone());
                }
            }
            obj.insert("receipt_movement_ids".to_string(), json!(existing_ids));
        }
    }
    sto.payload_json = serde_json::to_string(&payload_val).unwrap_or_else(|_| "{}".to_string());
}

#[derive(Debug, Deserialize)]
struct ExpediteTransferBody {
    #[serde(default)]
    company: Option<String>,
    from_plant_id: String,
    to_plant_id: String,
    part_id: String,
    qty: FlexDec,
    #[serde(default)]
    required_date: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    linked_work_order_id: Option<String>,
    #[serde(default)]
    linked_sales_order_id: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default, alias = "to_storage_location")]
    dest_storage_location: Option<String>,
    #[serde(default)]
    dispatch_now: Option<bool>,
}

/// `POST /api/v2/tenants/{tenant}/ops/transfers/expedite`
///
/// Creates an inter-plant expedite Stock Transfer Order (`StoRow` + `ops.transfer_expedited`) and,
/// when `dispatch_now` is active, immediately posts SAP `641` (`MovementType::StoShip`) from
/// `from_plant_id` into `InTransit` at `to_plant_id` so Stock on Shelf and MD04 update live.
async fn post_ops_expedite_transfer(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write_any(&principal, &default_company, None, EXPEDITE_TRANSFER_PERMS)?;

    let req: ExpediteTransferBody = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let from_plant_str = req.from_plant_id.trim().to_string();
    let to_plant_str = req.to_plant_id.trim().to_string();
    let part_id_str = req.part_id.trim().to_string();
    if from_plant_str.is_empty() || to_plant_str.is_empty() {
        return Err(ApiV2Err::validation(
            "Both from_plant_id and to_plant_id are required.",
        ));
    }
    if from_plant_str == to_plant_str {
        return Err(ApiV2Err::validation(
            "Source plant and destination plant must be different.",
        ));
    }
    if part_id_str.is_empty() {
        return Err(ApiV2Err::validation("part_id is required."));
    }
    let qty = req.qty.parse("qty")?;
    if qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Transfer quantity must be greater than zero.",
        ));
    }
    let priority = trim_non_empty(req.priority.as_deref())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "expedite".to_string());
    if !matches!(priority.as_str(), "normal" | "expedite" | "critical") {
        return Err(ApiV2Err::validation(format!(
            "Unsupported priority '{priority}'; expected 'normal', 'expedite', or 'critical'."
        )));
    }

    let from_plant = PlantId::new(&from_plant_str);
    let to_plant = PlantId::new(&to_plant_str);
    let part_id = PartId::new(&part_id_str);
    enforce_tenant_write_any(&principal, &company, Some(&from_plant), EXPEDITE_TRANSFER_PERMS)?;
    enforce_tenant_write_any(&principal, &company, Some(&to_plant), EXPEDITE_TRANSFER_PERMS)?;

    let plants = list_all_master::<PlantRecord>(&db, &company)?;
    let plant_id_set: BTreeSet<&str> = plants.iter().map(|p| p.plant_id.as_str()).collect();
    if !plant_id_set.contains(from_plant_str.as_str()) {
        return Err(ApiV2Err::validation(format!(
            "Source plant '{from_plant_str}' was not found in company '{}'.",
            company.as_str()
        )));
    }
    if !plant_id_set.contains(to_plant_str.as_str()) {
        return Err(ApiV2Err::validation(format!(
            "Destination plant '{to_plant_str}' was not found in company '{}'.",
            company.as_str()
        )));
    }

    let today = Utc::now().date_naive();
    let required_date = parse_date_opt(req.required_date.as_deref(), "required_date")?.unwrap_or(today);
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

    // Inspect live StockLedger unrestricted positions at `from_plant` for `part_id`.
    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let sloc_hint = trim_non_empty(req.storage_location.as_deref());
    let mut source_positions: Vec<_> = ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == from_plant
                && pos.key.part_id == part_id
                && pos.key.bucket == StockBucket::Unrestricted
                && pos.available() > Decimal::ZERO
                && sloc_hint
                    .as_deref()
                    .is_none_or(|sl| pos.key.storage_location.as_str() == sl)
        })
        .cloned()
        .collect();
    source_positions.sort_by(|a, b| {
        a.key
            .storage_location
            .cmp(&b.key.storage_location)
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });
    let available_at_from: Decimal = source_positions.iter().map(|p| p.available()).sum();

    let can_post_stock = !principal.is_agent && principal.actor.has_permission(Permission::PostStock);
    let should_dispatch = match req.dispatch_now {
        Some(true) => {
            if !can_post_stock {
                return Err(ApiV2Err::forbidden(
                    "Dispatching physical 641 transfer goods issue requires human PostStock permission; omit dispatch_now or set dispatch_now=false to queue an open expedited STO for Warehouse.",
                ));
            }
            if available_at_from < qty {
                return Err(ApiV2Err::validation(format!(
                    "Source plant '{from_plant_str}' has only {} unrestricted available units of '{part_id_str}'; cannot dispatch {}.",
                    available_at_from.normalize(),
                    qty.normalize()
                )));
            }
            true
        }
        Some(false) => false,
        None => can_post_stock && available_at_from >= qty,
    };

    let seq = db
        .next_sequence(&format!("STO-EXP-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let transfer_id = format!("STO-EXP-{seq:04}");

    let resolved_dest_sloc = trim_non_empty(req.dest_storage_location.as_deref())
        .map(StorageLocation::new)
        .unwrap_or_else(|| {
            resolve_plant_primary_storage_location(&ledger, &to_plant, Some(&part_id))
        });

    let mut movement_ids: Vec<String> = Vec::new();
    if should_dispatch {
        let policy = build_tenant_ledger_policy(&db, &company, "v2-ops-transfer")?;
        let mut remaining = qty;
        for pos in &source_positions {
            if remaining <= Decimal::ZERO {
                break;
            }
            let take = remaining.min(pos.available());
            if take <= Decimal::ZERO {
                continue;
            }
            let mvt = MovementRequest {
                movement_type: MovementType::StoShip,
                company: company.clone(),
                plant: from_plant.clone(),
                storage_location: pos.key.storage_location.clone(),
                part_id: part_id.clone(),
                qty: Qty::new(take, pos.base_unit),
                posting_date,
                occurred_at: None,
                bucket: StockBucket::Unrestricted,
                dest_plant: Some(to_plant.clone()),
                dest_storage_location: Some(resolved_dest_sloc.clone()),
                dest_bucket: Some(StockBucket::InTransit),
                unit_cost: None,
                currency: None,
                fx_rate: None,
                lot_id: pos.key.lot_id.clone(),
                serial_no: pos.key.serial_no.clone(),
                reference: format!("STO:{transfer_id}"),
                order_id: Some(transfer_id.clone()),
                planned_qty: None,
                wbs_id: None,
                cost_center: None,
                partner_company: None,
                source_plant: None,
                source_storage_location: None,
                consume_reservation: false,
                reason: Some(
                    trim_non_empty(req.notes.as_deref())
                        .unwrap_or_else(|| format!("Expedite transfer {transfer_id} ({priority})")),
                ),
                git_commit: None,
                correlation_id: None,
                reverses_event_id: None,
                service_fee_total: None,
                dest_inventory_class: None,
                target_layer_id: None,
            };
            let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
                .map_err(map_erp_err_v2)?;
            movement_ids.push(res.stock_event_id.to_string());
            remaining -= take;
        }
    }

    let from_plant_remaining_stock = if should_dispatch {
        (available_at_from - qty).max(Decimal::ZERO)
    } else {
        available_at_from
    };
    let status = if should_dispatch {
        "in_transit"
    } else {
        "open"
    };
    let sto_payload = json!({
        "sto_id": transfer_id,
        "transfer_id": transfer_id,
        "company": company.as_str(),
        "supplying_plant": from_plant_str,
        "receiving_plant": to_plant_str,
        "part_id": part_id_str,
        "qty_ordered": qty.normalize().to_string(),
        "qty_in_transit": if should_dispatch { qty.normalize().to_string() } else { "0".to_string() },
        "qty_received": "0",
        "due_date": required_date.to_string(),
        "status": status,
        "priority": priority,
        "dispatched": should_dispatch,
        "dest_storage_location": resolved_dest_sloc.as_str(),
        "linked_work_order_id": trim_non_empty(req.linked_work_order_id.as_deref()),
        "linked_sales_order_id": trim_non_empty(req.linked_sales_order_id.as_deref()),
        "notes": trim_non_empty(req.notes.as_deref()),
        "movement_ids": movement_ids,
        "created_by": principal.actor.id,
    });

    let ev = EventEnvelope::new(
        company.clone(),
        Some(from_plant.clone()),
        &principal.actor.id,
        "v2-ops-transfer",
        "ops_transfer_expedite",
        &transfer_id,
        "ops.transfer_expedited",
        sto_payload.clone(),
    );
    let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
    let seq_num = appended.first().and_then(|e| e.seq).unwrap_or(0);

    let sto_row = StoRow {
        sto_id: transfer_id.clone(),
        company: company.clone(),
        supplying_plant: from_plant_str,
        receiving_plant: to_plant_str,
        part_id: part_id_str,
        qty_ordered_str: qty.normalize().to_string(),
        qty_in_transit_str: if should_dispatch {
            qty.normalize().to_string()
        } else {
            "0".to_string()
        },
        qty_received_str: "0".to_string(),
        due_date: Some(required_date.to_string()),
        status: status.to_string(),
        segment: None,
        payload_json: serde_json::to_string(&sto_payload).unwrap_or_else(|_| "{}".to_string()),
        updated_seq: seq_num,
        updated_at: Utc::now().to_rfc3339(),
    };
    db.upsert_sto(&sto_row).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "ops.transfer_expedited",
            "company": company.as_str(),
            "transfer_id": transfer_id,
            "dispatched": should_dispatch,
            "actor": principal.actor.id,
        }),
    );

    let movement_id = movement_ids.first().cloned();
    created_v2(json!({
        "transfer_id": transfer_id,
        "sto": sto_row,
        "dispatched": should_dispatch,
        "dest_storage_location": resolved_dest_sloc.as_str(),
        "from_plant_available_stock": available_at_from.normalize().to_string(),
        "from_plant_remaining_stock": from_plant_remaining_stock.normalize().to_string(),
        "movement_id": movement_id,
        "movement_ids": movement_ids,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ShipTransferBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(
        default,
        alias = "from_storage_location",
        alias = "storage_location"
    )]
    source_storage_location: Option<String>,
    #[serde(default, alias = "to_storage_location")]
    dest_storage_location: Option<String>,
    #[serde(default, alias = "quantity")]
    qty: Option<FlexDec>,
    #[serde(default)]
    posting_date: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/transfers/{id}/ship`
///
/// Posts SAP `641` (`MovementType::StoShip`) moving supplying-plant `Unrestricted` stock into
/// receiving-plant `InTransit` stock and updates the `proj_stos` row atomically.
async fn post_ops_ship_transfer(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, transfer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &default_company, None, Permission::PostStock)?;

    let req: ShipTransferBody = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ShipTransferBody::default()
    } else {
        parse_json_body(&body)?
    };
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let sto_id_trimmed = transfer_id.trim();
    let mut sto = db
        .get_sto(sto_id_trimmed)
        .map_err(map_erp_err_v2)?
        .filter(|row| row.company == company)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Stock Transfer Order '{sto_id_trimmed}' was not found."
            ))
        })?;

    let sup_plant = PlantId::new(&sto.supplying_plant);
    let recv_plant = PlantId::new(&sto.receiving_plant);
    let part_id = PartId::new(&sto.part_id);
    enforce_tenant_write(&principal, &company, Some(&sup_plant), Permission::PostStock)?;

    let status_lower = sto.status.trim().to_ascii_lowercase();
    if matches!(status_lower.as_str(), "received" | "closed" | "cancelled") {
        return Err(ApiV2Err::conflict(format!(
            "Stock Transfer Order '{}' is already '{}' and cannot be shipped.",
            sto.sto_id, sto.status
        )));
    }

    let remaining_unshipped = sto_remaining_unshipped(&sto);
    if remaining_unshipped <= Decimal::ZERO {
        return Err(ApiV2Err::conflict(format!(
            "Stock Transfer Order '{}' has no remaining unshipped quantity to dispatch.",
            sto.sto_id
        )));
    }

    let ship_qty = match req.qty {
        Some(ref raw_qty) => raw_qty.parse("qty")?,
        None => remaining_unshipped,
    };
    if ship_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Ship quantity must be greater than zero.",
        ));
    }
    if ship_qty > remaining_unshipped {
        return Err(ApiV2Err::validation(format!(
            "Ship quantity ({}) exceeds remaining unshipped transfer quantity ({}) for '{}'.",
            ship_qty.normalize(),
            remaining_unshipped.normalize(),
            sto.sto_id
        )));
    }

    let today = Utc::now().date_naive();
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let source_sloc_hint = trim_non_empty(req.source_storage_location.as_deref());
    let mut source_positions: Vec<_> = ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == sup_plant
                && pos.key.part_id == part_id
                && pos.key.bucket == StockBucket::Unrestricted
                && pos.available() > Decimal::ZERO
                && source_sloc_hint
                    .as_deref()
                    .is_none_or(|sl| pos.key.storage_location.as_str() == sl)
        })
        .cloned()
        .collect();
    source_positions.sort_by(|a, b| {
        a.key
            .storage_location
            .cmp(&b.key.storage_location)
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });
    let available_at_sup: Decimal = source_positions.iter().map(|p| p.available()).sum();
    if available_at_sup < ship_qty {
        return Err(ApiV2Err::validation(format!(
            "Supplying plant '{}' has only {} unrestricted available units of '{}' ready to ship (requested {}).",
            sup_plant.as_str(),
            available_at_sup.normalize(),
            part_id.as_str(),
            ship_qty.normalize()
        )));
    }

    let extra_payload: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    let dest_sloc = if let Some(explicit) = trim_non_empty(req.dest_storage_location.as_deref()) {
        StorageLocation::new(explicit)
    } else if let Some(sto_sloc) = extra_payload
        .get("dest_storage_location")
        .and_then(|v| v.as_str())
        .and_then(|s| trim_non_empty(Some(s)))
        && is_sto_dest_sloc_valid_for_plant(&ledger, &recv_plant, &sup_plant, &sto_sloc)
    {
        StorageLocation::new(sto_sloc)
    } else {
        resolve_plant_primary_storage_location(&ledger, &recv_plant, Some(&part_id))
    };

    let policy = build_tenant_ledger_policy(&db, &company, "ops-transfer-ship")?;
    let mut movement_ids: Vec<String> = Vec::new();
    let mut journal_entry_ids: Vec<String> = Vec::new();
    let mut remaining = ship_qty;
    for pos in &source_positions {
        if remaining <= Decimal::ZERO {
            break;
        }
        let take = remaining.min(pos.available());
        if take <= Decimal::ZERO {
            continue;
        }
        let mut mvt = MovementRequest::sto_ship(
            company.clone(),
            sup_plant.clone(),
            pos.key.storage_location.clone(),
            recv_plant.clone(),
            dest_sloc.clone(),
            part_id.clone(),
            Qty::new(take, pos.base_unit),
            posting_date,
            format!("STO:{}", sto.sto_id),
        );
        mvt.order_id = Some(sto.sto_id.clone());
        mvt.lot_id = pos.key.lot_id.clone();
        mvt.serial_no = pos.key.serial_no.clone();
        mvt.reason = Some(format!(
            "Ship inter-plant transfer {} from {} to {}/{}",
            sto.sto_id,
            sup_plant.as_str(),
            recv_plant.as_str(),
            dest_sloc.as_str()
        ));
        let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
            .map_err(map_erp_err_v2)?;
        movement_ids.push(res.stock_event_id.to_string());
        if let Some(ref je) = res.journal_entry {
            journal_entry_ids.push(je.id.clone());
        } else if let Some(jev) = res.journal_events.first() {
            journal_entry_ids.push(jev.id.to_string());
        }
        remaining -= take;
    }

    let ev = EventEnvelope::new(
        company.clone(),
        Some(sup_plant.clone()),
        &principal.actor.id,
        "ops-transfer-ship",
        "ops_transfer_expedite",
        &sto.sto_id,
        "ops.transfer_shipped",
        json!({
            "sto_id": sto.sto_id,
            "transfer_id": sto.sto_id,
            "company": company.as_str(),
            "supplying_plant": sup_plant.as_str(),
            "receiving_plant": recv_plant.as_str(),
            "dest_storage_location": dest_sloc.as_str(),
            "part_id": part_id.as_str(),
            "shipped_qty": ship_qty.normalize().to_string(),
            "posting_date": posting_date.to_string(),
            "movement_ids": movement_ids,
            "journal_entry_ids": journal_entry_ids,
        }),
    );
    let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
    let seq_num = appended
        .first()
        .and_then(|e| e.seq)
        .unwrap_or(sto.updated_seq);

    apply_sto_ship_to_row(
        &mut sto,
        ship_qty,
        Some(dest_sloc.as_str()),
        &movement_ids,
        &principal.actor.id,
        seq_num,
    );
    db.upsert_sto(&sto).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "ops.transfer_shipped",
            "company": company.as_str(),
            "transfer_id": sto.sto_id,
            "status": sto.status,
            "dest_storage_location": dest_sloc.as_str(),
            "shipped_qty": ship_qty.normalize().to_string(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "transfer": sto,
        "sto": sto,
        "movement_id": movement_ids.first().cloned(),
        "movement_ids": movement_ids,
        "journal_entry_id": journal_entry_ids.first().cloned(),
        "status": sto.status,
        "dest_storage_location": dest_sloc.as_str(),
        "shipped_qty": ship_qty.normalize().to_string(),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ReceiveTransferBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default, alias = "dest_storage_location", alias = "to_storage_location")]
    storage_location: Option<String>,
    #[serde(default, alias = "quantity")]
    qty: Option<FlexDec>,
    #[serde(default)]
    posting_date: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/ops/transfers/{id}/receive`
///
/// Posts SAP `101-STO` (`MovementType::StoReceive`) moving in-transit inter-plant stock into
/// destination `Unrestricted` stock and updates the `proj_stos` row atomically.
async fn post_ops_receive_transfer(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, transfer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let default_company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &default_company, None, Permission::PostStock)?;

    let req: ReceiveTransferBody = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReceiveTransferBody::default()
    } else {
        parse_json_body(&body)?
    };
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let sto_id_trimmed = transfer_id.trim();
    let mut sto = db
        .get_sto(sto_id_trimmed)
        .map_err(map_erp_err_v2)?
        .filter(|row| row.company == company)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Stock Transfer Order '{sto_id_trimmed}' was not found."
            ))
        })?;

    let recv_plant = PlantId::new(&sto.receiving_plant);
    let sup_plant = PlantId::new(&sto.supplying_plant);
    let part_id = PartId::new(&sto.part_id);
    enforce_tenant_write(&principal, &company, Some(&recv_plant), Permission::PostStock)?;

    let status_lower = sto.status.trim().to_ascii_lowercase();
    if matches!(status_lower.as_str(), "received" | "closed" | "cancelled") {
        return Err(ApiV2Err::conflict(format!(
            "Stock Transfer Order '{}' is already '{}' and cannot be received again.",
            sto.sto_id, sto.status
        )));
    }

    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let remaining_open = (qty_ordered - qty_received).max(Decimal::ZERO);
    if remaining_open <= Decimal::ZERO {
        return Err(ApiV2Err::conflict(format!(
            "Stock Transfer Order '{}' has no remaining open quantity to receive.",
            sto.sto_id
        )));
    }

    let receive_qty = match req.qty {
        Some(ref raw_qty) => raw_qty.parse("qty")?,
        None => remaining_open,
    };
    if receive_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Receive quantity must be greater than zero.",
        ));
    }
    if receive_qty > remaining_open {
        return Err(ApiV2Err::validation(format!(
            "Receive quantity ({}) exceeds remaining open transfer quantity ({}) for '{}'.",
            receive_qty.normalize(),
            remaining_open.normalize(),
            sto.sto_id
        )));
    }

    let today = Utc::now().date_naive();
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let mut in_transit_positions: Vec<_> = ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == recv_plant
                && pos.key.part_id == part_id
                && pos.key.bucket == StockBucket::InTransit
                && pos.on_hand > Decimal::ZERO
        })
        .cloned()
        .collect();
    in_transit_positions.sort_by(|a, b| {
        a.key
            .storage_location
            .cmp(&b.key.storage_location)
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });
    let available_in_transit: Decimal = in_transit_positions.iter().map(|p| p.on_hand).sum();
    if available_in_transit < receive_qty {
        return Err(ApiV2Err::validation(format!(
            "Plant '{}' has only {} in-transit units of '{}' ready to receive (requested {}). Ship the transfer first before posting receipt.",
            recv_plant.as_str(),
            available_in_transit.normalize(),
            part_id.as_str(),
            receive_qty.normalize()
        )));
    }

    let extra_payload: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    let dest_sloc = if let Some(explicit) = trim_non_empty(req.storage_location.as_deref()) {
        StorageLocation::new(explicit)
    } else if let Some(sto_sloc) = extra_payload
        .get("dest_storage_location")
        .and_then(|v| v.as_str())
        .and_then(|s| trim_non_empty(Some(s)))
        && is_sto_dest_sloc_valid_for_plant(&ledger, &recv_plant, &sup_plant, &sto_sloc)
    {
        StorageLocation::new(sto_sloc)
    } else {
        resolve_plant_primary_storage_location(&ledger, &recv_plant, Some(&part_id))
    };

    let policy = build_tenant_ledger_policy(&db, &company, "v2-ops-transfer-receive")?;
    let mut movement_ids: Vec<String> = Vec::new();
    let mut journal_entry_ids: Vec<String> = Vec::new();
    let mut remaining = receive_qty;
    for pos in &in_transit_positions {
        if remaining <= Decimal::ZERO {
            break;
        }
        let take = remaining.min(pos.on_hand);
        if take <= Decimal::ZERO {
            continue;
        }
        let mut mvt = MovementRequest::sto_receive(
            company.clone(),
            recv_plant.clone(),
            dest_sloc.clone(),
            part_id.clone(),
            Qty::new(take, pos.base_unit),
            posting_date,
            format!("STO:{}", sto.sto_id),
        );
        mvt.source_plant = Some(pos.key.plant.clone());
        mvt.source_storage_location = Some(pos.key.storage_location.clone());
        mvt.order_id = Some(sto.sto_id.clone());
        mvt.lot_id = pos.key.lot_id.clone();
        mvt.serial_no = pos.key.serial_no.clone();
        mvt.reason = Some(format!(
            "Receive inter-plant transfer {} into {}",
            sto.sto_id,
            dest_sloc.as_str()
        ));
        let res = LedgerService::post_movement(db.as_ref(), &principal.actor, &policy, mvt)
            .map_err(map_erp_err_v2)?;
        movement_ids.push(res.stock_event_id.to_string());
        if let Some(ref je) = res.journal_entry {
            journal_entry_ids.push(je.id.clone());
        } else if let Some(jev) = res.journal_events.first() {
            journal_entry_ids.push(jev.id.to_string());
        }
        remaining -= take;
    }

    let ev = EventEnvelope::new(
        company.clone(),
        Some(recv_plant.clone()),
        &principal.actor.id,
        "v2-ops-transfer-receive",
        "ops_transfer_expedite",
        &sto.sto_id,
        "ops.transfer_received",
        json!({
            "sto_id": sto.sto_id,
            "transfer_id": sto.sto_id,
            "company": company.as_str(),
            "receiving_plant": recv_plant.as_str(),
            "storage_location": dest_sloc.as_str(),
            "part_id": part_id.as_str(),
            "received_qty": receive_qty.normalize().to_string(),
            "posting_date": posting_date.to_string(),
            "movement_ids": movement_ids,
            "journal_entry_ids": journal_entry_ids,
        }),
    );
    let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
    let seq_num = appended
        .first()
        .and_then(|e| e.seq)
        .unwrap_or(sto.updated_seq);

    apply_sto_receipt_to_row(
        &mut sto,
        receive_qty,
        Some(dest_sloc.as_str()),
        &movement_ids,
        &principal.actor.id,
        seq_num,
    );
    db.upsert_sto(&sto).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "ops.transfer_received",
            "company": company.as_str(),
            "transfer_id": sto.sto_id,
            "status": sto.status,
            "storage_location": dest_sloc.as_str(),
            "received_qty": receive_qty.normalize().to_string(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "transfer": sto,
        "sto": sto,
        "movement_id": movement_ids.first().cloned(),
        "movement_ids": movement_ids,
        "journal_entry_id": journal_entry_ids.first().cloned(),
        "status": sto.status,
        "storage_location": dest_sloc.as_str(),
        "received_qty": receive_qty.normalize().to_string(),
    }))
}

/// Extension router hook populated by Wave 2 (`BE-W2-C`) for additional `/ops/*`, `/procure/*`,
/// `/sales/*`, `/mes/*`, `/maintenance/*`, and `/wms/*` routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        .route("/tenants/{tenant}/mes/executions", get(get_mes_executions))
        .route(
            "/tenants/{tenant}/ops/estimates/{estimate_id}/convert-to-sales-order",
            post(post_ops_convert_estimate_to_sales_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders",
            get(get_ops_work_orders).post(post_ops_create_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/availability",
            get(get_ops_work_order_availability),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/release",
            post(post_ops_release_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/split",
            post(post_ops_split_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/kit",
            post(post_ops_kit_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/remnant-return",
            post(post_ops_remnant_return),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/outside-process/send",
            post(post_ops_outside_process_send),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/outside-process/receive",
            post(post_ops_outside_process_receive),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/confirm",
            post(post_ops_confirm_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/complete",
            post(post_ops_complete_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/reschedule",
            post(post_ops_reschedule_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/cancel",
            post(post_ops_cancel_work_order),
        )
        .route(
            "/tenants/{tenant}/ops/sales-orders/{id}/lines/{line_no}/release-mto-wo",
            post(post_ops_release_mto_wo),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders",
            post(post_procure_create_po),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders/{id}/lines/{line_no}",
            patch(patch_procure_po_line),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders/{id}/issue",
            post(post_procure_issue_po),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders/{id}/expedite",
            post(post_procure_expedite_po),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders/{id}/receive",
            post(post_procure_receive_po),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders/{id}/reschedule",
            post(post_procure_reschedule_po),
        )
        .route(
            "/tenants/{tenant}/procure/purchase-orders/{id}/cancel",
            post(post_procure_cancel_po),
        )
        .route(
            "/tenants/{tenant}/procure/requisitions/non-stock",
            post(post_procure_create_non_stock_pr),
        )
        .route(
            "/tenants/{tenant}/procure/one-time-vendor-requests",
            get(get_procure_one_time_vendor_requests)
                .post(post_procure_create_one_time_vendor_request),
        )
        .route(
            "/tenants/{tenant}/procure/one-time-vendor-requests/{id}/approve",
            post(post_procure_approve_one_time_vendor_request),
        )
        .route(
            "/tenants/{tenant}/procure/one-time-vendor-requests/{id}/reject",
            post(post_procure_reject_one_time_vendor_request),
        )
        .route(
            "/tenants/{tenant}/procure/buyer-queue",
            get(get_procure_buyer_queue),
        )
        .route(
            "/tenants/{tenant}/procure/non-stock/{pr_id}/trace",
            get(get_procure_non_stock_trace),
        )
        .route(
            "/tenants/{tenant}/procure/requisitions/convert-to-po",
            post(post_procure_convert_requisitions_to_po),
        )
        .route(
            "/tenants/{tenant}/procure/requisitions/{id}/convert-to-po",
            post(post_procure_convert_single_requisition_to_po),
        )
        .route(
            "/tenants/{tenant}/ops/multi-plant-stock",
            get(get_ops_multi_plant_stock),
        )
        .route(
            "/tenants/{tenant}/ops/transfers/expedite",
            post(post_ops_expedite_transfer),
        )
        .route(
            "/tenants/{tenant}/ops/transfers/{id}/ship",
            post(post_ops_ship_transfer),
        )
        .route(
            "/tenants/{tenant}/ops/transfers/{id}/receive",
            post(post_ops_receive_transfer),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/ship",
            post(post_sales_ship_order),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/reschedule",
            post(post_sales_reschedule_order),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/cancel",
            post(post_sales_cancel_order),
        )
        .route(
            "/tenants/{tenant}/sales/quotes",
            get(get_sales_quotes).post(post_sales_quote),
        )
        .route(
            "/tenants/{tenant}/sales/quotes/{id}/award",
            post(post_sales_award_quote),
        )
        .route(
            "/tenants/{tenant}/sales/quotes/{id}/pdf",
            get(get_sales_quote_pdf),
        )
        .route("/tenants/{tenant}/wms/bins", get(get_wms_bins))
        .route("/tenants/{tenant}/wms/waves/pick", post(post_wms_wave_pick))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn call_json(
        app: &axum::Router,
        method: Method,
        uri: &str,
        bearer: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        (status, parsed)
    }

    #[tokio::test]
    async fn non_stock_pr_convert_carries_cost_vendor_currency_and_allows_pre_receipt_patch() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "pr-cost-co",
                "company_code": "PR01",
                "legal_name": "PR Cost Test Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Vendor denominated in EUR
        let (st_v, r_v) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/pr-cost-co/master/vendors",
            &owner_tok,
            Some(&json!({
                "id": "V-EUR-1",
                "company": "PR01",
                "code": "VEUR1",
                "name": "Bavaria Spindle Service GmbH",
                "currency": "EUR",
                "payment_terms_days": 30
            })),
        )
        .await;
        assert_eq!(st_v, StatusCode::CREATED, "{r_v}");

        // Non-stock PR with estimated_unit_cost = 450.00 (no explicit currency -> inherits vendor EUR)
        let (st_pr, r_pr) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/pr-cost-co/master/requisitions",
            &owner_tok,
            Some(&json!({
                "id": "PR-NS-450",
                "company": "PR01",
                "plant_id": "PR01-01",
                "item_id": "CALIBRATION-SVC",
                "qty": "2",
                "unit": "ea",
                "needed_date": "2026-06-20",
                "preferred_vendor_id": "V-EUR-1",
                "item_category": "service",
                "description": "CMM Annual Calibration",
                "expense_account": "6400",
                "cost_center": "CC-QA",
                "estimated_unit_cost": "450.00"
            })),
        )
        .await;
        assert_eq!(st_pr, StatusCode::CREATED, "{r_pr}");

        // Convert single PR -> PO
        let (st_cv, r_cv) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/pr-cost-co/procure/requisitions/PR-NS-450/convert-to-po",
            &owner_tok,
            Some(&json!({ "company": "PR01" })),
        )
        .await;
        assert_eq!(st_cv, StatusCode::CREATED, "{r_cv}");
        let po_id = r_cv["data"]["record"]["id"].as_str().unwrap().to_string();
        assert_eq!(r_cv["data"]["record"]["currency"], "EUR");
        assert_eq!(r_cv["data"]["record"]["lines"][0]["unit_cost"], "450.00");

        // PATCH open PO line before receipt to adjust unit_cost + cost_center
        let (st_patch, r_patch) = call_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/pr-cost-co/procure/purchase-orders/{po_id}/lines/10"),
            &owner_tok,
            Some(&json!({
                "company": "PR01",
                "unit_cost": "525.50",
                "cost_center": "CC-MFG",
                "reason": "Vendor final quote revision"
            })),
        )
        .await;
        assert_eq!(st_patch, StatusCode::OK, "{r_patch}");
        assert_eq!(r_patch["data"]["line"]["unit_cost"], "525.50");
        assert_eq!(r_patch["data"]["line"]["cost_center"], "CC-MFG");
        assert_eq!(r_patch["data"]["purchase_order"]["lines"][0]["unit_price"], "525.50");
    }

    #[tokio::test]
    async fn books_then_ops_mixed_partial_po_receipt_preserves_prior_qty_received() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mix-rcpt-co",
                "company_code": "MX01",
                "legal_name": "Mixed Receipt Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let (st_it, r_it) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mix-rcpt-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "RAW-BAR-1",
                "company": "MX01",
                "sku": "RAW-BAR-1",
                "name": "4140 Steel Bar",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "25.000000",
                "default_sell_price": "50.00"
            })),
        )
        .await;
        assert_eq!(st_it, StatusCode::CREATED, "{r_it}");

        // Seed MasterStore PO already partially received (4 of 10) from Books with zero EventStore po.* events yet
        let (st_po, r_po) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mix-rcpt-co/master/purchase-orders",
            &owner_tok,
            Some(&json!({
                "id": "PO-MIX-1",
                "company": "MX01",
                "plant_id": "MX01-01",
                "vendor_id": "V-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "partially_received",
                "lines": [{
                    "line_no": 10,
                    "item_id": "RAW-BAR-1",
                    "description": "4140 Steel Bar",
                    "unit_cost": "25.00",
                    "unit": "ea",
                    "qty_ordered": "10",
                    "qty_received": "4"
                }]
            })),
        )
        .await;
        assert_eq!(st_po, StatusCode::CREATED, "{r_po}");

        // Over-receipt (7 more -> 11 > 10) MUST be rejected!
        let (st_over, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mix-rcpt-co/procure/purchase-orders/PO-MIX-1/receive",
            &owner_tok,
            Some(&json!({
                "company": "MX01",
                "lines": [{ "po_line_no": 10, "quantity_received": "7" }]
            })),
        )
        .await;
        assert_eq!(st_over, StatusCode::UNPROCESSABLE_ENTITY);

        // Receiving 3 more -> cumulative received must be 7 (NOT overwritten to 3!)
        let (st_ok, r_ok) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mix-rcpt-co/procure/purchase-orders/PO-MIX-1/receive",
            &owner_tok,
            Some(&json!({
                "company": "MX01",
                "lines": [{ "po_line_no": 10, "quantity_received": "3" }]
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::CREATED, "{r_ok}");
        assert_eq!(r_ok["data"]["purchase_order"]["lines"][0]["received_qty"], "7");

        let (st_get, r_get) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mix-rcpt-co/master/purchase-orders/PO-MIX-1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_get, StatusCode::OK, "{r_get}");
        assert_eq!(r_get["data"]["data"]["lines"][0]["qty_received"], "7");
        assert_eq!(r_get["data"]["data"]["status"], "partially_received");
    }

    #[tokio::test]
    async fn cu50_configured_mto_quote_award_and_release_mto_wo_plus_wo_split() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mto-split-co",
                "company_code": "MS01",
                "legal_name": "MTO Split Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let (st_c, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mto-split-co/master/customers",
            &owner_tok,
            Some(&json!({
                "id": "CUST-MTO-1",
                "company": "MS01",
                "code": "CMTO1",
                "name": "Midwest Crane OEM"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED);

        // Create configured MTO quote with dynamic SKU not in master/items
        let cfg_sku = "VT-MCR-NONE-COMPACT-400-IEC80-4-20-230V";
        let (st_q, r_q) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mto-split-co/sales/quotes",
            &owner_tok,
            Some(&json!({
                "id": "QT-MTO-1",
                "company": "MS01",
                "customer_id": "CUST-MTO-1",
                "title": "Configured Cable Reel",
                "lines": [{
                    "line_no": 10,
                    "item_id": cfg_sku,
                    "description": "Custom 400mm Compact Cable Reel",
                    "qty": "10",
                    "unit": "ea",
                    "unit_price": "1250.00",
                    "line_total": "12500.00",
                    "is_configured_mto": true,
                    "configured_sku": cfg_sku,
                    "configured_file_id": "FILE-REEL-3D-1",
                    "configuration_json": { "drum_mm": 400, "voltage": "230V" },
                    "configured_bom_json": {
                        "family_code": "VT-MCR",
                        "lines": [
                            {
                                "part_id": "DRUM-400",
                                "description": "400mm Spool Drum",
                                "qty": { "value": "1", "unit": "ea" },
                                "unit_cost": { "amount": "180.00", "currency": "USD" }
                            },
                            {
                                "part_id": "MOTOR-IEC80",
                                "description": "IEC80 230V Drive Motor",
                                "qty": { "value": "2", "unit": "ea" },
                                "unit_cost": { "amount": "220.00", "currency": "USD" }
                            }
                        ]
                    }
                }]
            })),
        )
        .await;
        assert_eq!(st_q, StatusCode::CREATED, "{r_q}");

        // Award configured MTO quote -> must succeed (201) without 422 catalog error
        let (st_aw, r_aw) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mto-split-co/sales/quotes/QT-MTO-1/award",
            &owner_tok,
            Some(&json!({ "company": "MS01", "selected_qty": "10" })),
        )
        .await;
        assert_eq!(st_aw, StatusCode::CREATED, "{r_aw}");
        let so_id = r_aw["data"]["sales_order_record"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            r_aw["data"]["sales_order_record"]["lines"][0]["is_configured_mto"],
            true
        );
        assert_eq!(
            r_aw["data"]["sales_order_record"]["lines"][0]["configured_sku"],
            cfg_sku
        );
        assert_eq!(
            r_aw["data"]["sales_order_record"]["lines"][0]["configured_file_id"],
            "FILE-REEL-3D-1"
        );

        // 1-click Release MTO Work Order on line 10
        let (st_mto, r_mto) = call_json(
            &app,
            Method::POST,
            &format!(
                "/api/v2/tenants/mto-split-co/ops/sales-orders/{so_id}/lines/10/release-mto-wo"
            ),
            &owner_tok,
            Some(&json!({ "company": "MS01" })),
        )
        .await;
        assert_eq!(st_mto, StatusCode::CREATED, "{r_mto}");
        let wo_id = r_mto["data"]["work_order"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(r_mto["data"]["work_order"]["item_id"], cfg_sku);
        assert_eq!(r_mto["data"]["work_order"]["sales_order_id"], so_id);
        assert_eq!(r_mto["data"]["work_order"]["qty_ordered"], "10");
        assert_eq!(
            r_mto["data"]["work_order"]["components"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // Split open WO (10 -> parent 6 + child S1 4 with Rush priority)
        let earlier_due = (Utc::now().date_naive() + chrono::Duration::days(5)).to_string();
        let (st_sp, r_sp) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/mto-split-co/ops/work-orders/{wo_id}/split"),
            &owner_tok,
            Some(&json!({
                "company": "MS01",
                "split_qty": "4",
                "new_priority": "rush",
                "new_due_date": earlier_due
            })),
        )
        .await;
        assert_eq!(st_sp, StatusCode::CREATED, "{r_sp}");
        assert_eq!(r_sp["data"]["parent_work_order"]["qty_ordered"], "6");
        assert_eq!(
            r_sp["data"]["child_work_order"]["id"],
            format!("{wo_id}-S1")
        );
        assert_eq!(r_sp["data"]["child_work_order"]["qty_ordered"], "4");
        assert_eq!(r_sp["data"]["child_work_order"]["is_rush"], true);
        assert_eq!(r_sp["data"]["child_work_order"]["priority"], "rush");
        // Component qty scaling: MOTOR-IEC80 was 20 total -> parent 12, child 8
        assert_eq!(
            r_sp["data"]["parent_work_order"]["components"][1]["qty_required"],
            "12"
        );
        assert_eq!(
            r_sp["data"]["child_work_order"]["components"][1]["qty_required"],
            "8"
        );
    }

    #[tokio::test]
    async fn mmsta_blocks_enforce_422_on_ops_po_pr_convert_and_wo_routes() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mmsta-ops-co",
                "company_code": "MM01",
                "legal_name": "MMSTA Ops Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Item blocked for procurement at plant MM01-01 (MMSTA=01)
        let (st_i1, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-ops-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "PART-BLK-PO",
                "company": "MM01",
                "sku": "PART-BLK-PO",
                "name": "Procurement Blocked Valve",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "12.000000",
                "default_sell_price": "24.00",
                "plant_mrp": {
                    "MM01-01": { "material_status": "01" }
                }
            })),
        )
        .await;
        assert_eq!(st_i1, StatusCode::CREATED);

        // Item blocked for production (MMSTA=02)
        let (st_i2, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-ops-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "PART-BLK-WO",
                "company": "MM01",
                "sku": "PART-BLK-WO",
                "name": "Production Blocked Manifold",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "50.000000",
                "default_sell_price": "110.00",
                "material_status": "02"
            })),
        )
        .await;
        assert_eq!(st_i2, StatusCode::CREATED);

        // POST /procure/purchase-orders -> 422 MATERIAL_STATUS_BLOCKED
        let (st_po, r_po) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-ops-co/procure/purchase-orders",
            &owner_tok,
            Some(&json!({
                "company": "MM01",
                "plant_id": "MM01-01",
                "vendor_id": "V-1",
                "lines": [{
                    "item_id": "PART-BLK-PO",
                    "unit_cost": "12.00",
                    "qty_ordered": "5"
                }]
            })),
        )
        .await;
        assert_eq!(st_po, StatusCode::UNPROCESSABLE_ENTITY, "{r_po}");
        assert_eq!(r_po["error"]["code"], "MATERIAL_STATUS_BLOCKED");

        // PR -> PO conversion for MMSTA=01 item -> 422 MATERIAL_STATUS_BLOCKED
        let (st_pr, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-ops-co/master/requisitions",
            &owner_tok,
            Some(&json!({
                "id": "PR-BLK-1",
                "company": "MM01",
                "plant_id": "MM01-01",
                "item_id": "PART-BLK-PO",
                "qty": "5",
                "unit": "ea",
                "needed_date": "2026-07-01",
                "preferred_vendor_id": "V-1",
                "item_category": "stock"
            })),
        )
        .await;
        assert_eq!(st_pr, StatusCode::CREATED);

        let (st_cv, r_cv) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-ops-co/procure/requisitions/PR-BLK-1/convert-to-po",
            &owner_tok,
            Some(&json!({ "company": "MM01" })),
        )
        .await;
        assert_eq!(st_cv, StatusCode::UNPROCESSABLE_ENTITY, "{r_cv}");
        assert_eq!(r_cv["error"]["code"], "MATERIAL_STATUS_BLOCKED");

        // POST /ops/work-orders for MMSTA=02 item -> 422 MATERIAL_STATUS_BLOCKED
        let (st_wo, r_wo) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-ops-co/ops/work-orders",
            &owner_tok,
            Some(&json!({
                "company": "MM01",
                "plant_id": "MM01-01",
                "item_id": "PART-BLK-WO",
                "qty_ordered": "4"
            })),
        )
        .await;
        assert_eq!(st_wo, StatusCode::UNPROCESSABLE_ENTITY, "{r_wo}");
        assert_eq!(r_wo["error"]["code"], "MATERIAL_STATUS_BLOCKED");
    }

    #[tokio::test]
    async fn sales_rep_award_quote_with_create_work_order_creates_planned_wo_without_403() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "shari-award-co",
                "company_code": "US01",
                "legal_name": "Shari Award Quote Co"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let (st_tok, r_tok) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_tok,
            Some(&json!({
                "name": "shari-sales-rep",
                "tenant_slug": "shari-award-co",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
        let rep_tok = r_tok["data"]["token"].as_str().unwrap().to_string();

        let (st_c, r_c) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-award-co/master/customers",
            &owner_tok,
            Some(&json!({
                "id": "CUST-AWD-1",
                "company": "US01",
                "code": "CAWD1",
                "name": "Apex Hydraulics LLC",
                "payment_terms_days": 30
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{r_c}");

        let (st_i, r_i) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-award-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "PART-AWD-01",
                "company": "US01",
                "sku": "PART-AWD-01",
                "name": "CNC Manifold Block",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "45.000000",
                "default_sell_price": "120.00"
            })),
        )
        .await;
        assert_eq!(st_i, StatusCode::CREATED, "{r_i}");

        let (st_q, r_q) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-award-co/sales/quotes",
            &rep_tok,
            Some(&json!({
                "id": "QT-AWD-001",
                "company": "US01",
                "customer_id": "CUST-AWD-1",
                "title": "CNC Manifold Production Quote",
                "mode": "standard_lines",
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-AWD-01",
                    "description": "CNC Manifold Block",
                    "qty": "5",
                    "unit": "ea",
                    "unit_price": "120.00",
                    "line_total": "600.00",
                    "taxable": true
                }]
            })),
        )
        .await;
        assert_eq!(st_q, StatusCode::CREATED, "{r_q}");

        // Role::SalesRep calls Award Quote with create_work_order: true -> 201 Created with Planned WO (ZERO 403!)
        let (st_awd, r_awd) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-award-co/sales/quotes/QT-AWD-001/award",
            &rep_tok,
            Some(&json!({
                "company": "US01",
                "selected_qty": "5",
                "customer_po": "PO-APEX-2026",
                "create_work_order": true
            })),
        )
        .await;
        assert_eq!(st_awd, StatusCode::CREATED, "{r_awd}");
        assert_eq!(r_awd["data"]["work_order"]["status"], "planned");
        let wo_id = r_awd["data"]["work_order"]["id"]
            .as_str()
            .expect("linked work order id")
            .to_string();
        let so_id = r_awd["data"]["sales_order_record"]["id"]
            .as_str()
            .expect("sales order id")
            .to_string();

        // Confirm both Sales Order and Planned Work Order persisted cleanly in MasterStore
        let db = state
            .open_tenant_for_master("shari-award-co")
            .expect("open db");
        let persisted_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &wo_id))
            .expect("read wo")
            .expect("wo exists")
            .data;
        assert_eq!(persisted_wo.status, MasterWorkOrderStatus::Planned);
        assert_eq!(persisted_wo.sales_order_id.as_deref(), Some(so_id.as_str()));

        let persisted_q = db
            .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, "QT-AWD-001"))
            .expect("read quote")
            .expect("quote exists")
            .data;
        assert_eq!(persisted_q.status, QuoteStatus::Converted);
        assert_eq!(persisted_q.converted_so_id.as_deref(), Some(so_id.as_str()));
    }

    #[tokio::test]
    async fn books_estimate_convert_to_sales_order_ensures_service_item_and_clears_v02_uncataloged_sku() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "est-conv-co",
                "company_code": "US01",
                "legal_name": "Estimate Convert Co"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let (st_rep, r_rep) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_tok,
            Some(&json!({
                "name": "shari-est",
                "tenant_slug": "est-conv-co",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "{r_rep}");
        let rep_tok = r_rep["data"]["token"].as_str().unwrap().to_string();

        let (st_ag, r_ag) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_tok,
            Some(&json!({
                "name": "bot-agent",
                "tenant_slug": "est-conv-co",
                "is_agent": true,
                "roles": ["agent"]
            })),
        )
        .await;
        assert_eq!(st_ag, StatusCode::CREATED, "{r_ag}");
        let agent_tok = r_ag["data"]["token"].as_str().unwrap().to_string();

        // Seed Plant P100 and Customer
        let (st_p, r_p) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/est-conv-co/master/plants",
            &owner_tok,
            Some(&json!({
                "plant_id": "P100",
                "company": "US01",
                "name": "Main Plant",
                "address": {
                    "street": "100 Main St",
                    "city": "Austin",
                    "state": "TX",
                    "postal_code": "78701",
                    "country_iso2": "US"
                },
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "STD"
            })),
        )
        .await;
        assert_eq!(st_p, StatusCode::CREATED, "{r_p}");

        let (st_c, r_c) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/est-conv-co/master/customers",
            &owner_tok,
            Some(&json!({
                "id": "CUST-EST-1",
                "company": "US01",
                "code": "CEST1",
                "name": "Midwest Fabrication",
                "payment_terms_days": 30,
                "billing_address": {
                    "street": "100 Main St",
                    "city": "Austin",
                    "state": "TX",
                    "postal_code": "78701",
                    "country_iso2": "US"
                },
                "shipping_address": {
                    "street": "100 Main St",
                    "city": "Austin",
                    "state": "TX",
                    "postal_code": "78701",
                    "country_iso2": "US"
                }
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{r_c}");

        // Role::Agent is rejected (403 FORBIDDEN)
        let (st_ag_conv, r_ag_conv) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/est-conv-co/ops/estimates/EST-2026-001/convert-to-sales-order",
            &agent_tok,
            Some(&json!({
                "customer_id": "CUST-EST-1",
                "lines": [{ "item_id": "SERVICE", "description": "Field Commissioning", "qty": "2", "unit_price": "250.00" }]
            })),
        )
        .await;
        assert_eq!(st_ag_conv, StatusCode::FORBIDDEN, "{r_ag_conv}");

        // SalesRep converts estimate with "SERVICE" & empty item_id -> 201 Created with cataloged SVC-EST-GENERAL
        let (st_conv, r_conv) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/est-conv-co/ops/estimates/EST-2026-001/convert-to-sales-order",
            &rep_tok,
            Some(&json!({
                "customer_id": "CUST-EST-1",
                "customer_name": "Midwest Fabrication",
                "lines": [
                    { "item_id": "SERVICE", "description": "Field Commissioning", "qty": "2", "unit_price": "250.00" },
                    { "description": "On-site Calibration", "qty": "1", "unit_price": "400.00" }
                ]
            })),
        )
        .await;
        assert_eq!(st_conv, StatusCode::CREATED, "{r_conv}");
        assert_eq!(r_conv["data"]["service_item_id"], "SVC-EST-GENERAL");
        let so_id = r_conv["data"]["sales_order"]["id"]
            .as_str()
            .expect("sales_order id")
            .to_string();
        assert_eq!(r_conv["data"]["sales_order"]["plant_id"], "P100");
        assert_eq!(r_conv["data"]["sales_order"]["lines"][0]["item_id"], "SVC-EST-GENERAL");
        assert_eq!(r_conv["data"]["sales_order"]["lines"][1]["item_id"], "SVC-EST-GENERAL");

        // Verify V.02 diagnostics reports ZERO UNCATALOGED_SKU errors for the converted order!
        let (st_diag, r_diag) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/est-conv-co/sales/orders/{so_id}/diagnostics"),
            &rep_tok,
            None,
        )
        .await;
        assert_eq!(st_diag, StatusCode::OK, "{r_diag}");
        let blockers = r_diag["data"]["blockers"].as_array().unwrap();
        assert!(
            !blockers.iter().any(|b| b["code"] == "UNCATALOGED_SKU"),
            "converted Books estimate SO must NEVER hit UNCATALOGED_SKU: {blockers:?}"
        );

        // Verify EventStore recorded both so.created and books.estimate_converted,
        // and MasterStore recorded the catalog ItemKind::Service item + converted QuoteEstimateRecord.
        let db = state
            .open_tenant_for_master("est-conv-co")
            .expect("open db");
        let svc_item = db
            .with_reader(|conn| MasterStore::get::<ItemRecord>(conn, "SVC-EST-GENERAL"))
            .expect("read svc item")
            .expect("svc item exists")
            .data;
        assert_eq!(svc_item.kind, ItemKind::Service);

        let est_quote = db
            .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, "EST-2026-001"))
            .expect("read quote")
            .expect("quote exists")
            .data;
        assert_eq!(est_quote.status, QuoteStatus::Converted);
        assert_eq!(est_quote.converted_so_id.as_deref(), Some(so_id.as_str()));

        let so_events = db
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("so".to_string()),
                aggregate_id: Some(so_id.clone()),
                event_type: Some("so.created".to_string()),
                ..Default::default()
            })
            .expect("query so.created");
        assert_eq!(so_events.len(), 1);

        let est_events = db
            .query(&EventFilter {
                company: Some(CompanyCode::from("US01")),
                aggregate_type: Some("books_estimate".to_string()),
                aggregate_id: Some("EST-2026-001".to_string()),
                event_type: Some("books.estimate_converted".to_string()),
                ..Default::default()
            })
            .expect("query books.estimate_converted");
        assert_eq!(est_events.len(), 1);
    }

    async fn mint_role_token(
        app: &axum::Router,
        owner_tok: &str,
        tenant_slug: &str,
        name: &str,
        role: &str,
        is_agent: bool,
    ) -> String {
        let (st, r) = call_json(
            app,
            Method::POST,
            "/api/v2/auth/tokens",
            owner_tok,
            Some(&json!({
                "name": name,
                "tenant_slug": tenant_slug,
                "is_agent": is_agent,
                "roles": [role]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
        r["data"]["token"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn non_stock_procurement_one_time_vendor_buyer_queue_gl_wo_tieout_and_trace() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "ns-procure-co",
                "company_code": "NS01",
                "legal_name": "Non-Stock Procurement Mfg",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        // Mint role-scoped tokens: Planner, Buyer, WarehouseOperator, SalesRep, and Agent.
        let planner_tok =
            mint_role_token(&app, &owner_tok, "ns-procure-co", "pat-planner", "planner", false).await;
        let buyer_tok =
            mint_role_token(&app, &owner_tok, "ns-procure-co", "ben-buyer", "buyer", false).await;
        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "ns-procure-co",
            "walt-warehouse",
            "warehouse_operator",
            false,
        )
        .await;
        let sales_tok =
            mint_role_token(&app, &owner_tok, "ns-procure-co", "sally-sales", "sales_rep", false).await;
        let agent_tok =
            mint_role_token(&app, &owner_tok, "ns-procure-co", "copilot-agent", "agent", true).await;

        // Seed a real WorkOrderRecord + a Draft PO (for Buyer Queue counts/totals) + deactivate CoA 6430.
        let db = state
            .open_tenant_for_master("ns-procure-co")
            .expect("open tenant db");
        let wo_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let wo_due = NaiveDate::from_ymd_opt(2026, 6, 20).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-NS-100".to_string(),
                    company: CompanyCode::new("NS01"),
                    plant_id: PlantId::new("NS01-01"),
                    item_id: PartId::new("VALVE-ASM"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(5),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: wo_date,
                    due_date: wo_due,
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".to_string(),
                    is_rush: false,
                    components: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &PurchaseOrderRecord {
                    id: "PO-DRAFT-99".to_string(),
                    company: CompanyCode::new("NS01"),
                    plant_id: PlantId::new("NS01-01"),
                    vendor_id: VendorId::new("V-STD-1"),
                    order_date: wo_date,
                    expected_date: Some(wo_due),
                    currency: Currency::USD,
                    is_subcontract: false,
                    parent_wo_id: None,
                    status: PurchaseOrderStatus::Draft,
                    lines: vec![PoLineRecord {
                        line_no: 10,
                        item_id: PartId::new("BOLT-M8"),
                        description: "M8 Socket Head Cap Screw".to_string(),
                        unit_cost: Decimal::from(2),
                        unit: Unit::Ea,
                        qty_ordered: Decimal::from(100),
                        qty_received: Decimal::ZERO,
                        require_mtr_cert: false,
                        item_category: "stock".to_string(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: Some(wo_due),
                        work_order_id: None,
                        wbs_id: None,
                        required_date: Some(wo_due),
                        vendor_confirmed_date: None,
                    }],
                    landed_cost_charges: Vec::new(),
                    required_date: Some(wo_due),
                    vendor_confirmed_date: None,
                    vendor_ack_status: None,
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed WO + Draft PO");

        let (st_deact, r_deact) = call_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/ns-procure-co/master/accounts/6430?company=NS01",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_deact, StatusCode::OK, "{r_deact}");

        // 1. RBAC BEFORE body parse: SalesRep, WarehouseOperator, and Agent with empty/invalid JSON
        //    MUST receive 403 FORBIDDEN (never 422)!
        for bad_tok in [&sales_tok, &wh_tok, &agent_tok] {
            let (st, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/ns-procure-co/procure/requisitions/non-stock",
                bad_tok,
                Some(&json!({})),
            )
            .await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
        }

        // 2. CoA & WO validation: nonexistent account, deactivated account, and unknown WO -> 422.
        let (st_bad_acct, r_bad_acct) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ns-procure-co/procure/requisitions/non-stock",
            &planner_tok,
            Some(&json!({
                "description": "Custom Fixture Weld",
                "quantity": "1",
                "estimated_unit_cost": "350.00",
                "needed_by_date": "2026-06-15",
                "expense_account": "9999"
            })),
        )
        .await;
        assert_eq!(st_bad_acct, StatusCode::UNPROCESSABLE_ENTITY, "{r_bad_acct}");

        let (st_inact, r_inact) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ns-procure-co/procure/requisitions/non-stock",
            &planner_tok,
            Some(&json!({
                "description": "Custom Fixture Weld",
                "quantity": "1",
                "estimated_unit_cost": "350.00",
                "needed_by_date": "2026-06-15",
                "expense_account": "6430"
            })),
        )
        .await;
        assert_eq!(st_inact, StatusCode::UNPROCESSABLE_ENTITY, "{r_inact}");

        let (st_bad_wo, r_bad_wo) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ns-procure-co/procure/requisitions/non-stock",
            &planner_tok,
            Some(&json!({
                "description": "Custom Fixture Weld",
                "quantity": "1",
                "estimated_unit_cost": "350.00",
                "needed_by_date": "2026-06-15",
                "expense_account": "6300",
                "work_order_id": "WO-DOES-NOT-EXIST"
            })),
        )
        .await;
        assert_eq!(st_bad_wo, StatusCode::UNPROCESSABLE_ENTITY, "{r_bad_wo}");

        // 3. Planner (non-Admin!) creates Non-Stock PR with inline One-Time Vendor Request + linked WO.
        let (st_ns, r_ns) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ns-procure-co/procure/requisitions/non-stock",
            &planner_tok,
            Some(&json!({
                "company": "NS01",
                "plant_id": "NS01-01",
                "description": "Emergency Cryo Valve Pressure Test",
                "quantity": "2",
                "unit": "EA",
                "estimated_unit_cost": "400.00",
                "needed_by_date": "2026-06-15",
                "expense_account": "6300",
                "cost_center": "CC-MFG",
                "work_order_id": "WO-NS-100",
                "urgency": "line_down",
                "justification": "Line 2 pressure bench down; local certified lab needed",
                "one_time_vendor": {
                    "name": "Lone Star Cryo Testing LLC",
                    "email": "dispatch@lonestarcryo.example",
                    "phone": "512-555-0199",
                    "tax_id": "74-1234567",
                    "payment_terms_days": 15,
                    "address": "420 Industrial Pkwy, Austin, TX 78744",
                    "notes": "Same-day turnaround"
                }
            })),
        )
        .await;
        assert_eq!(st_ns, StatusCode::CREATED, "{r_ns}");
        let pr_id = r_ns["data"]["requisition"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let otv_id = r_ns["data"]["one_time_vendor_request"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(r_ns["data"]["requisition"]["item_category"], "non_stock");
        assert_eq!(r_ns["data"]["one_time_vendor_request"]["status"], "pending");
        assert_eq!(r_ns["data"]["non_stock_meta"]["urgency"], "line_down");

        // 4. Buyer Queue shows open PR (not ready_to_convert), draft PO, pending OTV, and totals.
        let (st_q, r_q) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ns-procure-co/procure/buyer-queue?company=NS01",
            &buyer_tok,
            None,
        )
        .await;
        assert_eq!(st_q, StatusCode::OK, "{r_q}");
        assert_eq!(r_q["data"]["summary"]["open_pr_count"], 1);
        assert_eq!(r_q["data"]["summary"]["non_stock_pr_count"], 1);
        assert_eq!(r_q["data"]["summary"]["draft_po_count"], 1);
        assert_eq!(r_q["data"]["summary"]["pending_vendor_count"], 1);
        // 2 * 400 (PR) + 100 * 2 (Draft PO) = 1000
        assert_eq!(r_q["data"]["summary"]["total_queue_value"], "1000");
        assert_eq!(r_q["data"]["open_requisitions"][0]["ready_to_convert"], false);
        assert_eq!(
            r_q["data"]["open_requisitions"][0]["pending_one_time_vendor_request_id"],
            otv_id
        );

        // 5. Conversion MUST be blocked (422) while linked One-Time Vendor Request is pending!
        let (st_blk, r_blk) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ns-procure-co/procure/requisitions/{pr_id}/convert-to-po"),
            &buyer_tok,
            Some(&json!({ "company": "NS01" })),
        )
        .await;
        assert_eq!(st_blk, StatusCode::UNPROCESSABLE_ENTITY, "{r_blk}");

        // 6. Planner & Agent CANNOT approve or reject One-Time Vendor Requests (403 BEFORE body parse).
        for bad_tok in [&planner_tok, &sales_tok, &agent_tok] {
            let (st_ap, r_ap) = call_json(
                &app,
                Method::POST,
                &format!(
                    "/api/v2/tenants/ns-procure-co/procure/one-time-vendor-requests/{otv_id}/approve"
                ),
                bad_tok,
                Some(&json!({ "invalid_ignored": true })),
            )
            .await;
            assert_eq!(st_ap, StatusCode::FORBIDDEN, "{r_ap}");
            let (st_rj, r_rj) = call_json(
                &app,
                Method::POST,
                &format!(
                    "/api/v2/tenants/ns-procure-co/procure/one-time-vendor-requests/{otv_id}/reject"
                ),
                bad_tok,
                Some(&json!({})),
            )
            .await;
            assert_eq!(st_rj, StatusCode::FORBIDDEN, "{r_rj}");
        }

        // Also test standalone OTV request + reject + status filter.
        let (st_otv2, r_otv2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ns-procure-co/procure/one-time-vendor-requests",
            &planner_tok,
            Some(&json!({
                "company": "NS01",
                "vendor_name": "Unverified Pop-Up Shop",
                "justification": "Test rejection path"
            })),
        )
        .await;
        assert_eq!(st_otv2, StatusCode::CREATED, "{r_otv2}");
        let otv2_id = r_otv2["data"]["request"]["id"].as_str().unwrap().to_string();
        let (st_rej, r_rej) = call_json(
            &app,
            Method::POST,
            &format!(
                "/api/v2/tenants/ns-procure-co/procure/one-time-vendor-requests/{otv2_id}/reject"
            ),
            &buyer_tok,
            Some(&json!({ "reason": "Missing W-9 and insurance certificate" })),
        )
        .await;
        assert_eq!(st_rej, StatusCode::OK, "{r_rej}");
        assert_eq!(r_rej["data"]["request"]["status"], "rejected");

        // 7. Buyer approves the linked One-Time Vendor -> real VendorRecord created + PR updated!
        let (st_app, r_app) = call_json(
            &app,
            Method::POST,
            &format!(
                "/api/v2/tenants/ns-procure-co/procure/one-time-vendor-requests/{otv_id}/approve"
            ),
            &buyer_tok,
            Some(&json!({ "company": "NS01" })),
        )
        .await;
        assert_eq!(st_app, StatusCode::OK, "{r_app}");
        let created_vendor_id = r_app["data"]["vendor"]["id"].as_str().unwrap().to_string();
        assert!(created_vendor_id.starts_with("OTV-"), "{created_vendor_id}");
        assert_eq!(r_app["data"]["updated_pr_id"], pr_id);
        assert_eq!(r_app["data"]["request"]["status"], "approved");

        let stored_vendor = db
            .with_reader(|conn| MasterStore::get::<VendorRecord>(conn, &created_vendor_id))
            .expect("read vendor")
            .expect("real VendorRecord exists")
            .data;
        assert_eq!(stored_vendor.name, "Lone Star Cryo Testing LLC");
        assert_eq!(stored_vendor.payment_terms_days, 15);

        // Verify GET /procure/one-time-vendor-requests?status=approved returns our approved request.
        let (st_list, r_list) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ns-procure-co/procure/one-time-vendor-requests?company=NS01&status=approved",
            &buyer_tok,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{r_list}");
        assert_eq!(r_list["data"]["total"], 1);

        // 8. Planner cannot convert PR -> PO (403 BEFORE body parse); Buyer converts -> 201!
        let (st_pl_cv, r_pl_cv) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ns-procure-co/procure/requisitions/{pr_id}/convert-to-po"),
            &planner_tok,
            Some(&json!({ "bad": 123 })),
        )
        .await;
        assert_eq!(st_pl_cv, StatusCode::FORBIDDEN, "{r_pl_cv}");

        let (st_cv, r_cv) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ns-procure-co/procure/requisitions/{pr_id}/convert-to-po"),
            &buyer_tok,
            Some(&json!({ "company": "NS01" })),
        )
        .await;
        assert_eq!(st_cv, StatusCode::CREATED, "{r_cv}");
        let po_id = r_cv["data"]["record"]["id"].as_str().unwrap().to_string();
        assert_eq!(r_cv["data"]["record"]["vendor_id"], created_vendor_id);
        assert_eq!(r_cv["data"]["record"]["lines"][0]["item_category"], "non_stock");
        assert_eq!(r_cv["data"]["record"]["lines"][0]["expense_account"], "6300");
        assert_eq!(r_cv["data"]["record"]["lines"][0]["cost_center"], "CC-MFG");
        assert_eq!(r_cv["data"]["record"]["lines"][0]["work_order_id"], "WO-NS-100");

        // 9. WarehouseOperator receives the non-stock PO:
        //    - ZERO unrestricted stock pollution
        //    - Real balanced GL JE (DR 1310 WIP / CR 2110 GR/IR for 800.00) in non_stock_gl_entries
        //    - WO-NS-100 actual_outside_cost incremented by 800.00!
        let (st_rc, r_rc) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ns-procure-co/procure/purchase-orders/{po_id}/receive"),
            &wh_tok,
            Some(&json!({
                "company": "NS01",
                "posting_date": "2026-06-12",
                "lines": [{ "po_line_no": 10, "quantity_received": "2" }]
            })),
        )
        .await;
        assert_eq!(st_rc, StatusCode::CREATED, "{r_rc}");
        assert_eq!(r_rc["data"]["non_stock_expensed"], true);
        assert_eq!(r_rc["data"]["stock_event_ids"].as_array().unwrap().len(), 0);
        let ns_gl = r_rc["data"]["non_stock_gl_entries"].as_array().unwrap();
        assert_eq!(ns_gl.len(), 1);
        assert_eq!(ns_gl[0]["lines"][0]["account"], "1310");
        assert_eq!(
            ns_gl[0]["lines"][0]["debit"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap(),
            Decimal::from(800)
        );
        assert_eq!(ns_gl[0]["lines"][1]["account"], "2110");
        assert_eq!(
            ns_gl[0]["lines"][1]["credit"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap(),
            Decimal::from(800)
        );

        let (st_stk, r_stk) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ns-procure-co/ledger/stock?company=NS01",
            &wh_tok,
            None,
        )
        .await;
        assert_eq!(st_stk, StatusCode::OK, "{r_stk}");
        assert_eq!(
            r_stk["data"]["positions"].as_array().unwrap().len(),
            0,
            "non-stock receipt must NEVER pollute StockLedger unrestricted inventory"
        );

        // 10. Full end-to-end trace: GET /procure/non-stock/{pr_id}/trace
        let (st_tr, r_tr) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ns-procure-co/procure/non-stock/{pr_id}/trace?company=NS01"),
            &buyer_tok,
            None,
        )
        .await;
        assert_eq!(st_tr, StatusCode::OK, "{r_tr}");
        assert_eq!(r_tr["data"]["pr_id"], pr_id);
        assert_eq!(r_tr["data"]["one_time_vendor_request"]["status"], "approved");
        assert_eq!(r_tr["data"]["vendor"]["id"], created_vendor_id);
        assert_eq!(r_tr["data"]["purchase_order"]["id"], po_id);
        assert_eq!(r_tr["data"]["receipts"].as_array().unwrap().len(), 1);
        assert_eq!(r_tr["data"]["journal_entries"].as_array().unwrap().len(), 1);
        assert_eq!(r_tr["data"]["work_order"]["id"], "WO-NS-100");
        assert_eq!(
            r_tr["data"]["work_order"]["actual_outside_cost"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap(),
            Decimal::from(800)
        );
        assert_eq!(r_tr["data"]["status_summary"]["stage"], "received_and_posted");
        assert_eq!(r_tr["data"]["status_summary"]["gl_balanced"], true);
        assert_eq!(r_tr["data"]["status_summary"]["complete"], true);

        // 11. Also verify direct-expense (non-WO) non-stock PR posts DR 6300 / CR 2110 GR/IR.
        let (st_ns2, r_ns2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ns-procure-co/procure/requisitions/non-stock",
            &planner_tok,
            Some(&json!({
                "company": "NS01",
                "plant_id": "NS01-01",
                "description": "Shop Floor Safety Signage",
                "quantity": "3",
                "estimated_unit_cost": "50.00",
                "needed_by_date": "2026-06-18",
                "expense_account": "6300",
                "cost_center": "CC-EHS",
                "preferred_vendor_id": created_vendor_id
            })),
        )
        .await;
        assert_eq!(st_ns2, StatusCode::CREATED, "{r_ns2}");
        let pr2_id = r_ns2["data"]["requisition"]["id"].as_str().unwrap().to_string();
        let (st_cv2, r_cv2) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ns-procure-co/procure/requisitions/{pr2_id}/convert-to-po"),
            &buyer_tok,
            Some(&json!({ "company": "NS01" })),
        )
        .await;
        assert_eq!(st_cv2, StatusCode::CREATED, "{r_cv2}");
        let po2_id = r_cv2["data"]["record"]["id"].as_str().unwrap().to_string();
        let (st_rc2, r_rc2) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ns-procure-co/procure/purchase-orders/{po2_id}/receive"),
            &wh_tok,
            Some(&json!({
                "company": "NS01",
                "posting_date": "2026-06-14",
                "lines": [{ "po_line_no": 10, "quantity_received": "3" }]
            })),
        )
        .await;
        assert_eq!(st_rc2, StatusCode::CREATED, "{r_rc2}");
        let ns_gl2 = r_rc2["data"]["non_stock_gl_entries"].as_array().unwrap();
        assert_eq!(ns_gl2.len(), 1);
        assert_eq!(ns_gl2[0]["lines"][0]["account"], "6300");
        assert_eq!(
            ns_gl2[0]["lines"][0]["debit"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap(),
            Decimal::from(150)
        );
        assert_eq!(ns_gl2[0]["lines"][1]["account"], "2110");
        assert_eq!(
            ns_gl2[0]["lines"][1]["credit"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap(),
            Decimal::from(150)
        );
    }

    #[tokio::test]
    async fn multi_plant_stock_visibility_and_expedite_transfer_updates_live_stock() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mp-stock-co",
                "company_code": "MP01",
                "legal_name": "Multi-Plant Precision Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let planner_tok =
            mint_role_token(&app, &owner_tok, "mp-stock-co", "planner-mp", "planner", false).await;
        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "mp-stock-co",
            "wh-mp",
            "warehouse_operator",
            false,
        )
        .await;
        let sales_tok =
            mint_role_token(&app, &owner_tok, "mp-stock-co", "sales-mp", "sales_rep", false).await;
        let agent_tok =
            mint_role_token(&app, &owner_tok, "mp-stock-co", "agent-mp", "agent", true).await;

        // Seed two plants (P100 Main, P200 Auxiliary), part BEARING-6205, and a confirmed SO at P100.
        let db = state
            .open_tenant_for_master("mp-stock-co")
            .expect("open db");
        let so_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let so_req = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        db.with_writer_tx(|tx| {
            for (pid, pname) in [("P100", "Austin Main Plant"), ("P200", "Dallas Overflow Plant")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("MP01"),
                        name: pname.to_string(),
                        address: PostalAddress::default(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-MP-100".to_string(),
                    company: CompanyCode::new("MP01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-1"),
                    customer_po: Some("PO-CUST-9".to_string()),
                    order_date: so_date,
                    requested_date: Some(so_req),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 10,
                        item_id: PartId::new("BEARING-6205"),
                        description: "6205 Sealed Ball Bearing".to_string(),
                        qty_ordered: Decimal::from(20),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(25),
                        requested_date: Some(so_req),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed plants and SO");

        let (st_it, r_it) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mp-stock-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "BEARING-6205",
                "company": "MP01",
                "sku": "BEARING-6205",
                "name": "6205 Sealed Ball Bearing",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "12.500000",
                "default_sell_price": "25.00"
            })),
        )
        .await;
        assert_eq!(st_it, StatusCode::CREATED, "{r_it}");

        // Receive 50 unrestricted units at P200.
        let (st_mv, r_mv) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mp-stock-co/ledger/movements",
            &owner_tok,
            Some(&json!({
                "movement_type": "101",
                "company": "MP01",
                "plant": "P200",
                "storage_location": "RAW",
                "part_id": "BEARING-6205",
                "qty": "50",
                "unit": "ea",
                "unit_cost": "12.50",
                "posting_date": "2026-06-01",
                "reference": "INIT-P200"
            })),
        )
        .await;
        assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");

        // 1. Multi-plant stock matrix shows shortage at P100, surplus at P200, and transfer recommendation.
        let (st_mp, r_mp) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mp-stock-co/ops/multi-plant-stock?company=MP01&part_id=BEARING-6205&shortages_only=true",
            &planner_tok,
            None,
        )
        .await;
        assert_eq!(st_mp, StatusCode::OK, "{r_mp}");
        let parts = r_mp["data"]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["total_unrestricted"], "50");
        let recs = parts[0]["transfer_recommendations"].as_array().unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0]["from_plant_id"], "P200");
        assert_eq!(recs[0]["to_plant_id"], "P100");
        assert_eq!(recs[0]["transferable_qty"], "50");
        assert_eq!(recs[0]["shortage_qty"], "20");
        assert_eq!(recs[0]["suggested_transfer_qty"], "20");

        // 2. RBAC BEFORE body parse: SalesRep and Agent get 403 FORBIDDEN on invalid body {}.
        for bad_tok in [&sales_tok, &agent_tok] {
            let (st_f, r_f) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/mp-stock-co/ops/transfers/expedite",
                bad_tok,
                Some(&json!({})),
            )
            .await;
            assert_eq!(st_f, StatusCode::FORBIDDEN, "{r_f}");
        }

        // 2b. Planner requesting physical dispatch_now: true gets 403 Forbidden (PostStock SoD).
        let (st_sod, r_sod) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mp-stock-co/ops/transfers/expedite",
            &planner_tok,
            Some(&json!({
                "company": "MP01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "BEARING-6205",
                "qty": "20",
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_sod, StatusCode::FORBIDDEN, "{r_sod}");

        // 3. Over-dispatch with dispatch_now: true by Warehouse -> 422 reporting exact available qty.
        let (st_insuff, r_insuff) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mp-stock-co/ops/transfers/expedite",
            &wh_tok,
            Some(&json!({
                "company": "MP01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "BEARING-6205",
                "qty": "999",
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_insuff, StatusCode::UNPROCESSABLE_ENTITY, "{r_insuff}");

        // 4. Warehouse dispatches 20 units from P200 -> P100 (dispatch_now: true -> SAP 641 StoShip).
        let (st_exp, r_exp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mp-stock-co/ops/transfers/expedite",
            &wh_tok,
            Some(&json!({
                "company": "MP01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "BEARING-6205",
                "qty": "20",
                "required_date": "2026-06-05",
                "posting_date": Utc::now().date_naive().to_string(),
                "priority": "critical",
                "linked_sales_order_id": "SO-MP-100",
                "notes": "Hot-shot van from Dallas to Austin",
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_exp, StatusCode::CREATED, "{r_exp}");
        assert_eq!(r_exp["data"]["dispatched"], true);
        assert_eq!(r_exp["data"]["from_plant_remaining_stock"], "30");
        assert!(r_exp["data"]["movement_id"].as_str().is_some());
        assert_eq!(r_exp["data"]["sto"]["status"], "in_transit");

        // 5. Re-query multi-plant stock: P200 drops to 30 unrestricted (+20 in_transit_out),
        //    P100 rises to 20 in_transit_in (net_atp == 0), active_transfers == 1!
        let (st_mp2, r_mp2) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mp-stock-co/ops/multi-plant-stock?company=MP01&part_id=BEARING-6205",
            &planner_tok,
            None,
        )
        .await;
        assert_eq!(st_mp2, StatusCode::OK, "{r_mp2}");
        let part_row = &r_mp2["data"]["parts"][0];
        assert_eq!(part_row["total_unrestricted"], "30");
        assert_eq!(part_row["total_in_transit"], "20");
        assert_eq!(
            part_row["transfer_recommendations"].as_array().unwrap().len(),
            0
        );
        let by_plant = part_row["by_plant"].as_array().unwrap();
        let p100 = by_plant.iter().find(|p| p["plant_id"] == "P100").unwrap();
        let p200 = by_plant.iter().find(|p| p["plant_id"] == "P200").unwrap();
        assert_eq!(p100["in_transit_in"], "20");
        assert_eq!(p100["net_atp"], "0");
        assert_eq!(p200["unrestricted"], "30");
        assert_eq!(p200["in_transit_out"], "20");
        assert_eq!(r_mp2["data"]["active_transfers"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn work_order_component_edit_protects_issued_wip_quantities() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "wo-wip-co",
                "company_code": "WP01",
                "legal_name": "WIP Guard Precision Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let planner_tok =
            mint_role_token(&app, &owner_tok, "wo-wip-co", "planner-wip", "planner", false).await;
        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "wo-wip-co",
            "wh-wip",
            "warehouse_operator",
            false,
        )
        .await;
        let sales_tok =
            mint_role_token(&app, &owner_tok, "wo-wip-co", "sales-wip", "sales_rep", false).await;

        let db = state.open_tenant_for_master("wo-wip-co").expect("open db");
        let start_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let due_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("WP01"),
                    name: "Main Plant".to_string(),
                    address: PostalAddress::default(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            for (pid, name, kind) in [
                ("ASM-WIP-1", "Valve Assembly", ItemKind::Manufactured),
                ("COMP-A", "Steel Body", ItemKind::Purchased),
                ("COMP-B", "O-Ring Seal", ItemKind::Purchased),
                ("COMP-C", "Mounting Bolt", ItemKind::Purchased),
            ] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(pid),
                        company: CompanyCode::new("WP01"),
                        sku: pid.to_string(),
                        name: name.to_string(),
                        description: String::new(),
                        kind,
                        base_unit: Unit::Ea,
                        uom_conversions: vec![],
                        standard_unit_cost_6dp: Decimal::from(20),
                        default_sell_price: Decimal::from(60),
                        revenue_account: None,
                        cogs_account: None,
                        inventory_account: None,
                        service_tax_category: None,
                        cad_part_id: None,
                        cad_file: None,
                        cad_digest: None,
                        min_remaining_shelf_life_days: None,
                        total_shelf_life_days: None,
                        valuation_method: None,
                        plant_mrp: BTreeMap::new(),
                        revision: None,
                        material_status: None,
                        purchasing_group: None,
                        procurement_type: None,
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-WIP-01".to_string(),
                    company: CompanyCode::new("WP01"),
                    plant_id: PlantId::new("P100"),
                    item_id: PartId::new("ASM-WIP-1"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(10),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date,
                    due_date,
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".to_string(),
                    is_rush: false,
                    components: vec![
                        WorkOrderComponentRecord {
                            part_id: PartId::new("COMP-A"),
                            description: "Steel Body".to_string(),
                            qty_required: Decimal::from(10),
                            qty_issued: Decimal::ZERO,
                            unit: Unit::Ea,
                        },
                        WorkOrderComponentRecord {
                            part_id: PartId::new("COMP-B"),
                            description: "O-Ring Seal".to_string(),
                            qty_required: Decimal::from(5),
                            qty_issued: Decimal::ZERO,
                            unit: Unit::Ea,
                        },
                    ],
                },
            )?;
            Ok(())
        })
        .expect("seed work order");

        // Receive stock for COMP-A and issue 4 units to WO-WIP-01.
        let (st_mv, r_mv) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-wip-co/ledger/movements",
            &owner_tok,
            Some(&json!({
                "movement_type": "101",
                "company": "WP01",
                "plant": "P100",
                "storage_location": "MAIN",
                "part_id": "COMP-A",
                "qty": "25",
                "unit": "ea",
                "unit_cost": "20.00",
                "posting_date": "2026-06-01",
                "reference": "INIT-COMP-A"
            })),
        )
        .await;
        assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");

        let (st_kit, r_kit) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-wip-co/ops/work-orders/WO-WIP-01/kit",
            &wh_tok,
            Some(&json!({
                "company": "WP01",
                "posting_date": Utc::now().date_naive().to_string(),
                "storage_location": "MAIN",
                "lines": [{ "item_id": "COMP-A", "qty": "4" }]
            })),
        )
        .await;
        assert_eq!(st_kit, StatusCode::CREATED, "{r_kit}");

        // Unauthorized role gets 403 before JSON parsing.
        let bad_req = Request::builder()
            .method(Method::PUT)
            .uri("/api/v2/tenants/wo-wip-co/ops/work-orders/WO-WIP-01/components")
            .header(header::AUTHORIZATION, format!("Bearer {sales_tok}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{malformed"))
            .unwrap();
        let bad_resp = app.clone().oneshot(bad_req).await.unwrap();
        assert_eq!(bad_resp.status(), StatusCode::FORBIDDEN);

        // Removing an already-issued component is rejected.
        let (st_rm, r_rm) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-wip-co/ops/work-orders/WO-WIP-01/components",
            &planner_tok,
            Some(&json!({
                "company": "WP01",
                "components": [
                    { "part_id": "COMP-B", "qty_required": "5", "unit": "ea" }
                ]
            })),
        )
        .await;
        assert_eq!(st_rm, StatusCode::UNPROCESSABLE_ENTITY, "{r_rm}");

        // Reducing qty_required below issued quantity is rejected.
        let (st_low, r_low) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-wip-co/ops/work-orders/WO-WIP-01/components",
            &planner_tok,
            Some(&json!({
                "company": "WP01",
                "components": [
                    { "part_id": "COMP-A", "qty_required": "3", "unit": "ea" },
                    { "part_id": "COMP-B", "qty_required": "5", "unit": "ea" }
                ]
            })),
        )
        .await;
        assert_eq!(st_low, StatusCode::UNPROCESSABLE_ENTITY, "{r_low}");

        // Valid edit keeps COMP-A >= 4, removes unissued COMP-B, adds COMP-C, and ignores client qty_issued.
        let (st_ok, r_ok) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-wip-co/ops/work-orders/WO-WIP-01/components",
            &planner_tok,
            Some(&json!({
                "company": "WP01",
                "components": [
                    { "part_id": "COMP-A", "qty_required": "12", "qty_issued": "0", "unit": "ea" },
                    { "part_id": "COMP-C", "qty_required": "6", "qty_issued": "5", "unit": "ea" }
                ]
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{r_ok}");
        let comps = r_ok["data"]["record"]["components"]
            .as_array()
            .expect("components array");
        assert_eq!(comps.len(), 2);
        let comp_a = comps.iter().find(|c| c["part_id"] == "COMP-A").unwrap();
        assert_eq!(comp_a["qty_required"], "12");
        assert_eq!(comp_a["qty_issued"], "4");
        let comp_c = comps.iter().find(|c| c["part_id"] == "COMP-C").unwrap();
        assert_eq!(comp_c["qty_required"], "6");
        assert_eq!(comp_c["qty_issued"], "0");
    }

    #[tokio::test]
    async fn sales_order_shipment_honors_per_line_fulfillment_plant_override() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "ship-plant-co",
                "company_code": "SP01",
                "legal_name": "Multi-Plant Fulfillment Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let sales_tok =
            mint_role_token(&app, &owner_tok, "ship-plant-co", "sales-sp", "sales_rep", false)
                .await;
        let wh_all_tok = mint_role_token(
            &app,
            &owner_tok,
            "ship-plant-co",
            "wh-all",
            "warehouse_operator",
            false,
        )
        .await;
        let (st_scoped, r_scoped) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_tok,
            Some(&json!({
                "name": "wh-p100-only",
                "tenant_slug": "ship-plant-co",
                "is_agent": false,
                "roles": ["warehouse_operator"],
                "allowed_plants": ["P100"]
            })),
        )
        .await;
        assert_eq!(st_scoped, StatusCode::CREATED, "{r_scoped}");
        let wh_p100_tok = r_scoped["data"]["token"].as_str().unwrap().to_string();

        let db = state
            .open_tenant_for_master("ship-plant-co")
            .expect("open db");
        let order_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let req_date = NaiveDate::from_ymd_opt(2026, 6, 12).unwrap();
        let addr = PostalAddress {
            street: "100 Harbor Way".to_string(),
            street2: None,
            city: "Austin".to_string(),
            state: "TX".to_string(),
            postal_code: "78701".to_string(),
            country_iso2: "US".to_string(),
        };

        db.with_writer_tx(|tx| {
            for (pid, pname) in [("P100", "Plant A Main"), ("P200", "Plant B Regional")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("SP01"),
                        name: pname.to_string(),
                        address: addr.clone(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-SP"),
                    company: CompanyCode::new("SP01"),
                    code: "CUST-SP".to_string(),
                    name: "Apex Industrial".to_string(),
                    email: Some("orders@apex.example".to_string()),
                    phone: None,
                    sms_opt_in: false,
                    billing_address: Some(addr.clone()),
                    shipping_address: Some(addr.clone()),
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(100_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: None,
                    price_list_id: None,
                },
            )?;
            for (pid, pname) in [("PART-X", "Valve X"), ("PART-Y", "Manifold Y")] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(pid),
                        company: CompanyCode::new("SP01"),
                        sku: pid.to_string(),
                        name: pname.to_string(),
                        description: String::new(),
                        kind: ItemKind::Manufactured,
                        base_unit: Unit::Ea,
                        uom_conversions: vec![],
                        standard_unit_cost_6dp: Decimal::from(30),
                        default_sell_price: Decimal::from(80),
                        revenue_account: None,
                        cogs_account: None,
                        inventory_account: None,
                        service_tax_category: None,
                        cad_part_id: None,
                        cad_file: None,
                        cad_digest: None,
                        min_remaining_shelf_life_days: None,
                        total_shelf_life_days: None,
                        valuation_method: None,
                        plant_mrp: BTreeMap::new(),
                        revision: None,
                        material_status: None,
                        purchasing_group: None,
                        procurement_type: None,
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-PLANT-1".to_string(),
                    company: CompanyCode::new("SP01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-SP"),
                    customer_po: Some("PO-SP-1".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 10,
                        item_id: PartId::new("PART-X"),
                        description: "Valve X".to_string(),
                        qty_ordered: Decimal::from(5),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(80),
                        requested_date: Some(req_date),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-PLANT-2".to_string(),
                    company: CompanyCode::new("SP01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-SP"),
                    customer_po: Some("PO-SP-2".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![
                        SalesOrderLineRecord {
                            line_no: 10,
                            item_id: PartId::new("PART-X"),
                            description: "Valve X".to_string(),
                            qty_ordered: Decimal::from(3),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(80),
                            requested_date: Some(req_date),
                            wbs_id: None,
                            configuration_json: Some(json!({ "fulfillment_plant_id": "P200" })),
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                        SalesOrderLineRecord {
                            line_no: 20,
                            item_id: PartId::new("PART-Y"),
                            description: "Manifold Y".to_string(),
                            qty_ordered: Decimal::from(4),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(80),
                            requested_date: Some(req_date),
                            wbs_id: None,
                            configuration_json: None,
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                    ],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed multi-plant SOs");

        // Receive PART-X only in P200 (0 in P100), and PART-Y only in P100 (0 in P200).
        for (plant, part, qty, reference) in [
            ("P200", "PART-X", "20", "INIT-P200-X"),
            ("P100", "PART-Y", "15", "INIT-P100-Y"),
        ] {
            let (st_mv, r_mv) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/ship-plant-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "SP01",
                    "plant": plant,
                    "storage_location": "MAIN",
                    "part_id": part,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "30.00",
                    "posting_date": "2026-06-01",
                    "reference": reference
                })),
            )
            .await;
            assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");
        }

        // SalesRep overrides SO-PLANT-1 line 10 from P100 to P200.
        let (st_ov, r_ov) = call_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ship-plant-co/sales/orders/SO-PLANT-1/lines/10/plant",
            &sales_tok,
            Some(&json!({
                "company": "SP01",
                "fulfillment_plant_id": "P200",
                "reason": "Fulfill from Plant B stock"
            })),
        )
        .await;
        assert_eq!(st_ov, StatusCode::OK, "{r_ov}");

        // Plant-A-only operator cannot ship a line overridden to Plant B.
        let (st_forb, r_forb) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ship-plant-co/sales/orders/SO-PLANT-1/ship",
            &wh_p100_tok,
            Some(&json!({
                "company": "SP01",
                "posting_date": "2026-06-05",
                "storage_location": "MAIN",
                "lines": [{ "line_no": 10, "quantity_shipped": "5" }]
            })),
        )
        .await;
        assert_eq!(st_forb, StatusCode::FORBIDDEN, "{r_forb}");

        // WarehouseOperator ships SO-PLANT-1 line 10 and deducts from P200 instead of P100.
        let (st_shp1, r_shp1) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ship-plant-co/sales/orders/SO-PLANT-1/ship",
            &wh_all_tok,
            Some(&json!({
                "company": "SP01",
                "posting_date": "2026-06-05",
                "storage_location": "MAIN",
                "lines": [{ "line_no": 10, "quantity_shipped": "5" }]
            })),
        )
        .await;
        assert_eq!(st_shp1, StatusCode::CREATED, "{r_shp1}");
        assert_eq!(r_shp1["data"]["shipment"]["plant"], "P200");

        let ledger1 = StockLedger::project(db.as_ref(), &CompanyCode::new("SP01")).unwrap();
        assert_eq!(
            ledger1
                .summary_filtered(&PartId::new("PART-X"), Some(&PlantId::new("P200")), None)
                .total_on_hand,
            Decimal::from(15)
        );
        assert_eq!(
            ledger1
                .summary_filtered(&PartId::new("PART-X"), Some(&PlantId::new("P100")), None)
                .total_on_hand,
            Decimal::ZERO
        );

        // Multi-plant shipment ships line 10 from P200 and line 20 from P100 together.
        let (st_shp2, r_shp2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ship-plant-co/sales/orders/SO-PLANT-2/ship",
            &wh_all_tok,
            Some(&json!({
                "company": "SP01",
                "posting_date": "2026-06-06",
                "storage_location": "MAIN",
                "lines": [
                    { "line_no": 10, "quantity_shipped": "3" },
                    { "line_no": 20, "quantity_shipped": "4" }
                ]
            })),
        )
        .await;
        assert_eq!(st_shp2, StatusCode::CREATED, "{r_shp2}");
        let shipments = r_shp2["data"]["shipments"]
            .as_array()
            .expect("multi-plant shipments array");
        assert_eq!(shipments.len(), 2);
        assert_eq!(shipments[0]["plant"], "P200");
        assert_eq!(shipments[1]["plant"], "P100");

        let ledger2 = StockLedger::project(db.as_ref(), &CompanyCode::new("SP01")).unwrap();
        assert_eq!(
            ledger2
                .summary_filtered(&PartId::new("PART-X"), Some(&PlantId::new("P200")), None)
                .total_on_hand,
            Decimal::from(12)
        );
        assert_eq!(
            ledger2
                .summary_filtered(&PartId::new("PART-Y"), Some(&PlantId::new("P100")), None)
                .total_on_hand,
            Decimal::from(11)
        );
        let stored_so2 = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-PLANT-2"))
            .unwrap()
            .expect("SO-PLANT-2 in master store");
        assert_eq!(stored_so2.data.status, MasterSalesOrderStatus::Shipped);
        assert_eq!(stored_so2.data.lines[0].qty_shipped, Decimal::from(3));
        assert_eq!(stored_so2.data.lines[1].qty_shipped, Decimal::from(4));
    }

    #[tokio::test]
    async fn mixed_plant_shipping_resolves_per_line_and_auto_stocked_storage_locations() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mix-sloc-co",
                "company_code": "MX01",
                "legal_name": "Mixed Storage Location Ship Co",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r_t}");

        let db = state.open_tenant_for_master("mix-sloc-co").expect("open db");
        let order_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let addr = PostalAddress {
            street: "100 Harbor Way".to_string(),
            street2: None,
            city: "Milwaukee".to_string(),
            state: "WI".to_string(),
            postal_code: "53202".to_string(),
            country_iso2: "US".to_string(),
        };
        db.with_writer_tx(|tx| {
            for (pid, name) in [("P100", "Milwaukee"), ("P200", "Stuttgart")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("MX01"),
                        name: name.to_string(),
                        address: addr.clone(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-MX"),
                    company: CompanyCode::new("MX01"),
                    code: "CUST-MX".to_string(),
                    name: "Mixed Plant Customer".to_string(),
                    email: Some("orders@mixed.example".to_string()),
                    phone: None,
                    sms_opt_in: false,
                    billing_address: Some(addr.clone()),
                    shipping_address: Some(addr.clone()),
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(100_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: None,
                    price_list_id: None,
                },
            )?;
            for part_id in ["PART-MKE", "PART-STG-1", "PART-STG-2"] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(part_id),
                        company: CompanyCode::new("MX01"),
                        sku: part_id.to_string(),
                        name: part_id.to_string(),
                        description: String::new(),
                        kind: ItemKind::Manufactured,
                        base_unit: Unit::Ea,
                        uom_conversions: vec![],
                        standard_unit_cost_6dp: Decimal::from(25),
                        default_sell_price: Decimal::from(75),
                        revenue_account: None,
                        cogs_account: None,
                        inventory_account: None,
                        service_tax_category: None,
                        cad_part_id: None,
                        cad_file: None,
                        cad_digest: None,
                        min_remaining_shelf_life_days: None,
                        total_shelf_life_days: None,
                        valuation_method: None,
                        plant_mrp: BTreeMap::new(),
                        revision: None,
                        material_status: None,
                        purchasing_group: None,
                        procurement_type: None,
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-MIX-SLOC".to_string(),
                    company: CompanyCode::new("MX01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-MX"),
                    customer_po: None,
                    order_date,
                    requested_date: Some(order_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![
                        SalesOrderLineRecord {
                            line_no: 10,
                            item_id: PartId::new("PART-MKE"),
                            description: "MKE Part".to_string(),
                            qty_ordered: Decimal::from(4),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(75),
                            requested_date: Some(order_date),
                            wbs_id: None,
                            configuration_json: None,
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                        SalesOrderLineRecord {
                            line_no: 20,
                            item_id: PartId::new("PART-STG-1"),
                            description: "STG Auto Sloc Part".to_string(),
                            qty_ordered: Decimal::from(3),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(75),
                            requested_date: Some(order_date),
                            wbs_id: None,
                            configuration_json: Some(json!({ "fulfillment_plant_id": "P200" })),
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                        SalesOrderLineRecord {
                            line_no: 30,
                            item_id: PartId::new("PART-STG-2"),
                            description: "STG Explicit Sloc Part".to_string(),
                            qty_ordered: Decimal::from(2),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(75),
                            requested_date: Some(order_date),
                            wbs_id: None,
                            configuration_json: Some(json!({ "fulfillment_plant_id": "P200" })),
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                    ],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed mixed sloc SO");

        for (plant, sloc, part, qty, reference) in [
            ("P100", "WH-MKE", "PART-MKE", "10", "GR-MKE"),
            ("P200", "WH-STG", "PART-STG-1", "10", "GR-STG-1"),
            ("P200", "WH-STG-ALT", "PART-STG-2", "10", "GR-STG-2"),
        ] {
            let (st_mv, r_mv) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/mix-sloc-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "MX01",
                    "plant": plant,
                    "storage_location": sloc,
                    "part_id": part,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "25.00",
                    "posting_date": "2026-06-01",
                    "reference": reference
                })),
            )
            .await;
            assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");
        }

        let (st_shp, r_shp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mix-sloc-co/sales/orders/SO-MIX-SLOC/ship",
            &owner_tok,
            Some(&json!({
                "company": "MX01",
                "posting_date": "2026-06-05",
                "storage_location": "WH-MKE",
                "lines": [
                    { "line_no": 10, "quantity_shipped": "4" },
                    { "line_no": 20, "quantity_shipped": "3" },
                    { "line_no": 30, "quantity_shipped": "2", "storage_location": "WH-STG-ALT" }
                ]
            })),
        )
        .await;
        assert_eq!(st_shp, StatusCode::CREATED, "{r_shp}");
        let shipments = r_shp["data"]["shipments"].as_array().expect("shipments array");
        assert_eq!(shipments.len(), 2);
        assert_eq!(shipments[0]["plant"], "P100");
        assert_eq!(shipments[0]["lines"][0]["storage_location"], "WH-MKE");
        assert_eq!(shipments[1]["plant"], "P200");
        assert_eq!(shipments[1]["lines"][0]["storage_location"], "WH-STG");
        assert_eq!(shipments[1]["lines"][1]["storage_location"], "WH-STG-ALT");

        let ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("MX01")).unwrap();
        assert_eq!(
            ledger
                .summary_filtered(&PartId::new("PART-MKE"), Some(&PlantId::new("P100")), None)
                .total_on_hand,
            Decimal::from(6)
        );
        assert_eq!(
            ledger
                .summary_filtered(&PartId::new("PART-STG-1"), Some(&PlantId::new("P200")), None)
                .total_on_hand,
            Decimal::from(7)
        );
        assert_eq!(
            ledger
                .summary_filtered(&PartId::new("PART-STG-2"), Some(&PlantId::new("P200")), None)
                .total_on_hand,
            Decimal::from(8)
        );
    }

    #[tokio::test]
    async fn wo_split_scales_components_per_assembly_and_blocks_split_below_issued_wip() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "wo-split-wip-co",
                "company_code": "WS01",
                "legal_name": "WO Split WIP Co",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r_t}");

        for (id, kind) in [("ASSY-SP", "manufactured"), ("COMP-SP", "purchased")] {
            let (st_i, r_i) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/wo-split-wip-co/master/items",
                &owner_tok,
                Some(&json!({
                    "id": id,
                    "company": "WS01",
                    "sku": id,
                    "name": id,
                    "kind": kind,
                    "base_unit": "ea",
                    "standard_unit_cost_6dp": "10.000000",
                    "default_sell_price": "50.00"
                })),
            )
            .await;
            assert_eq!(st_i, StatusCode::CREATED, "{r_i}");
        }

        let (st_bom, r_bom) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/master/boms",
            &owner_tok,
            Some(&json!({
                "id": "BOM-ASSY-SP",
                "company": "WS01",
                "plant_id": "WS01-01",
                "parent_item_id": "ASSY-SP",
                "revision": "A",
                "base_qty": "1",
                "lines": [{
                    "component_item_id": "COMP-SP",
                    "qty_per": "2",
                    "unit": "ea",
                    "component_scrap_pct": "0"
                }]
            })),
        )
        .await;
        assert_eq!(st_bom, StatusCode::CREATED, "{r_bom}");

        let (st_gr, r_gr) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/ledger/movements",
            &owner_tok,
            Some(&json!({
                "movement_type": "101",
                "company": "WS01",
                "plant": "WS01-01",
                "storage_location": "MAIN",
                "part_id": "COMP-SP",
                "qty": "50",
                "unit": "ea",
                "unit_cost": "10.00",
                "posting_date": "2026-06-01",
                "reference": "GR-COMP-SP"
            })),
        )
        .await;
        assert_eq!(st_gr, StatusCode::CREATED, "{r_gr}");

        let (st_wo, r_wo) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/master/work-orders",
            &owner_tok,
            Some(&json!({
                "id": "WO-SP-100",
                "company": "WS01",
                "plant_id": "WS01-01",
                "item_id": "ASSY-SP",
                "revision": "A",
                "bom_id": "BOM-ASSY-SP",
                "qty_ordered": "10",
                "start_date": "2026-06-01",
                "due_date": "2026-06-15",
                "status": "planned"
            })),
        )
        .await;
        assert_eq!(st_wo, StatusCode::CREATED, "{r_wo}");

        let (st_rel, r_rel) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/ops/work-orders/WO-SP-100/release",
            &owner_tok,
            Some(&json!({ "company": "WS01", "release_date": "2026-06-01" })),
        )
        .await;
        assert_eq!(st_rel, StatusCode::OK, "{r_rel}");

        // Issue 10 units of COMP-SP to WIP (half of the 20 required for qty 10).
        let (st_kit, r_kit) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/ops/work-orders/WO-SP-100/kit",
            &owner_tok,
            Some(&json!({
                "company": "WS01",
                "posting_date": Utc::now().date_naive().to_string(),
                "storage_location": "MAIN",
                "lines": [{ "item_id": "COMP-SP", "qty": "10" }]
            })),
        )
        .await;
        assert_eq!(st_kit, StatusCode::CREATED, "{r_kit}");

        // Verify sync_wo_to_master persisted component tracking and qty_issued on MasterStore WO.
        let db = state
            .open_tenant_for_master("wo-split-wip-co")
            .expect("open db");
        let master_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-SP-100"))
            .unwrap()
            .expect("master WO");
        assert_eq!(master_wo.data.components.len(), 1);
        assert_eq!(master_wo.data.components[0].qty_required, Decimal::from(20));
        assert_eq!(master_wo.data.components[0].qty_issued, Decimal::from(10));

        // Splitting 6 leaves parent qty 4 (requires 8 < 10 already issued) -> 422.
        let (st_bad, r_bad) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/ops/work-orders/WO-SP-100/split",
            &owner_tok,
            Some(&json!({ "company": "WS01", "split_qty": "6" })),
        )
        .await;
        assert_eq!(st_bad, StatusCode::UNPROCESSABLE_ENTITY, "{r_bad}");

        // Splitting 4 leaves parent qty 6 (requires 12 >= 10 issued) and child qty 4 (requires 8).
        let (st_ok, r_ok) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-split-wip-co/ops/work-orders/WO-SP-100/split",
            &owner_tok,
            Some(&json!({ "company": "WS01", "split_qty": "4" })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::CREATED, "{r_ok}");
        assert_eq!(
            r_ok["data"]["parent_work_order"]["components"][0]["qty_required"],
            "12"
        );
        assert_eq!(
            r_ok["data"]["parent_work_order"]["components"][0]["qty_issued"],
            "10"
        );
        assert_eq!(
            r_ok["data"]["child_work_order"]["components"][0]["qty_required"],
            "8"
        );
        assert_eq!(
            r_ok["data"]["child_work_order"]["components"][0]["qty_issued"],
            "0"
        );
    }

    #[tokio::test]
    async fn inter_plant_sto_expedite_defaults_destination_warehouse_and_receives_cleanly() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "sto-recv-co",
                "company_code": "SR01",
                "legal_name": "Inter-Plant STO Receive Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let planner_tok =
            mint_role_token(&app, &owner_tok, "sto-recv-co", "planner-sr", "planner", false).await;
        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "sto-recv-co",
            "wh-sr",
            "warehouse_operator",
            false,
        )
        .await;
        let sales_tok =
            mint_role_token(&app, &owner_tok, "sto-recv-co", "sales-sr", "sales_rep", false).await;
        let agent_tok =
            mint_role_token(&app, &owner_tok, "sto-recv-co", "agent-sr", "agent", true).await;

        let db = state.open_tenant_for_master("sto-recv-co").expect("open db");
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("SR01"),
                    name: "Milwaukee Plant".to_string(),
                    address: PostalAddress {
                        street: "100 Harbor Way".to_string(),
                        street2: None,
                        city: "Milwaukee".to_string(),
                        state: "WI".to_string(),
                        postal_code: "53204".to_string(),
                        country_iso2: "US".to_string(),
                    },
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P200"),
                    company: CompanyCode::new("SR01"),
                    name: "Stuttgart Plant".to_string(),
                    address: PostalAddress {
                        street: "Industriestrasse 44".to_string(),
                        street2: None,
                        city: "Stuttgart".to_string(),
                        state: "BW".to_string(),
                        postal_code: "70565".to_string(),
                        country_iso2: "DE".to_string(),
                    },
                    country_iso2: "DE".to_string(),
                    timezone: "Europe/Berlin".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("SPOOL-01"),
                    company: CompanyCode::new("SR01"),
                    sku: "SPOOL-01".to_string(),
                    name: "Precision Valve Spool".to_string(),
                    description: "Machined hydraulic spool".to_string(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::from(92),
                    default_sell_price: Decimal::from(185),
                    revenue_account: Some(AccountCode::new("4000")),
                    cogs_account: Some(AccountCode::new("5000")),
                    inventory_account: Some(AccountCode::new("1320")),
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: Some("fifo".to_string()),
                    plant_mrp: BTreeMap::new(),
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            Ok(())
        })
        .expect("seed plants and item");

        // Stock P100 in WH-MKE (10 ea) and P200 in WH-STG (40 ea).
        for (plant, sloc, qty) in [("P100", "WH-MKE", "10"), ("P200", "WH-STG", "40")] {
            let (st, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/sto-recv-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "SR01",
                    "plant": plant,
                    "storage_location": sloc,
                    "part_id": "SPOOL-01",
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "92.00",
                    "posting_date": "2026-06-01",
                    "reference": format!("INIT-{plant}")
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{r}");
        }

        // Expedite 15 ea from P200 -> P100 without specifying dest_storage_location.
        // Destination warehouse resolves to P100's WH-MKE, not P200's WH-STG.
        let (st_exp, r_exp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-recv-co/ops/transfers/expedite",
            &wh_tok,
            Some(&json!({
                "company": "SR01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "SPOOL-01",
                "qty": "15",
                "posting_date": "2026-06-02",
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_exp, StatusCode::CREATED, "{r_exp}");
        assert_eq!(r_exp["data"]["dest_storage_location"], "WH-MKE");
        let sto_id = r_exp["data"]["transfer_id"].as_str().unwrap().to_string();

        // Verify InTransit stock landed in P100 / WH-MKE (not WH-STG).
        let (st_stk1, r_stk1) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-recv-co/ledger/stock?company=SR01&plant=P100&part_id=SPOOL-01",
            &wh_tok,
            None,
        )
        .await;
        assert_eq!(st_stk1, StatusCode::OK, "{r_stk1}");
        let pos1 = r_stk1["data"]["positions"].as_array().unwrap();
        assert!(pos1.iter().any(|p| {
            p["bucket"]["kind"] == "in_transit"
                && p["storage_location"] == "WH-MKE"
                && p["on_hand"] == "15"
        }));
        assert!(!pos1.iter().any(|p| p["storage_location"] == "WH-STG"));

        // Pre-parse RBAC: SalesRep and Agent get 403 on malformed/empty body.
        for bad_tok in [&sales_tok, &agent_tok] {
            let (st_f, r_f) = call_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/sto-recv-co/ops/transfers/{sto_id}/receive"),
                bad_tok,
                Some(&json!({ "qty": "invalid-not-parsed" })),
            )
            .await;
            assert_eq!(st_f, StatusCode::FORBIDDEN, "{r_f}");
        }

        // Unknown STO -> 404.
        let (st_nf, r_nf) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-recv-co/ops/transfers/STO-MISSING-9999/receive",
            &wh_tok,
            None,
        )
        .await;
        assert_eq!(st_nf, StatusCode::NOT_FOUND, "{r_nf}");

        // Over-receive -> 422.
        let (st_over, r_over) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/sto-recv-co/ops/transfers/{sto_id}/receive"),
            &wh_tok,
            Some(&json!({ "qty": "25" })),
        )
        .await;
        assert_eq!(st_over, StatusCode::UNPROCESSABLE_ENTITY, "{r_over}");

        // Partial receive 6 ea -> status partially_received.
        let (st_part, r_part) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/sto-recv-co/ops/transfers/{sto_id}/receive"),
            &wh_tok,
            Some(&json!({ "qty": "6", "posting_date": "2026-06-03" })),
        )
        .await;
        assert_eq!(st_part, StatusCode::OK, "{r_part}");
        assert_eq!(r_part["data"]["status"], "partially_received");
        assert_eq!(r_part["data"]["transfer"]["qty_received_str"], "6");
        assert_eq!(r_part["data"]["transfer"]["qty_in_transit_str"], "9");
        assert!(r_part["data"]["movement_id"].as_str().is_some());
        assert!(r_part["data"]["journal_entry_id"].as_str().is_some());

        // Receive remaining 9 ea with empty body -> status received.
        let (st_full, r_full) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/sto-recv-co/ops/transfers/{sto_id}/receive"),
            &wh_tok,
            None,
        )
        .await;
        assert_eq!(st_full, StatusCode::OK, "{r_full}");
        assert_eq!(r_full["data"]["status"], "received");
        assert_eq!(r_full["data"]["transfer"]["qty_received_str"], "15");
        assert_eq!(r_full["data"]["transfer"]["qty_in_transit_str"], "0");
        assert_eq!(r_full["data"]["storage_location"], "WH-MKE");

        // Duplicate receive -> 409 Conflict.
        let (st_dup, r_dup) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/sto-recv-co/ops/transfers/{sto_id}/receive"),
            &wh_tok,
            None,
        )
        .await;
        assert_eq!(st_dup, StatusCode::CONFLICT, "{r_dup}");

        // Multi-plant stock matrix shows zero in-transit and conserved total unrestricted (25 + 25 = 50).
        let (st_mp, r_mp) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-recv-co/ops/multi-plant-stock?company=SR01&part_id=SPOOL-01",
            &planner_tok,
            None,
        )
        .await;
        assert_eq!(st_mp, StatusCode::OK, "{r_mp}");
        let row = &r_mp["data"]["parts"][0];
        assert_eq!(row["total_unrestricted"], "50");
        assert_eq!(row["total_in_transit"], "0");
        assert_eq!(r_mp["data"]["active_transfers"].as_array().unwrap().len(), 0);
        let by_plant = row["by_plant"].as_array().unwrap();
        let p100 = by_plant.iter().find(|p| p["plant_id"] == "P100").unwrap();
        let p200 = by_plant.iter().find(|p| p["plant_id"] == "P200").unwrap();
        assert_eq!(p100["unrestricted"], "25");
        assert_eq!(p100["in_transit_in"], "0");
        assert_eq!(p200["unrestricted"], "25");
        assert_eq!(p200["in_transit_out"], "0");

        // Second STO received via raw POST /ledger/movements 101-sto also syncs proj_stos.
        let today_str = Utc::now().date_naive().to_string();
        let (st_exp2, r_exp2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-recv-co/ops/transfers/expedite",
            &wh_tok,
            Some(&json!({
                "company": "SR01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "SPOOL-01",
                "qty": "5",
                "posting_date": today_str,
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_exp2, StatusCode::CREATED, "{r_exp2}");
        let sto_id_2 = r_exp2["data"]["transfer_id"].as_str().unwrap().to_string();

        let (st_raw, r_raw) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-recv-co/ledger/movements",
            &wh_tok,
            Some(&json!({
                "movement_type": "101-sto",
                "company": "SR01",
                "plant": "P100",
                "storage_location": "WH-MKE",
                "part_id": "SPOOL-01",
                "qty": "5",
                "unit": "ea",
                "posting_date": today_str,
                "reference": format!("STO:{sto_id_2}")
            })),
        )
        .await;
        assert_eq!(st_raw, StatusCode::CREATED, "{r_raw}");
        assert_eq!(r_raw["data"]["order_synced"], true);

        let synced_sto = db.get_sto(&sto_id_2).expect("get sto").expect("sto exists");
        assert_eq!(synced_sto.status, "received");
        assert_eq!(synced_sto.qty_received_str, "5");
        assert_eq!(synced_sto.qty_in_transit_str, "0");

        let (st_mp2, r_mp2) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-recv-co/ops/multi-plant-stock?company=SR01&part_id=SPOOL-01",
            &planner_tok,
            None,
        )
        .await;
        assert_eq!(st_mp2, StatusCode::OK, "{r_mp2}");
        assert_eq!(r_mp2["data"]["parts"][0]["total_unrestricted"], "50");
        assert_eq!(r_mp2["data"]["parts"][0]["total_in_transit"], "0");
        assert_eq!(r_mp2["data"]["active_transfers"].as_array().unwrap().len(), 0);

        // MRP MD04 for P100 sees 30 unrestricted on-hand (10 + 15 + 5) and zero duplicate STO supply.
        let (st_md04, r_md04) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-recv-co/mrp/md04?company=SR01&plant=P100&part_id=SPOOL-01&planning_date=2026-06-05",
            &planner_tok,
            None,
        )
        .await;
        assert_eq!(st_md04, StatusCode::OK, "{r_md04}");
        assert_eq!(
            r_md04["data"]["active_inbound_transfers"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let rows = r_md04["data"]["mrp"]["md04"]["SPOOL-01"]["rows"]
            .as_array()
            .expect("md04 rows");
        assert_eq!(rows[0]["available_qty"], "30");
        assert!(
            !rows
                .iter()
                .any(|r| r["reference_id"] == sto_id || r["reference_id"] == sto_id_2),
            "received STOs should not appear as open MD04 receipts: {rows:?}"
        );
    }

    #[tokio::test]
    async fn sto_ship_route_and_manual_641_sync_proj_stos_and_clear_supplying_plant_reservations() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "sto-ship-co",
                "company_code": "SS01",
                "legal_name": "STO Ship Sync Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let wh_all_tok = mint_role_token(
            &app,
            &owner_tok,
            "sto-ship-co",
            "wh-all-ss",
            "warehouse_operator",
            false,
        )
        .await;
        let sales_tok =
            mint_role_token(&app, &owner_tok, "sto-ship-co", "sales-ss", "sales_rep", false).await;
        let agent_tok =
            mint_role_token(&app, &owner_tok, "sto-ship-co", "agent-ss", "warehouse_operator", true)
                .await;
        let (st_p100_tok, r_p100_tok) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_tok,
            Some(&json!({
                "name": "wh-p100-ss",
                "tenant_slug": "sto-ship-co",
                "is_agent": false,
                "roles": ["warehouse_operator"],
                "allowed_plants": ["P100"]
            })),
        )
        .await;
        assert_eq!(st_p100_tok, StatusCode::CREATED, "{r_p100_tok}");
        let wh_p100_tok = r_p100_tok["data"]["token"].as_str().unwrap().to_string();

        let db = state.open_tenant_for_master("sto-ship-co").expect("open db");
        let addr = PostalAddress {
            street: "200 Transfer Blvd".to_string(),
            street2: None,
            city: "Milwaukee".to_string(),
            state: "WI".to_string(),
            postal_code: "53202".to_string(),
            country_iso2: "US".to_string(),
        };
        db.with_writer_tx(|tx| {
            for (pid, pname) in [("P100", "Milwaukee Main"), ("P200", "Stuttgart Supply")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("SS01"),
                        name: pname.to_string(),
                        address: addr.clone(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("CAST-01"),
                    company: CompanyCode::new("SS01"),
                    sku: "CAST-01".to_string(),
                    name: "Valve Body Casting".to_string(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(85),
                    default_sell_price: Decimal::from(170),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: BTreeMap::new(),
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            Ok(())
        })
        .expect("seed plants and item");

        for (plant, sloc, qty) in [("P100", "WH-MKE", "5"), ("P200", "WH-STG", "40")] {
            let (st, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/sto-ship-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "SS01",
                    "plant": plant,
                    "storage_location": sloc,
                    "part_id": "CAST-01",
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "85.00",
                    "posting_date": "2026-06-01",
                    "reference": format!("INIT-{plant}")
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{r}");
        }

        let mk_open_sto = |id: &str, qty: &str| StoRow {
            sto_id: id.to_string(),
            company: CompanyCode::new("SS01"),
            supplying_plant: "P200".to_string(),
            receiving_plant: "P100".to_string(),
            part_id: "CAST-01".to_string(),
            qty_ordered_str: qty.to_string(),
            qty_in_transit_str: "0".to_string(),
            qty_received_str: "0".to_string(),
            due_date: Some("2026-06-05".to_string()),
            status: "open".to_string(),
            segment: None,
            payload_json: json!({
                "sto_id": id,
                "supplying_plant": "P200",
                "receiving_plant": "P100",
                "part_id": "CAST-01",
                "qty_ordered": qty,
                "qty_in_transit": "0",
                "qty_received": "0",
                "status": "open"
            })
            .to_string(),
            updated_seq: 1,
            updated_at: Utc::now().to_rfc3339(),
        };
        db.upsert_sto(&mk_open_sto("STO-SHIP-01", "15"))
            .expect("upsert sto 1");

        // Pre-parse RBAC and supplying-plant scope enforcement.
        for bad_tok in [&sales_tok, &agent_tok] {
            let (st_f, r_f) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/sto-ship-co/ops/transfers/STO-SHIP-01/ship",
                bad_tok,
                Some(&json!({ "qty": "invalid-not-parsed" })),
            )
            .await;
            assert_eq!(st_f, StatusCode::FORBIDDEN, "{r_f}");
        }
        let (st_scope, r_scope) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-ship-co/ops/transfers/STO-SHIP-01/ship",
            &wh_p100_tok,
            None,
        )
        .await;
        assert_eq!(st_scope, StatusCode::FORBIDDEN, "{r_scope}");

        // Unknown STO -> 404, over-ship -> 422.
        let (st_nf, r_nf) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-ship-co/ops/transfers/STO-NONE/ship",
            &wh_all_tok,
            None,
        )
        .await;
        assert_eq!(st_nf, StatusCode::NOT_FOUND, "{r_nf}");

        let (st_over, r_over) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-ship-co/ops/transfers/STO-SHIP-01/ship",
            &wh_all_tok,
            Some(&json!({ "qty": "25" })),
        )
        .await;
        assert_eq!(st_over, StatusCode::UNPROCESSABLE_ENTITY, "{r_over}");

        // Empty body ships remaining 15 ea from P200/WH-STG into P100/WH-MKE InTransit.
        let (st_ship, r_ship) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-ship-co/ops/transfers/STO-SHIP-01/ship",
            &wh_all_tok,
            None,
        )
        .await;
        assert_eq!(st_ship, StatusCode::OK, "{r_ship}");
        assert_eq!(r_ship["data"]["status"], "in_transit");
        assert_eq!(r_ship["data"]["shipped_qty"], "15");
        assert_eq!(r_ship["data"]["dest_storage_location"], "WH-MKE");
        assert!(r_ship["data"]["movement_id"].as_str().is_some());
        assert_eq!(r_ship["data"]["sto"]["qty_in_transit_str"], "15");

        // Re-shipping an already fully dispatched STO returns 409 Conflict.
        let (st_dup, r_dup) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-ship-co/ops/transfers/STO-SHIP-01/ship",
            &wh_all_tok,
            None,
        )
        .await;
        assert_eq!(st_dup, StatusCode::CONFLICT, "{r_dup}");

        // MRP MD04 on P200 has no phantom STO-SHIP-* demand; P100 has no duplicate IN-TRANSIT receipt.
        let (st_p200, r_p200) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-ship-co/mrp/md04?company=SS01&plant=P200&part_id=CAST-01&planning_date=2026-06-05",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_p200, StatusCode::OK, "{r_p200}");
        let p200_rows = r_p200["data"]["mrp"]["md04"]["CAST-01"]["rows"]
            .as_array()
            .expect("P200 rows");
        assert_eq!(p200_rows[0]["available_qty"], "25");
        assert!(
            !p200_rows
                .iter()
                .any(|r| r["reference_id"] == "STO-SHIP-01"),
            "shipped STO should not leave dependent demand on supplying plant: {p200_rows:?}"
        );

        let (st_p100, r_p100) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-ship-co/mrp/md04?company=SS01&plant=P100&part_id=CAST-01&planning_date=2026-06-05",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_p100, StatusCode::OK, "{r_p100}");
        let p100_rows = r_p100["data"]["mrp"]["md04"]["CAST-01"]["rows"]
            .as_array()
            .expect("P100 rows");
        assert!(
            !p100_rows.iter().any(|r| {
                r["reference_id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("IN-TRANSIT-"))
            }),
            "shipped STO should not double-count in-transit stock on receiving plant: {p100_rows:?}"
        );
        assert_eq!(
            p100_rows
                .last()
                .and_then(|r| r["available_qty"].as_str()),
            Some("20")
        );

        // Manual MIGO 641 without sto_id fallback-matches the single open unshipped STO and syncs proj_stos.
        db.upsert_sto(&mk_open_sto("STO-SHIP-02", "10"))
            .expect("upsert sto 2");
        let (st_m641, r_m641) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-ship-co/ledger/movements",
            &wh_all_tok,
            Some(&json!({
                "movement_type": "641",
                "company": "SS01",
                "plant": "P200",
                "storage_location": "WH-STG",
                "dest_plant": "P100",
                "dest_storage_location": "WH-MKE",
                "part_id": "CAST-01",
                "qty": "10",
                "unit": "ea",
                "posting_date": Utc::now().date_naive().to_string(),
                "reference": "MANUAL-DISPATCH-641"
            })),
        )
        .await;
        assert_eq!(st_m641, StatusCode::CREATED, "{r_m641}");
        assert_eq!(r_m641["data"]["order_synced"], true);

        let synced_sto2 = db
            .get_sto("STO-SHIP-02")
            .expect("get sto 2")
            .expect("sto 2 exists");
        assert_eq!(synced_sto2.status, "in_transit");
        assert_eq!(synced_sto2.qty_in_transit_str, "10");
        let payload2: Value = serde_json::from_str(&synced_sto2.payload_json).unwrap();
        assert_eq!(payload2["dest_storage_location"], "WH-MKE");
    }

    #[tokio::test]
    async fn sales_order_split_line_partial_shipment_ships_in_stock_line_while_preserving_governance_holds() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "split-ship-co",
                "company_code": "SL01",
                "legal_name": "Split Line Partial Ship Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "split-ship-co",
            "wh-split",
            "warehouse_operator",
            false,
        )
        .await;

        let db = state
            .open_tenant_for_master("split-ship-co")
            .expect("open db");
        let order_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let req_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let addr = PostalAddress {
            street: "500 Split Line Way".to_string(),
            street2: None,
            city: "Chicago".to_string(),
            state: "IL".to_string(),
            postal_code: "60601".to_string(),
            country_iso2: "US".to_string(),
        };

        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("SL01"),
                    name: "Chicago Main".to_string(),
                    address: addr.clone(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-GOOD"),
                    company: CompanyCode::new("SL01"),
                    code: "CUST-GOOD".to_string(),
                    name: "Clear Credit Buyer".to_string(),
                    email: Some("buyer@good.example".to_string()),
                    phone: None,
                    sms_opt_in: false,
                    billing_address: Some(addr.clone()),
                    shipping_address: Some(addr.clone()),
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(500_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: None,
                    price_list_id: None,
                },
            )?;
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-HOLD"),
                    company: CompanyCode::new("SL01"),
                    code: "CUST-HOLD".to_string(),
                    name: "Credit Hold Buyer".to_string(),
                    email: Some("buyer@hold.example".to_string()),
                    phone: None,
                    sms_opt_in: false,
                    billing_address: Some(addr.clone()),
                    shipping_address: Some(addr.clone()),
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(500_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: true,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: None,
                    price_list_id: None,
                },
            )?;
            for (pid, mmsta) in [("VALVE-14", None), ("VALVE-BLK", Some("01"))] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(pid),
                        company: CompanyCode::new("SL01"),
                        sku: pid.to_string(),
                        name: pid.to_string(),
                        description: String::new(),
                        kind: ItemKind::Manufactured,
                        base_unit: Unit::Ea,
                        uom_conversions: vec![],
                        standard_unit_cost_6dp: Decimal::from(40),
                        default_sell_price: Decimal::from(100),
                        revenue_account: None,
                        cogs_account: None,
                        inventory_account: None,
                        service_tax_category: None,
                        cad_part_id: None,
                        cad_file: None,
                        cad_digest: None,
                        min_remaining_shelf_life_days: None,
                        total_shelf_life_days: None,
                        valuation_method: None,
                        plant_mrp: BTreeMap::new(),
                        revision: None,
                        material_status: mmsta.map(str::to_string),
                        purchasing_group: None,
                        procurement_type: None,
                    },
                )?;
            }
            let mk_line = |line_no: u32, part: &str, qty: i64, is_bo: bool| SalesOrderLineRecord {
                line_no,
                item_id: PartId::new(part),
                description: part.to_string(),
                qty_ordered: Decimal::from(qty),
                qty_shipped: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: Decimal::from(100),
                requested_date: Some(req_date),
                wbs_id: None,
                configuration_json: is_bo.then(|| json!({ "is_backorder_split": true })),
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            };
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-SPLIT-1".to_string(),
                    company: CompanyCode::new("SL01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-GOOD"),
                    customer_po: Some("PO-SPLIT-1".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![
                        mk_line(1, "VALVE-14", 14, false),
                        mk_line(2, "VALVE-14", 16, true),
                    ],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: vec![],
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-HOLD-1".to_string(),
                    company: CompanyCode::new("SL01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-HOLD"),
                    customer_po: Some("PO-HOLD-1".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![mk_line(1, "VALVE-14", 5, false)],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: vec![],
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-MATBLK-1".to_string(),
                    company: CompanyCode::new("SL01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-GOOD"),
                    customer_po: Some("PO-MATBLK-1".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![mk_line(1, "VALVE-BLK", 2, false)],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: vec![],
                },
            )?;
            Ok(())
        })
        .expect("seed split ship tenant");

        // Stock 14 ea of VALVE-14 and 10 ea of VALVE-BLK in P100/WH-MAIN.
        for (part, qty) in [("VALVE-14", "14"), ("VALVE-BLK", "10")] {
            let (st_mv, r_mv) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/split-ship-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "SL01",
                    "plant": "P100",
                    "storage_location": "WH-MAIN",
                    "part_id": part,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "40.00",
                    "posting_date": "2026-06-01",
                    "reference": format!("INIT-{part}")
                })),
            )
            .await;
            assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");
        }

        // Credit hold and material block on a shipped line remain blocked even while stock is available.
        let (st_hold, r_hold) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-ship-co/sales/orders/SO-HOLD-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SL01",
                "posting_date": Utc::now().date_naive().to_string(),
                "lines": [{ "line_no": 1, "quantity_shipped": "5" }]
            })),
        )
        .await;
        assert_eq!(st_hold, StatusCode::UNPROCESSABLE_ENTITY, "{r_hold}");
        assert_eq!(r_hold["error"]["code"], "SHIPMENT_BLOCKED");
        assert!(
            r_hold["error"]["details"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "CUSTOMER_CREDIT_HOLD"),
            "{r_hold}"
        );

        let (st_blk, r_blk) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-ship-co/sales/orders/SO-MATBLK-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SL01",
                "posting_date": Utc::now().date_naive().to_string(),
                "lines": [{ "line_no": 1, "quantity_shipped": "2" }]
            })),
        )
        .await;
        assert_eq!(st_blk, StatusCode::UNPROCESSABLE_ENTITY, "{r_blk}");
        assert_eq!(r_blk["error"]["code"], "SHIPMENT_BLOCKED");
        assert!(
            r_blk["error"]["details"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "MATERIAL_STATUS_BLOCKED"),
            "{r_blk}"
        );

        // Whole-order diagnostics still reports Line 2 shortage, yet Line 1 (14 ea) ships cleanly.
        let (st_ship1, r_ship1) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-ship-co/sales/orders/SO-SPLIT-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SL01",
                "posting_date": Utc::now().date_naive().to_string(),
                "lines": [{ "line_no": 1, "quantity_shipped": "14" }]
            })),
        )
        .await;
        assert_eq!(st_ship1, StatusCode::CREATED, "{r_ship1}");
        assert_eq!(r_ship1["data"]["sales_order"]["status"], "partially_shipped");

        // Attempting to ship short backorder Line 2 (16 ea with 0 left) is blocked with 422.
        let (st_ship2, r_ship2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-ship-co/sales/orders/SO-SPLIT-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SL01",
                "posting_date": Utc::now().date_naive().to_string(),
                "lines": [{ "line_no": 2, "quantity_shipped": "16" }]
            })),
        )
        .await;
        assert_eq!(st_ship2, StatusCode::UNPROCESSABLE_ENTITY, "{r_ship2}");
        assert_eq!(r_ship2["error"]["code"], "SHIPMENT_BLOCKED");
    }

    #[tokio::test]
    async fn expedite_transfer_enforces_post_stock_sod_and_protects_reserved_stock() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "sto-sod-co",
                "company_code": "SS01",
                "legal_name": "Transfer SoD Guard Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let planner_tok =
            mint_role_token(&app, &owner_tok, "sto-sod-co", "planner-sod", "planner", false).await;
        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "sto-sod-co",
            "wh-sod",
            "warehouse_operator",
            false,
        )
        .await;

        let db = state
            .open_tenant_for_master("sto-sod-co")
            .expect("open db");
        db.with_writer_tx(|tx| {
            for (pid, name) in [("P100", "Austin Main"), ("P200", "Dallas Hub")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("SS01"),
                        name: name.to_string(),
                        address: PostalAddress::default(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            let mut mrp = BTreeMap::new();
            mrp.insert(
                "P100".to_string(),
                bomcad_master::PlantMrpSettings {
                    safety_stock: Decimal::from(15),
                    ..Default::default()
                },
            );
            mrp.insert(
                "P200".to_string(),
                bomcad_master::PlantMrpSettings {
                    safety_stock: Decimal::from(5),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("SEAL-RES"),
                    company: CompanyCode::new("SS01"),
                    sku: "SEAL-RES".to_string(),
                    name: "Hydraulic Seal".to_string(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(10),
                    default_sell_price: Decimal::from(20),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            Ok(())
        })
        .expect("seed plants and item");

        // Receive 8 ea at P100/WH-1, 10 ea at P200/SLOC-A, and 10 ea at P200/SLOC-B.
        let today_str = Utc::now().date_naive().to_string();
        for (plant, sloc, qty) in [
            ("P100", "WH-1", "8"),
            ("P200", "SLOC-A", "10"),
            ("P200", "SLOC-B", "10"),
        ] {
            let (st_mv, r_mv) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/sto-sod-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "SS01",
                    "plant": plant,
                    "storage_location": sloc,
                    "part_id": "SEAL-RES",
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "10.00",
                    "posting_date": today_str,
                    "reference": format!("INIT-{plant}-{sloc}")
                })),
            )
            .await;
            assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");
        }

        // Reserve 8 of the 10 units in P200/SLOC-A (leaving only 2 available there, 10 in SLOC-B).
        let (st_res, r_res) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-sod-co/ledger/movements",
            &owner_tok,
            Some(&json!({
                "movement_type": "reserve",
                "company": "SS01",
                "plant": "P200",
                "storage_location": "SLOC-A",
                "part_id": "SEAL-RES",
                "qty": "8",
                "unit": "ea",
                "posting_date": today_str,
                "reference": "WO-RES-1"
            })),
        )
        .await;
        assert_eq!(st_res, StatusCode::CREATED, "{r_res}");

        // Multi-plant stock matrix subtracts safety_stock (P100: 8 - 15 = -7; P200: 12 avail - 5 = 7).
        let (st_mp, r_mp) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/sto-sod-co/ops/multi-plant-stock?company=SS01&part_id=SEAL-RES&shortages_only=true",
            &planner_tok,
            None,
        )
        .await;
        assert_eq!(st_mp, StatusCode::OK, "{r_mp}");
        let parts = r_mp["data"]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 1);
        let by_plant = parts[0]["by_plant"].as_array().unwrap();
        let p100 = by_plant.iter().find(|p| p["plant_id"] == "P100").unwrap();
        let p200 = by_plant.iter().find(|p| p["plant_id"] == "P200").unwrap();
        assert_eq!(p100["safety_stock"], "15");
        assert_eq!(p100["net_atp"], "-7");
        assert_eq!(p200["safety_stock"], "5");
        assert_eq!(p200["available"], "12");
        assert_eq!(p200["net_atp"], "7");
        let recs = parts[0]["transfer_recommendations"].as_array().unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0]["from_plant_id"], "P200");
        assert_eq!(recs[0]["to_plant_id"], "P100");
        assert_eq!(recs[0]["shortage_qty"], "7");
        assert_eq!(recs[0]["transferable_qty"], "7");
        assert_eq!(recs[0]["suggested_transfer_qty"], "7");

        // Planner omitting dispatch_now queues an open expedited STO without posting 641 GI.
        let (st_open, r_open) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-sod-co/ops/transfers/expedite",
            &planner_tok,
            Some(&json!({
                "company": "SS01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "SEAL-RES",
                "qty": "5"
            })),
        )
        .await;
        assert_eq!(st_open, StatusCode::CREATED, "{r_open}");
        assert_eq!(r_open["data"]["dispatched"], false);
        assert_eq!(r_open["data"]["sto"]["status"], "open");
        assert_eq!(
            r_open["data"]["movement_ids"].as_array().unwrap().len(),
            0
        );

        // Planner forcing dispatch_now=true is rejected with 403 Forbidden.
        let (st_forb, r_forb) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-sod-co/ops/transfers/expedite",
            &planner_tok,
            Some(&json!({
                "company": "SS01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "SEAL-RES",
                "qty": "5",
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_forb, StatusCode::FORBIDDEN, "{r_forb}");

        // Warehouse operator dispatches 10 ea with dispatch_now=true; takes only 2 unreserved from
        // SLOC-A and 8 from SLOC-B so the 8 reserved units in SLOC-A stay intact.
        let (st_wh, r_wh) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sto-sod-co/ops/transfers/expedite",
            &wh_tok,
            Some(&json!({
                "company": "SS01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "SEAL-RES",
                "qty": "10",
                "posting_date": today_str,
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_wh, StatusCode::CREATED, "{r_wh}");
        assert_eq!(r_wh["data"]["dispatched"], true);
        assert_eq!(r_wh["data"]["sto"]["status"], "in_transit");
        assert_eq!(r_wh["data"]["from_plant_remaining_stock"], "2");

        let ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("SS01")).unwrap();
        let sloc_a = ledger
            .positions()
            .find(|p| {
                p.key.plant == PlantId::new("P200")
                    && p.key.part_id == PartId::new("SEAL-RES")
                    && p.key.storage_location == StorageLocation::new("SLOC-A")
                    && p.key.bucket == StockBucket::Unrestricted
            })
            .expect("SLOC-A position");
        let sloc_b = ledger
            .positions()
            .find(|p| {
                p.key.plant == PlantId::new("P200")
                    && p.key.part_id == PartId::new("SEAL-RES")
                    && p.key.storage_location == StorageLocation::new("SLOC-B")
                    && p.key.bucket == StockBucket::Unrestricted
            })
            .expect("SLOC-B position");
        assert_eq!(sloc_a.on_hand, Decimal::from(8));
        assert_eq!(sloc_a.reserved, Decimal::from(8));
        assert_eq!(sloc_a.available(), Decimal::ZERO);
        assert_eq!(sloc_b.on_hand, Decimal::from(2));
        assert_eq!(sloc_b.available(), Decimal::from(2));
    }

    #[tokio::test]
    async fn sales_order_ship_syncs_swapped_sku_and_split_parent_qty_to_event_store() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "so-sync-co",
                "company_code": "SY01",
                "legal_name": "Sales Sync Corp",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let wh_tok = mint_role_token(
            &app,
            &owner_tok,
            "so-sync-co",
            "wh-sync",
            "warehouse_operator",
            false,
        )
        .await;

        let db = state
            .open_tenant_for_master("so-sync-co")
            .expect("open db");
        let order_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let req_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let addr = PostalAddress {
            street: "700 Sync Lane".to_string(),
            street2: None,
            city: "Chicago".to_string(),
            state: "IL".to_string(),
            postal_code: "60601".to_string(),
            country_iso2: "US".to_string(),
        };

        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("SY01"),
                    name: "Chicago Main".to_string(),
                    address: addr.clone(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-SY"),
                    company: CompanyCode::new("SY01"),
                    code: "CUST-SY".to_string(),
                    name: "Sync Customer".to_string(),
                    email: Some("buyer@sync.example".to_string()),
                    phone: None,
                    sms_opt_in: false,
                    billing_address: Some(addr.clone()),
                    shipping_address: Some(addr.clone()),
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(500_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: None,
                    price_list_id: None,
                },
            )?;
            for pid in ["SKU-OLD", "SKU-NEW", "VALVE-PARENT"] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(pid),
                        company: CompanyCode::new("SY01"),
                        sku: pid.to_string(),
                        name: pid.to_string(),
                        description: String::new(),
                        kind: ItemKind::Manufactured,
                        base_unit: Unit::Ea,
                        uom_conversions: vec![],
                        standard_unit_cost_6dp: Decimal::from(40),
                        default_sell_price: Decimal::from(100),
                        revenue_account: None,
                        cogs_account: None,
                        inventory_account: None,
                        service_tax_category: None,
                        cad_part_id: None,
                        cad_file: None,
                        cad_digest: None,
                        min_remaining_shelf_life_days: None,
                        total_shelf_life_days: None,
                        valuation_method: None,
                        plant_mrp: BTreeMap::new(),
                        revision: None,
                        material_status: None,
                        purchasing_group: None,
                        procurement_type: None,
                    },
                )?;
            }
            let mk_line = |line_no: u32, part: &str, qty: i64| SalesOrderLineRecord {
                line_no,
                item_id: PartId::new(part),
                description: part.to_string(),
                qty_ordered: Decimal::from(qty),
                qty_shipped: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: Decimal::from(100),
                requested_date: Some(req_date),
                wbs_id: None,
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            };
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-SWAP-1".to_string(),
                    company: CompanyCode::new("SY01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-SY"),
                    customer_po: Some("PO-SWAP".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![mk_line(10, "SKU-OLD", 5)],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: vec![],
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-PARENT-1".to_string(),
                    company: CompanyCode::new("SY01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-SY"),
                    customer_po: Some("PO-PARENT".to_string()),
                    order_date,
                    requested_date: Some(req_date),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: Some(addr.clone()),
                    ship_to: Some(addr.clone()),
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![mk_line(10, "VALVE-PARENT", 30)],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: vec![],
                },
            )?;
            Ok(())
        })
        .expect("seed sales sync tenant");

        // Pre-seed SO-SWAP-1 in EventStore with SKU-OLD, then swap MasterStore line to SKU-NEW.
        let sync_actor = Actor::system_admin("seed-sync");
        ensure_so_in_event_store(&db, &sync_actor, &CompanyCode::new("SY01"), "SO-SWAP-1")
            .expect("seed SO-SWAP-1 in event store");
        let stored_swap = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-SWAP-1"))
            .unwrap()
            .expect("stored SO-SWAP-1");
        let mut swapped_rec = stored_swap.data;
        swapped_rec.lines[0].item_id = PartId::new("SKU-NEW");
        swapped_rec.lines[0].description = "Swapped SKU-NEW".to_string();
        db.with_writer_tx(|tx| {
            MasterStore::update(tx, &swapped_rec, stored_swap.version)?;
            Ok(())
        })
        .expect("update swapped SKU in master store");

        // Receive stock for all three parts at P100/WH-MAIN.
        let today_str = Utc::now().date_naive().to_string();
        for (part, qty) in [("SKU-OLD", "10"), ("SKU-NEW", "10"), ("VALVE-PARENT", "30")] {
            let (st_mv, r_mv) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/so-sync-co/ledger/movements",
                &owner_tok,
                Some(&json!({
                    "movement_type": "101",
                    "company": "SY01",
                    "plant": "P100",
                    "storage_location": "WH-MAIN",
                    "part_id": part,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "40.00",
                    "posting_date": today_str,
                    "reference": format!("INIT-{part}")
                })),
            )
            .await;
            assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");
        }

        // Ship SO-SWAP-1: EventStore syncs to SKU-NEW and deducts only SKU-NEW.
        let (st_swap, r_swap) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/so-sync-co/sales/orders/SO-SWAP-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SY01",
                "posting_date": today_str,
                "lines": [{ "line_no": 10, "quantity_shipped": "5" }]
            })),
        )
        .await;
        assert_eq!(st_swap, StatusCode::CREATED, "{r_swap}");
        let ledger1 = StockLedger::project(db.as_ref(), &CompanyCode::new("SY01")).unwrap();
        assert_eq!(
            ledger1
                .summary_filtered(&PartId::new("SKU-NEW"), Some(&PlantId::new("P100")), None)
                .total_on_hand,
            Decimal::from(5)
        );
        assert_eq!(
            ledger1
                .summary_filtered(&PartId::new("SKU-OLD"), Some(&PlantId::new("P100")), None)
                .total_on_hand,
            Decimal::from(10)
        );
        let replayed_swap =
            SalesOrder::replay_from_store_for_company(db.as_ref(), &CompanyCode::new("SY01"), "SO-SWAP-1")
                .expect("replay SO-SWAP-1");
        assert_eq!(replayed_swap.lines[0].part_id, PartId::new("SKU-NEW"));
        assert_eq!(replayed_swap.lines[0].shipped_qty, Decimal::from(5));
        assert_eq!(replayed_swap.status, bomcad_sales::SalesOrderStatus::Shipped);

        // Partial ship 14 of 30 on SO-PARENT-1, then reduce MasterStore ordered qty to 14 (child -BO1 split).
        let (st_p1, r_p1) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/so-sync-co/sales/orders/SO-PARENT-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SY01",
                "posting_date": today_str,
                "lines": [{ "line_no": 10, "quantity_shipped": "14" }]
            })),
        )
        .await;
        assert_eq!(st_p1, StatusCode::CREATED, "{r_p1}");
        assert_eq!(r_p1["data"]["sales_order"]["status"], "partially_shipped");

        let stored_parent = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-PARENT-1"))
            .unwrap()
            .expect("stored SO-PARENT-1");
        let mut reduced_parent = stored_parent.data;
        reduced_parent.lines[0].qty_ordered = Decimal::from(14);
        reduced_parent.status = MasterSalesOrderStatus::Shipped;
        db.with_writer_tx(|tx| {
            MasterStore::update(tx, &reduced_parent, stored_parent.version)?;
            Ok(())
        })
        .expect("reduce parent SO qty after child backorder split");

        // Attempting to over-ship on the reduced parent is blocked and EventStore advances to Shipped.
        let (st_p2, r_p2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/so-sync-co/sales/orders/SO-PARENT-1/ship",
            &wh_tok,
            Some(&json!({
                "company": "SY01",
                "posting_date": today_str,
                "lines": [{ "line_no": 10, "quantity_shipped": "2" }]
            })),
        )
        .await;
        assert_eq!(st_p2, StatusCode::UNPROCESSABLE_ENTITY, "{r_p2}");
        let replayed_parent = SalesOrder::replay_from_store_for_company(
            db.as_ref(),
            &CompanyCode::new("SY01"),
            "SO-PARENT-1",
        )
        .expect("replay SO-PARENT-1");
        assert_eq!(replayed_parent.lines[0].ordered_qty, Decimal::from(14));
        assert_eq!(replayed_parent.lines[0].shipped_qty, Decimal::from(14));
        assert_eq!(
            replayed_parent.status,
            bomcad_sales::SalesOrderStatus::Shipped
        );
    }
}
