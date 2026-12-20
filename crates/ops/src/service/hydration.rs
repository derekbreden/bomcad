//! Shared OpsEngine hydration, BOM/routing resolution, MMSTA blocks, and MasterStore sync.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, PartId, PlantId, Qty, Revision, StorageLocation, Unit,
};
use bomcad_ledger::StockLedger;
use bomcad_ledger::inventory_service::{
    company_currency, list_all_master, resolve_plant_primary_storage_location,
};
use bomcad_master::{
    BomLineRecord, BomRecord, ItemKind, ItemRecord, MasterStore, RoutingRecord, SpecialProcurement,
    WorkCenterRecord, WorkOrderComponentRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind, WorkOrder, WorkOrderId,
    WorkOrderStatus as OpsWorkOrderStatus,
};

use super::{OpsServiceError, OpsServiceResult};

/// Read-only work order scope lookup performed before event-store sync so unauthorized callers
/// fail closed with `403 FORBIDDEN` without writing events.
pub fn lookup_wo_scope_readonly(
    db: &TenantDb,
    ops: &OpsEngine,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
) -> OpsServiceResult<(CompanyCode, Option<PlantId>)> {
    if let Some(existing) = ops.work_order(wo_id) {
        return Ok((existing.company.clone(), Some(existing.plant.clone())));
    }
    let master_opt = db.with_reader(|conn| {
        Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id.as_str())?.map(|s| s.data))
    })?;
    if let Some(m) = master_opt {
        return Ok((m.company, Some(m.plant_id)));
    }
    Ok((company.clone(), None))
}

/// Enforces plant-specific material status (`MMSTA`) and cross-plant material status blocks
/// before procurement (`"PO"`), production (`"WO"`), or sales (`"SO"`) execution.
pub fn check_item_mmsta_block(
    conn: &rusqlite::Connection,
    item_id: &str,
    plant_id: &str,
    action: &str,
) -> OpsServiceResult<()> {
    let trimmed_item = item_id.trim();
    if trimmed_item.is_empty() {
        return Ok(());
    }
    let Some(stored) = MasterStore::get::<ItemRecord>(conn, trimmed_item)? else {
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

    Err(OpsServiceError::Unprocessable {
        code: "MATERIAL_STATUS_BLOCKED",
        message,
        details: Some(json!({
            "item_id": item.id.as_str(),
            "plant_id": plant_trim,
            "action": action_upper,
            "material_status": display_code,
            "raw_material_status": raw_code,
        })),
    })
}

pub fn check_item_mmsta_block_db(
    db: &TenantDb,
    item_id: &str,
    plant_id: &str,
    action: &str,
) -> OpsServiceResult<()> {
    db.with_reader(|conn| Ok(check_item_mmsta_block(conn, item_id, plant_id, action)))?
}

pub fn is_non_stock_po_line_category(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "non_stock" | "n" | "service" | "d")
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

/// Parses a configured MTO BOM JSON snapshot into work order components and reservations.
pub fn build_wo_components_and_reservations_from_configured_bom(
    db: &TenantDb,
    company: &CompanyCode,
    configured_bom: &Value,
    qty_ordered: Decimal,
) -> OpsServiceResult<(Vec<WorkOrderComponentRecord>, Vec<ComponentReservation>)> {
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

    let mut aggregated: BTreeMap<String, (String, Decimal, Unit, Decimal, Decimal)> = BTreeMap::new();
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

        let fixed_line = obj.get("fixed_qty").and_then(Value::as_bool) == Some(true);
        let units = if fixed_line { Decimal::ONE } else { qty_ordered };
        let (req_qty, unit_str_opt) = if let Some(qty_val) = obj.get("qty") {
            let per = json_value_to_decimal(qty_val).unwrap_or(Decimal::ZERO);
            let u = qty_val
                .as_object()
                .and_then(|m| m.get("unit"))
                .and_then(Value::as_str)
                .or_else(|| obj.get("unit").and_then(Value::as_str));
            ((per * units).round_dp(4), u)
        } else if let Some(per_val) = obj.get("qty_per") {
            let per = json_value_to_decimal(per_val).unwrap_or(Decimal::ZERO);
            (
                (per * units).round_dp(4),
                obj.get("unit").and_then(Value::as_str),
            )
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

        let fixed = if fixed_line { req_qty } else {
            obj.get("qty_fixed").and_then(json_value_to_decimal).unwrap_or(Decimal::ZERO)
        };
        if fixed < Decimal::ZERO || fixed > req_qty || fixed.round_dp(4) != fixed {
            return Err(OpsServiceError::Validation(format!("Check the batch total for {part_str}.")));
        }
        if let Some(entry) = aggregated.get_mut(part_str) {
            entry.1 = (entry.1 + req_qty).round_dp(4);
            entry.4 += fixed;
        } else {
            order_keys.push(part_str.to_string());
            aggregated.insert(part_str.to_string(), (desc, req_qty, unit, unit_cost, fixed));
        }
    }

    let mut components = Vec::with_capacity(order_keys.len());
    let mut reservations = Vec::with_capacity(order_keys.len());
    for part_str in order_keys {
        if let Some((description, qty_required, unit, unit_standard_cost, qty_fixed)) =
            aggregated.remove(&part_str)
        {
            let pid = PartId::new(&part_str);
            components.push(WorkOrderComponentRecord {
                qty_fixed,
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

pub fn register_configured_routing_for_wo(
    db: &TenantDb,
    ops: &mut OpsEngine,
    company: &CompanyCode,
    plant: &PlantId,
    part_id: &PartId,
    revision: &Revision,
    configured_routing: Option<&Value>,
) -> OpsServiceResult<RoutingId> {
    if let Some(routing_val) = configured_routing
        && let Ok(mut parsed) = serde_json::from_value::<Routing>(routing_val.clone())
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
                    labor_rate_per_hr: Decimal::ZERO,
                    machine_rate_per_hr: Decimal::ZERO,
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

pub fn hydrate_ops_engine(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
) -> OpsServiceResult<OpsEngine> {
    hydrate_ops_engine_from_store(db, db, company, writer_id)
}

pub fn hydrate_ops_engine_from_store(
    db: &TenantDb,
    event_store: &dyn bomcad_erp_core::EventStore,
    company: &CompanyCode,
    writer_id: &str,
) -> OpsServiceResult<OpsEngine> {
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
                    labor_rate_per_hr: Decimal::ZERO,
                    machine_rate_per_hr: Decimal::ZERO,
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
                min_send_ahead: op.min_send_ahead,
                auto_release_on_confirm: op.auto_release_on_confirm,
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

    ops.replay_orders_from_store(event_store, Some(company))?;
    Ok(ops)
}

pub fn map_ops_wo_status_to_master(ops: &OpsEngine, order: &WorkOrder) -> MasterWorkOrderStatus {
    if ops.is_order_cancelled(&order.id) {
        return MasterWorkOrderStatus::Cancelled;
    }
    if ops.on_quality_hold(&order.id) || ops.eco_hold_for(&order.id).is_some() {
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

pub fn sync_wo_to_master_in_tx(
    tx: &rusqlite::Connection,
    ops: &OpsEngine,
    order: &WorkOrder,
) -> bomcad_erp_core::ErpResult<()> {
    let status = map_ops_wo_status_to_master(ops, order);
    if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, order.id.as_str())? {
        stored.data.qty_completed = ops.received_qty(&order.id);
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
                if comp.qty_required <= Decimal::ZERO && res.required_qty.value > Decimal::ZERO {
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
                    qty_fixed: Decimal::ZERO,
                    part_id: res.part_id.clone(),
                    description,
                    qty_required: res.required_qty.value,
                    qty_issued: res.issued_qty,
                    unit: res.required_qty.unit,
                });
            }
        }
        MasterStore::update(tx, &stored.data, stored.version)?;
    }
    Ok(())
}

/// Atomically commits staged events (with all recorded OCC checks) and synchronizes the master
/// `WorkOrderRecord` (plus optional component issued quantities) inside one SQLite transaction.
pub fn commit_staged_with_wo_sync(
    db: &TenantDb,
    staging: bomcad_erp_core::StagingEventStore<'_>,
    ops: &OpsEngine,
    order: &WorkOrder,
    issued_update: Option<(&BTreeMap<PartId, Decimal>, &BTreeMap<PartId, Decimal>)>,
) -> bomcad_erp_core::ErpResult<()> {
    let (staged, expected) = staging.into_parts()?;
    let checks: Vec<(&str, &str, u64)> = expected
        .iter()
        .map(|((kind, id), ver)| (kind.as_str(), id.as_str(), *ver))
        .collect();
    db.with_writer_tx(|tx| {
        if !staged.is_empty() {
            TenantDb::append_expected_in_tx(tx, &checks, &staged)?;
        }
        sync_wo_to_master_in_tx(tx, ops, order)?;
        if let Some((pre_master_issued, issued_by_part)) = issued_update
            && !issued_by_part.is_empty()
            && let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, order.id.as_str())?
        {
            let mut changed = false;
            for comp in &mut stored.data.components {
                if let Some(issued_qty) = issued_by_part.get(&comp.part_id) {
                    let expected_qty = pre_master_issued
                        .get(&comp.part_id)
                        .copied()
                        .unwrap_or(Decimal::ZERO)
                        + *issued_qty;
                    if expected_qty > comp.qty_issued {
                        comp.qty_issued = expected_qty;
                        changed = true;
                    }
                }
            }
            if changed {
                MasterStore::update(tx, &stored.data, stored.version)?;
            }
        }
        Ok(())
    })
}

pub fn sync_wo_to_master(db: &TenantDb, ops: &OpsEngine, order: &WorkOrder) {
    let _ = db.with_writer_tx(|tx| sync_wo_to_master_in_tx(tx, ops, order));
}

pub fn resolve_wo_priority_and_rush(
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

fn alt_bom_priority(alt_bom: &str) -> u8 {
    let trimmed = alt_bom.trim();
    if trimmed.is_empty() || trimmed == "01" || trimmed == "1" {
        1
    } else {
        0
    }
}

fn bom_candidate_rank<'a>(
    bom: &'a BomRecord,
    preferred_revision: Option<&str>,
) -> (bool, u8, bool, Option<NaiveDate>, &'a str, &'a str) {
    let matches_rev =
        preferred_revision.is_some_and(|r| bom.revision.as_str().eq_ignore_ascii_case(r));
    (
        matches_rev,
        alt_bom_priority(&bom.alt_bom),
        bom.valid_to.is_none(),
        bom.valid_from,
        bom.revision.as_str(),
        bom.id.as_str(),
    )
}

const MAX_BOM_EXPLOSION_DEPTH: usize = 16;

/// Leaf component produced by recursively exploding an effective BOM through phantom subassemblies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplodedBomLeaf {
    pub qty_fixed: Decimal,
    pub part_id: PartId,
    pub qty_required: Decimal,
    pub unit: Unit,
    pub operation_seq: Option<u32>,
}

pub fn is_bom_line_in_effectivity_window(line: &BomLineRecord, ref_date: NaiveDate) -> bool {
    if line.is_optional || line.is_by_product || line.qty_per <= Decimal::ZERO {
        return false;
    }
    if line.effective_from.is_some_and(|from| ref_date < from) {
        return false;
    }
    if line.effective_to.is_some_and(|to| ref_date > to) {
        return false;
    }
    true
}

/// Returns true when a BOM line is effective on `ref_date` and represents a required
/// physical component (skipping phantom, optional, by-product, and non-positive lines).
pub fn is_bom_line_effective(line: &BomLineRecord, ref_date: NaiveDate) -> bool {
    !line.is_phantom && is_bom_line_in_effectivity_window(line, ref_date)
}

/// Deterministically selects the active BOM for `(company, part_id)` at `plant_id` and `ref_date`.
///
/// Prefers an explicit `bom_id` in `company`, then plant-specific BOMs (falling back to company
/// BOMs only when no plant-specific BOM exists), filters header `valid_from`/`valid_to` against
/// `ref_date`, and ranks remaining candidates by `preferred_revision`, primary alternate BOM,
/// open `valid_to`, latest `valid_from`, and latest `revision`.
pub fn select_effective_bom<'a>(
    boms: &'a [BomRecord],
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    part_id: &PartId,
    preferred_revision: Option<&Revision>,
    bom_id: Option<&str>,
    ref_date: NaiveDate,
) -> Option<&'a BomRecord> {
    if let Some(bid) = bom_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(explicit) = boms
            .iter()
            .find(|b| b.id == bid && b.company == *company)
    {
        return Some(explicit);
    }

    let parent_matches: Vec<&BomRecord> = boms
        .iter()
        .filter(|b| b.company == *company && b.parent_item_id == *part_id)
        .collect();
    if parent_matches.is_empty() {
        return None;
    }

    let plant_pool: Vec<&BomRecord> = if let Some(pl) = plant_id {
        let exact: Vec<&BomRecord> = parent_matches
            .iter()
            .copied()
            .filter(|b| b.plant_id == *pl)
            .collect();
        if !exact.is_empty() {
            exact
        } else {
            let company_wide: Vec<&BomRecord> = parent_matches
                .iter()
                .copied()
                .filter(|b| b.plant_id.as_str().trim().is_empty())
                .collect();
            if !company_wide.is_empty() {
                company_wide
            } else {
                parent_matches
            }
        }
    } else {
        parent_matches
    };

    let pref_rev = preferred_revision
        .map(|r| r.as_str().trim())
        .filter(|s| !s.is_empty());

    plant_pool
        .into_iter()
        .filter(|b| {
            b.valid_from.is_none_or(|from| ref_date >= from)
                && b.valid_to.is_none_or(|to| ref_date <= to)
        })
        .max_by(|a, b| bom_candidate_rank(a, pref_rev).cmp(&bom_candidate_rank(b, pref_rev)))
}

/// Recursively explodes the effective BOM for `(company, plant_id, parent_part_id)` on `ref_date`,
/// blowing through phantom subassemblies (`line.is_phantom`, `ItemKind::Phantom`, or plant MRP
/// `SpecialProcurement::Phantom50`) with a cycle guard and depth bound.
///
/// Explicit `order_revision` takes precedence over the parent item's master revision.
/// Duplicate leaf parts across sibling or phantom branches are aggregated in first-seen order.
#[allow(clippy::too_many_arguments)]
pub fn collect_effective_bom_leaves(
    boms: &[BomRecord],
    items: &[ItemRecord],
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    parent_part_id: &PartId,
    order_revision: Option<&Revision>,
    bom_id: Option<&str>,
    ref_date: NaiveDate,
    parent_qty: Decimal,
) -> Vec<ExplodedBomLeaf> {
    collect_effective_bom_leaves_inner(
        boms,
        items,
        company,
        plant_id,
        parent_part_id,
        order_revision,
        bom_id,
        ref_date,
        parent_qty,
        false,
    )
    .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn collect_effective_bom_leaves_strict(
    boms: &[BomRecord],
    items: &[ItemRecord],
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    parent_part_id: &PartId,
    order_revision: Option<&Revision>,
    bom_id: Option<&str>,
    ref_date: NaiveDate,
    parent_qty: Decimal,
) -> OpsServiceResult<Vec<ExplodedBomLeaf>> {
    collect_effective_bom_leaves_inner(
        boms,
        items,
        company,
        plant_id,
        parent_part_id,
        order_revision,
        bom_id,
        ref_date,
        parent_qty,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_effective_bom_leaves_inner(
    boms: &[BomRecord],
    items: &[ItemRecord],
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    parent_part_id: &PartId,
    order_revision: Option<&Revision>,
    bom_id: Option<&str>,
    ref_date: NaiveDate,
    parent_qty: Decimal,
    strict: bool,
) -> OpsServiceResult<Vec<ExplodedBomLeaf>> {
    if parent_qty <= Decimal::ZERO {
        return Ok(Vec::new());
    }
    let items_by_id: BTreeMap<&str, &ItemRecord> =
        items.iter().map(|item| (item.id.as_str(), item)).collect();

    let mut leaves: Vec<ExplodedBomLeaf> = Vec::new();
    let mut index_by_part: BTreeMap<PartId, usize> = BTreeMap::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn explode_level(
        boms: &[BomRecord],
        items_by_id: &BTreeMap<&str, &ItemRecord>,
        company: &CompanyCode,
        plant_id: Option<&PlantId>,
        parent_part_id: &PartId,
        explicit_rev: Option<&Revision>,
        explicit_bom_id: Option<&str>,
        ref_date: NaiveDate,
        parent_qty: Decimal,
        parent_fixed: bool,
        parent_op_seq: Option<u32>,
        depth: usize,
        strict: bool,
        visited: &mut BTreeSet<String>,
        fixed_lines: &mut BTreeSet<(String, usize)>,
        leaves: &mut Vec<ExplodedBomLeaf>,
        index_by_part: &mut BTreeMap<PartId, usize>,
    ) -> OpsServiceResult<()> {
        if parent_qty <= Decimal::ZERO {
            return Ok(());
        }
        if depth > MAX_BOM_EXPLOSION_DEPTH {
            if strict {
                return Err(OpsServiceError::Validation(format!(
                    "BOM explosion for '{}' exceeded max phantom nesting depth ({MAX_BOM_EXPLOSION_DEPTH})",
                    parent_part_id.as_str()
                )));
            }
            return Ok(());
        }
        let visit_key = parent_part_id.as_str().to_string();
        if !visited.insert(visit_key.clone()) {
            if strict {
                return Err(OpsServiceError::Validation(format!(
                    "Cyclic phantom BOM detected at part '{}'",
                    parent_part_id.as_str()
                )));
            }
            return Ok(());
        }

        let item_rev = items_by_id
            .get(parent_part_id.as_str())
            .and_then(|item| item.revision.as_ref())
            .filter(|rev| !rev.as_str().trim().is_empty());
        let preferred_rev = explicit_rev
            .filter(|rev| !rev.as_str().trim().is_empty())
            .or(item_rev);

        let Some(bom) = select_effective_bom(
            boms,
            company,
            plant_id,
            parent_part_id,
            preferred_rev,
            explicit_bom_id,
            ref_date,
        ) else {
            visited.remove(&visit_key);
            if strict && depth > 0 {
                return Err(OpsServiceError::Validation(format!(
                    "Phantom subassembly '{}' has no effective BOM as of {ref_date}",
                    parent_part_id.as_str()
                )));
            }
            return Ok(());
        };

        let effective_plant = plant_id.unwrap_or(&bom.plant_id);
        let mut active_lines = 0usize;
        for (index, line) in bom.lines.iter().enumerate() {
            if !is_bom_line_in_effectivity_window(line, ref_date)
                || (line.fixed_qty && !fixed_lines.insert((bom.id.clone(), index)))
            {
                continue;
            }
            let line_qty = line
                .requirement(bom.base_qty, parent_qty)
                .round_dp(6)
                .normalize();
            if line_qty <= Decimal::ZERO {
                continue;
            }
            active_lines += 1;
            let fixed = parent_fixed || line.fixed_qty;
            let qty_fixed = if fixed { line_qty } else { Decimal::ZERO };
            let effective_op_seq = line.operation_seq.or(parent_op_seq);
            let child_item = items_by_id.get(line.component_item_id.as_str()).copied();
            let child_is_phantom = line.is_phantom
                || child_item.is_some_and(|item| {
                    matches!(item.kind, ItemKind::Phantom)
                        || item
                            .plant_mrp
                            .get(effective_plant.as_str())
                            .is_some_and(|mrp| {
                                matches!(mrp.special_procurement, SpecialProcurement::Phantom50)
                            })
                });

            if child_is_phantom {
                explode_level(
                    boms,
                    items_by_id,
                    company,
                    Some(effective_plant),
                    &line.component_item_id,
                    None,
                    None,
                    ref_date,
                    line_qty,
                    fixed,
                    effective_op_seq,
                    depth + 1,
                    strict,
                    visited,
                    fixed_lines,
                    leaves,
                    index_by_part,
                )?;
            } else if let Some(&idx) = index_by_part.get(&line.component_item_id) {
                leaves[idx].qty_required += line_qty;
                leaves[idx].qty_fixed += qty_fixed;
                if leaves[idx].operation_seq.is_none() {
                    leaves[idx].operation_seq = effective_op_seq;
                }
            } else {
                let idx = leaves.len();
                index_by_part.insert(line.component_item_id.clone(), idx);
                leaves.push(ExplodedBomLeaf {
                    qty_fixed,
                    part_id: line.component_item_id.clone(),
                    qty_required: line_qty,
                    unit: line.unit,
                    operation_seq: effective_op_seq,
                });
            }
        }

        visited.remove(&visit_key);
        if strict && depth > 0 && active_lines == 0 {
            return Err(OpsServiceError::Validation(format!(
                "Phantom subassembly '{}' has no effective BOM lines as of {ref_date}",
                parent_part_id.as_str()
            )));
        }
        Ok(())
    }

    explode_level(
        boms,
        &items_by_id,
        company,
        plant_id,
        parent_part_id,
        order_revision,
        bom_id,
        ref_date,
        parent_qty,
        false,
        None,
        0,
        strict,
        &mut visited,
        &mut BTreeSet::new(),
        &mut leaves,
        &mut index_by_part,
    )?;

    Ok(leaves
        .into_iter()
        .filter_map(|mut leaf| {
            leaf.qty_required = leaf.qty_required.round_dp(4).normalize();
            leaf.qty_fixed = leaf.qty_fixed.round_dp(4).normalize();
            (leaf.qty_required > Decimal::ZERO).then_some(leaf)
        })
        .collect())
}

#[allow(clippy::too_many_arguments)]
pub fn build_wo_components_from_bom_for_order(
    db: &TenantDb,
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    part_id: &PartId,
    order_revision: Option<&Revision>,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
    ref_date: NaiveDate,
) -> OpsServiceResult<Vec<WorkOrderComponentRecord>> {
    let boms = list_all_master::<BomRecord>(db, company)?;
    let items = list_all_master::<ItemRecord>(db, company)?;
    let leaves = collect_effective_bom_leaves_strict(
        &boms,
        &items,
        company,
        plant_id,
        part_id,
        order_revision,
        bom_id,
        ref_date,
        qty_ordered,
    )?;
    if leaves.is_empty() {
        return Ok(Vec::new());
    }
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

    Ok(leaves
        .into_iter()
        .map(|leaf| {
            let description = item_names
                .get(leaf.part_id.as_str())
                .cloned()
                .unwrap_or_else(|| leaf.part_id.as_str().to_string());
            WorkOrderComponentRecord {
                qty_fixed: leaf.qty_fixed,
                part_id: leaf.part_id,
                description,
                qty_required: leaf.qty_required,
                qty_issued: Decimal::ZERO,
                unit: leaf.unit,
            }
        })
        .collect())
}

pub fn build_wo_components_from_bom(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
) -> OpsServiceResult<Vec<WorkOrderComponentRecord>> {
    build_wo_components_from_bom_for_order(
        db,
        company,
        None,
        part_id,
        None,
        bom_id,
        qty_ordered,
        Utc::now().date_naive(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_wo_reservations_from_bom_for_order(
    db: &TenantDb,
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    part_id: &PartId,
    order_revision: Option<&Revision>,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
    ref_date: NaiveDate,
) -> OpsServiceResult<Vec<ComponentReservation>> {
    let boms = list_all_master::<BomRecord>(db, company)?;
    let items = list_all_master::<ItemRecord>(db, company)?;
    let leaves = collect_effective_bom_leaves_strict(
        &boms,
        &items,
        company,
        plant_id,
        part_id,
        order_revision,
        bom_id,
        ref_date,
        qty_ordered,
    )?;
    if leaves.is_empty() {
        return Ok(Vec::new());
    }
    let item_costs: BTreeMap<&str, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str(), i.standard_unit_cost_6dp))
        .collect();
    let ledger = StockLedger::project(db, company).ok();
    let fallback_bom_plant = if plant_id.is_none() {
        let item_rev = items
            .iter()
            .find(|i| &i.id == part_id)
            .and_then(|i| i.revision.as_ref())
            .filter(|r| !r.as_str().trim().is_empty());
        let preferred_rev = order_revision
            .filter(|r| !r.as_str().trim().is_empty())
            .or(item_rev);
        select_effective_bom(
            &boms,
            company,
            None,
            part_id,
            preferred_rev,
            bom_id,
            ref_date,
        )
        .map(|b| b.plant_id.clone())
    } else {
        None
    };
    let sloc_plant = plant_id.or(fallback_bom_plant.as_ref());

    Ok(leaves
        .into_iter()
        .map(|leaf| {
            let std_cost = item_costs
                .get(leaf.part_id.as_str())
                .copied()
                .unwrap_or(Decimal::ZERO);
            let storage_location = match (ledger.as_ref(), sloc_plant) {
                (Some(l), Some(pl)) => {
                    resolve_plant_primary_storage_location(l, pl, Some(&leaf.part_id))
                }
                _ => StorageLocation::new("MAIN"),
            };
            ComponentReservation {
                part_id: leaf.part_id,
                required_qty: Qty::new(leaf.qty_required, leaf.unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: std_cost,
                storage_location,
                backflush: false,
            }
        })
        .collect())
}

pub fn build_wo_reservations_from_bom(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
) -> OpsServiceResult<Vec<ComponentReservation>> {
    build_wo_reservations_from_bom_for_order(
        db,
        company,
        None,
        part_id,
        None,
        bom_id,
        qty_ordered,
        Utc::now().date_naive(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_real_routing_for_wo(
    db: &TenantDb,
    ops: &mut OpsEngine,
    company: &CompanyCode,
    plant: &PlantId,
    part_id: &PartId,
    revision: &Revision,
    routing_id_opt: Option<&str>,
    op_seq_hint: Option<u32>,
) -> OpsServiceResult<RoutingId> {
    if let Some(rid_str) = routing_id_opt.map(str::trim).filter(|s| !s.is_empty()) {
        let rid = RoutingId::new(rid_str);
        if ops.routing(&rid).is_some() {
            return Ok(rid);
        }
    }

    let routings = list_all_master::<RoutingRecord>(db, company)?;
    let matched_rt = routings
        .iter()
        .find(|r| &r.item_id == part_id && &r.plant_id == plant && &r.revision == revision)
        .or_else(|| {
            routings
                .iter()
                .find(|r| &r.item_id == part_id && &r.plant_id == plant)
        })
        .or_else(|| routings.iter().find(|r| &r.item_id == part_id));
    if let Some(rt) = matched_rt
        && !rt.ops.is_empty()
    {
        let rid = RoutingId::new(&rt.id);
        if ops.routing(&rid).is_some() {
            return Ok(rid);
        }
    }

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
            .unwrap_or_else(|| format!("ROUTING-{}", part_id.as_str())),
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
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    });
    Ok(fallback_rid)
}

pub fn build_wo_reservations_from_components_for_plant(
    db: &TenantDb,
    company: &CompanyCode,
    plant_id: Option<&PlantId>,
    components: &[WorkOrderComponentRecord],
) -> OpsServiceResult<Vec<ComponentReservation>> {
    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_costs: BTreeMap<&str, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str(), i.standard_unit_cost_6dp))
        .collect();
    let ledger = plant_id
        .is_some()
        .then(|| StockLedger::project(db, company).ok())
        .flatten();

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
        let storage_location = match (ledger.as_ref(), plant_id) {
            (Some(l), Some(pl)) => {
                resolve_plant_primary_storage_location(l, pl, Some(&comp.part_id))
            }
            _ => StorageLocation::new("MAIN"),
        };
        reservations.push(ComponentReservation {
            part_id: comp.part_id.clone(),
            required_qty: Qty::new(comp.qty_required, comp.unit),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: std_cost,
            storage_location,
            backflush: false,
        });
    }
    Ok(reservations)
}

pub fn build_wo_reservations_from_components(
    db: &TenantDb,
    company: &CompanyCode,
    components: &[WorkOrderComponentRecord],
) -> OpsServiceResult<Vec<ComponentReservation>> {
    build_wo_reservations_from_components_for_plant(db, company, None, components)
}

pub fn ensure_wo_in_ops(
    db: &TenantDb,
    ops: &mut OpsEngine,
    actor: &Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
) -> OpsServiceResult<WorkOrder> {
    ensure_wo_in_ops_with_release(db, ops, actor, company, wo_id, op_seq_hint, true)
}

pub fn ensure_wo_in_ops_with_release(
    db: &TenantDb,
    ops: &mut OpsEngine,
    actor: &Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
    auto_release: bool,
) -> OpsServiceResult<WorkOrder> {
    ensure_wo_in_ops_on_store(db, db, ops, actor, company, wo_id, op_seq_hint, auto_release)
}

#[allow(clippy::too_many_arguments)]
pub fn ensure_wo_in_ops_on_store(
    db: &TenantDb,
    store: &dyn bomcad_erp_core::EventStore,
    ops: &mut OpsEngine,
    actor: &Actor,
    company: &CompanyCode,
    wo_id: &WorkOrderId,
    op_seq_hint: Option<u32>,
    auto_release: bool,
) -> OpsServiceResult<WorkOrder> {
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
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id.as_str()))?
        .ok_or_else(|| OpsServiceError::NotFound(format!("work order '{wo_id}' not found")))?;
    let rec = stored.data;
    if &rec.company != company {
        return Err(OpsServiceError::NotFound(format!(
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
        build_wo_reservations_from_components_for_plant(
            db,
            company,
            Some(&rec.plant_id),
            &rec.components,
        )?
    } else {
        build_wo_reservations_from_bom_for_order(
            db,
            company,
            Some(&rec.plant_id),
            &rec.item_id,
            Some(&rec.revision),
            rec.bom_id.as_deref(),
            rec.qty_ordered,
            rec.start_date,
        )?
    };
    let item_std_cost = db.with_reader(|conn| {
        Ok(MasterStore::get::<ItemRecord>(conn, rec.item_id.as_str())?
            .map(|i| i.data.standard_unit_cost_6dp)
            .filter(|c| *c > Decimal::ZERO))
    })?;

    let sync_actor = Actor::system_admin(&actor.id);
    let created = ops.create_work_order_with_ownership(
        store,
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
        rec.ownership.clone(),
    )?;
    if auto_release {
        let released =
            ops.release_work_order(store, &sync_actor, &created.order.id, rec.start_date)?;
        Ok(released.order)
    } else {
        Ok(created.order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::Currency;
    use bomcad_ledger::inventory_service::build_tenant_ledger_policy;
    use bomcad_ledger::{LedgerService, MovementRequest};
    use bomcad_master::{BusinessProfile, CompanyRecord, PlantMrpSettings};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn make_bom_line(part: &str, qty: i64) -> BomLineRecord {
        BomLineRecord {
            component_item_id: PartId::new(part),
            qty_per: Decimal::from(qty),
            unit: Unit::Ea,
            fixed_qty: false,
            component_scrap_pct: Decimal::ZERO,
            is_phantom: false,
            operation_seq: Some(10),
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }
    }

    fn make_item(company: &CompanyCode, id: &str, kind: ItemKind, rev: Option<&str>) -> ItemRecord {
        ItemRecord {
            id: PartId::new(id),
            company: company.clone(),
            sku: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            kind,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: Decimal::from(10),
            default_sell_price: Decimal::from(25),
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
            revision: rev.map(Revision::new),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        }
    }

    #[test]
    fn select_effective_bom_respects_plant_revision_and_effectivity() {
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let p200 = PlantId::new("P200");
        let p300 = PlantId::new("P300");
        let parent = PartId::new("ASM-DRIVE");

        let boms = vec![
            BomRecord {
                id: "BOM-P100-A".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: parent.clone(),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 1, 1)),
                valid_to: Some(d(2026, 12, 10)),
                base_qty: Decimal::ONE,
                lines: vec![make_bom_line("COMP-OLD", 2)],
            },
            BomRecord {
                id: "BOM-P100-B".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: parent.clone(),
                revision: Revision::new("B"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 12, 11)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![make_bom_line("COMP-NEW", 2)],
            },
            BomRecord {
                id: "BOM-P200-A".into(),
                company: co.clone(),
                plant_id: p200.clone(),
                parent_item_id: parent.clone(),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 1, 1)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![make_bom_line("COMP-STG", 3)],
            },
        ];

        let rev_b = Revision::new("B");
        let chosen_p100_dec14 = select_effective_bom(
            &boms,
            &co,
            Some(&p100),
            &parent,
            Some(&rev_b),
            None,
            d(2026, 12, 14),
        )
        .expect("active P100 rev B BOM");
        assert_eq!(chosen_p100_dec14.id, "BOM-P100-B");

        let chosen_p100_dec05 = select_effective_bom(
            &boms,
            &co,
            Some(&p100),
            &parent,
            Some(&rev_b),
            None,
            d(2026, 12, 5),
        )
        .expect("historical P100 rev A BOM");
        assert_eq!(chosen_p100_dec05.id, "BOM-P100-A");

        let chosen_p200 = select_effective_bom(
            &boms,
            &co,
            Some(&p200),
            &parent,
            Some(&rev_b),
            None,
            d(2026, 12, 14),
        )
        .expect("plant P200 BOM");
        assert_eq!(chosen_p200.id, "BOM-P200-A");

        let chosen_p300_fallback = select_effective_bom(
            &boms,
            &co,
            Some(&p300),
            &parent,
            Some(&rev_b),
            None,
            d(2026, 12, 14),
        )
        .expect("company fallback prefers matching rev B");
        assert_eq!(chosen_p300_fallback.id, "BOM-P100-B");
    }

    #[test]
    fn build_wo_reservations_filters_lines_and_resolves_stocked_warehouse() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let parent = PartId::new("ASM-DRIVE");
        let actor = Actor::system_admin("tester");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Test Mfg".into(),
                    business_profile: BusinessProfile::EnterpriseMfg,
                    base_currency: Currency::USD,
                    fiscal_year_start_month: 1,
                    tax_id: String::new(),
                    street: String::new(),
                    city: String::new(),
                    state: String::new(),
                    postal_code: String::new(),
                    country_iso2: "US".into(),
                    phone: None,
                    email: None,
                    website: None,
                    remit_to_note: None,
                    logo_base64: None,
                    show_barcode: false,
                    multi_entity_group_id: None,
                },
            )?;
            MasterStore::create(
                tx,
                &make_item(&co, "ASM-DRIVE", ItemKind::Manufactured, Some("B")),
            )?;
            MasterStore::create(
                tx,
                &make_item(&co, "COMP-ACTIVE", ItemKind::Purchased, Some("A")),
            )?;

            MasterStore::create(
                tx,
                &make_item(&co, "CLEANER", ItemKind::Purchased, Some("A")),
            )?;
            let mut cleaner = make_bom_line("CLEANER", 2);
            cleaner.fixed_qty = true;
            let mut expired_line = make_bom_line("COMP-EXPIRED", 1);
            expired_line.effective_to = Some(d(2026, 12, 10));
            let mut optional_line = make_bom_line("COMP-OPT", 1);
            optional_line.is_optional = true;
            let mut by_product_line = make_bom_line("COMP-SCRAP", 1);
            by_product_line.is_by_product = true;

            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-DRIVE-B".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    parent_item_id: parent.clone(),
                    revision: Revision::new("B"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 12, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![
                        make_bom_line("COMP-ACTIVE", 2),
                        cleaner,
                        expired_line,
                        optional_line,
                        by_product_line,
                    ],
                },
            )?;
            Ok(())
        })
        .expect("seed master records");

        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("ledger policy");
        let receipt = MovementRequest::goods_receipt_po(
            co.clone(),
            p100.clone(),
            StorageLocation::new("WH-MKE"),
            PartId::new("COMP-ACTIVE"),
            Qty::new(Decimal::from(50), Unit::Ea),
            Decimal::from(10),
            d(2026, 12, 14),
            "PO-INIT",
        );
        LedgerService::post_movement(&db, &actor, &policy, receipt).expect("seed WH-MKE stock");

        let comps = build_wo_components_from_bom_for_order(
            &db,
            &co,
            Some(&p100),
            &parent,
            None,
            None,
            Decimal::from(3),
            d(2026, 12, 14),
        )
        .expect("components");
        assert_eq!(comps.len(), 2);
        assert_eq!(comps[1].part_id, PartId::new("CLEANER"));
        assert_eq!(comps[1].qty_required, Decimal::from(2));
        assert_eq!(comps[0].part_id, PartId::new("COMP-ACTIVE"));
        assert_eq!(comps[0].qty_required, Decimal::from(6));

        let res = build_wo_reservations_from_bom_for_order(
            &db,
            &co,
            Some(&p100),
            &parent,
            None,
            None,
            Decimal::from(3),
            d(2026, 12, 14),
        )
        .expect("reservations");
        assert_eq!(res.len(), 2);
        assert_eq!(res[1].part_id, PartId::new("CLEANER"));
        assert_eq!(res[1].required_qty.value, Decimal::from(2));
        assert_eq!(res[0].part_id, PartId::new("COMP-ACTIVE"));
        assert_eq!(res[0].storage_location, StorageLocation::new("WH-MKE"));
    }

    #[test]
    fn nested_fixed_supply_is_needed_once_per_work_order_across_shared_phantom_paths() {
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("P100");
        let top = PartId::new("PANEL");
        let make = |id: &str, part: &str, lines| BomRecord {
            id: id.into(),
            company: co.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new(part),
            revision: Revision::new("B"),
            alt_bom: "01".into(),
            valid_from: None,
            valid_to: None,
            base_qty: Decimal::from(10),
            lines,
        };
        let mut side = make_bom_line("FORMAT", 10);
        side.is_phantom = true;
        let mut fixed = make_bom_line("MASK", 2);
        fixed.fixed_qty = true;
        let boms = [
            make("PANEL-B", "PANEL", vec![side.clone(), side]),
            make(
                "FORMAT-B",
                "FORMAT",
                vec![fixed, make_bom_line("SHEET", 30)],
            ),
        ];
        for qty in [1, 50, 500] {
            let leaves = collect_effective_bom_leaves(
                &boms,
                &[],
                &co,
                Some(&plant),
                &top,
                None,
                None,
                d(2026, 12, 14),
                Decimal::from(qty),
            );
            assert_eq!(leaves.len(), 2);
            assert_eq!(leaves[0].part_id, PartId::new("MASK"));
            assert_eq!(leaves[0].qty_required, Decimal::from(2));
            assert_eq!(leaves[0].qty_fixed, Decimal::from(2));
            assert!(leaves[1].qty_fixed.is_zero());
            assert_eq!(leaves[1].qty_required, Decimal::from(qty * 6));
        }
    }

    #[test]
    fn collect_effective_bom_leaves_honors_explicit_revision_and_explodes_phantoms() {
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let top = PartId::new("ASM-TOP");
        let ph_outer = PartId::new("PH-OUTER");
        let ph_inner = PartId::new("PH-INNER");

        let mut inner_item = make_item(&co, "PH-INNER", ItemKind::Manufactured, Some("A"));
        inner_item.plant_mrp.insert(
            "P100".into(),
            PlantMrpSettings {
                special_procurement: SpecialProcurement::Phantom50,
                ..Default::default()
            },
        );
        let items = vec![
            make_item(&co, "ASM-TOP", ItemKind::Manufactured, Some("B")),
            make_item(&co, "PH-OUTER", ItemKind::Phantom, Some("A")),
            inner_item,
            make_item(&co, "LEAF-BOLT", ItemKind::Purchased, Some("A")),
            make_item(&co, "LEAF-REV-A", ItemKind::Purchased, Some("A")),
        ];

        let mut ph_outer_line = make_bom_line("PH-OUTER", 2);
        ph_outer_line.is_phantom = true;
        ph_outer_line.operation_seq = Some(20);

        let mut ph_inner_line = make_bom_line("PH-INNER", 3);
        ph_inner_line.operation_seq = None;

        let mut bolt_under_inner = make_bom_line("LEAF-BOLT", 4);
        bolt_under_inner.component_scrap_pct = Decimal::from(10);
        bolt_under_inner.operation_seq = None;

        let mut direct_bolt = make_bom_line("LEAF-BOLT", 1);
        direct_bolt.operation_seq = Some(10);

        let boms = vec![
            BomRecord {
                id: "BOM-TOP-A".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: top.clone(),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 1, 1)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![make_bom_line("LEAF-REV-A", 5)],
            },
            BomRecord {
                id: "BOM-TOP-B".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: top.clone(),
                revision: Revision::new("B"),
                alt_bom: "01".into(),
                valid_from: Some(d(2026, 1, 1)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![ph_outer_line, direct_bolt],
            },
            BomRecord {
                id: "BOM-PH-OUTER".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: ph_outer,
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![ph_inner_line],
            },
            BomRecord {
                id: "BOM-PH-INNER".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: ph_inner,
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![bolt_under_inner],
            },
        ];

        // Explicit Rev A overrides Item Master Rev B when both BOMs are active.
        let rev_a = Revision::new("A");
        let leaves_a = collect_effective_bom_leaves(
            &boms,
            &items,
            &co,
            Some(&p100),
            &top,
            Some(&rev_a),
            None,
            d(2026, 12, 14),
            Decimal::from(2),
        );
        assert_eq!(leaves_a.len(), 1);
        assert_eq!(leaves_a[0].part_id, PartId::new("LEAF-REV-A"));
        assert_eq!(leaves_a[0].qty_required, Decimal::from(10));

        // Omitting explicit revision falls back to Item Master Rev B and blows through both phantoms:
        // parent_qty=2 -> PH-OUTER=4 -> PH-INNER=12 -> LEAF-BOLT=12*4*1.1=52.8, plus direct 2*1=2 => 54.8.
        let leaves_b = collect_effective_bom_leaves(
            &boms,
            &items,
            &co,
            Some(&p100),
            &top,
            None,
            None,
            d(2026, 12, 14),
            Decimal::from(2),
        );
        assert_eq!(leaves_b.len(), 1);
        assert_eq!(leaves_b[0].part_id, PartId::new("LEAF-BOLT"));
        assert_eq!(leaves_b[0].qty_required, Decimal::new(548, 1));
        assert_eq!(leaves_b[0].operation_seq, Some(20));
    }

    #[test]
    fn collect_effective_bom_leaves_guards_against_phantom_cycles() {
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let items = vec![
            make_item(&co, "PH-A", ItemKind::Phantom, Some("A")),
            make_item(&co, "PH-B", ItemKind::Phantom, Some("A")),
            make_item(&co, "LEAF-REAL", ItemKind::Purchased, Some("A")),
        ];
        let mut to_b = make_bom_line("PH-B", 1);
        to_b.is_phantom = true;
        let mut back_to_a = make_bom_line("PH-A", 1);
        back_to_a.is_phantom = true;

        let boms = vec![
            BomRecord {
                id: "BOM-PH-A".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: PartId::new("PH-A"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![to_b],
            },
            BomRecord {
                id: "BOM-PH-B".into(),
                company: co.clone(),
                plant_id: p100.clone(),
                parent_item_id: PartId::new("PH-B"),
                revision: Revision::new("A"),
                alt_bom: "01".into(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![back_to_a, make_bom_line("LEAF-REAL", 3)],
            },
        ];

        let leaves = collect_effective_bom_leaves(
            &boms,
            &items,
            &co,
            Some(&p100),
            &PartId::new("PH-A"),
            None,
            None,
            d(2026, 12, 14),
            Decimal::from(2),
        );
        assert_eq!(leaves.len(), 1);
        assert_eq!(leaves[0].part_id, PartId::new("LEAF-REAL"));
        assert_eq!(leaves[0].qty_required, Decimal::from(6));
    }
}
