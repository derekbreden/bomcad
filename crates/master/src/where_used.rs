use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::governance::{MasterError, MasterResult};
use crate::schema::has_master_schema;
use crate::store::{ListQuery, MasterStore};
use crate::types::{
    BomRecord, ItemRecord, MasterEntity, SalesOrderRecord, SalesOrderStatus, WorkOrderRecord,
    WorkOrderStatus,
};

fn list_all_for_company<T: MasterEntity>(db: &TenantDb, company: &str) -> MasterResult<Vec<T>> {
    db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.to_string()),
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
    .map_err(MasterError::from)
}

#[derive(Debug, Clone)]
struct ReverseBomEdge {
    bom_id: String,
    parent_part_id: String,
    parent_rev: String,
    qty_per: Decimal,
    fixed_qty: bool,
    effective_qty_per: Decimal,
    unit: String,
}

/// Computes multi-level reverse-BOM where-used (`CS15`) via cycle-safe BFS up to 16 levels,
/// enriched with parent item metadata and open Work Order / Sales Order impact counts.
pub fn compute_item_where_used(
    db: &TenantDb,
    company: &str,
    part_id: &str,
) -> MasterResult<Value> {
    let trimmed_id = part_id.trim();
    if trimmed_id.is_empty() {
        return Err(MasterError::Validation("item id cannot be empty".into()));
    }

    let items = list_all_for_company::<ItemRecord>(db, company)?;
    let boms = list_all_for_company::<BomRecord>(db, company)?;
    let work_orders = list_all_for_company::<WorkOrderRecord>(db, company)?;
    let sales_orders = list_all_for_company::<SalesOrderRecord>(db, company)?;

    let item_by_id: BTreeMap<&str, &ItemRecord> =
        items.iter().map(|i| (i.id.as_str(), i)).collect();

    let root_part_id = if item_by_id.contains_key(trimmed_id) {
        trimmed_id.to_string()
    } else if let Some(by_sku) = items
        .iter()
        .find(|i| i.sku.eq_ignore_ascii_case(trimmed_id))
    {
        by_sku.id.as_str().to_string()
    } else {
        trimmed_id.to_string()
    };

    let mut open_wo_ids_by_part: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for wo in &work_orders {
        if matches!(
            wo.status,
            WorkOrderStatus::Planned
                | WorkOrderStatus::Released
                | WorkOrderStatus::InProgress
                | WorkOrderStatus::OnHold
        ) {
            open_wo_ids_by_part
                .entry(wo.item_id.as_str().to_string())
                .or_default()
                .push(wo.id.clone());
        }
    }
    for ids in open_wo_ids_by_part.values_mut() {
        ids.sort();
        ids.dedup();
    }

    let mut open_so_ids_by_part: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for so in &sales_orders {
        if !matches!(
            so.status,
            SalesOrderStatus::Draft
                | SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
                | SalesOrderStatus::PartiallyShipped
        ) {
            continue;
        }
        let mut seen_parts_in_so: BTreeSet<String> = BTreeSet::new();
        for line in &so.lines {
            if line.qty_ordered > line.qty_shipped
                && seen_parts_in_so.insert(line.item_id.as_str().to_string())
            {
                open_so_ids_by_part
                    .entry(line.item_id.as_str().to_string())
                    .or_default()
                    .push(so.id.clone());
            }
        }
    }
    for ids in open_so_ids_by_part.values_mut() {
        ids.sort();
        ids.dedup();
    }

    let mut parents_by_child: BTreeMap<String, Vec<ReverseBomEdge>> = BTreeMap::new();
    for bom in &boms {
        let base = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &bom.lines {
            if line.is_by_product || line.qty_per <= Decimal::ZERO {
                continue;
            }
            let norm_qty = line.usage(base).round_dp(6);
            let eff_qty = line.requirement(base, Decimal::ONE).round_dp(6);
            parents_by_child
                .entry(line.component_item_id.as_str().to_string())
                .or_default()
                .push(ReverseBomEdge {
                    bom_id: bom.id.clone(),
                    parent_part_id: bom.parent_item_id.as_str().to_string(),
                    parent_rev: bom.revision.as_str().to_string(),
                    qty_per: norm_qty,
                    fixed_qty: line.fixed_qty,
                    effective_qty_per: eff_qty,
                    unit: line.unit.to_string(),
                });
        }
    }
    for edges in parents_by_child.values_mut() {
        edges.sort_by(|a, b| {
            a.parent_part_id
                .cmp(&b.parent_part_id)
                .then_with(|| a.bom_id.cmp(&b.bom_id))
        });
    }

    let mut parents: Vec<Value> = Vec::new();
    let mut visited_edges: BTreeSet<(String, String, u32)> = BTreeSet::new();
    let mut expanded_nodes: BTreeSet<String> = BTreeSet::new();
    expanded_nodes.insert(root_part_id.clone());
    let mut queue = VecDeque::from([(root_part_id.clone(), 0u32, Decimal::ONE, false)]);

    while let Some((cur, depth, cum_qty, batch)) = queue.pop_front() {
        if depth >= 16 {
            continue;
        }
        if let Some(edges) = parents_by_child.get(&cur) {
            for edge in edges {
                if edge.parent_part_id == root_part_id {
                    continue;
                }
                let next_depth = depth + 1;
                let next_cum = if batch { cum_qty } else { (cum_qty * edge.effective_qty_per).round_dp(6) };
                let fixed = batch || edge.fixed_qty;
                if visited_edges.insert((
                    edge.bom_id.clone(),
                    edge.parent_part_id.clone(),
                    next_depth,
                )) {
                    let parent_item = item_by_id.get(edge.parent_part_id.as_str()).copied();
                    let parent_name = parent_item
                        .map(|i| {
                            if !i.name.trim().is_empty() {
                                i.name.clone()
                            } else {
                                i.id.as_str().to_string()
                            }
                        })
                        .unwrap_or_else(|| edge.parent_part_id.clone());
                    let parent_rev = if !edge.parent_rev.trim().is_empty() {
                        edge.parent_rev.clone()
                    } else {
                        parent_item
                            .and_then(|i| i.revision.as_ref().map(|r| r.as_str().to_string()))
                            .unwrap_or_else(|| "A".to_string())
                    };
                    let wo_ids = open_wo_ids_by_part
                        .get(edge.parent_part_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    let so_ids = open_so_ids_by_part
                        .get(edge.parent_part_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    parents.push(json!({
                        "parent_part_id": edge.parent_part_id,
                        "parent_name": parent_name,
                        "parent_rev": parent_rev,
                        "via_child_part_id": cur,
                        "depth": next_depth,
                        "qty_per": edge.qty_per.normalize().to_string(),
                        "fixed_qty": edge.fixed_qty,
                        "cumulative_fixed_qty": fixed,
                        "effective_qty_per": edge.effective_qty_per.normalize().to_string(),
                        "cumulative_qty_per": next_cum.normalize().to_string(),
                        "unit": edge.unit,
                        "bom_id": edge.bom_id,
                        "open_work_orders": wo_ids.len(),
                        "open_sales_orders": so_ids.len(),
                        "open_work_order_ids": wo_ids,
                        "open_sales_order_ids": so_ids,
                    }));
                }
                if expanded_nodes.insert(edge.parent_part_id.clone()) {
                    queue.push_back((edge.parent_part_id.clone(), next_depth, next_cum, fixed));
                }
            }
        }
    }

    Ok(json!({
        "part_id": root_part_id,
        "company": company,
        "total_parents": parents.len(),
        "parents": parents,
    }))
}
