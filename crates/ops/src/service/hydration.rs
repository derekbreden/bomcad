//! Shared OpsEngine hydration, BOM/routing resolution, MMSTA blocks, and MasterStore sync.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, PartId, PlantId, Qty, Revision, StorageLocation, Unit,
};
use bomcad_ledger::inventory_service::{company_currency, list_all_master};
use bomcad_master::{
    BomRecord, ItemRecord, MasterStore, RoutingRecord, WorkCenterRecord, WorkOrderComponentRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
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
            (
                (per * qty_ordered).round_dp(4),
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

pub fn hydrate_ops_engine(
    db: &TenantDb,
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

    ops.replay_orders_from_store(db, Some(company))?;
    Ok(ops)
}

pub fn map_ops_wo_status_to_master(ops: &OpsEngine, order: &WorkOrder) -> MasterWorkOrderStatus {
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

pub fn sync_wo_to_master(db: &TenantDb, ops: &OpsEngine, order: &WorkOrder) {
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

pub fn build_wo_components_from_bom(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
) -> OpsServiceResult<Vec<WorkOrderComponentRecord>> {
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

pub fn build_wo_reservations_from_bom(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
) -> OpsServiceResult<Vec<ComponentReservation>> {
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
        }],
    });
    Ok(fallback_rid)
}

pub fn build_wo_reservations_from_components(
    db: &TenantDb,
    company: &CompanyCode,
    components: &[WorkOrderComponentRecord],
) -> OpsServiceResult<Vec<ComponentReservation>> {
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
    let item_std_cost = db.with_reader(|conn| {
        Ok(MasterStore::get::<ItemRecord>(conn, rec.item_id.as_str())?
            .map(|i| i.data.standard_unit_cost_6dp)
            .filter(|c| *c > Decimal::ZERO))
    })?;

    let sync_actor = Actor::system_admin(&actor.id);
    let created = ops.create_work_order(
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
    )?;
    if auto_release {
        let released = ops.release_work_order(db, &sync_actor, &created.order.id, rec.start_date)?;
        Ok(released.order)
    } else {
        Ok(created.order)
    }
}
