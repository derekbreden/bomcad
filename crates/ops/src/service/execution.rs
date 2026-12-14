//! Shop-floor work-order execution: kitting, remnant returns, outside processing,
//! operation confirmations, completion, rescheduling, cancellation, and scrap-remake.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    EventFilter, EventStore, JournalEntry, LotId, PartId, Permission, Qty, StorageLocation, Unit,
};
use bomcad_ledger::inventory_service::{
    FlexDec, append_journal_entries_to_db, build_tenant_ledger_policy, enforce_write,
    enforce_write_any, parse_date_opt, resolve_company_code,
};
use bomcad_ledger::{
    InventoryClass, LedgerService, MovementRequest, MovementType, RemnantService,
    ReturnRemnantRequest, StockBucket,
};
use bomcad_master::{
    ItemRecord, MasterStore, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::engine::CompleteOrderInput;
use crate::service::hydration::{
    ensure_wo_in_ops, hydrate_ops_engine, lookup_wo_scope_readonly, sync_wo_to_master,
};
use crate::service::{
    OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult, PERMS_WO_PLAN_OR_RELEASE,
};
use crate::work_order::{
    KitIssueLine, OperationConfirmationInput, OutsideProcessReceiptInput, OutsideProcessSendInput,
    RemnantReturnInput, ScrapAndRemakeInput, WorkOrderId, WorkOrderStatus as OpsWorkOrderStatus,
};

fn default_sloc() -> String {
    "MAIN".to_string()
}

#[derive(Debug, Deserialize)]
pub struct KitLineInput {
    #[serde(alias = "part_id")]
    pub item_id: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub unit_cost: Option<FlexDec>,
}

#[derive(Debug, Default, Deserialize)]
pub struct KitWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default = "default_sloc")]
    pub storage_location: String,
    #[serde(default)]
    pub lines: Vec<KitLineInput>,
}

#[derive(Debug, Deserialize)]
pub struct WorkOrderRemnantReturnBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub remnant_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(alias = "returned_length_in")]
    pub remaining_length_in: FlexDec,
    #[serde(default)]
    pub unit_cost_per_in: Option<FlexDec>,
    #[serde(default)]
    pub rack_location: Option<String>,
    #[serde(default)]
    pub return_date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OutsideProcessSendBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub op_seq: Option<u32>,
    pub vendor_id: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub transferred_wip_value: Option<FlexDec>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub po_id: Option<String>,
    #[serde(default)]
    pub process_spec: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OutsideProcessReceiveBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub op_seq: Option<u32>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    pub qty: FlexDec,
    #[serde(default)]
    pub unit_charge: Option<FlexDec>,
    #[serde(default)]
    pub outside_service_cost: Option<FlexDec>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub cert_ref: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ConfirmWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "op_seq")]
    pub seq: Option<u32>,
    #[serde(default)]
    pub actual_setup_minutes: Option<FlexDec>,
    #[serde(default)]
    pub actual_run_minutes: Option<FlexDec>,
    #[serde(default)]
    pub actual_labor_minutes: Option<FlexDec>,
    #[serde(default)]
    pub actual_machine_minutes: Option<FlexDec>,
    #[serde(default)]
    pub good_qty: Option<FlexDec>,
    #[serde(default)]
    pub scrap_qty: Option<FlexDec>,
    #[serde(default)]
    pub scrap_reason: Option<String>,
    #[serde(default)]
    pub confirmed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CompleteWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    pub good_qty: FlexDec,
    #[serde(default)]
    pub scrap_qty: Option<FlexDec>,
    #[serde(default)]
    pub completion_date: Option<String>,
    #[serde(default = "default_sloc")]
    pub storage_location: String,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub backflush_remaining: Option<bool>,
    #[serde(default)]
    pub close_when_complete: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RescheduleWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub expected_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CancelWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ScrapRemakeBody {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    #[serde(flatten)]
    pub input: ScrapAndRemakeInput,
}

pub fn kit_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: KitWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-kit")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let issue_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let policy = build_tenant_ledger_policy(db, &order.company, "ops-kit")?;
    let master_wo_opt: Option<WorkOrderRecord> =
        db.with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data)))?;
    let pre_master_issued: BTreeMap<PartId, Decimal> = master_wo_opt
        .as_ref()
        .map(|m| {
            m.components
                .iter()
                .map(|c| (c.part_id.clone(), c.qty_issued))
                .collect()
        })
        .unwrap_or_default();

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
                        let std_cost = db.with_reader(|conn| {
                            Ok(MasterStore::get::<ItemRecord>(conn, comp.part_id.as_str())?
                                .map(|i| i.data.standard_unit_cost_6dp)
                                .filter(|c| *c > Decimal::ZERO))
                        })?;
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
        return Err(OpsServiceError::Validation(msg));
    }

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
            order_id: Some(wo_id_str.to_string()),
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
        let mvt_res = match LedgerService::post_movement(db, caller.actor, &policy, mvt.clone()) {
            Ok(r) => Ok(r),
            Err(_) if mvt.bucket != StockBucket::Unrestricted => {
                mvt.bucket = StockBucket::Unrestricted;
                LedgerService::post_movement(db, caller.actor, &policy, mvt)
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
        return Err(OpsServiceError::Validation(format!(
            "insufficient stock in StockLedger and no matching BOM reservation for kit lines on WO '{wo_id_str}'"
        )));
    }

    let final_order = if !kit_lines_for_ops.is_empty() {
        let out = ops.issue_kit(db, caller.actor, &wo_id, issue_date, Some(kit_lines_for_ops))?;
        if !all_posted_via_ledger {
            append_journal_entries_to_db(
                db,
                &caller.actor.id,
                "ops-kit",
                Some(&out.order.plant),
                &out.journal_entries,
            )?;
            ledger_jes.extend(out.journal_entries);
        }
        sync_wo_to_master(db, &ops, &out.order);
        if !kitted_by_part.is_empty() {
            let _ = db.with_writer_tx(|tx| {
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id_str)? {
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
        let issued_val: Decimal = ledger_jes
            .iter()
            .flat_map(|je| je.lines.iter())
            .filter(|l| l.account.as_str() == "1310")
            .map(|l| l.debit)
            .sum();
        let _ = db.with_writer_tx(|tx| {
            if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id_str)? {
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

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": final_order,
            "stock_event_ids": stock_event_ids,
            "journal_entries": ledger_jes,
        }),
        json!({
            "kind": "wo.kitted",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "stock_event_count": stock_event_ids.len(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn remnant_return(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: WorkOrderRemnantReturnBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-remnant")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let returned_len = req.remaining_length_in.parse("remaining_length_in")?;
    if returned_len <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "remaining_length_in must be positive".into(),
        ));
    }
    let return_date = parse_date_opt(req.return_date.as_deref(), "return_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let unit_cost_override = match req.unit_cost_per_in {
        Some(v) => Some(v.parse("unit_cost_per_in")?),
        None => None,
    };

    let resolved_remnant_id = if let Some(rid) = req
        .remnant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(rid.to_string())
    } else {
        let cut_events = db.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("remnant".to_string()),
            event_type: Some("stock.remnant_cut".to_string()),
            ..Default::default()
        })?;
        cut_events.into_iter().rev().find_map(|ev| {
            (ev.payload.get("order_id").and_then(Value::as_str) == Some(wo_id_str))
                .then(|| {
                    ev.payload
                        .get("remnant_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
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
            db,
            caller.actor,
            "ops-remnant",
            ReturnRemnantRequest {
                company: order.company.clone(),
                remnant_id: rid.clone(),
                order_id: wo_id_str.to_string(),
                returned_length_in: returned_len,
                unit_cost_per_in_override: unit_cost_override,
                posting_date: return_date,
                reference: format!("REM-RET-{wo_id_str}"),
                wbs_id: order.wbs_id.clone(),
                rack_location_override: req.rack_location.clone(),
            },
        )?;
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

    let ops_out = ops.record_remnant_return(
        db,
        caller.actor,
        &wo_id,
        RemnantReturnInput {
            part_id: part_for_ops,
            remnant_lot_id: remnant_lot_ref,
            returned_qty: Qty::new(returned_len, Unit::In),
            unit_cost: ops_unit_cost,
            return_date,
            note: req.notes,
        },
    )?;

    if !posted_gl_via_remnant {
        append_journal_entries_to_db(
            db,
            &caller.actor.id,
            "ops-remnant",
            Some(&ops_out.order.plant),
            &ops_out.journal_entries,
        )?;
    }
    sync_wo_to_master(db, &ops, &ops_out.order);

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": ops_out.order,
            "remnant_return": remnant_result_json,
            "journal_entries": if posted_gl_via_remnant { Vec::new() } else { ops_out.journal_entries },
        }),
        json!({
            "kind": "wo.remnant_returned",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "returned_length_in": returned_len.to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn outside_process_send(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: OutsideProcessSendBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-sub")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, req.op_seq)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let qty = req.qty.parse("qty")?;
    let sent_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let op_seq = req.op_seq.unwrap_or_else(|| {
        ops.routing(&order.routing_id)
            .and_then(|r| r.operations.last().map(|o| o.seq))
            .unwrap_or(10)
    });
    let wip_val = match req.transferred_wip_value {
        Some(v) => v.parse("transferred_wip_value")?,
        None => {
            if order.wip_functional_balance > Decimal::ZERO && order.planned_qty.value > Decimal::ZERO
            {
                ((order.wip_functional_balance / order.planned_qty.value) * qty).round_dp(2)
            } else {
                Decimal::ZERO
            }
        }
    };

    let out = ops.send_to_outside_process(
        db,
        caller.actor,
        OutsideProcessSendInput {
            work_order_id: wo_id,
            seq: op_seq,
            vendor_id: req.vendor_id.trim().to_string(),
            qty,
            transferred_wip_value: wip_val,
            sent_date,
            po_ref: req.po_id.clone(),
            process_spec: req.process_spec.clone(),
        },
    )?;

    append_journal_entries_to_db(
        db,
        &caller.actor.id,
        "ops-sub",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    sync_wo_to_master(db, &ops, &out.order);

    Ok(OpsOutcome::with_event(
        json!({
            "sap_code": "541",
            "work_order": out.order,
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.outside_process_sent",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "vendor_id": req.vendor_id,
            "sap_code": "541",
            "actor": caller.actor.id,
        }),
    ))
}

pub fn outside_process_receive(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: OutsideProcessReceiveBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-sub")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, req.op_seq)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let qty = req.qty.parse("qty")?;
    let received_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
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
        .ok_or_else(|| {
            OpsServiceError::Validation("vendor_id is required for outside-process receive".into())
        })?;

    let service_cost = if let Some(tot) = req.outside_service_cost {
        tot.parse("outside_service_cost")?
    } else if let Some(uc) = req.unit_charge {
        (uc.parse("unit_charge")? * qty).round_dp(2)
    } else {
        Decimal::ZERO
    };

    let out = ops.receive_from_outside_process(
        db,
        caller.actor,
        OutsideProcessReceiptInput {
            work_order_id: wo_id,
            seq: op_seq,
            vendor_id: vendor_id.clone(),
            qty_received: qty,
            outside_service_cost: service_cost,
            release_wip_at_subcontractor: None,
            received_date,
            cert_ref: req.cert_ref,
            vendor_invoice_ref: None,
        },
    )?;

    append_journal_entries_to_db(
        db,
        &caller.actor.id,
        "ops-sub",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    sync_wo_to_master(db, &ops, &out.order);
    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id_str)? {
            stored.data.actual_outside_cost += service_cost;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    Ok(OpsOutcome::with_event(
        json!({
            "sap_code": "101-SUB",
            "work_order": out.order,
            "outside_service_cost": service_cost.to_string(),
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.outside_process_received",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "vendor_id": vendor_id,
            "sap_code": "101-SUB",
            "actor": caller.actor.id,
        }),
    ))
}

pub fn confirm_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: ConfirmWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-confirm")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, req.seq)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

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
    let confirmed_at = parse_date_opt(req.confirmed_at.as_deref(), "confirmed_at")?
        .unwrap_or_else(|| Utc::now().date_naive());

    let out = ops.confirm_operation(
        db,
        caller.actor,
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
    )?;

    append_journal_entries_to_db(
        db,
        &caller.actor.id,
        "ops-confirm",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    sync_wo_to_master(db, &ops, &out.order);

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": out.order,
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.operation_confirmed",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "seq": seq,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn complete_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: CompleteWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-complete")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let good_qty = req.good_qty.parse("good_qty")?;
    if good_qty <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "good_qty must be positive".into(),
        ));
    }
    let scrap_qty = match req.scrap_qty {
        Some(v) => v.parse("scrap_qty")?,
        None => Decimal::ZERO,
    };
    let completion_date = parse_date_opt(req.completion_date.as_deref(), "completion_date")?
        .unwrap_or_else(|| Utc::now().date_naive());

    let out = ops.complete_order(
        db,
        caller.actor,
        &wo_id,
        CompleteOrderInput {
            good_qty,
            completion_date,
            backflush_remaining: req.backflush_remaining.unwrap_or(false),
        },
    )?;

    let fg_unit_cost = if good_qty > Decimal::ZERO && out.order.wip_completed_fg_cost > Decimal::ZERO
    {
        (out.order.wip_completed_fg_cost / out.order.completed_qty.max(good_qty)).round_dp(6)
    } else if out.order.standard_unit_cost > Decimal::ZERO {
        out.order.standard_unit_cost
    } else {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, out.order.part_id.as_str())?
                .map(|i| i.data.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO))
        })?
    };

    let policy = build_tenant_ledger_policy(db, &out.order.company, "ops-complete")?;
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
        order_id: Some(wo_id_str.to_string()),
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
    let mvt_res = LedgerService::post_movement(db, caller.actor, &policy, mvt)?;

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
        db,
        &caller.actor.id,
        "ops-complete",
        Some(&out.order.plant),
        &extra_jes,
    )?;

    let mut final_order = out.order;
    if req.close_when_complete.unwrap_or(false)
        && final_order.status == OpsWorkOrderStatus::Completed
        && let Ok(closed) = ops.close_order(db, caller.actor, &wo_id, completion_date)
    {
        append_journal_entries_to_db(
            db,
            &caller.actor.id,
            "ops-complete",
            Some(&closed.order.plant),
            &closed.journal_entries,
        )?;
        final_order = closed.order;
    }

    sync_wo_to_master(db, &ops, &final_order);
    if scrap_qty > Decimal::ZERO {
        let _ = db.with_writer_tx(|tx| {
            if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id_str)? {
                stored.data.qty_scrapped += scrap_qty;
                let _ = MasterStore::update(tx, &stored.data, stored.version);
            }
            Ok(())
        });
    }

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": final_order,
            "stock_event_id": mvt_res.stock_event_id,
            "fg_journal_entry": mvt_res.journal_entry,
            "extra_journal_entries": extra_jes,
        }),
        json!({
            "kind": "wo.completed",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "good_qty": good_qty.to_string(),
            "stock_event_id": mvt_res.stock_event_id,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn reschedule_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: RescheduleWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-resched")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write_any(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write_any(
        lcaller,
        &order.company,
        Some(&order.plant),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;

    let new_due = parse_date_opt(
        req.due_date.as_deref().or(req.expected_date.as_deref()),
        "due_date",
    )?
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

    let out = ops.reschedule_work_order(db, caller.actor, &wo_id, new_start, new_due, reason)?;
    sync_wo_to_master(db, &ops, &out.order);

    Ok(OpsOutcome::with_event(
        json!({ "work_order": out.order }),
        json!({
            "kind": "wo.rescheduled",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "start_date": new_start.to_string(),
            "due_date": new_due.to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn cancel_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: CancelWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-cancel")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write_any(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write_any(
        lcaller,
        &order.company,
        Some(&order.plant),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;

    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancelled via API")
        .to_string();
    let out = ops.cancel_work_order(db, caller.actor, &wo_id, Utc::now().date_naive(), reason)?;
    sync_wo_to_master(db, &ops, &out.order);

    Ok(OpsOutcome::with_event(
        json!({ "work_order": out.order }),
        json!({
            "kind": "wo.cancelled",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn scrap_remake(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    req: ScrapRemakeBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(db, &company, "ops-scrap")?;
    let (scope_company, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(
        db,
        &mut ops,
        caller.actor,
        &company,
        &req.work_order_id,
        Some(req.input.seq),
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let out = ops.record_scrap_and_remake(db, caller.actor, &req.work_order_id, req.input)?;

    append_journal_entries_to_db(
        db,
        &caller.actor.id,
        "ops-scrap",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;

    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, out.order.id.as_str())? {
            stored.data.qty_scrapped = out.order.scrapped_qty;
            stored.data.qty_remake = out.summary.qty_remake;
            stored.data.actual_scrap_cost += out.record.accrued_wip_written_off;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": out.order,
            "record": out.record,
            "summary": out.summary,
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.scrapped_with_remake",
            "company": out.order.company.as_str(),
            "work_order_id": out.order.id.as_str(),
            "scrap_qty": out.record.scrap_qty.to_string(),
            "qty_remake": out.summary.qty_remake.to_string(),
            "actor": caller.actor.id,
        }),
    ))
}
