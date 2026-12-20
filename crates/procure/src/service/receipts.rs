//! Purchase order goods receipt (stock FIFO + non-stock WIP/expense GL) and
//! landed cost capitalization onto PO receipts or FIFO stock layers.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, CostCenter, Currency, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    JournalEntry, JournalLine, LotId, PartId, Permission, PlantId, Qty, StagingEventStore,
    StorageLocation, Unit, WbsId, accounts,
};
use bomcad_ledger::inventory_service::{
    FlexDec, append_journal_entries_to_db, build_tenant_ledger_policy, default_plant_for_company,
    enforce_write, parse_date_opt, parse_decimal_opt, parse_decimal_req, resolve_company_code,
};
use bomcad_ledger::{LedgerService, MovementRequest, MovementType, StockBucket};
use bomcad_master::{
    ItemRecord, MasterStore, PurchaseOrderRecord, PurchaseOrderStatus, WorkOrderRecord,
};
use bomcad_ops::service::hydration::is_non_stock_po_line_category;
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::{
    GoodsReceiptLineInput, GoodsReceiptRequest, LandedCostCharge, PoStatus, PurchaseOrder,
    capitalize_landed_cost_to_receipt,
};

use super::{
    ProcureCaller, ProcureOutcome, ProcureServiceError, ProcureServiceResult, default_sloc,
    ensure_po_in_event_store, lookup_po_scope_readonly, resolve_pr_id_for_po_line,
};

#[derive(Debug, Deserialize)]
pub struct ReceivePoLineInput {
    pub po_line_no: u32,
    pub quantity_received: FlexDec,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub force_direct_expense: bool,
}

#[derive(Debug, Deserialize)]
pub struct ReceivePoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub receipt_id: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default = "default_sloc")]
    pub storage_location: String,
    #[serde(default)]
    pub delivery_note: Option<String>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<String>,
    #[serde(default)]
    pub force_direct_expense: bool,
    pub lines: Vec<ReceivePoLineInput>,
}

#[derive(Debug, Deserialize)]
pub struct LandedCostRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub po_id: Option<String>,
    #[serde(default)]
    pub gr_id: Option<String>,
    #[serde(default)]
    pub charges: Vec<LandedCostCharge>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<String>,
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

impl LandedCostRequest {
    fn stock_location(&self, receipt_location: Option<&str>) -> StorageLocation {
        StorageLocation::new(
            self.storage_location
                .as_deref()
                .or(receipt_location)
                .map(str::to_owned)
                .unwrap_or_else(default_sloc),
        )
    }
}

/// Posts a goods receipt against a Purchase Order: FIFO stock layers and `1300/2110` journals
/// for stock lines, or direct WIP (`1310`) / expense (`5xxx/6xxx`) journals plus work-order
/// outside-cost updates for non-stock/service lines, and syncs `MasterStore`.
pub fn receive_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    po_id: &str,
    req: ReceivePoRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let default_company = resolve_company_code(db, caller.actor, None)?;
    enforce_write(lc, &default_company, None, Permission::PostStock)?;

    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (scope_company, scope_plant, pre_master) = lookup_po_scope_readonly(db, &company, po_id)?;
    enforce_write(lc, &scope_company, scope_plant.as_ref(), Permission::PostStock)?;
    if let Some(ref m) = pre_master
        && matches!(
            m.status,
            PurchaseOrderStatus::Draft | PurchaseOrderStatus::Cancelled
        )
    {
        return Err(ProcureServiceError::BadRequest(
            "PO must be approved/issued before receiving goods".into(),
        ));
    }

    let (mut po, master_opt) = ensure_po_in_event_store(db, caller.actor, &company, po_id)?;
    enforce_write(lc, &po.company, Some(&po.plant), Permission::PostStock)?;

    if matches!(po.status, PoStatus::Draft | PoStatus::Cancelled) {
        let master_is_receivable = master_opt.as_ref().is_some_and(|m| {
            !matches!(
                m.status,
                PurchaseOrderStatus::Draft | PurchaseOrderStatus::Cancelled
            )
        });
        if po.status == PoStatus::Draft && master_is_receivable {
            let sync_actor = Actor::system_admin(&caller.actor.id);
            po.approve(&sync_actor, db, "procure-sync")?;
        } else {
            return Err(ProcureServiceError::BadRequest(
                "PO must be approved/issued before receiving goods".into(),
            ));
        }
    }

    let receipt_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let gr_id = match req
        .receipt_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("GR-{}", company.as_str()))?;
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

    // Stage `po.received`, every non-stock expense journal, and every stock/GR-IR movement
    // together against the current PO aggregate version so the entire receipt commits atomically.
    let po_version = db
        .query(&bomcad_erp_core::EventFilter {
            company: Some(po.company.clone()),
            aggregate_type: Some("po".to_string()),
            aggregate_id: Some(po.id.clone()),
            ..Default::default()
        })?
        .len() as u64;
    let receipt_fx_rate = parse_decimal_opt(
        req.fx_rate_to_functional.as_deref(),
        "fx_rate_to_functional",
    )?;
    if let Some(r) = receipt_fx_rate
        && r <= Decimal::ZERO
    {
        return Err(ProcureServiceError::Validation(
            "fx_rate_to_functional must be positive".into(),
        ));
    }
    let effective_fx_rate = receipt_fx_rate.unwrap_or(po.fx_rate_to_functional);
    let staging = bomcad_erp_core::StagingEventStore::new(db);
    let (receipt, po_je) = po.receive_goods(
        GoodsReceiptRequest {
            gr_id: gr_id.clone(),
            receipt_date,
            delivery_note: req.delivery_note,
            fx_rate_to_functional: receipt_fx_rate,
            lines: gr_lines,
        },
        caller.actor,
        &staging,
        "procure",
    )?;

    let policy = build_tenant_ledger_policy(db, &po.company, "procure")?;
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
            let linked_pr_id = resolve_pr_id_for_po_line(db, &po.company, &po.id, gl.po_line_no)?;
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
                    .with_functional(po.functional_currency, effective_fx_rate);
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
                let functional_amt = dr_line.functional_debit;
                let cr_line = JournalLine::credit(
                    accounts::GR_IR_CLEARING,
                    tx_amount,
                    po.currency,
                    format!(
                        "GR/IR clearing for non-stock PO {} line {}",
                        po.id, gl.po_line_no
                    ),
                )
                .with_functional(po.functional_currency, effective_fx_rate);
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
                    posted_by: caller.actor.id.clone(),
                };
                append_journal_entries_to_db(
                    &staging,
                    &caller.actor.id,
                    "procure",
                    Some(&po.plant),
                    std::slice::from_ref(&je),
                )?;
                posted_je_id = Some(je_id);
                non_stock_gl_entries.push(je.clone());
                journal_entries.push(je);
                if use_wip && let Some(ref wo_id) = linked_wo_id {
                    *wo_outside_cost_deltas
                        .entry(wo_id.clone())
                        .or_insert(Decimal::ZERO) += functional_amt;
                }
            }
            let functional_amount = (tx_amount * effective_fx_rate)
                .round_dp(po.functional_currency.minor_units());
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
                "fx_rate_to_functional": effective_fx_rate.normalize().to_string(),
                "functional_amount": functional_amount.normalize().to_string(),
                "functional_currency": po.functional_currency.as_str(),
                "journal_entry_id": posted_je_id,
                "receipt_date": receipt_date.to_string(),
                "received_by": caller.actor.id,
            });
            let ns_agg_id = linked_pr_id.as_deref().unwrap_or(&po.id);
            let ns_ev = EventEnvelope::new(
                po.company.clone(),
                Some(po.plant.clone()),
                &caller.actor.id,
                "procure",
                "procure_non_stock_pr",
                ns_agg_id,
                "procure.non_stock_received",
                ns_receipt_payload.clone(),
            );
            staging.append(&[ns_ev])?;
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
            fx_rate: Some(effective_fx_rate),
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
        let res = LedgerService::post_movement(&staging, caller.actor, &policy, mvt)?;
        stock_event_ids.push(res.stock_event_id);
        if let Some(je) = res.journal_entry {
            journal_entries.push(je);
        }
    }

    staging.record_expected("po", &po.id, po_version)?;
    let (staged_events, expected_versions) = staging.into_parts()?;

    // Commit receipt events, stock movements, and PO / WO master mirrors inside ONE atomic SQLite transaction.
    let master_status = match po.status {
        PoStatus::Draft => PurchaseOrderStatus::Draft,
        PoStatus::Approved => PurchaseOrderStatus::Issued,
        PoStatus::PartiallyReceived => PurchaseOrderStatus::PartiallyReceived,
        PoStatus::Received | PoStatus::Invoiced => PurchaseOrderStatus::Received,
        PoStatus::Closed => PurchaseOrderStatus::Closed,
        PoStatus::Cancelled => PurchaseOrderStatus::Cancelled,
    };
    let expected_slice: Vec<(&str, &str, u64)> = expected_versions
        .iter()
        .map(|((agg_type, agg_id), ver)| (agg_type.as_str(), agg_id.as_str(), *ver))
        .collect();
    db.with_writer_tx(|tx| {
        if !staged_events.is_empty() {
            TenantDb::append_expected_in_tx(tx, &expected_slice, &staged_events)?;
        }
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
            MasterStore::update(tx, &stored.data, stored.version)
                .map_err(|e| bomcad_erp_core::ErpError::Storage(format!("updating PO master record '{}': {e}", po.id)))?;
        }
        for (wo_id, outside_delta) in &wo_outside_cost_deltas {
            if let Some(mut wo_stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)?
                && wo_stored.data.company == po.company
            {
                wo_stored.data.actual_outside_cost += *outside_delta;
                MasterStore::update(tx, &wo_stored.data, wo_stored.version).map_err(|e| {
                    bomcad_erp_core::ErpError::Storage(format!(
                        "updating work order '{}' outside cost: {e}",
                        wo_id
                    ))
                })?;
            }
        }
        Ok(())
    })?;

    let wo_wip_charged: BTreeMap<String, String> = wo_outside_cost_deltas
        .iter()
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect();

    let event = json!({
        "kind": "po.received",
        "company": company.as_str(),
        "po_id": po.id,
        "gr_id": gr_id,
        "status": master_status,
        "non_stock_expensed": non_stock_expensed,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "purchase_order": po,
            "receipt": receipt,
            "stock_event_ids": stock_event_ids,
            "journal_entries": journal_entries,
            "non_stock_gl_entries": non_stock_gl_entries,
            "non_stock_receipts": non_stock_receipts,
            "gr_ir_preview_journal": po_je,
            "non_stock_expensed": non_stock_expensed,
            "work_order_wip_charged": wo_wip_charged,
        }),
        event,
    ))
}

/// Capitalizes freight, customs brokerage, and tariff charges onto either a PO goods receipt
/// or directly onto an open `1300` FIFO inventory layer (`Dr 1300 / Cr 2110`).
pub fn capitalize_landed_cost(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req: LandedCostRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());

    if let (Some(po_id), Some(gr_id)) = (
        req.po_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        req.gr_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        let po = PurchaseOrder::replay_from_store_for_company(db, &company, po_id)?;
        enforce_write(lc, &po.company, Some(&po.plant), Permission::AdjustStock)?;
        let fx = parse_decimal_opt(req.fx_rate_to_functional.as_deref(), "fx_rate_to_functional")?;
        let staging = StagingEventStore::new(db);
        let po_version = db
            .query(&EventFilter {
                company: Some(po.company.clone()),
                aggregate_type: Some("po".to_string()),
                aggregate_id: Some(po.id.clone()),
                ..Default::default()
            })?
            .len() as u64;
        let res = capitalize_landed_cost_to_receipt(
            &po,
            gr_id,
            &req.charges,
            posting_date,
            fx,
            caller.actor,
            &staging,
            "landed-cost",
        )?;

        let policy = build_tenant_ledger_policy(db, &po.company, "landed-cost")?;
        let mut fifo_capitalized = Vec::new();
        let receipt = po
            .receipts
            .iter()
            .find(|r| r.gr_id == gr_id)
            .ok_or_else(|| {
                ProcureServiceError::NotFound(format!("Receipt {gr_id} is missing from {po_id}."))
            })?;
        for line in &receipt.lines {
            // Capitalized receipt lines include earlier charges. Only this batch changes stock.
            let Some(charge) = res
                .batch_summary
                .total_by_line
                .get(&(receipt.gr_id.clone(), line.po_line_no))
            else {
                continue;
            };
            if charge.amount <= Decimal::ZERO {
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
                storage_location: req.stock_location(line.storage_location.as_deref()),
                part_id: line.part_id.clone(),
                qty: Qty::new(line.quantity_received, Unit::Ea),
                posting_date,
                occurred_at: None,
                bucket,
                dest_plant: None,
                dest_storage_location: None,
                dest_bucket: None,
                unit_cost: None,
                currency: Some(charge.currency),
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
                service_fee_total: Some(charge.amount),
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
            let mvt_res = LedgerService::post_movement(&staging, caller.actor, &policy, mvt)?;
            fifo_capitalized.push(json!({
                "part_id": line.part_id.as_str(),
                "stock_event_id": mvt_res.stock_event_id,
                "journal_event_id": mvt_res.journal_events.first().map(|e| e.id),
                "capitalized_amount": charge.amount.to_string(),
            }));
        }
        staging.record_expected("po", &po.id, po_version)?;
        staging.commit()?;

        let event = json!({
            "kind": "procure.landed_cost_capitalized",
            "company": po.company.as_str(),
            "po_id": po_id,
            "gr_id": gr_id,
            "actor": caller.actor.id,
        });
        return Ok(ProcureOutcome::with_event(
            json!({
                "mode": "po_receipt",
                "result": res,
                "fifo_layer_capitalizations": fifo_capitalized,
            }),
            event,
        ));
    }

    // Direct FIFO layer capitalization mode (`Dr 1300 / Cr 2110`).
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write(lc, &company, Some(&plant), Permission::PostStock)?;

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ProcureServiceError::Validation(
                    "supply either ('po_id' + 'gr_id' + 'charges') or ('part_id' + 'amount')".into(),
                )
            })?,
    );
    let total_amount = if let Some(amt_str) = req.amount.as_deref() {
        parse_decimal_req(amt_str, "amount")?
    } else if !req.charges.is_empty() {
        req.charges.iter().map(|c| c.amount.amount).sum()
    } else {
        return Err(ProcureServiceError::Validation(
            "landed cost capitalization requires positive 'amount' or non-empty 'charges'".into(),
        ));
    };

    let policy = build_tenant_ledger_policy(db, &company, "landed-cost")?;
    let base_unit = policy.part_config_for(&company, &part_id).base_unit;
    let bucket = match req.wbs_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(wbs) => StockBucket::ProjectQStock(WbsId::new(wbs)),
        None => StockBucket::Unrestricted,
    };

    let movement = MovementRequest {
        movement_type: MovementType::LandedCostCapitalization,
        company: company.clone(),
        plant: plant.clone(),
        storage_location: req.stock_location(None),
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

    let res = LedgerService::post_movement(db, caller.actor, &policy, movement)?;

    let event = json!({
        "kind": "stock.landed_cost_capitalized",
        "company": company.as_str(),
        "part_id": part_id.as_str(),
        "amount": total_amount.to_string(),
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "mode": "direct_fifo_layer",
            "stock_event_id": res.stock_event_id,
            "journal_event_id": res.journal_events.first().map(|e| e.id),
            "journal_entry": res.journal_entry,
            "total_value": res.total_value,
        }),
        event,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landed_cost_uses_each_bin_unless_the_request_sets_one() {
        let req: LandedCostRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(req.stock_location(Some("Rack 1")).as_str(), "Rack 1");
        assert_eq!(req.stock_location(Some("Rack 2")).as_str(), "Rack 2");
        assert_eq!(req.stock_location(None).as_str(), default_sloc());

        let at_main: LandedCostRequest =
            serde_json::from_value(json!({"storage_location": "MAIN"})).unwrap();
        assert_eq!(at_main.stock_location(Some("Rack 1")).as_str(), "MAIN");
    }
}
