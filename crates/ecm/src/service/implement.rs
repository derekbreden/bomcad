//! ECO work-order BOM push and atomic implementation (immutable BOM/routing versioning,
//! MES stop-work holds, replacement purchase requisitions, and PDM file release/obsolescence).

use std::collections::{BTreeMap, BTreeSet};

use bomcad_cad_bridge::service::{
    load_scene_from_bytes, load_tenant_file_row, read_tenant_file_bytes,
};
use bomcad_erp_core::{
    Authorizer, CompanyCode, Currency, ErpResult, EventEnvelope, EventStore, PartId, Permission,
    PlantId, Qty, Revision, Unit, VendorId,
};
use bomcad_ledger::StockLedger;
use bomcad_ledger::inventory_service::{
    company_currency, enforce_write, list_all_master, resolve_company_code,
};
use bomcad_master::{
    BomLineRecord, BomRecord, EcoBomChangeRecord, EcoRecord, EcoRoutingChangeRecord, ItemKind,
    ItemRecord, MasterEntity, MasterStore, PurchaseOrderRecord, PurchaseOrderStatus as MasterPoStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, RoutingRecord, WorkOrderComponentRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::{OpsEngine, WorkOrder, WorkOrderId};
use bomcad_platform_db::{FilePdmFieldsUpdate, TenantDb, TenantFileRow};
use chrono::{NaiveDate, Utc};
use rusqlite::params;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::blast_radius::{NcProgramRef, identify_subtractive_stop_work_and_stale_nc};
use crate::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    compute_blast_radius,
};

use super::governance::{
    VaultFileKind, classify_vault_file_kind, enforce_checklist_linked_fit_rule_gates,
    enforce_eco_fit_rule_gates, is_non_obsolete_file, is_released_from_rev_file,
    is_valid_eco_target_cad_file, resolve_active_workflow_for_eco,
};
use super::{
    ECM_WRITER_ID, EcmCaller, EcmOutcome, EcmServiceError, EcmServiceResult,
    PERMS_PUSH_WORK_ORDERS, apply_eco_bom_changes_to_lines, apply_eco_routing_changes_to_ops,
    build_revision_bom_lines, find_company_eco, hydrate_open_purchase_orders, parse_process_kind,
    resolve_default_plant, select_active_bom_for_eco, validate_eco_bom_changes,
    validate_eco_routing_changes,
};

#[derive(Debug, Deserialize)]
pub struct PushWorkOrdersEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ImplementEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub place_mes_hold: Option<bool>,
    #[serde(default)]
    pub bump_item_rev: Option<bool>,
    #[serde(default)]
    pub bom_changes: Vec<EcoBomChangeRecord>,
    #[serde(default)]
    pub routing_changes: Vec<EcoRoutingChangeRecord>,
}

fn append_cutover_note(desc: &mut String, note: &str) {
    if !desc.contains("ECO CUTOVER:") {
        *desc = format!("{} {note}", desc.trim());
    }
}

fn apply_eco_bom_redlines_to_wo_components(
    wo_id: &str,
    components: &mut Vec<WorkOrderComponentRecord>,
    bom_changes: &[EcoBomChangeRecord],
    order_qty: Decimal,
    item_name_by_id: &BTreeMap<String, String>,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    for ch in bom_changes {
        let target_part = ch.part_id.as_str().trim();
        if target_part.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                let req_qty = ch.qty_per.unwrap_or(Decimal::ONE) * order_qty;
                if let Some(existing) = components.iter_mut().find(|c| c.part_id.as_str() == target_part) {
                    existing.qty_required = req_qty.max(existing.qty_issued);
                    if let Some(u) = ch.unit { existing.unit = u; }
                } else {
                    let desc = item_name_by_id
                        .get(target_part)
                        .cloned()
                        .unwrap_or_else(|| target_part.to_string());
                    components.push(WorkOrderComponentRecord {
                        part_id: PartId::new(target_part),
                        description: desc,
                        qty_required: req_qty,
                        qty_issued: Decimal::ZERO,
                        unit: ch.unit.unwrap_or(Unit::Ea),
                    });
                }
            }
            "remove" => {
                let mut kept = Vec::with_capacity(components.len());
                for mut c in std::mem::take(components) {
                    if c.part_id.as_str() == target_part {
                        if c.qty_issued > Decimal::ZERO {
                            // Preserve component lines that already have issued WIP for return or scrap disposition.
                            c.qty_required = c.qty_issued;
                            append_cutover_note(
                                &mut c.description,
                                "[ECO CUTOVER: MIGO 262 return / scrap disposition required — component removed]",
                            );
                            warnings.push(json!({
                                "work_order_id": wo_id, "action": "remove", "part_id": target_part,
                                "qty_issued": c.qty_issued.to_string(), "unit": c.unit,
                                "required_action": "migo_262_return_or_scrap_disposition",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued to WIP — preserved line for MIGO 262 return / scrap disposition instead of silent deletion",
                                    wo_id, c.qty_issued, c.unit, target_part
                                ),
                            }));
                            kept.push(c);
                        }
                    } else {
                        kept.push(c);
                    }
                }
                *components = kept;
            }
            "change_qty" | "update_qty" => {
                if let Some(q) = ch.qty_per {
                    let req_qty = q * order_qty;
                    for c in components.iter_mut().filter(|c| c.part_id.as_str() == target_part) {
                        if c.qty_issued > req_qty {
                            let over_issued = c.qty_issued - req_qty;
                            c.qty_required = c.qty_issued;
                            append_cutover_note(
                                &mut c.description,
                                &format!(
                                    "[ECO CUTOVER: MIGO 262 return of {} {} recommended — new required qty is {}]",
                                    over_issued, c.unit, req_qty
                                ),
                            );
                            warnings.push(json!({
                                "work_order_id": wo_id, "action": "change_qty", "part_id": target_part,
                                "qty_issued": c.qty_issued.to_string(),
                                "new_qty_required": req_qty.to_string(),
                                "over_issued_qty": over_issued.to_string(), "unit": c.unit,
                                "required_action": "migo_262_return_excess",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued (exceeds new requirement {}) — capped qty_required at issued qty",
                                    wo_id, c.qty_issued, c.unit, target_part, req_qty
                                ),
                            }));
                        } else {
                            c.qty_required = req_qty;
                        }
                        if let Some(u) = ch.unit { c.unit = u; }
                    }
                }
            }
            "replace_part" | "replace" => {
                if let Some(repl) = ch
                    .replacement_part_id
                    .as_ref()
                    .map(|p| p.as_str().trim())
                    .filter(|s| !s.is_empty())
                {
                    let repl_desc = item_name_by_id
                        .get(repl)
                        .cloned()
                        .unwrap_or_else(|| repl.to_string());
                    let mut additions: Vec<WorkOrderComponentRecord> = Vec::new();
                    for c in components.iter_mut().filter(|c| c.part_id.as_str() == target_part) {
                        if c.qty_issued > Decimal::ZERO {
                            // Preserve the issued old part line intact for WIP accounting and MIGO 262 returns.
                            let new_total_req = ch.qty_per.map(|q| q * order_qty).unwrap_or(c.qty_required);
                            let remaining_qty = if new_total_req > c.qty_issued {
                                new_total_req - c.qty_issued
                            } else {
                                new_total_req
                            };
                            let (issued_qty, line_unit) = (c.qty_issued, ch.unit.unwrap_or(c.unit));
                            c.qty_required = issued_qty;
                            append_cutover_note(
                                &mut c.description,
                                &format!("[ECO CUTOVER: MIGO 262 return / MRB disposition required — replaced by {repl}]"),
                            );
                            additions.push(WorkOrderComponentRecord {
                                part_id: PartId::new(repl),
                                description: repl_desc.clone(),
                                qty_required: remaining_qty,
                                qty_issued: Decimal::ZERO,
                                unit: line_unit,
                            });
                            warnings.push(json!({
                                "work_order_id": wo_id, "action": "replace_part",
                                "old_part_id": target_part, "replacement_part_id": repl,
                                "qty_issued": issued_qty.to_string(),
                                "remaining_qty_required": remaining_qty.to_string(),
                                "unit": line_unit,
                                "required_action": "migo_262_return_or_mrb_disposition",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued — preserved old line (capped at issued qty) and appended replacement '{}' for {} {}",
                                    wo_id, issued_qty, line_unit, target_part, repl, remaining_qty, line_unit
                                ),
                            }));
                        } else {
                            c.part_id = PartId::new(repl);
                            c.description = repl_desc.clone();
                            if let Some(q) = ch.qty_per { c.qty_required = q * order_qty; }
                            if let Some(u) = ch.unit { c.unit = u; }
                        }
                    }
                    for add_line in additions {
                        if let Some(existing_new) = components
                            .iter_mut()
                            .find(|c| c.part_id == add_line.part_id && c.qty_issued.is_zero())
                        {
                            existing_new.qty_required += add_line.qty_required;
                        } else {
                            components.push(add_line);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    warnings
}

fn select_single_bom_for_work_order<'a>(
    boms: &'a [BomRecord],
    wo: &WorkOrderRecord,
    eco: &EcoRecord,
    today: NaiveDate,
) -> Option<&'a BomRecord> {
    if let Some(ref bom_id) = wo.bom_id
        && let Some(found) = boms.iter().find(|b| b.id == *bom_id)
    {
        return Some(found);
    }

    let same_part_and_plant: Vec<&BomRecord> = boms
        .iter()
        .filter(|b| b.parent_item_id == wo.item_id && b.plant_id == wo.plant_id)
        .collect();
    let pool: Vec<&BomRecord> = if !same_part_and_plant.is_empty() {
        same_part_and_plant
    } else {
        boms.iter()
            .filter(|b| b.parent_item_id == wo.item_id)
            .collect()
    };
    if pool.is_empty() {
        return None;
    }

    let by_valid_from =
        |a: &&BomRecord, b: &&BomRecord| a.valid_from.cmp(&b.valid_from).then(a.id.cmp(&b.id));
    if let Some(found) = pool
        .iter()
        .copied()
        .filter(|b| b.revision == wo.revision)
        .max_by(by_valid_from)
    {
        return Some(found);
    }
    if let Some(found) = pool
        .iter()
        .copied()
        .filter(|b| b.revision == eco.from_rev)
        .max_by(by_valid_from)
    {
        return Some(found);
    }

    if let Some(found) = pool
        .iter()
        .copied()
        .filter(|b| {
            b.valid_from.is_none_or(|d| d <= today) && b.valid_to.is_none_or(|d| d >= today)
        })
        .max_by(|a, b| {
            a.valid_from
                .cmp(&b.valid_from)
                .then(a.revision.as_str().cmp(b.revision.as_str()))
                .then(a.id.cmp(&b.id))
        })
    {
        return Some(found);
    }

    pool.into_iter().max_by(|a, b| {
        a.revision
            .as_str()
            .cmp(b.revision.as_str())
            .then(a.id.cmp(&b.id))
    })
}

fn merge_ops_issued_into_wo_components(
    components: &mut Vec<WorkOrderComponentRecord>,
    ops_wo: Option<&WorkOrder>,
    item_name_by_id: &BTreeMap<String, String>,
) {
    let Some(ops_wo) = ops_wo else {
        return;
    };
    let mut ops_by_part: BTreeMap<String, (Decimal, Decimal, Unit)> = BTreeMap::new();
    for r in &ops_wo.reservations {
        let entry = ops_by_part
            .entry(r.part_id.as_str().to_string())
            .or_insert((Decimal::ZERO, Decimal::ZERO, r.required_qty.unit));
        entry.0 += r.issued_qty.max(Decimal::ZERO);
        entry.1 += r.required_qty.value.max(Decimal::ZERO);
    }
    let components_started_empty = components.is_empty();
    for (part_id, (ops_issued, ops_required, ops_unit)) in ops_by_part {
        let existing_indices: Vec<usize> = components
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c.part_id.as_str() == part_id).then_some(i))
            .collect();
        if let Some(&first_idx) = existing_indices.first() {
            let existing_issued: Decimal = existing_indices
                .iter()
                .map(|&i| components[i].qty_issued)
                .sum();
            if ops_issued > existing_issued {
                components[first_idx].qty_issued += ops_issued - existing_issued;
            }
            let eff_issued = components[first_idx].qty_issued;
            if components[first_idx].qty_required < eff_issued {
                components[first_idx].qty_required = eff_issued;
            }
        } else if ops_issued > Decimal::ZERO
            || (components_started_empty && ops_required > Decimal::ZERO)
        {
            let desc = item_name_by_id
                .get(&part_id)
                .cloned()
                .unwrap_or_else(|| part_id.clone());
            components.push(WorkOrderComponentRecord {
                part_id: PartId::new(&part_id),
                description: desc,
                qty_required: ops_required.max(ops_issued),
                qty_issued: ops_issued,
                unit: ops_unit,
            });
        }
    }
}

/// Pushes an approved or implemented ECO's BOM redlines onto open work orders while protecting
/// already-issued WIP quantities with cutover warnings.
pub fn push_work_orders(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: PushWorkOrdersEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    if caller.is_agent {
        return Err(EcmServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    Authorizer::check_any(caller.actor, PERMS_PUSH_WORK_ORDERS, &company, None).map_err(|_| {
        EcmServiceError::Forbidden(
            "pushing ECO BOM changes to work orders requires ApproveEco or ReleaseProduction permission"
                .into(),
        )
    })?;

    if req.work_order_ids.is_empty() {
        return Err(EcmServiceError::Validation(
            "work_order_ids must specify at least one open work order".into(),
        ));
    }

    let eco = find_company_eco(db, &company, eco_id)?;
    if !matches!(
        eco.status.trim().to_ascii_lowercase().as_str(),
        "approved" | "implemented"
    ) {
        return Err(EcmServiceError::Validation(format!(
            "Only approved or implemented ECOs can be pushed to open work orders (ECO '{}' is currently '{}')",
            eco.eco_id, eco.status
        )));
    }

    let items = list_all_master::<ItemRecord>(db, &company)?;
    let item_name_by_id: BTreeMap<String, String> = items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.name.clone()))
        .collect();
    let item_cost_by_id: BTreeMap<String, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();
    let boms = list_all_master::<BomRecord>(db, &company)?;
    let today = Utc::now().date_naive();
    let mut ops = OpsEngine::new("ecm-push-wo");
    ops.replay_orders_from_store(db, Some(&company))?;

    let mut updated_ids = Vec::new();
    let mut skipped_ids = Vec::new();
    let mut mutated_wos: Vec<WorkOrderRecord> = Vec::new();
    let mut wip_cutover_warnings: Vec<Value> = Vec::new();

    let tx_outcome: EcmServiceResult<()> = db.with_writer_tx(|tx| {
        let mut seen_wo_ids: BTreeSet<String> = BTreeSet::new();
        let mut eligible_wos = Vec::new();
        for raw_wo_id in &req.work_order_ids {
            let wo_id = raw_wo_id.trim();
            if wo_id.is_empty() || !seen_wo_ids.insert(wo_id.to_string()) {
                continue;
            }
            let Some(stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)? else {
                skipped_ids.push(wo_id.to_string());
                continue;
            };
            if stored.data.company != company {
                skipped_ids.push(wo_id.to_string());
                continue;
            }
            let wo_plant = PlantId::new(stored.data.plant_id.as_str().trim());
            if Authorizer::check_any(
                caller.actor,
                PERMS_PUSH_WORK_ORDERS,
                &company,
                Some(&wo_plant),
            )
            .is_err()
            {
                return Ok(Err(EcmServiceError::Forbidden(format!(
                    "pushing ECO BOM changes to work order '{wo_id}' requires plant access for '{}'",
                    wo_plant.as_str()
                ))));
            }
            if stored.data.item_id != eco.part_id {
                return Ok(Err(EcmServiceError::Validation(format!(
                    "work order '{wo_id}' builds part '{}' and does not match ECO '{}' part '{}'",
                    stored.data.item_id.as_str(),
                    eco.eco_id,
                    eco.part_id.as_str()
                ))));
            }
            let ops_wo = ops.work_order(&WorkOrderId::new(wo_id));
            let ops_closed = ops_wo.is_some_and(|o| {
                matches!(
                    o.status,
                    bomcad_ops::WorkOrderStatus::Completed | bomcad_ops::WorkOrderStatus::Closed
                )
            });
            if ops_closed || is_closed_master_wo(stored.data.status) {
                skipped_ids.push(wo_id.to_string());
                continue;
            }
            eligible_wos.push((wo_id.to_string(), stored));
        }

        for (wo_id, mut stored) in eligible_wos {
            let ops_wo = ops.work_order(&WorkOrderId::new(&wo_id));
            let order_qty = stored.data.qty_ordered.max(Decimal::ONE);
            if stored.data.components.is_empty()
                && let Some(matched_bom) =
                    select_single_bom_for_work_order(&boms, &stored.data, &eco, today)
            {
                let active: Vec<&BomLineRecord> = matched_bom
                    .lines
                    .iter()
                    .filter(|l| {
                        l.effective_from.is_none_or(|d| d <= today)
                            && l.effective_to.is_none_or(|d| d >= today)
                    })
                    .collect();
                let seed_lines = if active.is_empty() {
                    matched_bom.lines.iter().collect()
                } else {
                    active
                };
                let base_qty = if matched_bom.base_qty > Decimal::ZERO {
                    matched_bom.base_qty
                } else {
                    Decimal::ONE
                };
                for bl in seed_lines {
                    let cid = bl.component_item_id.as_str();
                    let desc = item_name_by_id
                        .get(cid)
                        .cloned()
                        .unwrap_or_else(|| cid.to_string());
                    let qty_required = if base_qty == Decimal::ONE {
                        bl.qty_per * order_qty
                    } else {
                        ((bl.qty_per * order_qty) / base_qty).round_dp(6)
                    };
                    stored.data.components.push(WorkOrderComponentRecord {
                        part_id: bl.component_item_id.clone(),
                        description: desc,
                        qty_required,
                        qty_issued: Decimal::ZERO,
                        unit: bl.unit,
                    });
                }
            }
            merge_ops_issued_into_wo_components(
                &mut stored.data.components,
                ops_wo,
                &item_name_by_id,
            );
            wip_cutover_warnings.extend(apply_eco_bom_redlines_to_wo_components(
                &wo_id,
                &mut stored.data.components,
                &eco.bom_changes,
                order_qty,
                &item_name_by_id,
            ));
            stored.data.revision = eco.to_rev.clone();
            let _ = MasterStore::update(tx, &stored.data, stored.version)?;
            mutated_wos.push(stored.data);
            updated_ids.push(wo_id);
        }
        Ok(Ok(()))
    })?;
    tx_outcome?;

    let mut events_to_append: Vec<EventEnvelope> = Vec::with_capacity(mutated_wos.len() + 1);
    let mut notify_events: Vec<Value> = Vec::with_capacity(mutated_wos.len() + 1);
    for wo in &mutated_wos {
        let components_payload: Vec<Value> = wo
            .components
            .iter()
            .map(|c| {
                let std_cost = item_cost_by_id
                    .get(c.part_id.as_str())
                    .copied()
                    .filter(|v| *v > Decimal::ZERO)
                    .map(|v| v.to_string());
                json!({
                    "part_id": c.part_id,
                    "description": c.description,
                    "qty_required": c.qty_required.to_string(),
                    "qty_issued": c.qty_issued.to_string(),
                    "unit": c.unit,
                    "unit_standard_cost": std_cost,
                })
            })
            .collect();
        events_to_append.push(EventEnvelope::new(
            company.clone(),
            Some(wo.plant_id.clone()),
            &caller.actor.id,
            ECM_WRITER_ID,
            "wo",
            &wo.id,
            "wo.components_updated",
            json!({
                "work_order_id": wo.id,
                "eco_id": eco_id,
                "priority": wo.priority,
                "is_rush": wo.is_rush,
                "components_replaced": true,
                "component_count": wo.components.len(),
                "components": components_payload,
            }),
        ));
        notify_events.push(json!({
            "kind": "wo.components_updated",
            "company": company.as_str(),
            "work_order_id": wo.id,
            "eco_id": eco_id,
            "actor": caller.actor.id,
        }));
    }

    let push_payload = json!({
        "eco_id": eco_id,
        "updated_work_order_ids": updated_ids,
        "skipped_work_order_ids": skipped_ids,
        "wip_cutover_warnings": wip_cutover_warnings,
    });
    events_to_append.push(EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.work_orders_pushed",
        push_payload.clone(),
    ));
    db.append(&events_to_append)?;

    notify_events.push(json!({
        "kind": "eco.work_orders_pushed",
        "company": company.as_str(),
        "eco_id": eco_id,
        "updated_count": updated_ids.len(),
        "actor": caller.user_id,
    }));

    let mut response = push_payload;
    if let Some(obj) = response.as_object_mut() {
        obj.insert("updated_count".into(), json!(updated_ids.len()));
    }
    Ok(EcmOutcome::with_events(response, notify_events))
}

fn is_closed_master_wo(status: MasterWorkOrderStatus) -> bool {
    matches!(
        status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    )
}

fn next_versioned_entity_id<T: MasterEntity>(
    tx: &rusqlite::Connection,
    prefix: &str,
    part_id: &PartId,
    to_rev: &Revision,
) -> ErpResult<String> {
    let base = format!("{prefix}-{}-REV-{}", part_id.as_str(), to_rev.as_str());
    let mut id = base.clone();
    let mut suffix = 2u32;
    while MasterStore::get::<T>(tx, &id)?.is_some() {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    Ok(id)
}

fn is_file_attached_to_eco(f: &TenantFileRow, eco: &EcoRecord) -> bool {
    f.eco_id.as_deref() == Some(eco.eco_id.as_str())
        || (f
            .linked_entity_kind
            .as_deref()
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("eco"))
            && f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str()))
}

fn is_file_tagged_for_to_rev(f: &TenantFileRow, eco: &EcoRecord) -> bool {
    f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
        && f.revision.as_deref().map(str::trim).is_some_and(|r| {
            !r.is_empty()
                && r.eq_ignore_ascii_case(eco.to_rev.as_str())
                && !r.eq_ignore_ascii_case(eco.from_rev.as_str())
        })
}

fn normalize_plant_id(plant: &PlantId) -> Option<PlantId> {
    let trimmed = plant.as_str().trim();
    (!trimmed.is_empty()).then(|| PlantId::new(trimmed))
}

struct PlantDemandScope {
    primary_plant: PlantId,
    target_plants: BTreeSet<PlantId>,
    wo_qty_by_plant: BTreeMap<PlantId, Decimal>,
    po_qty_by_plant_part: BTreeMap<(PlantId, String), Decimal>,
}

fn resolve_plant_demand_scope(
    db: &TenantDb,
    company: &CompanyCode,
    source_boms: &[&BomRecord],
    open_parent_wo_qty_by_plant: BTreeMap<Option<PlantId>, Decimal>,
    obsolete_po_open_qty_by_plant_part: BTreeMap<(Option<PlantId>, String), Decimal>,
    obsolete_po_replaced_plants: &BTreeSet<PlantId>,
) -> EcmServiceResult<PlantDemandScope> {
    let mut target_plants: BTreeSet<PlantId> = source_boms
        .iter()
        .filter_map(|b| normalize_plant_id(&b.plant_id))
        .chain(open_parent_wo_qty_by_plant.keys().flatten().cloned())
        .chain(obsolete_po_replaced_plants.iter().cloned())
        .collect();
    let has_unplanted = open_parent_wo_qty_by_plant.contains_key(&None)
        || obsolete_po_open_qty_by_plant_part.keys().any(|(p, _)| p.is_none());
    let fallback = if target_plants.is_empty() || (has_unplanted && target_plants.len() > 1) {
        let default_plant = resolve_default_plant(db, company, None)?;
        target_plants.insert(default_plant.clone());
        Some(default_plant)
    } else {
        None
    };
    let primary_plant = target_plants
        .iter()
        .next()
        .cloned()
        .ok_or_else(|| EcmServiceError::Internal("no target plant resolved".into()))?;
    let unplanted_target = fallback.unwrap_or_else(|| primary_plant.clone());
    let mut wo_qty_by_plant: BTreeMap<PlantId, Decimal> = BTreeMap::new();
    for (plant_opt, qty) in open_parent_wo_qty_by_plant {
        *wo_qty_by_plant
            .entry(plant_opt.unwrap_or_else(|| unplanted_target.clone()))
            .or_insert(Decimal::ZERO) += qty;
    }
    let mut po_qty_by_plant_part: BTreeMap<(PlantId, String), Decimal> = BTreeMap::new();
    for ((plant_opt, part), qty) in obsolete_po_open_qty_by_plant_part {
        *po_qty_by_plant_part
            .entry((plant_opt.unwrap_or_else(|| unplanted_target.clone()), part))
            .or_insert(Decimal::ZERO) += qty;
    }
    Ok(PlantDemandScope {
        primary_plant,
        target_plants,
        wo_qty_by_plant,
        po_qty_by_plant_part,
    })
}

struct PlantPrSourcing {
    preferred_vendor_id: Option<VendorId>,
    buyer: Option<String>,
    estimated_unit_cost: Option<Decimal>,
    currency: String,
    lead_time_days: Option<u32>,
}

fn resolve_plant_pr_sourcing(
    item_opt: Option<&ItemRecord>,
    pr_plant: &PlantId,
    demand_qty: Decimal,
    company_currency: Currency,
) -> PlantPrSourcing {
    let plant_mrp = item_opt.and_then(|i| i.plant_mrp.get(pr_plant.as_str()));
    let non_empty_vendor = |v: &VendorId| !v.as_str().trim().is_empty();
    let preferred_vendor_id = plant_mrp
        .and_then(|m| m.preferred_vendor_id.clone())
        .filter(non_empty_vendor)
        .or_else(|| {
            item_opt.and_then(|i| {
                i.plant_mrp
                    .values()
                    .find_map(|m| m.preferred_vendor_id.clone().filter(non_empty_vendor))
            })
        });
    let non_empty_str = |s: &String| !s.trim().is_empty();
    let buyer = plant_mrp
        .and_then(|m| m.purchasing_group.clone())
        .filter(non_empty_str)
        .or_else(|| item_opt.and_then(|i| i.purchasing_group.clone()).filter(non_empty_str));
    let best_break = plant_mrp.and_then(|m| {
        m.pir_price_breaks
            .iter()
            .filter(|b| b.min_qty <= demand_qty && b.unit_price_6dp > Decimal::ZERO)
            .max_by(|a, b| a.min_qty.cmp(&b.min_qty))
    });
    let estimated_unit_cost = best_break
        .map(|b| b.unit_price_6dp)
        .or_else(|| item_opt.map(|i| i.standard_unit_cost_6dp).filter(|c| *c > Decimal::ZERO));
    let currency = best_break.map(|b| b.currency).unwrap_or(company_currency).as_str().to_string();
    let lead_time_days = best_break
        .and_then(|b| b.lead_time_days)
        .or_else(|| {
            plant_mrp.map(|m| {
                m.planned_delivery_days
                    .or(m.in_house_production_days)
                    .unwrap_or(0)
                    .max(m.lead_time_days)
                    .saturating_add(m.gr_processing_days)
            })
        })
        .filter(|&d| d > 0);
    PlantPrSourcing {
        preferred_vendor_id,
        buyer,
        estimated_unit_cost,
        currency,
        lead_time_days,
    }
}

fn should_link_released_file_to_part(row: &TenantFileRow, eco: &EcoRecord) -> bool {
    let linked_kind = row
        .linked_entity_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let linked_id = row
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (linked_kind, linked_id) {
        (_, None) => true,
        (None, Some(id)) => {
            id.eq_ignore_ascii_case(&eco.eco_id) || id.eq_ignore_ascii_case(eco.part_id.as_str())
        }
        (Some(k), Some(_)) if k.eq_ignore_ascii_case("eco") => true,
        (_, Some(id)) if id.eq_ignore_ascii_case(&eco.eco_id) => true,
        _ => false,
    }
}

/// Atomically implements an approved ECO: computes blast radius, places optional MES stop-work
/// holds, versions BOMs and routings without mutating prior revisions, stages replacement PRs,
/// transitions revised PDM vault files to released and superseded matching-kind files to obsolete.
pub fn implement_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: ImplementEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::ApproveEco)?;

    let mut eco = find_company_eco(db, &company, eco_id)?;

    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(EcmServiceError::conflict(format!(
            "ECO '{eco_id}' is already implemented"
        )));
    }
    if !eco.status.eq_ignore_ascii_case("approved") {
        return Err(EcmServiceError::Validation(format!(
            "ECO must be approved before implementation (ECO '{}' is currently '{}'). Please obtain Engineering approval first.",
            eco.eco_id, eco.status
        )));
    }

    let active_wf_imp = resolve_active_workflow_for_eco(db, &company, &eco, false)?;
    let checklist_imp = db.list_eco_checklist_items(&company, eco_id)?;
    enforce_checklist_linked_fit_rule_gates(
        db,
        &company,
        &eco,
        active_wf_imp.as_ref(),
        &checklist_imp,
    )?;
    enforce_eco_fit_rule_gates(db, &company, &eco)?;
    validate_eco_bom_changes(&req.bom_changes)?;
    validate_eco_routing_changes(&req.routing_changes)?;

    let effective_bom_changes: Vec<EcoBomChangeRecord> = if !req.bom_changes.is_empty() {
        req.bom_changes.clone()
    } else {
        eco.bom_changes.clone()
    };
    let effective_routing_changes: Vec<EcoRoutingChangeRecord> = if !req.routing_changes.is_empty()
    {
        req.routing_changes.clone()
    } else {
        eco.routing_changes.clone()
    };
    validate_eco_bom_changes(&effective_bom_changes)?;
    validate_eco_routing_changes(&effective_routing_changes)?;

    let place_mes_hold = req.place_mes_hold.unwrap_or(true);
    let bump_item_rev = req.bump_item_rev.unwrap_or(true);
    let process_kind = parse_process_kind(eco.process_kind.as_deref())?;
    let today = Utc::now().date_naive();
    let has_explicit_datuv = eco.effective_date.is_some();
    let effective_date = eco.effective_date.unwrap_or(today);

    let mut ops = OpsEngine::new("ecm-implement");
    ops.replay_orders_from_store(db, Some(&company))?;

    let master_wos = list_all_master::<WorkOrderRecord>(db, &company)?;
    let mut work_orders: Vec<WorkOrder> = ops.work_orders().values().cloned().collect();
    let mut seen_wo_ids: BTreeSet<WorkOrderId> = work_orders.iter().map(|w| w.id.clone()).collect();
    let currency = company_currency(db, &company)?;

    let purchase_orders = hydrate_open_purchase_orders(db, &company, currency, Vec::new())?;

    for mwo in &master_wos {
        let wid = WorkOrderId::new(&mwo.id);
        if seen_wo_ids.insert(wid.clone()) && !is_closed_master_wo(mwo.status) {
            work_orders.push(WorkOrder {
                id: wid,
                company: mwo.company.clone(),
                plant: mwo.plant_id.clone(),
                part_id: mwo.item_id.clone(),
                revision: mwo.revision.clone(),
                planned_qty: Qty::new(mwo.qty_ordered, Unit::Ea),
                completed_qty: mwo.qty_completed,
                scrapped_qty: mwo.qty_scrapped,
                status: bomcad_ops::WorkOrderStatus::Released,
                routing_id: bomcad_ops::RoutingId::new(
                    mwo.routing_id
                        .clone()
                        .unwrap_or_else(|| format!("RT-{}", mwo.item_id.as_str())),
                ),
                wbs_id: mwo.wbs_id.clone(),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Decimal::ZERO,
                planned_start: mwo.start_date,
                planned_due: mwo.due_date,
                actual_start: None,
                actual_finish: None,
                git_commit: mwo.cad_commit.clone(),
                reservations: Vec::new(),
                confirmations: Vec::new(),
                wip_material_cost: mwo.actual_material_cost,
                wip_labor_cost: mwo.actual_labor_cost,
                wip_machine_cost: mwo.actual_overhead_cost,
                wip_scrapped_cost: mwo.actual_scrap_cost,
                wip_completed_fg_cost: Decimal::ZERO,
                variance_posted: Decimal::ZERO,
                wip_functional_balance: mwo.actual_material_cost
                    + mwo.actual_labor_cost
                    + mwo.actual_overhead_cost,
            });
        }
    }

    let mut nc_programs: Vec<NcProgramRef> = Vec::new();
    let stored_nc_rows: Vec<(String, String, Option<String>)> = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT file_id, filename, linked_entity_id FROM tenant_files WHERE company = ?1",
            )?;
            let mapped = stmt.query_map(params![company.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            let out = mapped.flatten().collect();
            Ok(out)
        })
        .unwrap_or_default();
    for (fid, fname, linked_id) in stored_nc_rows {
        let lower = fname.to_ascii_lowercase();
        let is_nc = lower.ends_with(".nc") || lower.ends_with(".tap") || lower.ends_with(".gcode");
        if is_nc
            && (linked_id.as_deref() == Some(eco.part_id.as_str())
                || fname
                    .to_ascii_lowercase()
                    .contains(&eco.part_id.as_str().to_ascii_lowercase()))
        {
            nc_programs.push(NcProgramRef {
                program_id: fid,
                part_id: eco.part_id.clone(),
                revision: eco.from_rev.clone(),
                work_center_id: None,
                op_seq: eco.affected_op_seq,
                file_path: Some(fname),
            });
        }
    }
    let routings = list_all_master::<RoutingRecord>(db, &company)?;
    for rt in &routings {
        if rt.item_id == eco.part_id && rt.revision != eco.to_rev {
            for op in &rt.ops {
                if !op.is_outside_process {
                    nc_programs.push(NcProgramRef {
                        program_id: format!("NC-{}-OP{}", rt.id, op.op_seq),
                        part_id: rt.item_id.clone(),
                        revision: rt.revision.clone(),
                        work_center_id: Some(op.work_center_id.clone()),
                        op_seq: Some(op.op_seq),
                        file_path: None,
                    });
                }
            }
        }
    }

    let all_items = list_all_master::<ItemRecord>(db, &company)?;
    let cost_by_part: BTreeMap<String, Decimal> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();
    let boms = list_all_master::<BomRecord>(db, &company)?;
    let exact_from_boms: Vec<&BomRecord> = boms
        .iter()
        .filter(|b| {
            b.parent_item_id == eco.part_id
                && b.revision.as_str().eq_ignore_ascii_case(eco.from_rev.as_str())
        })
        .collect();
    let source_boms: Vec<&BomRecord> = if !exact_from_boms.is_empty() {
        exact_from_boms
    } else {
        select_active_bom_for_eco(&boms, &eco)
            .filter(|b| !b.revision.as_str().eq_ignore_ascii_case(eco.to_rev.as_str()))
            .into_iter()
            .collect()
    };

    let mut removed_or_replaced_parts: BTreeSet<String> = BTreeSet::new();
    let mut replaced_by_map: BTreeMap<String, String> = BTreeMap::new();
    let mut new_or_replacement_parts: Vec<(PartId, Decimal, Option<Unit>, Option<String>)> =
        Vec::new();
    for ch in &effective_bom_changes {
        let part_str = ch.part_id.as_str().trim();
        if part_str.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "remove" => {
                removed_or_replaced_parts.insert(part_str.to_string());
            }
            "replace_part" | "replace" => {
                removed_or_replaced_parts.insert(part_str.to_string());
                if let Some(ref repl) = ch.replacement_part_id
                    && !repl.as_str().trim().is_empty()
                {
                    let repl_str = repl.as_str().trim().to_string();
                    replaced_by_map.insert(part_str.to_string(), repl_str.clone());
                    new_or_replacement_parts.push((
                        PartId::new(repl_str),
                        ch.qty_per.unwrap_or(Decimal::ONE),
                        ch.unit,
                        Some(part_str.to_string()),
                    ));
                }
            }
            "add" => {
                new_or_replacement_parts.push((
                    PartId::new(part_str),
                    ch.qty_per.unwrap_or(Decimal::ONE),
                    ch.unit,
                    None,
                ));
            }
            _ => {}
        }
    }

    let mut obsolete_po_alerts: Vec<Value> = Vec::new();
    let mut obsolete_po_open_qty_by_plant_part: BTreeMap<(Option<PlantId>, String), Decimal> =
        BTreeMap::new();
    let mut obsolete_po_replaced_plants: BTreeSet<PlantId> = BTreeSet::new();
    if !removed_or_replaced_parts.is_empty() {
        let master_pos = list_all_master::<PurchaseOrderRecord>(db, &company)?;
        for po in &master_pos {
            if matches!(
                po.status,
                MasterPoStatus::Received | MasterPoStatus::Closed | MasterPoStatus::Cancelled
            ) {
                continue;
            }
            let po_plant = normalize_plant_id(&po.plant_id);
            for line in &po.lines {
                let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
                if open_qty > Decimal::ZERO
                    && removed_or_replaced_parts.contains(line.item_id.as_str())
                {
                    *obsolete_po_open_qty_by_plant_part
                        .entry((po_plant.clone(), line.item_id.as_str().to_string()))
                        .or_insert(Decimal::ZERO) += open_qty;
                    if replaced_by_map.contains_key(line.item_id.as_str())
                        && let Some(ref p) = po_plant
                    {
                        obsolete_po_replaced_plants.insert(p.clone());
                    }
                    let exposure_val = (open_qty * line.unit_cost).round_dp(2);
                    obsolete_po_alerts.push(json!({
                        "po_id": po.id,
                        "plant_id": po.plant_id.as_str(),
                        "vendor_id": po.vendor_id.as_str(),
                        "po_status": po.status.as_str(),
                        "line_no": line.line_no,
                        "part_id": line.item_id.as_str(),
                        "replacement_part_id": replaced_by_map.get(line.item_id.as_str()),
                        "open_qty": open_qty.to_string(),
                        "unit": line.unit,
                        "open_exposure_value": exposure_val.to_string(),
                        "currency": po.currency,
                        "action": "cancel_or_change_po",
                        "eco_id": eco.eco_id,
                    }));
                }
            }
        }
    }

    let mut wip_cutover_warnings: Vec<Value> = Vec::new();
    let mut open_parent_wo_qty_by_plant: BTreeMap<Option<PlantId>, Decimal> = BTreeMap::new();
    for wo in &master_wos {
        if is_closed_master_wo(wo.status) {
            continue;
        }
        if wo.item_id == eco.part_id {
            let open_qty = (wo.qty_ordered - wo.qty_completed).max(Decimal::ZERO);
            *open_parent_wo_qty_by_plant
                .entry(normalize_plant_id(&wo.plant_id))
                .or_insert(Decimal::ZERO) += open_qty;
            for comp in &wo.components {
                if comp.qty_issued > Decimal::ZERO
                    && removed_or_replaced_parts.contains(comp.part_id.as_str())
                {
                    let repl_opt = replaced_by_map.get(comp.part_id.as_str());
                    wip_cutover_warnings.push(json!({
                        "work_order_id": wo.id,
                        "part_id": comp.part_id.as_str(),
                        "replacement_part_id": repl_opt,
                        "qty_issued": comp.qty_issued.to_string(),
                        "unit": comp.unit,
                        "required_action": "migo_262_return_or_mrb_disposition",
                        "message": format!(
                            "Open WO '{}' already has {} {} of '{}' issued to WIP — requires MIGO 262 return or MRB disposition upon cutover",
                            wo.id, comp.qty_issued, comp.unit, comp.part_id.as_str()
                        ),
                    }));
                }
            }
        }
    }

    let plant_scope = resolve_plant_demand_scope(
        db,
        &company,
        &source_boms,
        open_parent_wo_qty_by_plant,
        obsolete_po_open_qty_by_plant_part,
        &obsolete_po_replaced_plants,
    )?;
    for target_plant in &plant_scope.target_plants {
        enforce_write(lc, &company, Some(target_plant), Permission::ApproveEco)?;
    }

    let existing_part_bom_lines: Vec<BomLineRecord> = select_active_bom_for_eco(&boms, &eco)
        .map(|b| b.lines.clone())
        .unwrap_or_default();
    let before_bom = build_revision_bom_lines(&existing_part_bom_lines, effective_date, &cost_by_part);
    let mut simulated_after_lines = existing_part_bom_lines.clone();
    if !effective_bom_changes.is_empty() {
        apply_eco_bom_changes_to_lines(
            &mut simulated_after_lines,
            &effective_bom_changes,
            effective_date,
            has_explicit_datuv,
        );
    }
    let after_bom = build_revision_bom_lines(&simulated_after_lines, effective_date, &cost_by_part);
    let before_unit_cost: Decimal = before_bom
        .iter()
        .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());
    let after_unit_cost: Decimal = after_bom
        .iter()
        .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());

    let stock_ledger = StockLedger::project(db, &company)?;
    let domain_eco = Eco {
        id: EcoId::new(&eco.eco_id),
        company: company.clone(),
        plant: plant_scope.primary_plant.clone(),
        part_id: eco.part_id.clone(),
        from_rev: eco.from_rev.clone(),
        to_rev: eco.to_rev.clone(),
        title: eco.title.clone(),
        description: eco.reason.clone().unwrap_or_else(|| eco.title.clone()),
        reason: EcoReason::DesignImprovement,
        interchangeability: Interchangeability::NonInterchangeable,
        status: EcoStatus::Approved,
        wbs_id: eco.wbs_id.clone(),
        effective_date,
        serial_from: None,
        git_commit: None,
        currency,
        before_bom,
        after_bom,
        before_unit_cost,
        after_unit_cost,
        before_scene: None,
        after_scene: None,
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: eco
            .drafted_by
            .clone()
            .unwrap_or_else(|| caller.actor.id.clone()),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: Some(caller.actor.id.clone()),
        approved_at: Some(Utc::now()),
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let before_scene_opt = eco
        .before_file_id
        .as_deref()
        .and_then(|fid| read_tenant_file_bytes(caller.host_roots, db, &company, fid).ok())
        .and_then(|(m, b)| load_scene_from_bytes(&b, &m.filename).ok());
    let after_scene_opt = eco
        .after_file_id
        .as_deref()
        .and_then(|fid| read_tenant_file_bytes(caller.host_roots, db, &company, fid).ok())
        .and_then(|(m, b)| load_scene_from_bytes(&b, &m.filename).ok());
    let blast_input = BlastRadiusInput {
        before_scene: before_scene_opt.as_ref(),
        after_scene: after_scene_opt.as_ref(),
        stock_ledger: &stock_ledger,
        purchase_orders: &purchase_orders,
        work_orders: &work_orders,
        options: BlastRadiusOptions {
            process_kind,
            affected_op_seq: eco.affected_op_seq,
            include_all_company_plants: plant_scope.target_plants.len() > 1,
            use_name_fallback_compare: true,
            ..BlastRadiusOptions::default()
        },
    };
    let blast_report = compute_blast_radius(&domain_eco, &blast_input)?;
    let impact = identify_subtractive_stop_work_and_stale_nc(&domain_eco, &blast_report, &nc_programs);

    let mut held_work_orders: Vec<String> = Vec::new();
    if place_mes_hold {
        for hold in &impact.stop_work_holds {
            enforce_write(lc, &company, Some(&hold.plant), Permission::ApproveEco)?;
        }
        for hold in &impact.stop_work_holds {
            let wo_id = &hold.work_order_id;
            if ops.work_order(wo_id).is_some() {
                let _ = ops.place_eco_hold(
                    db, caller.actor, wo_id, &eco.eco_id, &hold.reason, today, hold.nc_stale,
                );
            } else {
                let _ = db.append(&[EventEnvelope::new(
                    company.clone(), Some(hold.plant.clone()), &caller.actor.id, "ecm-implement",
                    "wo", wo_id.as_str(), "wo.eco_hold_placed",
                    json!({
                        "work_order_id": wo_id.as_str(), "eco_id": eco.eco_id,
                        "reason": hold.reason, "placed_date": today.to_string(),
                        "nc_stale": hold.nc_stale,
                    }),
                )]);
            }
            db.with_writer_tx(|tx| {
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id.as_str())? {
                    stored.data.status = MasterWorkOrderStatus::OnHold;
                    let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                }
                Ok(())
            })?;
            held_work_orders.push(wo_id.as_str().to_string());
        }
    }
    let stale_nc_programs: Vec<String> = impact.stale_nc_programs.iter().map(|p| p.program_id.clone()).collect();

    let item_by_id: BTreeMap<String, &ItemRecord> =
        all_items.iter().map(|i| (i.id.as_str().to_string(), i)).collect();
    let mut prs_to_create: Vec<(PurchaseRequisitionRecord, Option<u32>)> = Vec::new();
    let mut seen_pr_parts: BTreeSet<String> = BTreeSet::new();
    for (new_part_id, qty_per, unit_opt, old_part_opt) in &new_or_replacement_parts {
        let part_key = new_part_id.as_str().to_string();
        if !seen_pr_parts.insert(part_key.clone()) {
            continue;
        }
        let item_opt = item_by_id.get(&part_key).copied();
        if !item_opt.map(|i| matches!(i.kind, ItemKind::Purchased | ItemKind::RawBarStock)).unwrap_or(true) {
            continue;
        }
        let unit = unit_opt.or_else(|| item_opt.map(|i| i.base_unit)).unwrap_or(Unit::Ea);
        let desc = match old_part_opt {
            Some(old_p) => format!(
                "ECO {} replacement for {} ({} -> {})",
                eco.eco_id, old_p, eco.from_rev.as_str(), eco.to_rev.as_str()
            ),
            None => format!(
                "ECO {} newly added component ({} -> {})",
                eco.eco_id, eco.from_rev.as_str(), eco.to_rev.as_str()
            ),
        };
        for pr_plant in &plant_scope.target_plants {
            let from_wo = plant_scope.wo_qty_by_plant.get(pr_plant).copied().unwrap_or(Decimal::ZERO) * *qty_per;
            let from_po = old_part_opt
                .as_deref()
                .and_then(|old_p| plant_scope.po_qty_by_plant_part.get(&(pr_plant.clone(), old_p.to_string())).copied())
                .unwrap_or(Decimal::ZERO);
            let demand_qty = from_wo.max(from_po).max(*qty_per);
            if demand_qty <= Decimal::ZERO {
                continue;
            }
            let seq = db.next_sequence(&format!("PR-{}", company.as_str()))?;
            let pr_id = format!("PR-{}-{seq:04}", today.format("%Y"));
            let sourcing = resolve_plant_pr_sourcing(item_opt, pr_plant, demand_qty, currency);
            prs_to_create.push((
                PurchaseRequisitionRecord {
                    id: pr_id, company: company.clone(), plant_id: pr_plant.clone(),
                    item_id: new_part_id.clone(), qty: demand_qty, unit,
                    needed_date: effective_date,
                    source_planned_order_id: Some(format!("ECO:{}", eco.eco_id)),
                    preferred_vendor_id: sourcing.preferred_vendor_id, buyer: sourcing.buyer,
                    status: PurchaseRequisitionStatus::Open, converted_po_id: None,
                    item_category: "stock".to_string(), description: Some(desc.clone()),
                    expense_account: None, cost_center: None, work_order_id: None,
                    estimated_unit_cost: sourcing.estimated_unit_cost,
                    currency: Some(sourcing.currency),
                },
                sourcing.lead_time_days,
            ));
        }
    }

    let mut updated_item_rev: Option<String> = None;
    let mut bom_lines_before: usize = 0;
    let mut bom_lines_after: usize = 0;
    let mut boms_updated: usize = 0;
    let mut routings_updated: usize = 0;
    let mut created_bom_ids: Vec<String> = Vec::new();
    let mut superseded_bom_ids: Vec<String> = Vec::new();
    let mut created_routing_ids: Vec<String> = Vec::new();
    let mut superseded_routing_ids: Vec<String> = Vec::new();
    let mut staged_prs: Vec<Value> = Vec::new();

    let company_files = db.list_tenant_files(&company, None)?;
    let files_by_id: BTreeMap<&str, &TenantFileRow> = company_files
        .iter()
        .map(|f| (f.file_id.as_str(), f))
        .collect();
    let before_file_id_trimmed = eco
        .before_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut after_file_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ref fid) = eco.after_file_id {
        let trimmed = fid.trim();
        if !trimmed.is_empty()
            && before_file_id_trimmed.as_deref() != Some(trimmed)
            && files_by_id.get(trimmed).is_none_or(|row| {
                is_non_obsolete_file(row)
                    && !is_released_from_rev_file(row, eco.from_rev.as_str(), eco.to_rev.as_str())
            })
        {
            after_file_ids.insert(trimmed.to_string());
        }
    }
    for f in &company_files {
        if (is_file_attached_to_eco(f, &eco) || is_file_tagged_for_to_rev(f, &eco))
            && before_file_id_trimmed.as_deref() != Some(f.file_id.as_str())
            && !f.pdm_state.eq_ignore_ascii_case("obsolete")
            && !f.pdm_state.eq_ignore_ascii_case("released")
        {
            after_file_ids.insert(f.file_id.clone());
        }
    }

    let resolved_after_cad: Option<(String, String)> = if bump_item_rev {
        let explicit = eco
            .after_file_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|fid| files_by_id.get(fid).copied())
            .filter(|row| is_valid_eco_target_cad_file(row, &eco));
        let chosen = explicit
            .or_else(|| {
                after_file_ids
                    .iter()
                    .filter_map(|fid| files_by_id.get(fid.as_str()).copied())
                    .filter(|row| is_valid_eco_target_cad_file(row, &eco))
                    .max_by(|a, b| a.created_at.cmp(&b.created_at).then(a.file_id.cmp(&b.file_id)))
            })
            .or_else(|| {
                company_files
                    .iter()
                    .filter(|row| {
                        is_valid_eco_target_cad_file(row, &eco)
                            && row.pdm_state.trim().eq_ignore_ascii_case("released")
                            && (row.eco_id.as_deref() == Some(eco.eco_id.as_str())
                                || is_file_tagged_for_to_rev(row, &eco))
                    })
                    .max_by(|a, b| a.created_at.cmp(&b.created_at).then(a.file_id.cmp(&b.file_id)))
            });
        chosen.map(|r| (r.file_id.clone(), r.sha256.clone()))
    } else {
        None
    };

    let prev_day = effective_date.pred_opt().unwrap_or(effective_date);
    db.with_writer_tx(|tx| {
        if bump_item_rev
            && let Some(mut item_stored) =
                MasterStore::get::<ItemRecord>(tx, eco.part_id.as_str())?
        {
            if let Some((ref cad_fid, ref sha)) = resolved_after_cad {
                item_stored.data.cad_file = Some(cad_fid.clone());
                item_stored.data.cad_digest = Some(sha.clone());
            }
            item_stored.data.revision = Some(eco.to_rev.clone());
            let _ = MasterStore::update(tx, &item_stored.data, item_stored.version)?;
            updated_item_rev = Some(eco.to_rev.as_str().to_string());
        }

        let mut matched_any_bom = false;
        let should_version_bom = bump_item_rev || !effective_bom_changes.is_empty();
        for b in &source_boms {
            if let Some(mut stored) = MasterStore::get::<BomRecord>(tx, &b.id)? {
                matched_any_bom = true;
                bom_lines_before += stored.data.lines.len();
                if should_version_bom {
                    // Keep the prior revision immutable and close only its valid_to effectivity bound.
                    let mut new_lines = stored.data.lines.clone();
                    if !effective_bom_changes.is_empty() {
                        apply_eco_bom_changes_to_lines(
                            &mut new_lines,
                            &effective_bom_changes,
                            effective_date,
                            has_explicit_datuv,
                        );
                    }
                    if stored.data.valid_to.is_none() {
                        stored.data.valid_to = Some(prev_day);
                        let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                    }
                    superseded_bom_ids.push(stored.data.id.clone());

                    let new_bom_id =
                        next_versioned_entity_id::<BomRecord>(tx, "BOM", &eco.part_id, &eco.to_rev)?;
                    bom_lines_after += new_lines.len();
                    let new_bom = BomRecord {
                        id: new_bom_id.clone(),
                        company: stored.data.company.clone(),
                        plant_id: stored.data.plant_id.clone(),
                        parent_item_id: stored.data.parent_item_id.clone(),
                        revision: eco.to_rev.clone(),
                        alt_bom: stored.data.alt_bom.clone(),
                        valid_from: Some(effective_date),
                        valid_to: None,
                        base_qty: stored.data.base_qty,
                        lines: new_lines,
                    };
                    let _ = MasterStore::create(tx, &new_bom)?;
                    created_bom_ids.push(new_bom_id);
                    boms_updated += 1;
                } else {
                    bom_lines_after += stored.data.lines.len();
                }
            }
        }
        if !matched_any_bom && !effective_bom_changes.is_empty() {
            let mut lines = Vec::new();
            apply_eco_bom_changes_to_lines(
                &mut lines,
                &effective_bom_changes,
                effective_date,
                has_explicit_datuv,
            );
            if !lines.is_empty() {
                bom_lines_after = lines.len();
                let new_bom_id =
                    next_versioned_entity_id::<BomRecord>(tx, "BOM", &eco.part_id, &eco.to_rev)?;
                let new_bom = BomRecord {
                    id: new_bom_id.clone(),
                    company: company.clone(),
                    plant_id: plant_scope.primary_plant.clone(),
                    parent_item_id: eco.part_id.clone(),
                    revision: eco.to_rev.clone(),
                    alt_bom: "01".to_string(),
                    valid_from: Some(effective_date),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines,
                };
                let _ = MasterStore::create(tx, &new_bom)?;
                created_bom_ids.push(new_bom_id);
                boms_updated += 1;
            }
        }

        let exact_from_routings: Vec<&RoutingRecord> = routings
            .iter()
            .filter(|rt| {
                rt.item_id == eco.part_id
                    && rt.revision.as_str().eq_ignore_ascii_case(eco.from_rev.as_str())
            })
            .collect();
        let source_routings: Vec<&RoutingRecord> = if !exact_from_routings.is_empty() {
            exact_from_routings
        } else {
            routings
                .iter()
                .filter(|rt| {
                    rt.item_id == eco.part_id
                        && !rt.revision.as_str().eq_ignore_ascii_case(eco.to_rev.as_str())
                })
                .max_by(|a, b| {
                    a.revision
                        .as_str()
                        .cmp(b.revision.as_str())
                        .then(a.id.cmp(&b.id))
                })
                .into_iter()
                .collect()
        };

        let mut matched_any_routing = false;
        let should_version_routing = bump_item_rev || !effective_routing_changes.is_empty();
        for rt in source_routings {
            if let Some(stored) = MasterStore::get::<RoutingRecord>(tx, &rt.id)? {
                matched_any_routing = true;
                if should_version_routing {
                    let mut new_ops = stored.data.ops.clone();
                    if !effective_routing_changes.is_empty() {
                        apply_eco_routing_changes_to_ops(&mut new_ops, &effective_routing_changes);
                    }
                    superseded_routing_ids.push(stored.data.id.clone());

                    let new_rt_id = next_versioned_entity_id::<RoutingRecord>(
                        tx,
                        "RT",
                        &eco.part_id,
                        &eco.to_rev,
                    )?;
                    let new_rt = RoutingRecord {
                        id: new_rt_id.clone(),
                        company: stored.data.company.clone(),
                        plant_id: stored.data.plant_id.clone(),
                        item_id: stored.data.item_id.clone(),
                        revision: eco.to_rev.clone(),
                        ops: new_ops,
                    };
                    let _ = MasterStore::create(tx, &new_rt)?;
                    created_routing_ids.push(new_rt_id);
                    routings_updated += 1;
                }
            }
        }
        if !matched_any_routing && !effective_routing_changes.is_empty() {
            let mut ops = Vec::new();
            apply_eco_routing_changes_to_ops(&mut ops, &effective_routing_changes);
            if !ops.is_empty() {
                let new_rt_id = next_versioned_entity_id::<RoutingRecord>(
                    tx,
                    "RT",
                    &eco.part_id,
                    &eco.to_rev,
                )?;
                let new_rt = RoutingRecord {
                    id: new_rt_id.clone(),
                    company: company.clone(),
                    plant_id: plant_scope.primary_plant.clone(),
                    item_id: eco.part_id.clone(),
                    revision: eco.to_rev.clone(),
                    ops,
                };
                let _ = MasterStore::create(tx, &new_rt)?;
                created_routing_ids.push(new_rt_id);
                routings_updated += 1;
            }
        }

        for (pr, lead_time_days) in &prs_to_create {
            let _ = MasterStore::create(tx, pr)?;
            staged_prs.push(json!({
                "pr_id": pr.id, "plant_id": pr.plant_id.as_str(),
                "part_id": pr.item_id.as_str(), "qty": pr.qty.to_string(),
                "unit": pr.unit, "needed_date": pr.needed_date.to_string(),
                "preferred_vendor_id": pr.preferred_vendor_id.as_ref().map(|v| v.as_str()),
                "estimated_unit_cost": pr.estimated_unit_cost.map(|c| c.to_string()),
                "currency": pr.currency, "lead_time_days": lead_time_days,
                "status": pr.status.as_str(), "description": pr.description,
            }));
        }
        Ok(())
    })?;

    let mut replacement_kinds: BTreeSet<VaultFileKind> = BTreeSet::new();
    for fid in &after_file_ids {
        if let Some(row) = files_by_id.get(fid.as_str())
            && is_non_obsolete_file(row)
        {
            replacement_kinds.insert(classify_vault_file_kind(row));
        }
    }
    for f in &company_files {
        if is_non_obsolete_file(f) && is_file_tagged_for_to_rev(f, &eco) {
            replacement_kinds.insert(classify_vault_file_kind(f));
        }
    }

    let mut before_file_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ref fid) = eco.before_file_id {
        let trimmed = fid.trim();
        if !trimmed.is_empty()
            && !after_file_ids.contains(trimmed)
            && let Some(before_row) = files_by_id.get(trimmed)
            && replacement_kinds.contains(&classify_vault_file_kind(before_row))
        {
            before_file_ids.insert(trimmed.to_string());
        }
    }
    for f in &company_files {
        if after_file_ids.contains(&f.file_id)
            && let Some(ref sup) = f.supersedes_file_id
            && !after_file_ids.contains(sup)
            && let Some(sup_row) = files_by_id.get(sup.as_str())
            && classify_vault_file_kind(sup_row) == classify_vault_file_kind(f)
        {
            before_file_ids.insert(sup.clone());
        }
        if !after_file_ids.contains(&f.file_id)
            && f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
            && f.pdm_state.eq_ignore_ascii_case("released")
            && f.revision
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(eco.from_rev.as_str()))
            && replacement_kinds.contains(&classify_vault_file_kind(f))
        {
            before_file_ids.insert(f.file_id.clone());
        }
    }

    let mut released_file_ids: Vec<String> = Vec::new();
    let mut obsoleted_file_ids: Vec<String> = Vec::new();
    let mut pdm_audit_events: Vec<EventEnvelope> = Vec::new();

    let file_event = |fid: &str, payload: Value| {
        EventEnvelope::new(
            company.clone(), None, &caller.actor.id, ECM_WRITER_ID, "file", fid,
            "files.transitioned", payload,
        )
    };
    for fid in &after_file_ids {
        if let Ok(row) = load_tenant_file_row(db, &company, fid) {
            if !is_non_obsolete_file(&row)
                || before_file_id_trimmed.as_deref() == Some(row.file_id.as_str())
                || is_released_from_rev_file(&row, eco.from_rev.as_str(), eco.to_rev.as_str())
            {
                continue;
            }
            let prev_state = row.pdm_state.clone();
            let link_to_part = should_link_released_file_to_part(&row, &eco);
            if db
                .update_file_pdm_fields(fid, &FilePdmFieldsUpdate {
                    pdm_state: Some("released".to_string()),
                    revision: Some(Some(eco.to_rev.as_str().to_string())),
                    checked_out_by: Some(None), checked_out_at: Some(None),
                    eco_id: Some(Some(eco.eco_id.clone())),
                    linked_entity_kind: link_to_part.then(|| Some("item".to_string())),
                    linked_entity_id: link_to_part.then(|| Some(eco.part_id.as_str().to_string())),
                    ..Default::default()
                })?
                .is_some()
            {
                released_file_ids.push(fid.clone());
                pdm_audit_events.push(file_event(fid, json!({
                    "file_id": fid, "previous_state": prev_state, "pdm_state": "released",
                    "revision": eco.to_rev.as_str(), "eco_id": eco.eco_id,
                    "reason": "auto_released_on_eco_implement",
                })));
            }
        }
    }

    // Link pre-released target-revision files still pointing at the ECO to the released part.
    for f in &company_files {
        if after_file_ids.contains(&f.file_id)
            || before_file_id_trimmed.as_deref() == Some(f.file_id.as_str())
            || !f.pdm_state.eq_ignore_ascii_case("released")
            || is_released_from_rev_file(f, eco.from_rev.as_str(), eco.to_rev.as_str())
        {
            continue;
        }
        if is_file_attached_to_eco(f, &eco) && should_link_released_file_to_part(f, &eco) {
            let _ = db.update_file_pdm_fields(&f.file_id, &FilePdmFieldsUpdate {
                linked_entity_kind: Some(Some("item".to_string())),
                linked_entity_id: Some(Some(eco.part_id.as_str().to_string())),
                ..Default::default()
            })?;
        }
    }

    for fid in &before_file_ids {
        if let Ok(row) = load_tenant_file_row(db, &company, fid)
            && !row.pdm_state.eq_ignore_ascii_case("obsolete")
            && db
                .update_file_pdm_fields(fid, &FilePdmFieldsUpdate {
                    pdm_state: Some("obsolete".to_string()),
                    checked_out_by: Some(None), checked_out_at: Some(None),
                    ..Default::default()
                })?
                .is_some()
        {
            obsoleted_file_ids.push(fid.clone());
            pdm_audit_events.push(file_event(fid, json!({
                "file_id": fid, "previous_state": row.pdm_state, "pdm_state": "obsolete",
                "superseded_by_eco_id": eco.eco_id, "reason": "auto_obsoleted_on_eco_implement",
            })));
        }
    }

    eco.status = "implemented".to_string();
    eco.held_work_orders = held_work_orders.clone();
    eco.stale_nc_programs = stale_nc_programs.clone();
    eco.bom_changes = effective_bom_changes;
    eco.routing_changes = effective_routing_changes;

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let summary = json!({
        "held_work_orders": held_work_orders,
        "stale_nc_programs": stale_nc_programs,
        "updated_item_rev": updated_item_rev,
        "bom_lines_before": bom_lines_before,
        "bom_lines_after": bom_lines_after,
        "boms_updated": boms_updated,
        "routings_updated": routings_updated,
        "created_bom_ids": created_bom_ids,
        "superseded_bom_ids": superseded_bom_ids,
        "created_routing_ids": created_routing_ids,
        "superseded_routing_ids": superseded_routing_ids,
        "released_file_ids": released_file_ids,
        "obsoleted_file_ids": obsoleted_file_ids,
        "obsolete_po_alerts": obsolete_po_alerts,
        "staged_prs": staged_prs,
        "wip_cutover_warnings": wip_cutover_warnings,
        "effective_date": effective_date.to_string(),
    });
    let mut ev_payload = summary.clone();
    if let Some(obj) = ev_payload.as_object_mut() {
        obj.insert("eco_id".into(), json!(eco.eco_id));
        obj.insert("part_id".into(), json!(eco.part_id.as_str()));
        obj.insert("from_rev".into(), json!(eco.from_rev.as_str()));
        obj.insert("to_rev".into(), json!(eco.to_rev.as_str()));
    }
    let event_plant =
        (plant_scope.target_plants.len() == 1).then(|| plant_scope.primary_plant.clone());
    pdm_audit_events.push(EventEnvelope::new(
        company.clone(),
        event_plant,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        &eco.eco_id,
        "eco.implemented",
        ev_payload,
    ));
    db.append(&pdm_audit_events)?;

    let notify = json!({
        "kind": "eco.implemented",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "held_work_orders": held_work_orders,
        "stale_nc_programs": stale_nc_programs,
        "bom_lines_before": bom_lines_before,
        "bom_lines_after": bom_lines_after,
        "routings_updated": routings_updated,
        "released_file_ids": released_file_ids,
        "obsoleted_file_ids": obsoleted_file_ids,
        "obsolete_po_alerts_count": obsolete_po_alerts.len(),
        "staged_prs_count": staged_prs.len(),
        "actor": caller.actor.id,
    });
    let mut response = summary;
    if let Some(obj) = response.as_object_mut() {
        obj.insert("eco".into(), json!(eco));
        obj.insert("blast_radius".into(), json!(blast_report));
    }
    Ok(EcmOutcome::with_event(response, notify))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use bomcad_cad_bridge::service::CadHostRoots;
    use bomcad_erp_core::{Actor, Role};
    use bomcad_master::{PirBreak, PlantMrpSettings, PlantRecord, PostalAddress};

    use super::*;

    fn with_caller<T>(actor: &Actor, f: impl FnOnce(&EcmCaller<'_>) -> T) -> T {
        let dir = PathBuf::from("/tmp/bomcad-ecm-impl-test");
        let roots = CadHostRoots { tenant_dir: dir.clone(), tenants_dir: dir, workspace_root: None };
        let (names, resolver) = (BTreeMap::new(), |_: &str| None);
        let caller = EcmCaller {
            tenant: "test-co", user_id: actor.id.as_str(),
            display_name: actor.display_name.as_str(), actor, is_agent: false,
            is_local_owner: false, active_member_count: 2, host_roots: &roots,
            resolve_user: &resolver, member_names: &names,
        };
        f(&caller)
    }

    fn item_record(id: &str, kind: &str, cost: &str) -> ItemRecord {
        serde_json::from_value(json!({
            "id": id, "company": "US01", "sku": id, "name": id,
            "kind": kind, "base_unit": "ea", "standard_unit_cost_6dp": cost, "default_sell_price": "0",
        }))
        .expect("item record")
    }

    fn setup_multi_plant_db() -> (TenantDb, CompanyCode) {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        let mut bolt_m8 = item_record("BOLT-M8", "purchased", "1.100000");
        for (plant, vendor, buyer, price, ccy, lt) in [
            ("P100", "VEND-US", "BUY-US", "1.200000", Currency::USD, 5u32),
            ("P200", "VEND-DE", "BUY-DE", "1.850000", Currency::EUR, 12u32),
        ] {
            bolt_m8.plant_mrp.insert(plant.into(), PlantMrpSettings {
                lead_time_days: lt,
                preferred_vendor_id: Some(VendorId::new(vendor)),
                purchasing_group: Some(buyer.into()),
                pir_price_breaks: vec![PirBreak {
                    min_qty: Decimal::ONE, unit_price_6dp: price.parse().unwrap(),
                    currency: ccy, lead_time_days: Some(lt),
                }],
                ..Default::default()
            });
        }
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            for (id, name, cc) in [("P200", "Stuttgart", "DE"), ("P100", "Austin", "US")] {
                MasterStore::create(tx, &PlantRecord {
                    plant_id: PlantId::new(id), company: company.clone(), name: name.into(),
                    address: PostalAddress::default(), country_iso2: cc.into(),
                    timezone: "UTC".into(), calendar_code: "STD".into(),
                })?;
            }
            MasterStore::create(tx, &item_record("ASM-BRK", "manufactured", "50.000000"))?;
            MasterStore::create(tx, &item_record("BOLT-M6", "purchased", "0.800000"))?;
            MasterStore::create(tx, &bolt_m8)?;
            Ok(())
        })
        .expect("seed plants and items");
        (db, company)
    }

    fn seed_bom(db: &TenantDb, id: &str, plant: &str, parent: &str) {
        let bom: BomRecord = serde_json::from_value(json!({
            "id": id, "company": "US01", "plant_id": plant, "parent_item_id": parent,
            "revision": "A", "base_qty": "1",
            "lines": [{ "component_item_id": "BOLT-M6", "qty_per": "4", "unit": "ea" }],
        }))
        .expect("bom");
        db.with_writer_tx(|tx| MasterStore::create(tx, &bom).map(|_| ())).expect("seed bom");
    }

    fn seed_wo(db: &TenantDb, id: &str, plant: &str, item: &str, qty: &str) {
        let wo: WorkOrderRecord = serde_json::from_value(json!({
            "id": id, "company": "US01", "plant_id": plant, "item_id": item, "revision": "A",
            "qty_ordered": qty, "start_date": "2026-06-01", "due_date": "2026-06-15", "status": "released",
        }))
        .expect("wo");
        db.with_writer_tx(|tx| MasterStore::create(tx, &wo).map(|_| ())).expect("seed wo");
    }

    fn seed_eco(db: &TenantDb, eco_id: &str, part_id: &str, qty_per: &str) {
        let eco: EcoRecord = serde_json::from_value(json!({
            "eco_id": eco_id, "company": "US01", "part_id": part_id, "from_rev": "A", "to_rev": "B",
            "title": "Upgrade fastener", "status": "approved",
            "bom_changes": [{
                "action": "replace_part", "part_id": "BOLT-M6",
                "replacement_part_id": "BOLT-M8", "qty_per": qty_per, "unit": "ea",
            }],
        }))
        .expect("eco");
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco)).expect("seed eco");
    }

    fn run_implement(db: &TenantDb, actor: &Actor, eco_id: &str) -> EcmServiceResult<EcmOutcome> {
        with_caller(actor, |caller| {
            implement_eco(db, caller, eco_id, ImplementEcoRequest {
                company: Some("US01".into()), place_mes_hold: Some(false), ..Default::default()
            })
        })
    }

    fn run_push(db: &TenantDb, actor: &Actor, eco_id: &str, ids: &[&str]) -> EcmServiceResult<EcmOutcome> {
        with_caller(actor, |caller| {
            push_work_orders(db, caller, eco_id, PushWorkOrdersEcoRequest {
                company: Some("US01".into()),
                work_order_ids: ids.iter().map(|s| (*s).to_string()).collect(),
            })
        })
    }

    #[test]
    fn implement_eco_routes_pr_to_affected_non_default_plant() {
        let (db, company) = setup_multi_plant_db();
        seed_bom(&db, "BOM-DE-A", "P200", "ASM-BRK");
        seed_wo(&db, "WO-DE-01", "P200", "ASM-BRK", "10");
        seed_eco(&db, "ECO-DE-1", "ASM-BRK", "4");
        let actor = Actor {
            id: "eng-de".into(), display_name: "Lukas Engineer".into(),
            roles: vec![Role::Engineer], allowed_companies: vec![company.clone()],
            allowed_plants: vec![PlantId::new("P200")],
        };
        let out = run_implement(&db, &actor, "ECO-DE-1").expect("implement ECO in P200");
        let prs = list_all_master::<PurchaseRequisitionRecord>(&db, &company).expect("list prs");
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[0].plant_id, PlantId::new("P200"));
        assert_eq!(prs[0].qty, Decimal::from(40));
        assert_eq!(prs[0].preferred_vendor_id, Some(VendorId::new("VEND-DE")));
        assert_eq!(prs[0].buyer.as_deref(), Some("BUY-DE"));
        assert_eq!(prs[0].estimated_unit_cost, Some("1.850000".parse().unwrap()));
        assert_eq!(prs[0].currency.as_deref(), Some("EUR"));
        let staged = out.data["staged_prs"].as_array().expect("staged_prs array");
        assert_eq!((staged.len(), &staged[0]["plant_id"], &staged[0]["lead_time_days"]),
            (1, &json!("P200"), &json!(12)));
    }

    #[test]
    fn implement_eco_stages_separate_prs_across_plants_and_defaults_when_unplanted() {
        let (db, company) = setup_multi_plant_db();
        seed_bom(&db, "BOM-US-A", "P100", "ASM-BRK");
        seed_bom(&db, "BOM-DE-A", "P200", "ASM-BRK");
        seed_wo(&db, "WO-US-01", "P100", "ASM-BRK", "5");
        seed_wo(&db, "WO-DE-01", "P200", "ASM-BRK", "12");
        seed_eco(&db, "ECO-MULTI-1", "ASM-BRK", "2");
        let actor = Actor {
            id: "eng-all".into(), display_name: "Global Engineer".into(),
            roles: vec![Role::Engineer], allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let out = run_implement(&db, &actor, "ECO-MULTI-1").expect("implement multi-plant ECO");
        let prs = list_all_master::<PurchaseRequisitionRecord>(&db, &company).expect("list prs");
        assert_eq!(prs.len(), 2);
        let us_pr = prs.iter().find(|p| p.plant_id == PlantId::new("P100")).expect("P100 PR");
        let de_pr = prs.iter().find(|p| p.plant_id == PlantId::new("P200")).expect("P200 PR");
        assert_eq!((us_pr.qty, us_pr.preferred_vendor_id.as_ref(), us_pr.currency.as_deref()),
            (Decimal::from(10), Some(&VendorId::new("VEND-US")), Some("USD")));
        assert_eq!((de_pr.qty, de_pr.preferred_vendor_id.as_ref(), de_pr.currency.as_deref()),
            (Decimal::from(24), Some(&VendorId::new("VEND-DE")), Some("EUR")));
        assert_eq!(out.data["staged_prs"].as_array().unwrap().len(), 2);

        seed_eco(&db, "ECO-FALLBACK-1", "UNPLANTED-ASM", "3");
        let fb = run_implement(&db, &actor, "ECO-FALLBACK-1").expect("implement unplanted ECO");
        let fb_prs = fb.data["staged_prs"].as_array().expect("fallback staged_prs");
        assert_eq!((fb_prs.len(), &fb_prs[0]["plant_id"], &fb_prs[0]["qty"]), (1, &json!("P100"), &json!("3")));
    }

    #[test]
    fn push_work_orders_validates_part_and_plant_scope() {
        let (db, company) = setup_multi_plant_db();
        seed_bom(&db, "BOM-US-A", "P100", "ASM-BRK");
        seed_bom(&db, "BOM-DE-A", "P200", "ASM-BRK");
        seed_wo(&db, "WO-US-MATCH", "P100", "ASM-BRK", "5");
        seed_wo(&db, "WO-US-OTHER", "P100", "MOTOR-99", "3");
        seed_wo(&db, "WO-DE-MATCH", "P200", "ASM-BRK", "8");
        seed_eco(&db, "ECO-PUSH-1", "ASM-BRK", "4");
        let us_planner = Actor {
            id: "pl-us".into(), display_name: "US Planner".into(), roles: vec![Role::Planner],
            allowed_companies: vec![company.clone()], allowed_plants: vec![PlantId::new("P100")],
        };
        let all_planner = Actor { allowed_plants: vec![], ..us_planner.clone() };

        assert!(matches!(
            run_push(&db, &us_planner, "ECO-PUSH-1", &["WO-US-MATCH", "WO-US-OTHER"]),
            Err(EcmServiceError::Validation(_))
        ));
        assert!(matches!(
            run_push(&db, &us_planner, "ECO-PUSH-1", &["WO-US-MATCH", "WO-DE-MATCH"]),
            Err(EcmServiceError::Forbidden(_))
        ));
        let read_wo = |id: &str| {
            db.with_reader(|c| MasterStore::get::<WorkOrderRecord>(c, id)).unwrap().unwrap().data
        };
        assert_eq!((read_wo("WO-US-MATCH").revision, read_wo("WO-DE-MATCH").revision),
            (Revision::new("A"), Revision::new("A")));

        let ok_us = run_push(&db, &us_planner, "ECO-PUSH-1", &["WO-US-MATCH"]).expect("P100 push");
        assert_eq!(ok_us.data["updated_count"], 1);
        let updated_us = read_wo("WO-US-MATCH");
        assert_eq!(updated_us.revision, Revision::new("B"));
        assert!(updated_us.components.iter().any(|c| c.part_id == PartId::new("BOLT-M8")));

        let ok_de = run_push(&db, &all_planner, "ECO-PUSH-1", &["WO-DE-MATCH"]).expect("P200 push");
        assert_eq!(ok_de.data["updated_count"], 1);
        assert_eq!(read_wo("WO-DE-MATCH").revision, Revision::new("B"));
    }
}
