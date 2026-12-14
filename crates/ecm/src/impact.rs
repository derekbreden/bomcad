//! Special-order ECO cost, margin, material lead-time, and routing schedule impact analysis.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{CompanyCode, ErpResult, EventFilter, EventStore, PartId};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    BomRecord, CustomerRecord, EcoRecord, ItemRecord, ListQuery, MasterEntity, MasterStore,
    PlantMrpSettings, RoutingOpRecord, RoutingRecord, SalesOrderRecord, SalesOrderStatus,
    WorkCenterRecord, WorkOrderRecord,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

const DEFAULT_SHOP_LABOR_RATE_PER_HR: i64 = 85;
const SHIFT_MINUTES_PER_DAY: i64 = 480;

/// Explicit link connecting an Engineering Change Order to a customer sales order.
#[derive(Debug, Clone)]
pub struct ExplicitEcoSoLink {
    pub reason: Option<String>,
    pub customer_notified: bool,
    pub linked_by: Option<String>,
    pub linked_by_name: Option<String>,
    pub linked_at: Option<String>,
}

struct ResolvedWorkCenterRates {
    work_center_id: String,
    work_center_name: Option<String>,
    setup_hourly_rate: Decimal,
    run_hourly_rate: Decimal,
    rate_source: &'static str,
}

fn fmt_money_2dp(v: Decimal) -> String {
    format!("{:.2}", v.round_dp(2))
}

fn list_all_master<T: MasterEntity>(db: &TenantDb, company: &CompanyCode) -> ErpResult<Vec<T>> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let page_size = 500usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(page_size),
                    offset,
                    ..Default::default()
                },
            )?;
            let count = page.items.len();
            out.extend(page.items.into_iter().map(|s| s.data));
            if count < page_size || (out.len() as u64) >= page.total {
                break;
            }
            offset += count;
        }
        Ok(out)
    })
}

fn is_open_sales_order_status(status: SalesOrderStatus) -> bool {
    matches!(
        status,
        SalesOrderStatus::Draft
            | SalesOrderStatus::Confirmed
            | SalesOrderStatus::InProduction
            | SalesOrderStatus::PartiallyShipped
    )
}

fn plant_mrp_lead_time_days(mrp: &PlantMrpSettings) -> u32 {
    let base = mrp
        .planned_delivery_days
        .or(mrp.in_house_production_days)
        .unwrap_or(0)
        .max(mrp.lead_time_days);
    if base > 0 {
        base.saturating_add(mrp.gr_processing_days)
    } else {
        mrp.gr_processing_days
    }
}

fn item_lead_time_days(item: &ItemRecord, preferred_plant: Option<&str>) -> u32 {
    if let Some(plant) = preferred_plant
        && let Some(mrp) = item.plant_mrp.get(plant)
    {
        return plant_mrp_lead_time_days(mrp);
    }
    item.plant_mrp
        .values()
        .map(plant_mrp_lead_time_days)
        .max()
        .unwrap_or(0)
}

pub(crate) fn bom_revision_rank(b: &BomRecord) -> (bool, Option<NaiveDate>, &str, &str) {
    (
        b.valid_to.is_none(),
        b.valid_from,
        b.revision.as_str(),
        b.id.as_str(),
    )
}

fn select_primary_bom_for_parent<'a>(
    boms: &[&'a BomRecord],
    preferred_rev: Option<&str>,
) -> Option<&'a BomRecord> {
    if let Some(rev) = preferred_rev
        && let Some(found) = boms
            .iter()
            .copied()
            .filter(|b| b.revision.as_str().eq_ignore_ascii_case(rev))
            .max_by(|a, b| bom_revision_rank(a).cmp(&bom_revision_rank(b)))
    {
        return Some(found);
    }
    boms.iter()
        .copied()
        .max_by(|a, b| bom_revision_rank(a).cmp(&bom_revision_rank(b)))
}

fn select_primary_routing_for_part<'a>(
    routings: &[&'a RoutingRecord],
    preferred_rev: Option<&str>,
) -> Option<&'a RoutingRecord> {
    if let Some(rev) = preferred_rev
        && let Some(found) = routings.iter().copied().find(|r| r.revision.as_str() == rev)
    {
        return Some(found);
    }
    routings
        .iter()
        .copied()
        .max_by(|a, b| a.revision.as_str().cmp(b.revision.as_str()).then(a.id.cmp(&b.id)))
}

fn collect_bom_descendants_recursive(
    part_id: &str,
    parent_multiplier: Decimal,
    primary_bom_by_parent: &BTreeMap<String, &BomRecord>,
    ancestors: &mut BTreeSet<String>,
    out: &mut BTreeMap<String, Decimal>,
    depth: usize,
) {
    if depth >= 12 {
        return;
    }
    let Some(bom) = primary_bom_by_parent.get(part_id) else {
        return;
    };
    let base = if bom.base_qty > Decimal::ZERO {
        bom.base_qty
    } else {
        Decimal::ONE
    };
    for line in &bom.lines {
        let comp = line.component_item_id.as_str().trim();
        if comp.is_empty() || ancestors.contains(comp) {
            continue;
        }
        let comp_qty = ((parent_multiplier * line.qty_per) / base).round_dp(6);
        *out.entry(comp.to_string()).or_insert(Decimal::ZERO) += comp_qty;
        ancestors.insert(comp.to_string());
        collect_bom_descendants_recursive(
            comp,
            comp_qty,
            primary_bom_by_parent,
            ancestors,
            out,
            depth + 1,
        );
        ancestors.remove(comp);
    }
}

fn collect_configured_bom_components(
    val: &Value,
    primary_bom_by_parent: &BTreeMap<String, &BomRecord>,
    out: &mut BTreeMap<String, Decimal>,
) {
    let entries = match val {
        Value::Array(arr) => Some(arr.as_slice()),
        Value::Object(map) => map.get("lines").and_then(Value::as_array).map(Vec::as_slice),
        _ => None,
    };
    let Some(items) = entries else {
        return;
    };
    for entry in items {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let comp = obj
            .get("component_item_id")
            .or_else(|| obj.get("part_id"))
            .or_else(|| obj.get("item_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(comp_id) = comp else {
            continue;
        };
        let qty = obj
            .get("qty_per")
            .or_else(|| obj.get("qty"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.trim().parse::<Decimal>().ok())
                    .or_else(|| v.as_i64().map(Decimal::from))
                    .or_else(|| v.as_f64().and_then(|f| Decimal::try_from(f).ok()))
            })
            .filter(|q| *q > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        *out.entry(comp_id.to_string()).or_insert(Decimal::ZERO) += qty;
        let mut ancestors = BTreeSet::new();
        ancestors.insert(comp_id.to_string());
        collect_bom_descendants_recursive(
            comp_id,
            qty,
            primary_bom_by_parent,
            &mut ancestors,
            out,
            0,
        );
    }
}

fn resolve_work_center_rates(
    wc_key: &str,
    work_centers: &[WorkCenterRecord],
) -> ResolvedWorkCenterRates {
    let trimmed = wc_key.trim();
    let default_rate = Decimal::from(DEFAULT_SHOP_LABOR_RATE_PER_HR);
    let matched = if trimmed.is_empty() {
        None
    } else {
        work_centers
            .iter()
            .find(|wc| wc.id == trimmed || wc.code == trimmed)
            .or_else(|| {
                work_centers.iter().find(|wc| {
                    wc.id.eq_ignore_ascii_case(trimmed) || wc.code.eq_ignore_ascii_case(trimmed)
                })
            })
    };

    if let Some(wc) = matched {
        let labor = wc.labor_rate_per_hr.max(Decimal::ZERO);
        let setup_labor = wc
            .setup_rate_per_hr
            .filter(|r| *r > Decimal::ZERO)
            .unwrap_or(labor);
        let overhead = wc.machine_overhead_rate_per_hr.max(Decimal::ZERO);
        let setup_total = setup_labor + overhead;
        let run_total = labor + overhead;
        if setup_total > Decimal::ZERO || run_total > Decimal::ZERO {
            return ResolvedWorkCenterRates {
                work_center_id: wc.id.clone(),
                work_center_name: Some(wc.name.clone()),
                setup_hourly_rate: if setup_total > Decimal::ZERO {
                    setup_total
                } else {
                    run_total
                },
                run_hourly_rate: if run_total > Decimal::ZERO {
                    run_total
                } else {
                    setup_total
                },
                rate_source: "work_center",
            };
        }
        return ResolvedWorkCenterRates {
            work_center_id: wc.id.clone(),
            work_center_name: Some(wc.name.clone()),
            setup_hourly_rate: default_rate,
            run_hourly_rate: default_rate,
            rate_source: "default_fallback_zero_wc_rate",
        };
    }

    ResolvedWorkCenterRates {
        work_center_id: if trimmed.is_empty() {
            "WC-UNSPECIFIED".to_string()
        } else {
            trimmed.to_string()
        },
        work_center_name: None,
        setup_hourly_rate: default_rate,
        run_hourly_rate: default_rate,
        rate_source: "default_fallback_missing_wc",
    }
}

/// Loads explicit `eco.sales_order_linked` events and header links for an ECO.
pub fn load_explicit_eco_so_links(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    resolve_actor: &dyn Fn(&str, Option<&str>) -> String,
) -> ErpResult<BTreeMap<String, ExplicitEcoSoLink>> {
    let mut links: BTreeMap<String, ExplicitEcoSoLink> = BTreeMap::new();
    if let Some(ref header_so) = eco.sales_order_id {
        let trimmed = header_so.trim();
        if !trimmed.is_empty() {
            links.insert(
                trimmed.to_string(),
                ExplicitEcoSoLink {
                    reason: Some("Linked on ECO header".to_string()),
                    customer_notified: false,
                    linked_by: eco.drafted_by.clone(),
                    linked_by_name: eco
                        .drafted_by
                        .as_deref()
                        .map(|id| resolve_actor(id, None)),
                    linked_at: eco.created_at.clone(),
                },
            );
        }
    }

    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        aggregate_id: Some(eco.eco_id.clone()),
        event_type: Some("eco.sales_order_linked".to_string()),
        ..Default::default()
    })?;
    events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));

    for ev in events {
        let Some(so_id) = ev
            .payload
            .get("sales_order_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let reason = ev
            .payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let customer_notified = ev
            .payload
            .get("customer_notified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let linked_by = ev
            .payload
            .get("linked_by")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| (!ev.actor_id.trim().is_empty()).then(|| ev.actor_id.clone()));
        let stored_name = ev
            .payload
            .get("linked_by_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let linked_by_name = linked_by
            .as_deref()
            .map(|id| resolve_actor(id, stored_name))
            .or_else(|| stored_name.map(ToOwned::to_owned));
        let linked_at = ev
            .payload
            .get("linked_at")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| Some(ev.occurred_at.to_rfc3339()));

        links.insert(
            so_id.to_string(),
            ExplicitEcoSoLink {
                reason,
                customer_notified,
                linked_by,
                linked_by_name,
                linked_at,
            },
        );
    }

    Ok(links)
}

/// Computes material, labor, setup, margin, and delivery-slip impact of an ECO across all
/// explicitly linked and BOM-matched open sales orders.
pub fn compute_special_order_eco_impact(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    resolve_actor: &dyn Fn(&str, Option<&str>) -> String,
) -> ErpResult<Value> {
    let all_items = list_all_master::<ItemRecord>(db, company)?;
    let all_boms = list_all_master::<BomRecord>(db, company)?;
    let all_routings = list_all_master::<RoutingRecord>(db, company)?;
    let all_work_centers = list_all_master::<WorkCenterRecord>(db, company)?;
    let all_sales_orders = list_all_master::<SalesOrderRecord>(db, company)?;
    let all_customers = list_all_master::<CustomerRecord>(db, company)?;
    let all_work_orders = list_all_master::<WorkOrderRecord>(db, company)?;
    let stock_ledger = StockLedger::project(db, company)?;
    let explicit_links = load_explicit_eco_so_links(db, company, eco, resolve_actor)?;

    let item_by_id: BTreeMap<&str, &ItemRecord> =
        all_items.iter().map(|i| (i.id.as_str(), i)).collect();
    let customer_by_id: BTreeMap<&str, &CustomerRecord> =
        all_customers.iter().map(|c| (c.id.as_str(), c)).collect();

    let mut boms_by_parent_all: BTreeMap<String, Vec<&BomRecord>> = BTreeMap::new();
    for b in &all_boms {
        boms_by_parent_all
            .entry(b.parent_item_id.as_str().to_string())
            .or_default()
            .push(b);
    }
    let mut primary_bom_by_parent: BTreeMap<String, &BomRecord> = BTreeMap::new();
    for (parent_id, list) in &boms_by_parent_all {
        let pref_rev = if parent_id == eco.part_id.as_str() {
            Some(eco.from_rev.as_str())
        } else {
            None
        };
        if let Some(primary) = select_primary_bom_for_parent(list, pref_rev) {
            primary_bom_by_parent.insert(parent_id.clone(), primary);
        }
    }

    let mut affected_part_ids: BTreeSet<String> = BTreeSet::new();
    affected_part_ids.insert(eco.part_id.as_str().to_string());
    for ch in &eco.bom_changes {
        let p = ch.part_id.as_str().trim();
        if !p.is_empty() {
            affected_part_ids.insert(p.to_string());
        }
        if let Some(ref repl) = ch.replacement_part_id {
            let r = repl.as_str().trim();
            if !r.is_empty() {
                affected_part_ids.insert(r.to_string());
            }
        }
    }

    let mut current_bom_qty_by_comp: BTreeMap<String, Decimal> = BTreeMap::new();
    if let Some(parent_bom) = primary_bom_by_parent.get(eco.part_id.as_str()) {
        let base = if parent_bom.base_qty > Decimal::ZERO {
            parent_bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &parent_bom.lines {
            let per_unit = (line.qty_per / base).round_dp(6);
            *current_bom_qty_by_comp
                .entry(line.component_item_id.as_str().to_string())
                .or_insert(Decimal::ZERO) += per_unit;
        }
    }

    let mut material_changes: Vec<Value> = Vec::new();
    let mut material_delta_per_unit_exact = Decimal::ZERO;
    let mut extra_qty_per_unit_by_part: BTreeMap<String, Decimal> = BTreeMap::new();

    for ch in &eco.bom_changes {
        let comp_id = ch.part_id.as_str().trim();
        let action_norm = match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => "add",
            "remove" => "remove",
            "replace_part" | "replace" => "replace",
            "change_qty" | "update_qty" => "change_qty",
            _ => continue,
        };
        let comp_cost = item_by_id
            .get(comp_id)
            .map(|i| i.standard_unit_cost_6dp)
            .unwrap_or(Decimal::ZERO);

        match action_norm {
            "add" => {
                let qty_delta = ch.qty_per.unwrap_or(Decimal::ONE);
                let cost_delta = (qty_delta * comp_cost).round_dp(6);
                let lead_time = item_by_id
                    .get(comp_id)
                    .map(|i| item_lead_time_days(i, None))
                    .unwrap_or(0);
                let avail_stock = stock_ledger.part_summary(&PartId::new(comp_id)).available;
                material_delta_per_unit_exact += cost_delta;
                if qty_delta > Decimal::ZERO {
                    *extra_qty_per_unit_by_part
                        .entry(comp_id.to_string())
                        .or_insert(Decimal::ZERO) += qty_delta;
                }
                material_changes.push(json!({
                    "action": "add",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "old_qty": "0",
                    "new_qty": qty_delta.normalize().to_string(),
                    "qty_delta": qty_delta.normalize().to_string(),
                    "unit_cost": fmt_money_2dp(comp_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": lead_time,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            "remove" => {
                let old_qty = ch
                    .qty_per
                    .or_else(|| current_bom_qty_by_comp.get(comp_id).copied())
                    .unwrap_or(Decimal::ONE);
                let qty_delta = -old_qty;
                let cost_delta = (qty_delta * comp_cost).round_dp(6);
                let avail_stock = stock_ledger.part_summary(&PartId::new(comp_id)).available;
                material_delta_per_unit_exact += cost_delta;
                material_changes.push(json!({
                    "action": "remove",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "old_qty": old_qty.normalize().to_string(),
                    "new_qty": "0",
                    "qty_delta": qty_delta.normalize().to_string(),
                    "unit_cost": fmt_money_2dp(comp_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": 0u32,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            "replace" => {
                let repl_id = ch
                    .replacement_part_id
                    .as_ref()
                    .map(|p| p.as_str().trim())
                    .unwrap_or("");
                let old_qty = current_bom_qty_by_comp
                    .get(comp_id)
                    .copied()
                    .or(ch.qty_per)
                    .unwrap_or(Decimal::ONE);
                let new_qty = ch.qty_per.unwrap_or(old_qty);
                let qty_delta = new_qty - old_qty;
                let new_cost = item_by_id
                    .get(repl_id)
                    .map(|i| i.standard_unit_cost_6dp)
                    .unwrap_or(Decimal::ZERO);
                let cost_delta = (new_qty * new_cost - old_qty * comp_cost).round_dp(6);
                let lead_time = item_by_id
                    .get(repl_id)
                    .map(|i| item_lead_time_days(i, None))
                    .unwrap_or(0);
                let avail_stock = if repl_id.is_empty() {
                    Decimal::ZERO
                } else {
                    stock_ledger.part_summary(&PartId::new(repl_id)).available
                };
                material_delta_per_unit_exact += cost_delta;
                if !repl_id.is_empty() && new_qty > Decimal::ZERO {
                    *extra_qty_per_unit_by_part
                        .entry(repl_id.to_string())
                        .or_insert(Decimal::ZERO) += new_qty;
                }
                material_changes.push(json!({
                    "action": "replace",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "replaced_by_part_id": (!repl_id.is_empty()).then_some(repl_id),
                    "old_qty": old_qty.normalize().to_string(),
                    "new_qty": new_qty.normalize().to_string(),
                    "qty_delta": qty_delta.normalize().to_string(),
                    "old_unit_cost": fmt_money_2dp(comp_cost),
                    "unit_cost": fmt_money_2dp(new_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": lead_time,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            "change_qty" => {
                let old_qty = current_bom_qty_by_comp
                    .get(comp_id)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let new_qty = ch.qty_per.unwrap_or(old_qty);
                let qty_delta = new_qty - old_qty;
                let cost_delta = (qty_delta * comp_cost).round_dp(6);
                let lead_time = if qty_delta > Decimal::ZERO {
                    item_by_id
                        .get(comp_id)
                        .map(|i| item_lead_time_days(i, None))
                        .unwrap_or(0)
                } else {
                    0
                };
                let avail_stock = stock_ledger.part_summary(&PartId::new(comp_id)).available;
                material_delta_per_unit_exact += cost_delta;
                if qty_delta > Decimal::ZERO {
                    *extra_qty_per_unit_by_part
                        .entry(comp_id.to_string())
                        .or_insert(Decimal::ZERO) += qty_delta;
                }
                material_changes.push(json!({
                    "action": "change_qty",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "old_qty": old_qty.normalize().to_string(),
                    "new_qty": new_qty.normalize().to_string(),
                    "qty_delta": qty_delta.normalize().to_string(),
                    "unit_cost": fmt_money_2dp(comp_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": lead_time,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            _ => {}
        }
    }

    let part_routings: Vec<&RoutingRecord> = all_routings
        .iter()
        .filter(|r| r.item_id == eco.part_id)
        .collect();
    let existing_ops_by_seq: BTreeMap<u32, &RoutingOpRecord> =
        select_primary_routing_for_part(&part_routings, Some(eco.from_rev.as_str()))
            .map(|r| r.ops.iter().map(|op| (op.op_seq, op)).collect())
            .unwrap_or_default();

    let mut routing_changes: Vec<Value> = Vec::new();
    let mut setup_minutes_delta = Decimal::ZERO;
    let mut run_minutes_delta_per_unit = Decimal::ZERO;
    let mut setup_cost_delta_per_batch_exact = Decimal::ZERO;
    let mut labor_cost_delta_per_unit_exact = Decimal::ZERO;

    for ch in &eco.routing_changes {
        let action_norm = match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => "add",
            "update" | "modify" => "update",
            "remove" | "delete" => "remove",
            _ => continue,
        };
        let existing_op = existing_ops_by_seq.get(&ch.seq).copied();
        let before_wc_key = existing_op
            .map(|o| o.work_center_id.as_str())
            .or(ch.work_center.as_deref())
            .unwrap_or("");
        let after_wc_key = ch
            .work_center
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| existing_op.map(|o| o.work_center_id.as_str()))
            .unwrap_or("");

        let before_wc = resolve_work_center_rates(before_wc_key, &all_work_centers);
        let after_wc = resolve_work_center_rates(after_wc_key, &all_work_centers);

        let (before_setup_min, before_run_min, after_setup_min, after_run_min) = match action_norm {
            "add" | "update" => {
                let bs = existing_op.map(|o| o.setup_minutes).unwrap_or(Decimal::ZERO);
                let br = existing_op
                    .map(|o| o.run_minutes_per_unit)
                    .unwrap_or(Decimal::ZERO);
                let as_m = ch.setup_min.unwrap_or(bs);
                let ar_m = ch.run_min_per_unit.unwrap_or(br);
                (bs, br, as_m, ar_m)
            }
            "remove" => {
                let bs = existing_op
                    .map(|o| o.setup_minutes)
                    .or(ch.setup_min)
                    .unwrap_or(Decimal::ZERO);
                let br = existing_op
                    .map(|o| o.run_minutes_per_unit)
                    .or(ch.run_min_per_unit)
                    .unwrap_or(Decimal::ZERO);
                (bs, br, Decimal::ZERO, Decimal::ZERO)
            }
            _ => continue,
        };

        let before_setup_cost =
            ((before_setup_min * before_wc.setup_hourly_rate) / Decimal::from(60)).round_dp(6);
        let after_setup_cost =
            ((after_setup_min * after_wc.setup_hourly_rate) / Decimal::from(60)).round_dp(6);
        let before_run_cost =
            ((before_run_min * before_wc.run_hourly_rate) / Decimal::from(60)).round_dp(6);
        let after_run_cost =
            ((after_run_min * after_wc.run_hourly_rate) / Decimal::from(60)).round_dp(6);

        let op_setup_min_delta = after_setup_min - before_setup_min;
        let op_run_min_delta = after_run_min - before_run_min;
        let op_setup_cost_delta = (after_setup_cost - before_setup_cost).round_dp(6);
        let op_labor_cost_delta = (after_run_cost - before_run_cost).round_dp(6);

        setup_minutes_delta += op_setup_min_delta;
        run_minutes_delta_per_unit += op_run_min_delta;
        setup_cost_delta_per_batch_exact += op_setup_cost_delta;
        labor_cost_delta_per_unit_exact += op_labor_cost_delta;

        let display_wc = if action_norm == "remove" {
            &before_wc
        } else {
            &after_wc
        };
        let resolved_op_name = ch
            .op_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| existing_op.map(|o| o.name.clone()))
            .unwrap_or_else(|| format!("Operation {}", ch.seq));

        routing_changes.push(json!({
            "action": action_norm,
            "part_id": eco.part_id.as_str(),
            "seq": ch.seq,
            "op_name": resolved_op_name,
            "work_center_id": display_wc.work_center_id,
            "work_center_name": display_wc.work_center_name,
            "rate_source": display_wc.rate_source,
            "setup_hourly_rate": fmt_money_2dp(display_wc.setup_hourly_rate),
            "run_hourly_rate": fmt_money_2dp(display_wc.run_hourly_rate),
            "before_setup_min": before_setup_min.normalize().to_string(),
            "after_setup_min": after_setup_min.normalize().to_string(),
            "setup_minutes_delta": op_setup_min_delta.normalize().to_string(),
            "before_run_min_per_unit": before_run_min.normalize().to_string(),
            "after_run_min_per_unit": after_run_min.normalize().to_string(),
            "run_minutes_delta_per_unit": op_run_min_delta.normalize().to_string(),
            "setup_cost_delta_per_batch": fmt_money_2dp(op_setup_cost_delta),
            "labor_cost_delta_per_unit": fmt_money_2dp(op_labor_cost_delta),
            "note": ch.note,
        }));
    }

    let mut linked_wos_by_so: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for wo in &all_work_orders {
        if let Some(ref so_id) = wo.sales_order_id {
            let trimmed = so_id.trim();
            if !trimmed.is_empty() {
                linked_wos_by_so
                    .entry(trimmed.to_string())
                    .or_default()
                    .push(wo.id.clone());
            }
        }
    }

    struct CandidateSo<'a> {
        so: &'a SalesOrderRecord,
        explicit_link: Option<&'a ExplicitEcoSoLink>,
        impacted_qty: Decimal,
        original_promised_date: Option<NaiveDate>,
    }

    let mut candidates: Vec<CandidateSo<'_>> = Vec::new();
    for so in &all_sales_orders {
        let explicit_link = explicit_links.get(&so.id);
        let is_explicit = explicit_link.is_some();

        if is_explicit {
            if matches!(
                so.status,
                SalesOrderStatus::Closed | SalesOrderStatus::Cancelled
            ) {
                continue;
            }
        } else if !is_open_sales_order_status(so.status) {
            continue;
        }

        let mut matched_qty = Decimal::ZERO;
        let mut matched_any_line = false;
        let mut earliest_matched_line_date: Option<NaiveDate> = None;

        for line in &so.lines {
            let open_line_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            let sku_matches_eco_part = line
                .configured_sku
                .as_deref()
                .is_some_and(|s| s.trim() == eco.part_id.as_str());
            let direct_eco_match = line.item_id == eco.part_id || sku_matches_eco_part;

            let line_contribution = if direct_eco_match {
                matched_any_line = true;
                open_line_qty
            } else {
                let mut descendants: BTreeMap<String, Decimal> = BTreeMap::new();
                let mut ancestors = BTreeSet::new();
                ancestors.insert(line.item_id.as_str().to_string());
                collect_bom_descendants_recursive(
                    line.item_id.as_str(),
                    Decimal::ONE,
                    &primary_bom_by_parent,
                    &mut ancestors,
                    &mut descendants,
                    0,
                );
                if let Some(ref cfg_sku) = line.configured_sku {
                    let s = cfg_sku.trim();
                    if !s.is_empty() && s != line.item_id.as_str() {
                        let mut sku_anc = BTreeSet::new();
                        sku_anc.insert(s.to_string());
                        collect_bom_descendants_recursive(
                            s,
                            Decimal::ONE,
                            &primary_bom_by_parent,
                            &mut sku_anc,
                            &mut descendants,
                            0,
                        );
                    }
                }
                if let Some(ref cfg_bom) = line.configured_bom_json {
                    collect_configured_bom_components(
                        cfg_bom,
                        &primary_bom_by_parent,
                        &mut descendants,
                    );
                }

                if let Some(&eco_part_mult) = descendants.get(eco.part_id.as_str())
                    && eco_part_mult > Decimal::ZERO
                {
                    matched_any_line = true;
                    (open_line_qty * eco_part_mult).round_dp(6)
                } else if affected_part_ids.contains(line.item_id.as_str())
                    || line
                        .configured_sku
                        .as_deref()
                        .is_some_and(|s| affected_part_ids.contains(s.trim()))
                    || descendants.keys().any(|k| affected_part_ids.contains(k))
                {
                    matched_any_line = true;
                    open_line_qty
                } else {
                    Decimal::ZERO
                }
            };

            if line_contribution > Decimal::ZERO {
                matched_qty += line_contribution;
                if let Some(ld) = line.requested_date {
                    earliest_matched_line_date = Some(match earliest_matched_line_date {
                        Some(cur) => cur.min(ld),
                        None => ld,
                    });
                }
            }
        }

        let impacted_qty = if is_explicit {
            if matched_qty > Decimal::ZERO {
                matched_qty
            } else {
                let open_total: Decimal = so
                    .lines
                    .iter()
                    .map(|l| (l.qty_ordered - l.qty_shipped).max(Decimal::ZERO))
                    .sum();
                if open_total > Decimal::ZERO {
                    open_total
                } else {
                    let ordered_total: Decimal = so.lines.iter().map(|l| l.qty_ordered).sum();
                    if ordered_total > Decimal::ZERO {
                        ordered_total
                    } else {
                        Decimal::ONE
                    }
                }
            }
        } else if matched_any_line && matched_qty > Decimal::ZERO {
            matched_qty
        } else {
            continue;
        };

        let original_promised_date = so
            .requested_date
            .or(earliest_matched_line_date)
            .or_else(|| so.lines.iter().filter_map(|l| l.requested_date).min());

        candidates.push(CandidateSo {
            so,
            explicit_link,
            impacted_qty,
            original_promised_date,
        });
    }

    candidates.sort_by(|a, b| {
        a.original_promised_date
            .cmp(&b.original_promised_date)
            .then(a.so.id.cmp(&b.so.id))
    });

    let mut remaining_unrestricted_by_part: BTreeMap<String, Decimal> = extra_qty_per_unit_by_part
        .keys()
        .map(|part_id| {
            let avail = stock_ledger.part_summary(&PartId::new(part_id)).available;
            (part_id.clone(), avail)
        })
        .collect();

    let mut impacted_sales_orders: Vec<Value> = Vec::with_capacity(candidates.len());
    let mut total_cost_delta_across_orders = Decimal::ZERO;
    let mut total_margin_delta_across_orders = Decimal::ZERO;
    let mut max_delivery_slip_days: u32 = 0;
    let mut max_material_lead_time_days: u32 = 0;
    let mut max_routing_schedule_days: u32 = 0;
    let mut total_special_orders: usize = 0;

    for cand in candidates {
        let so = cand.so;
        let impacted_qty = cand.impacted_qty;
        let order_total: Decimal = so
            .lines
            .iter()
            .map(|l| (l.qty_ordered * l.unit_price).round_dp(2))
            .sum();

        let material_ext = (material_delta_per_unit_exact * impacted_qty).round_dp(2);
        let labor_ext = (labor_cost_delta_per_unit_exact * impacted_qty).round_dp(2);
        let setup_ext = setup_cost_delta_per_batch_exact.round_dp(2);
        let total_cost_delta = (material_ext + labor_ext + setup_ext).round_dp(2);
        let margin_delta = (-total_cost_delta).round_dp(2);

        let mut so_material_lead_time_days: u32 = 0;
        let mut short_components: Vec<Value> = Vec::new();
        for (part_id, extra_per_unit) in &extra_qty_per_unit_by_part {
            let req_qty = (*extra_per_unit * impacted_qty).max(Decimal::ZERO);
            if req_qty <= Decimal::ZERO {
                continue;
            }
            let avail = remaining_unrestricted_by_part
                .get(part_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if avail >= req_qty {
                remaining_unrestricted_by_part.insert(part_id.clone(), avail - req_qty);
            } else {
                let shortage = (req_qty - avail).max(Decimal::ZERO);
                remaining_unrestricted_by_part.insert(part_id.clone(), Decimal::ZERO);
                let lt = item_by_id
                    .get(part_id.as_str())
                    .map(|i| item_lead_time_days(i, Some(so.plant_id.as_str())))
                    .unwrap_or(0);
                so_material_lead_time_days = so_material_lead_time_days.max(lt);
                short_components.push(json!({
                    "part_id": part_id,
                    "required_qty": req_qty.normalize().to_string(),
                    "available_unrestricted": avail.normalize().to_string(),
                    "shortage_qty": shortage.normalize().to_string(),
                    "lead_time_days": lt,
                }));
            }
        }

        let added_setup_min = setup_minutes_delta.max(Decimal::ZERO);
        let added_run_min = (run_minutes_delta_per_unit * impacted_qty).max(Decimal::ZERO);
        let added_shop_min = added_setup_min + added_run_min;
        let so_routing_schedule_days = if added_shop_min > Decimal::ZERO {
            (added_shop_min / Decimal::from(SHIFT_MINUTES_PER_DAY))
                .ceil()
                .to_u32()
                .unwrap_or(0)
        } else {
            0
        };

        let (delivery_slip_days, slip_rule) =
            if so_material_lead_time_days > 0 && so_routing_schedule_days > 0 {
                (
                    so_material_lead_time_days.saturating_add(so_routing_schedule_days),
                    "sequential_material_then_routing",
                )
            } else if so_material_lead_time_days > 0 {
                (so_material_lead_time_days, "material_lead_time_only")
            } else if so_routing_schedule_days > 0 {
                (so_routing_schedule_days, "routing_capacity_only")
            } else {
                (0, "no_schedule_slip")
            };

        let revised_projected_ship_date = cand
            .original_promised_date
            .map(|d| (d + Duration::days(i64::from(delivery_slip_days))).to_string());

        let linked_wos = linked_wos_by_so.get(&so.id).cloned().unwrap_or_default();
        let link_source = if cand.explicit_link.is_some() {
            "explicit"
        } else {
            "auto_bom_match"
        };
        let is_special_order = cand.explicit_link.is_some()
            || so.lines.iter().any(|l| {
                l.is_configured_mto
                    || l.configured_sku.is_some()
                    || l.configuration_json.is_some()
            })
            || !linked_wos.is_empty();
        if is_special_order {
            total_special_orders += 1;
        }

        let customer_name = customer_by_id
            .get(so.customer_id.as_str())
            .map(|c| c.name.clone())
            .or_else(|| so.partners.as_ref().and_then(|p| p.sold_to.clone()))
            .unwrap_or_else(|| so.customer_id.as_str().to_string());
        let customer_notified = cand.explicit_link.is_some_and(|l| l.customer_notified);

        total_cost_delta_across_orders += total_cost_delta;
        total_margin_delta_across_orders += margin_delta;
        max_delivery_slip_days = max_delivery_slip_days.max(delivery_slip_days);
        max_material_lead_time_days = max_material_lead_time_days.max(so_material_lead_time_days);
        max_routing_schedule_days = max_routing_schedule_days.max(so_routing_schedule_days);

        impacted_sales_orders.push(json!({
            "sales_order_id": so.id,
            "customer_id": so.customer_id.as_str(),
            "customer_name": customer_name,
            "customer_po_number": so.customer_po,
            "status": so.status.as_str(),
            "link_source": link_source,
            "is_special_order": is_special_order,
            "impacted_qty": impacted_qty.normalize().to_string(),
            "order_total": fmt_money_2dp(order_total),
            "material_cost_delta_extended": fmt_money_2dp(material_ext),
            "labor_cost_delta_extended": fmt_money_2dp(labor_ext),
            "setup_cost_delta": fmt_money_2dp(setup_ext),
            "total_cost_delta": fmt_money_2dp(total_cost_delta),
            "margin_delta": fmt_money_2dp(margin_delta),
            "original_promised_date": cand.original_promised_date.map(|d| d.to_string()),
            "delivery_slip_days": delivery_slip_days,
            "revised_projected_ship_date": revised_projected_ship_date,
            "customer_notified": customer_notified,
            "linked_work_order_ids": linked_wos,
            "linked_reason": cand.explicit_link.and_then(|l| l.reason.clone()),
            "linked_by": cand.explicit_link.and_then(|l| l.linked_by.clone()),
            "linked_by_name": cand.explicit_link.and_then(|l| l.linked_by_name.clone()),
            "linked_at": cand.explicit_link.and_then(|l| l.linked_at.clone()),
            "slip_breakdown": {
                "material_lead_time_delta_days": so_material_lead_time_days,
                "routing_schedule_delta_days": so_routing_schedule_days,
                "slip_rule": slip_rule,
                "shift_minutes_per_day": SHIFT_MINUTES_PER_DAY,
                "short_components": short_components,
            },
        }));
    }

    let (agg_material_lt_days, agg_routing_days, estimated_slip_days, agg_slip_rule) =
        if !impacted_sales_orders.is_empty() {
            let rule = if max_material_lead_time_days > 0 && max_routing_schedule_days > 0 {
                "sequential_material_then_routing"
            } else if max_material_lead_time_days > 0 {
                "material_lead_time_only"
            } else if max_routing_schedule_days > 0 {
                "routing_capacity_only"
            } else {
                "no_schedule_slip"
            };
            (
                max_material_lead_time_days,
                max_routing_schedule_days,
                max_delivery_slip_days,
                rule,
            )
        } else {
            let mut base_mat_lt: u32 = 0;
            for (part_id, extra_per_unit) in &extra_qty_per_unit_by_part {
                if *extra_per_unit <= Decimal::ZERO {
                    continue;
                }
                let avail = stock_ledger.part_summary(&PartId::new(part_id)).available;
                if avail < *extra_per_unit {
                    let lt = item_by_id
                        .get(part_id.as_str())
                        .map(|i| item_lead_time_days(i, None))
                        .unwrap_or(0);
                    base_mat_lt = base_mat_lt.max(lt);
                }
            }
            let base_shop_min = setup_minutes_delta.max(Decimal::ZERO)
                + run_minutes_delta_per_unit.max(Decimal::ZERO);
            let base_routing_days = if base_shop_min > Decimal::ZERO {
                (base_shop_min / Decimal::from(SHIFT_MINUTES_PER_DAY))
                    .ceil()
                    .to_u32()
                    .unwrap_or(0)
            } else {
                0
            };
            let (est, rule) = if base_mat_lt > 0 && base_routing_days > 0 {
                (
                    base_mat_lt.saturating_add(base_routing_days),
                    "sequential_material_then_routing",
                )
            } else if base_mat_lt > 0 {
                (base_mat_lt, "material_lead_time_only")
            } else if base_routing_days > 0 {
                (base_routing_days, "routing_capacity_only")
            } else {
                (0, "no_schedule_slip")
            };
            (base_mat_lt, base_routing_days, est, rule)
        };

    Ok(json!({
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "part_id": eco.part_id.as_str(),
        "from_rev": eco.from_rev.as_str(),
        "to_rev": eco.to_rev.as_str(),
        "affected_part_ids": affected_part_ids.into_iter().collect::<Vec<_>>(),
        "material_cost_delta_per_unit": fmt_money_2dp(material_delta_per_unit_exact),
        "labor_cost_delta_per_unit": fmt_money_2dp(labor_cost_delta_per_unit_exact),
        "setup_cost_delta_per_batch": fmt_money_2dp(setup_cost_delta_per_batch_exact),
        "setup_minutes_delta": setup_minutes_delta.normalize().to_string(),
        "run_minutes_delta_per_unit": run_minutes_delta_per_unit.normalize().to_string(),
        "material_lead_time_delta_days": agg_material_lt_days,
        "routing_schedule_delta_days": agg_routing_days,
        "estimated_slip_days": estimated_slip_days,
        "slip_breakdown": {
            "material_lead_time_delta_days": agg_material_lt_days,
            "routing_schedule_delta_days": agg_routing_days,
            "estimated_slip_days": estimated_slip_days,
            "shift_minutes_per_day": SHIFT_MINUTES_PER_DAY,
            "slip_rule": agg_slip_rule,
        },
        "total_impacted_sales_orders": impacted_sales_orders.len(),
        "total_special_orders": total_special_orders,
        "total_cost_delta_across_orders": fmt_money_2dp(total_cost_delta_across_orders),
        "total_margin_delta_across_orders": fmt_money_2dp(total_margin_delta_across_orders),
        "max_delivery_slip_days": max_delivery_slip_days,
        "material_changes": material_changes,
        "routing_changes": routing_changes,
        "impacted_sales_orders": impacted_sales_orders,
    }))
}
