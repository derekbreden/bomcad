//! Landed Cost & Section 301 Tariff Capitalization onto Purchase Order Goods Receipts,
//! plus Carrier / Customs / Brokerage Invoice Clearing against `2110 GR/IR` -> `2100 AP` + `5100 PPV`.
//!
//! Re-exports all core allocation primitives from [`crate::landed`] and provides the live
//! receipt-capitalization workflow [`capitalize_landed_cost_to_receipt`] and carrier/customs
//! invoice clearing [`match_landed_cost_invoice`].

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, LotId, Money, PartId, Permission,
    VendorId, WbsId, accounts,
};

pub use crate::landed::{
    AllocatedLineCost, AllocationBasis, BatchLandedCostSummary, LandedCostAllocationResult,
    LandedCostCharge, LandedCostPostingContext, LandedCostTargetLine, LandedCostType,
    allocate_landed_cost, allocate_landed_costs,
};
use crate::po::{
    CapitalizedChargeRecord, PoStatus, PurchaseOrder, ensure_period_writable_for_procure,
    record_po_landed_cost_capitalized_meta, record_po_landed_cost_invoiced_meta,
};

/// One goods receipt line's unit cost and extended valuation before and after landed-cost capitalization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapitalizedReceiptLine {
    pub gr_id: String,
    pub po_id: String,
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_received: Decimal,
    /// Original 6-dp PO/GR unit cost prior to landed-cost capitalization.
    #[serde(with = "rust_decimal::serde::str")]
    pub base_unit_cost: Decimal,
    /// Original receipt line extended value.
    pub base_extended_value: Money,
    /// Total landed cost (freight + brokerage + duty + tariff) allocated to this line.
    pub allocated_landed_cost: Money,
    /// 6-dp landed cost per received unit (`allocated_landed_cost / quantity_received`).
    #[serde(with = "rust_decimal::serde::str")]
    pub landed_unit_cost_adder: Decimal,
    /// New 6-dp capitalized FIFO unit cost (`(base_extended_value + allocated_landed_cost) / quantity_received`).
    #[serde(with = "rust_decimal::serde::str")]
    pub capitalized_unit_cost: Decimal,
    /// New capitalized unit cost rounded to currency minor units (e.g. `$24.98 USD`).
    pub capitalized_unit_cost_money: Money,
    /// New total capitalized inventory value for this receipt line (`base_extended_value + allocated_landed_cost`).
    pub capitalized_extended_value: Money,
}

/// Durable event payload persisted for `po.landed_cost_capitalized`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLandedCostCapitalizedPayload {
    pub po_id: String,
    pub gr_id: String,
    pub posting_date: NaiveDate,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub journal_entry_id: String,
    pub charges: Vec<LandedCostCharge>,
    /// Per charge: `(charge_id, credit_account, amount_tx, amount_fn)`.
    pub charge_accruals: Vec<(String, AccountCode, Decimal, Decimal)>,
    /// Per receipt line: `(po_line_no, allocated_tx)`.
    pub line_allocations: Vec<(u32, Decimal)>,
    /// Detailed per-charge accrual and line-allocation records for lossless store replay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub charge_records: Vec<CapitalizedChargeRecord>,
}

/// Durable event payload persisted for `po.landed_cost_invoiced`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLandedCostInvoicedPayload {
    pub po_id: String,
    pub gr_id: String,
    pub charge_id: String,
    pub invoice_id: String,
    pub vendor_id: VendorId,
    pub posting_date: NaiveDate,
    pub accrued_amount: Money,
    pub billed_amount: Money,
    pub variance_ppv: Money,
    pub journal_entry_id: String,
}

/// Result returned by [`capitalize_landed_cost_to_receipt`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapitalizedLandedCostResult {
    pub po_id: String,
    pub gr_id: String,
    pub charges: Vec<LandedCostCharge>,
    pub batch_summary: BatchLandedCostSummary,
    pub capitalized_lines: Vec<CapitalizedReceiptLine>,
    /// Combined balanced journal entry: `DR 1300 Raw Inventory` (or `1330 Q-Stock` for WBS lines)
    /// / `CR 2110 GR/IR Clearing` (or each charge's custom `credit_account`).
    pub journal_entry: JournalEntry,
    /// Persisted `po.landed_cost_capitalized` event envelope.
    pub event: EventEnvelope,
}

/// Vendor bill for a freight carrier, customs broker, or tariff assessment matched against
/// a previously capitalized landed cost accrual in `2110 GR/IR`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostInvoice {
    pub invoice_id: String,
    pub company: CompanyCode,
    pub po_id: String,
    pub charge_id: String,
    pub vendor_id: VendorId,
    pub invoice_date: NaiveDate,
    pub posting_date: NaiveDate,
    pub billed_amount: Money,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
}

/// Result of matching a carrier/customs/tariff bill against a capitalized landed-cost accrual.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LandedCostInvoiceMatchResult {
    pub po_id: String,
    pub gr_id: String,
    pub charge_id: String,
    pub invoice_id: String,
    pub accrued_amount: Money,
    pub billed_amount: Money,
    /// `billed_amount - accrued_amount` swept to `5100 PPV` so `2110 GR/IR` clears to exact `0.00`.
    pub variance_ppv: Money,
    pub journal_entry: JournalEntry,
    pub event: EventEnvelope,
}

/// Constructs an ad-valorem Section 301 / customs tariff [`LandedCostCharge`] (e.g. 25% China
/// tariff on goods receipt customs value) allocated `ByValue` and credited to `2110 GR/IR`.
pub fn section_301_tariff_charge(
    charge_id: impl Into<String>,
    gr: &crate::po::GoodsReceipt,
    tariff_rate: Decimal,
    description: impl Into<String>,
    vendor_id: Option<VendorId>,
) -> ErpResult<LandedCostCharge> {
    if tariff_rate < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "Section 301 tariff_rate cannot be negative, got {tariff_rate}"
        )));
    }
    let customs_value = gr.total_value()?;
    let raw_duty = customs_value
        .amount
        .checked_mul(tariff_rate)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "Section 301 tariff overflow ({} * {tariff_rate})",
                customs_value.amount
            ))
        })?;
    let duty = Money::new(raw_duty, gr.currency).rounded();
    Ok(LandedCostCharge {
        id: charge_id.into(),
        cost_type: LandedCostType::Tariff,
        description: description.into(),
        amount: duty,
        basis: AllocationBasis::ByValue,
        vendor_id,
        credit_account: None, // defaults to 2110 GR_IR_CLEARING
    })
}

/// Allocates freight (e.g. DHL), customs brokerage, and Section 301 tariffs across a Purchase
/// Order's Goods Receipt lines by `ByValue | ByWeight | ByQuantity`, computes updated 6-dp
/// capitalized FIFO unit costs (e.g. `$18.50 -> $24.975 / $24.98`), emits a balanced
/// `DR 1300 Raw Inventory` (or `1330 Q-Stock` for WBS) / `CR 2110 GR/IR` journal entry, and
/// persists `po.landed_cost_capitalized` into `store`.
#[allow(clippy::too_many_arguments)]
pub fn capitalize_landed_cost_to_receipt(
    po: &PurchaseOrder,
    gr_id: &str,
    charges: &[LandedCostCharge],
    posting_date: NaiveDate,
    fx_rate_to_functional: Option<Decimal>,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<CapitalizedLandedCostResult> {
    Authorizer::check(actor, Permission::PostStock, &po.company, Some(&po.plant))?;
    ensure_period_writable_for_procure(store, actor, &po.company, posting_date)?;

    if matches!(po.status, PoStatus::Draft | PoStatus::Cancelled) {
        return Err(ErpError::Validation(format!(
            "cannot capitalize landed cost on PO '{}' in status {:?}",
            po.id, po.status
        )));
    }
    if charges.is_empty() {
        return Err(ErpError::Validation(
            "capitalize_landed_cost_to_receipt requires at least one charge".into(),
        ));
    }

    let gr = po
        .receipts
        .iter()
        .find(|r| r.gr_id == gr_id)
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "goods receipt '{gr_id}' not found on PO '{}'",
                po.id
            ))
        })?;

    for ch in charges {
        if ch.amount.currency != gr.currency {
            return Err(ErpError::CurrencyMismatch {
                expected: gr.currency,
                actual: ch.amount.currency,
            });
        }
    }

    let fx_rate = fx_rate_to_functional.unwrap_or(po.fx_rate_to_functional);
    if fx_rate <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "landed cost fx_rate_to_functional must be positive, got {fx_rate}"
        )));
    }
    if gr.currency == po.functional_currency && fx_rate != Decimal::ONE {
        return Err(ErpError::Validation(format!(
            "landed cost fx_rate_to_functional must be 1 when currency == functional_currency ({})",
            po.functional_currency
        )));
    }

    // Verify no duplicate charge IDs within batch or already persisted on this PO in store.
    let meta = po.load_gr_ir_meta_from_store(store)?;
    let mut seen_in_batch = std::collections::BTreeSet::new();
    for ch in charges {
        if !seen_in_batch.insert(ch.id.clone()) {
            return Err(ErpError::Validation(format!(
                "duplicate landed cost charge id '{}' in batch for GR '{gr_id}'",
                ch.id
            )));
        }
        if meta.capitalized_landed_charges.contains_key(&ch.id) {
            return Err(ErpError::Validation(format!(
                "landed cost charge '{}' has already been capitalized on PO '{}'",
                ch.id, po.id
            )));
        }
    }

    let targets = LandedCostTargetLine::from_goods_receipt(po, gr);
    let ctx = LandedCostPostingContext {
        company: po.company.clone(),
        posting_date,
        functional_currency: po.functional_currency,
        fx_rate_to_functional: fx_rate,
        posted_by: actor.id.clone(),
    };
    let batch_summary = allocate_landed_costs(charges, &targets, &ctx)?;

    // Build one combined balanced JournalEntry merging all debit & credit lines from each charge.
    let mut combined_lines: Vec<JournalLine> = Vec::new();
    let mut charge_accruals: Vec<(String, AccountCode, Decimal, Decimal)> =
        Vec::with_capacity(charges.len());

    for (ch, res) in charges.iter().zip(batch_summary.results.iter()) {
        let credit_acct = ch
            .credit_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::GR_IR_CLEARING));
        let mut ch_tx = Decimal::ZERO;
        let mut ch_fn = Decimal::ZERO;
        for jl in &res.journal_entry.lines {
            if jl.account == credit_acct && jl.credit >= Decimal::ZERO && jl.debit.is_zero() {
                ch_tx += jl.credit;
                ch_fn += jl.functional_credit;
            }
            combined_lines.push(jl.clone());
        }
        charge_accruals.push((ch.id.clone(), credit_acct, ch_tx, ch_fn));
    }

    let charge_tag = charges
        .iter()
        .map(|c| c.id.as_str())
        .collect::<Vec<_>>()
        .join("+");
    let je_id = format!("JE-LC-CAP-{gr_id}-{charge_tag}");

    // Account for any prior landed-cost capitalizations on this same GR so repeated passes stack cleanly.
    let mut prior_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
    for rec in meta.capitalized_landed_charges.values() {
        if rec.gr_id == gr_id {
            for (ln, amt) in &rec.line_allocations {
                *prior_by_line.entry(*ln).or_insert(Decimal::ZERO) += *amt;
            }
        }
    }

    let mut line_allocations: Vec<(u32, Decimal)> = Vec::with_capacity(gr.lines.len());
    let mut capitalized_lines: Vec<CapitalizedReceiptLine> = Vec::with_capacity(gr.lines.len());
    for gl in &gr.lines {
        let batch_added = batch_summary
            .total_by_line
            .get(&(gr.gr_id.clone(), gl.po_line_no))
            .copied()
            .unwrap_or_else(|| Money::zero(gr.currency));
        line_allocations.push((gl.po_line_no, batch_added.amount));

        let prior_added = prior_by_line
            .get(&gl.po_line_no)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let total_added = Money::new(prior_added + batch_added.amount, gr.currency).rounded();
        let cap_ext = gl.extended_value.checked_add(total_added)?.rounded();
        let adder_uc = total_added
            .amount
            .checked_div(gl.quantity_received)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "landed cost unit adder overflow on GR '{gr_id}' line {}",
                    gl.po_line_no
                ))
            })?
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize();
        let cap_uc = cap_ext
            .amount
            .checked_div(gl.quantity_received)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "capitalized unit cost overflow on GR '{gr_id}' line {}",
                    gl.po_line_no
                ))
            })?
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize();
        let cap_uc_money = Money::new(cap_uc, gr.currency).rounded();

        capitalized_lines.push(CapitalizedReceiptLine {
            gr_id: gr.gr_id.clone(),
            po_id: po.id.clone(),
            po_line_no: gl.po_line_no,
            part_id: gl.part_id.clone(),
            lot_id: gl.lot_id.clone(),
            wbs_id: gl.wbs_id.clone(),
            quantity_received: gl.quantity_received,
            base_unit_cost: gl.unit_price,
            base_extended_value: gl.extended_value,
            allocated_landed_cost: total_added,
            landed_unit_cost_adder: adder_uc,
            capitalized_unit_cost: cap_uc,
            capitalized_unit_cost_money: cap_uc_money,
            capitalized_extended_value: cap_ext,
        });
    }

    let charge_records: Vec<CapitalizedChargeRecord> = charge_accruals
        .iter()
        .enumerate()
        .map(|(idx, (ch_id, credit_acct, amt_tx, amt_fn))| {
            let per_line = batch_summary.results[idx]
                .allocations
                .iter()
                .map(|a| (a.po_line_no, a.allocated_amount.amount))
                .collect();
            CapitalizedChargeRecord {
                charge_id: ch_id.clone(),
                gr_id: gr.gr_id.clone(),
                currency: gr.currency,
                amount_tx: *amt_tx,
                amount_fn: *amt_fn,
                credit_account: credit_acct.clone(),
                line_allocations: per_line,
            }
        })
        .collect();

    let payload = PoLandedCostCapitalizedPayload {
        po_id: po.id.clone(),
        gr_id: gr.gr_id.clone(),
        posting_date,
        currency: gr.currency,
        functional_currency: po.functional_currency,
        fx_rate_to_functional: fx_rate,
        journal_entry_id: je_id.clone(),
        charges: charges.to_vec(),
        charge_accruals,
        line_allocations,
        charge_records: charge_records.clone(),
    };

    let env = EventEnvelope::new(
        po.company.clone(),
        Some(po.plant.clone()),
        &actor.id,
        writer_id,
        "po",
        &po.id,
        "po.landed_cost_capitalized",
        serde_json::to_value(&payload)?,
    );

    let mut journal_entry = JournalEntry {
        id: je_id,
        company: po.company.clone(),
        posting_date,
        document_date: posting_date,
        period: FiscalPeriod::from_date(posting_date),
        reference: format!("LC-CAP:{}:{}", po.id, gr.gr_id),
        source_event_id: Some(env.id),
        reverses_entry_id: None,
        lines: combined_lines,
        posted_by: actor.id.clone(),
    };
    journal_entry.validate_balanced()?;

    let appended = store.append(&[env])?;
    let saved_ev = appended.into_iter().next().ok_or_else(|| {
        ErpError::Storage("po.landed_cost_capitalized event was not appended".into())
    })?;
    journal_entry.source_event_id = Some(saved_ev.id);

    // Update process cache with per-charge accruals for instant in-memory lookups.
    for rec in charge_records {
        record_po_landed_cost_capitalized_meta(po, rec);
    }

    Ok(CapitalizedLandedCostResult {
        po_id: po.id.clone(),
        gr_id: gr.gr_id.clone(),
        charges: charges.to_vec(),
        batch_summary,
        capitalized_lines,
        journal_entry,
        event: saved_ev,
    })
}

/// Matches a carrier, customs broker, or tariff invoice against a previously capitalized landed
/// cost accrual on `po`, clearing `2110 GR/IR` to exact `0.00`, sweeping any penny-rounding or
/// rate delta within `max_variance_abs` to `5100 PPV`, and crediting `2100 AP`.
pub fn match_landed_cost_invoice(
    po: &PurchaseOrder,
    invoice: &LandedCostInvoice,
    max_variance_abs: Decimal,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<LandedCostInvoiceMatchResult> {
    Authorizer::check(
        actor,
        Permission::PostInvoice,
        &po.company,
        Some(&po.plant),
    )?;
    ensure_period_writable_for_procure(store, actor, &po.company, invoice.posting_date)?;

    if invoice.invoice_id.trim().is_empty() {
        return Err(ErpError::Validation("invoice_id cannot be empty".into()));
    }
    if invoice.company != po.company {
        return Err(ErpError::Validation(format!(
            "landed cost invoice '{}' company '{}' != PO company '{}'",
            invoice.invoice_id, invoice.company, po.company
        )));
    }
    if invoice.po_id != po.id {
        return Err(ErpError::Validation(format!(
            "landed cost invoice '{}' PO '{}' != target PO '{}'",
            invoice.invoice_id, invoice.po_id, po.id
        )));
    }
    if invoice.billed_amount.is_negative() {
        return Err(ErpError::Validation(format!(
            "landed cost invoice '{}' billed_amount cannot be negative",
            invoice.invoice_id
        )));
    }
    if max_variance_abs < Decimal::ZERO {
        return Err(ErpError::Validation(
            "max_variance_abs cannot be negative".into(),
        ));
    }
    if invoice.fx_rate_to_functional <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "landed cost invoice fx_rate_to_functional must be positive".into(),
        ));
    }
    if invoice.functional_currency != po.functional_currency {
        return Err(ErpError::CurrencyMismatch {
            expected: po.functional_currency,
            actual: invoice.functional_currency,
        });
    }
    if invoice.billed_amount.currency == invoice.functional_currency
        && invoice.fx_rate_to_functional != Decimal::ONE
    {
        return Err(ErpError::Validation(
            "fx_rate_to_functional must be 1 when invoice currency == functional_currency".into(),
        ));
    }

    let meta = po.load_gr_ir_meta_from_store(store)?;
    if meta.invoiced_landed_charge_ids.contains(&invoice.charge_id) {
        return Err(ErpError::Validation(format!(
            "landed cost charge '{}' on PO '{}' has already been invoiced",
            invoice.charge_id, po.id
        )));
    }
    let accrual = meta
        .capitalized_landed_charges
        .get(&invoice.charge_id)
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "capitalized landed cost charge '{}' not found on PO '{}'",
                invoice.charge_id, po.id
            ))
        })?;

    if invoice.billed_amount.currency != accrual.currency {
        return Err(ErpError::CurrencyMismatch {
            expected: accrual.currency,
            actual: invoice.billed_amount.currency,
        });
    }

    let ccy = accrual.currency;
    let fn_ccy = invoice.functional_currency;
    let fn_dp = fn_ccy.minor_units();
    let accrued = Money::new(accrual.amount_tx, ccy).rounded();
    let billed = invoice.billed_amount.rounded();
    let variance = billed.checked_sub(accrued)?;

    if variance.amount.abs() > max_variance_abs {
        return Err(ErpError::Validation(format!(
            "landed cost invoice '{}' variance {} exceeds max_variance_abs {}",
            invoice.invoice_id, variance, max_variance_abs
        )));
    }

    let fx = if ccy == fn_ccy {
        Decimal::ONE
    } else {
        invoice.fx_rate_to_functional
    };
    let fn_gr_ir = accrual.amount_fn;
    let fn_ap = if ccy == fn_ccy {
        billed.amount
    } else {
        billed
            .amount
            .checked_mul(fx)
            .ok_or_else(|| ErpError::Validation("landed cost AP functional overflow".into()))?
            .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven)
    };
    let fn_ppv = if ccy == fn_ccy {
        variance.amount
    } else {
        variance
            .amount
            .checked_mul(fx)
            .ok_or_else(|| ErpError::Validation("landed cost PPV functional overflow".into()))?
            .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven)
    };
    let fn_fx_delta = fn_ap - fn_gr_ir - fn_ppv;

    let memo_base = format!(
        "Landed cost bill {} for charge {} on PO {} GR {}",
        invoice.invoice_id, invoice.charge_id, po.id, accrual.gr_id
    );
    let mut j_lines = Vec::new();

    let mut dr_gr_ir = JournalLine::debit(
        accrual.credit_account.clone(),
        accrued.amount,
        ccy,
        format!("Clear GR/IR accrual: {memo_base}"),
    );
    dr_gr_ir.functional_currency = fn_ccy;
    dr_gr_ir.functional_debit = fn_gr_ir;
    dr_gr_ir.functional_credit = Decimal::ZERO;
    j_lines.push(dr_gr_ir);

    if variance.is_positive() {
        let mut dr_ppv = JournalLine::debit(
            accounts::PURCHASE_PRICE_VARIANCE,
            variance.amount,
            ccy,
            format!("Unfavorable landed cost PPV: {memo_base}"),
        );
        dr_ppv.functional_currency = fn_ccy;
        dr_ppv.functional_debit = fn_ppv.max(Decimal::ZERO);
        dr_ppv.functional_credit = (-fn_ppv).max(Decimal::ZERO);
        j_lines.push(dr_ppv);
    } else if variance.is_negative() {
        let mut cr_ppv = JournalLine::credit(
            accounts::PURCHASE_PRICE_VARIANCE,
            variance.amount.abs(),
            ccy,
            format!("Favorable landed cost PPV: {memo_base}"),
        );
        cr_ppv.functional_currency = fn_ccy;
        cr_ppv.functional_debit = fn_ppv.max(Decimal::ZERO);
        cr_ppv.functional_credit = (-fn_ppv).max(Decimal::ZERO);
        j_lines.push(cr_ppv);
    }

    if fn_fx_delta > Decimal::ZERO {
        let mut dr_fx = JournalLine::debit(
            accounts::FX_REALIZED_GAIN_LOSS,
            Decimal::ZERO,
            ccy,
            format!("Realized FX loss on landed cost GR/IR: {memo_base}"),
        );
        dr_fx.functional_currency = fn_ccy;
        dr_fx.functional_debit = fn_fx_delta;
        dr_fx.functional_credit = Decimal::ZERO;
        j_lines.push(dr_fx);
    } else if fn_fx_delta < Decimal::ZERO {
        let mut cr_fx = JournalLine::credit(
            accounts::FX_REALIZED_GAIN_LOSS,
            Decimal::ZERO,
            ccy,
            format!("Realized FX gain on landed cost GR/IR: {memo_base}"),
        );
        cr_fx.functional_currency = fn_ccy;
        cr_fx.functional_debit = Decimal::ZERO;
        cr_fx.functional_credit = -fn_fx_delta;
        j_lines.push(cr_fx);
    }

    let mut cr_ap = JournalLine::credit(
        accounts::ACCOUNTS_PAYABLE,
        billed.amount,
        ccy,
        format!("AP payable: {memo_base}"),
    );
    cr_ap.functional_currency = fn_ccy;
    cr_ap.functional_debit = Decimal::ZERO;
    cr_ap.functional_credit = fn_ap;
    j_lines.push(cr_ap);

    let je_id = format!("JE-LC-INV-{}", invoice.invoice_id);
    let payload = PoLandedCostInvoicedPayload {
        po_id: po.id.clone(),
        gr_id: accrual.gr_id.clone(),
        charge_id: invoice.charge_id.clone(),
        invoice_id: invoice.invoice_id.clone(),
        vendor_id: invoice.vendor_id.clone(),
        posting_date: invoice.posting_date,
        accrued_amount: accrued,
        billed_amount: billed,
        variance_ppv: variance,
        journal_entry_id: je_id.clone(),
    };
    let env = EventEnvelope::new(
        po.company.clone(),
        Some(po.plant.clone()),
        &actor.id,
        writer_id,
        "po",
        &po.id,
        "po.landed_cost_invoiced",
        serde_json::to_value(&payload)?,
    );

    let mut journal_entry = JournalEntry {
        id: je_id,
        company: po.company.clone(),
        posting_date: invoice.posting_date,
        document_date: invoice.invoice_date,
        period: FiscalPeriod::from_date(invoice.posting_date),
        reference: format!("LC-INV:{}", invoice.invoice_id),
        source_event_id: Some(env.id),
        reverses_entry_id: None,
        lines: j_lines,
        posted_by: actor.id.clone(),
    };
    journal_entry.validate_balanced()?;

    let appended = store.append(&[env])?;
    let saved_ev = appended.into_iter().next().ok_or_else(|| {
        ErpError::Storage("po.landed_cost_invoiced event was not appended".into())
    })?;
    journal_entry.source_event_id = Some(saved_ev.id);

    record_po_landed_cost_invoiced_meta(po, &invoice.charge_id);

    Ok(LandedCostInvoiceMatchResult {
        po_id: po.id.clone(),
        gr_id: accrual.gr_id.clone(),
        charge_id: invoice.charge_id.clone(),
        invoice_id: invoice.invoice_id.clone(),
        accrued_amount: accrued,
        billed_amount: billed,
        variance_ppv: variance,
        journal_entry,
        event: saved_ev,
    })
}
