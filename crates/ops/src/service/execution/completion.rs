//! Receive a completed lot and settle its issued materials, labor and machine costs.
use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    CompanyCode, EventFilter, EventId, EventStore, JournalEntry, LotId, PartId, Permission, Qty,
    SerialNo, StagingEventStore, StorageLocation, accounts,
};
use bomcad_ledger::inventory_service::{
    FlexDec, append_journal_entries_to_db, build_tenant_ledger_policy, enforce_write,
    parse_date_opt, resolve_company_code,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, MovementType, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_master::{MasterStore, SalesOrderRecord, WorkOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use super::{
    collect_remaining_wo_issue_targets, default_sloc, post_wo_issue_movements,
};
use crate::engine::{CompleteOrderInput, ReceiptBasis};
use crate::service::hydration::{
    commit_staged_with_wo_sync, ensure_wo_in_ops, lookup_wo_scope_readonly,
};
use crate::service::{OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult};
use crate::work_order::{WorkOrder, WorkOrderId, WorkOrderStatus as OpsWorkOrderStatus};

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
    /// One serial number per finished unit. Each unit goes on the shelf under its own serial.
    #[serde(default)]
    pub serials: Vec<String>,
}

/// The finished units' serial numbers: one for each good unit, each new to the shelf.
fn finished_serials(
    db: &TenantDb,
    company: &CompanyCode,
    serials: &[String],
    good_qty: Decimal,
) -> OpsServiceResult<Vec<SerialNo>> {
    let serials: Vec<&str> = serials
        .iter()
        .map(|serial| serial.trim())
        .filter(|serial| !serial.is_empty())
        .collect();
    if serials.is_empty() {
        return Ok(Vec::new());
    }
    if Decimal::from(serials.len()) != good_qty {
        return Err(OpsServiceError::Validation(format!(
            "Enter one serial number for each of the {} finished units.",
            good_qty.normalize()
        )));
    }
    let mut seen = BTreeSet::new();
    if let Some(repeated) = serials.iter().find(|serial| !seen.insert(**serial)) {
        return Err(OpsServiceError::Validation(format!(
            "Serial {repeated} is entered twice."
        )));
    }
    let ledger = StockLedger::project(db, company)?;
    if let Some(on_hand) = serials
        .iter()
        .find(|serial| ledger.active_serial_position(&SerialNo::new(**serial)).is_some())
    {
        return Err(OpsServiceError::Validation(format!(
            "Serial {on_hand} is already in stock."
        )));
    }
    Ok(serials.into_iter().map(SerialNo::new).collect())
}

// A dedicated make-to-order lot carries its own material and conversion costs through each build.
fn receipt_basis(
    db: &TenantDb,
    order: &WorkOrder,
    policy: &LedgerPolicy,
) -> OpsServiceResult<ReceiptBasis> {
    if policy
        .part_config_for(&order.company, &order.part_id)
        .valuation_method
        != ValuationMethod::Fifo
    {
        return Ok(ReceiptBasis::Standard);
    }
    let made_to_order = db.with_reader(|conn| {
        let Some(job) = MasterStore::get::<WorkOrderRecord>(conn, order.id.as_str())? else {
            return Ok(false);
        };
        let Some(id) = job.data.sales_order_id.as_deref() else {
            return Ok(false);
        };
        Ok(
            MasterStore::get::<SalesOrderRecord>(conn, id)?.is_some_and(|sale| {
                sale.data.company == order.company
                    && sale.data.plant_id == order.plant
                    && sale.data.lines.iter().any(|line| {
                        line.is_configured_mto
                            && line
                                .configuration_json
                                .as_ref()
                                .is_some_and(|cfg| cfg["study"].is_object())
                    })
            }),
        )
    })?;
    Ok(if made_to_order {
        ReceiptBasis::Actual
    } else {
        ReceiptBasis::Standard
    })
}

// The stock movement posts finished inventory against WIP. A standard-cost
// receipt also has to settle the difference between that value and actual WIP.
fn remaining_settlement(mut entry: JournalEntry) -> Option<JournalEntry> {
    if !entry.lines.iter().any(|line| {
        matches!(
            line.account.as_str(),
            accounts::INVENTORY_FG | accounts::INVENTORY_Q_STOCK
        ) && line.debit > Decimal::ZERO
    }) {
        return Some(entry);
    }
    entry
        .lines
        .retain(|line| line.account.as_str() == accounts::MFG_USAGE_VARIANCE);
    if entry.lines.is_empty() {
        return None;
    }
    for mut offset in entry.lines.clone() {
        offset.account = accounts::INVENTORY_WIP.into();
        std::mem::swap(&mut offset.debit, &mut offset.credit);
        std::mem::swap(&mut offset.functional_debit, &mut offset.functional_credit);
        entry.lines.push(offset);
    }
    Some(entry)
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

    let (mut ops, mut wo_version) = crate::service::snapshot::hydrate_ops_engine_snapshot(
        db,
        &company,
        "ops-complete",
        wo_id_str,
    )?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    ops.require_quality_release(&wo_id)?;
    let had_wo_in_ops = ops.work_order(&wo_id).is_some();
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    if !had_wo_in_ops {
        wo_version = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("wo".to_string()),
                aggregate_id: Some(wo_id_str.to_string()),
                ..Default::default()
            })?
            .len() as u64;
    }
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let good_qty = req.good_qty.parse("good_qty")?;
    if good_qty <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "Enter a finished quantity greater than zero.".into(),
        ));
    }
    let scrap_qty = match req.scrap_qty {
        Some(v) => v.parse("scrap_qty")?,
        None => Decimal::ZERO,
    };
    if scrap_qty < Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "Enter a scrap quantity of zero or more.".into(),
        ));
    }
    if ops.is_order_cancelled(&wo_id) {
        return Err(OpsServiceError::Validation(format!(
            "Work order {wo_id_str} was cancelled. You can’t record finished units on it."
        )));
    }
    order
        .require_released("recording finished units")
        .map_err(OpsServiceError::Validation)?;
    if let Some(hold) = ops.eco_hold_for(&wo_id) {
        return Err(OpsServiceError::Validation(format!(
            "work order '{wo_id_str}' cannot be completed while on ECO stop-work hold '{}' ({})",
            hold.eco_id, hold.reason
        )));
    }
    let target = ops.receipt_target(&order, good_qty, scrap_qty)?;
    let serials = finished_serials(db, &order.company, &req.serials, good_qty)?;
    let completion_date = parse_date_opt(req.completion_date.as_deref(), "completion_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let policy = build_tenant_ledger_policy(db, &order.company, "ops-complete")?;
    let basis = receipt_basis(db, &order, &policy)?;
    if basis == ReceiptBasis::Actual
        && !req.backflush_remaining.unwrap_or(false)
        && order
            .reservations
            .iter()
            .any(|part| part.issued_qty < part.required_qty.value)
    {
        return Err(OpsServiceError::Validation(
            "Issue the remaining parts before completing this made-to-order lot.".into(),
        ));
    }

    let staging = StagingEventStore::new(db);

    let mut backflush_stock_event_ids: Vec<EventId> = Vec::new();
    let mut backflush_jes: Vec<JournalEntry> = Vec::new();
    let mut pre_master_issued: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut backflushed_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    if req.backflush_remaining.unwrap_or(false) {
        let master_wo_opt: Option<WorkOrderRecord> = db.with_reader(|conn| {
            Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data))
        })?;
        pre_master_issued = master_wo_opt
            .as_ref()
            .map(|m| {
                m.components
                    .iter()
                    .map(|c| (c.part_id.clone(), c.qty_issued))
                    .collect()
            })
            .unwrap_or_default();
        let targets = collect_remaining_wo_issue_targets(
            db,
            &order,
            master_wo_opt.as_ref(),
            &pre_master_issued,
            None,
        )?;
        if !targets.is_empty() {
            let batch = post_wo_issue_movements(
                &staging,
                &ops,
                caller,
                &policy,
                &order,
                wo_id_str,
                completion_date,
                "BF",
                &format!("Backflush issue to WO {wo_id_str}"),
                &targets,
            )?;
            if !batch.kit_lines_for_ops.is_empty() {
                let _ = ops.issue_kit(
                    &staging,
                    caller.actor,
                    &wo_id,
                    completion_date,
                    Some(batch.kit_lines_for_ops),
                )?;
            }
            backflush_stock_event_ids = batch.stock_event_ids;
            backflush_jes = batch.ledger_jes;
            backflushed_by_part = batch.issued_by_part;
        }
    }

    let out = ops.complete_order_with_scrap(
        &staging,
        caller.actor,
        &wo_id,
        CompleteOrderInput {
            good_qty,
            completion_date,
            backflush_remaining: false,
        },
        scrap_qty,
        basis,
    )?;

    let receipt_cost = out.order.wip_completed_fg_cost - order.wip_completed_fg_cost;
    let fg_unit_cost = receipt_cost / good_qty;

    let base_unit = policy
        .part_config_for(&out.order.company, &out.order.part_id)
        .base_unit;
    let bucket = match &out.order.wbs_id {
        Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
        None => StockBucket::Unrestricted,
    };
    // Serialized units arrive one at a time and share the receipt's cost to the cent.
    let receipts: Vec<(Qty, Decimal, Option<SerialNo>)> = if serials.is_empty() {
        vec![(Qty::new(good_qty, base_unit), fg_unit_cost, None)]
    } else {
        let count = Decimal::from(serials.len());
        let share = (receipt_cost / count).round_dp(2);
        let last = serials.len() - 1;
        serials
            .into_iter()
            .enumerate()
            .map(|(index, serial)| {
                let cost = if index == last {
                    receipt_cost - share * (count - Decimal::ONE)
                } else {
                    share
                };
                (Qty::new(Decimal::ONE, base_unit), cost, Some(serial))
            })
            .collect()
    };
    let mut stock_event_ids = Vec::with_capacity(receipts.len());
    let mut fg_journal_entries = Vec::new();
    for (qty, unit_cost, serial_no) in receipts {
        let mvt = MovementRequest {
            movement_type: MovementType::GoodsReceiptFromOrder,
            company: out.order.company.clone(),
            plant: out.order.plant.clone(),
            storage_location: StorageLocation::new(&req.storage_location),
            part_id: out.order.part_id.clone(),
            qty,
            posting_date: completion_date,
            occurred_at: None,
            bucket: bucket.clone(),
            dest_plant: None,
            dest_storage_location: None,
            dest_bucket: None,
            unit_cost: Some(unit_cost),
            currency: Some(out.order.currency),
            fx_rate: None,
            lot_id: req.lot_id.clone().map(LotId::new),
            serial_no,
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
        let posted = LedgerService::post_movement(&staging, caller.actor, &policy, mvt)?;
        stock_event_ids.push(posted.stock_event_id);
        fg_journal_entries.extend(posted.journal_entry);
    }

    let extra_jes: Vec<JournalEntry> = out
        .journal_entries
        .into_iter()
        .filter_map(|je| {
            if fg_journal_entries.is_empty() {
                Some(je)
            } else {
                remaining_settlement(je)
            }
        })
        .collect();
    append_journal_entries_to_db(
        &staging,
        &caller.actor.id,
        "ops-complete",
        Some(&out.order.plant),
        &extra_jes,
    )?;

    let mut final_order = out.order;
    if req.close_when_complete.unwrap_or(false)
        && final_order.status == OpsWorkOrderStatus::Completed
        && let Ok(closed) = ops.close_order(&staging, caller.actor, &wo_id, completion_date)
    {
        append_journal_entries_to_db(
            &staging,
            &caller.actor.id,
            "ops-complete",
            Some(&closed.order.plant),
            &closed.journal_entries,
        )?;
        final_order = closed.order;
    }

    staging.record_expected("wo", wo_id_str, wo_version)?;
    commit_staged_with_wo_sync(
        db,
        staging,
        &ops,
        &final_order,
        Some((&pre_master_issued, &backflushed_by_part)),
    )?;

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": final_order,
            "stock_event_ids": stock_event_ids,
            "fg_journal_entries": fg_journal_entries,
            "extra_journal_entries": extra_jes,
            "backflush_stock_event_ids": backflush_stock_event_ids,
            "backflush_journal_entries": backflush_jes,
        }),
        json!({
            "kind": if good_qty == target { "wo.completed" } else { "wo.received" },
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "good_qty": good_qty.to_string(),
            "scrap_qty": scrap_qty.to_string(),
            "stock_event_ids": stock_event_ids,
            "actor": caller.actor.id,
        }),
    ))
}
