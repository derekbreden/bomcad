//! 3-Way Match Engine: PO Line <-> Cumulative Goods Receipts <-> Vendor Invoice Lines
//! with configurable tolerances, block diagnostics, and balanced GR/IR + PPV -> AP journal entries.

use std::collections::BTreeMap;
use std::fmt;

use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventStore,
    FiscalPeriod, JournalEntry, JournalLine, Money, PartId, Permission, VendorId, WbsId,
};

use crate::po::{PoStatus, PurchaseOrder};

/// Configurable tolerances for 3-way invoice matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchTolerance {
    /// Maximum fractional quantity over-billing above cumulative received qty (e.g. `0.02` = 2%).
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_pct: Decimal,
    /// Maximum fractional unit-price variance vs PO unit price (e.g. `0.05` = 5%).
    #[serde(with = "rust_decimal::serde::str")]
    pub price_pct: Decimal,
    /// Maximum absolute monetary variance per invoice line (in invoice currency).
    #[serde(with = "rust_decimal::serde::str")]
    pub abs_amount: Decimal,
}

impl MatchTolerance {
    pub fn new(qty_pct: Decimal, price_pct: Decimal, abs_amount: Decimal) -> ErpResult<Self> {
        if qty_pct < Decimal::ZERO || price_pct < Decimal::ZERO || abs_amount < Decimal::ZERO {
            return Err(ErpError::Validation(
                "match tolerances cannot be negative".into(),
            ));
        }
        Ok(Self {
            qty_pct,
            price_pct,
            abs_amount,
        })
    }

    /// Zero-tolerance strict matching (exact quantity <= received, exact PO price).
    pub fn strict() -> Self {
        Self {
            qty_pct: Decimal::ZERO,
            price_pct: Decimal::ZERO,
            abs_amount: Decimal::ZERO,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorInvoiceLine {
    pub line_no: u32,
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_unit_price: Decimal,
    /// Optional explicit line amount; if omitted, computed as `round(invoiced_qty * invoiced_unit_price)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoiced_amount: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorInvoice {
    pub invoice_id: String,
    pub company: CompanyCode,
    pub vendor_id: VendorId,
    pub po_id: String,
    pub invoice_date: NaiveDate,
    pub posting_date: NaiveDate,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub lines: Vec<VendorInvoiceLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchBlockReason {
    PoNotMatchableStatus {
        po_id: String,
        status: PoStatus,
    },
    VendorMismatch {
        po_vendor: VendorId,
        invoice_vendor: VendorId,
    },
    CurrencyMismatch {
        po_currency: Currency,
        invoice_currency: Currency,
    },
    CompanyMismatch {
        po_company: CompanyCode,
        invoice_company: CompanyCode,
    },
    PoLineNotFound {
        po_line_no: u32,
    },
    PartMismatch {
        po_line_no: u32,
        expected: PartId,
        actual: PartId,
    },
    NonPositiveQuantity {
        line_no: u32,
    },
    NegativeUnitPrice {
        line_no: u32,
    },
    NoGoodsReceived {
        po_line_no: u32,
    },
    BilledQtyExceedsReceived {
        po_line_no: u32,
        #[serde(with = "rust_decimal::serde::str")]
        cumulative_billed: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        received: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        allowed_max: Decimal,
    },
    InvoiceLineMathMismatch {
        line_no: u32,
        expected: Money,
        actual: Money,
    },
    PriceVarianceExceedsTolerance {
        po_line_no: u32,
        #[serde(with = "rust_decimal::serde::str")]
        po_unit_price: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        invoice_unit_price: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        pct_diff: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        max_pct: Decimal,
    },
    AmountVarianceExceedsTolerance {
        po_line_no: u32,
        variance: Money,
        max_abs: Money,
    },
}

impl fmt::Display for MatchBlockReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PoNotMatchableStatus { po_id, status } => {
                write!(f, "PO '{po_id}' is in non-matchable status {status:?}")
            }
            Self::VendorMismatch {
                po_vendor,
                invoice_vendor,
            } => write!(
                f,
                "vendor mismatch: PO vendor '{po_vendor}' != invoice vendor '{invoice_vendor}'"
            ),
            Self::CurrencyMismatch {
                po_currency,
                invoice_currency,
            } => write!(
                f,
                "currency mismatch: PO {po_currency} != invoice {invoice_currency}"
            ),
            Self::CompanyMismatch {
                po_company,
                invoice_company,
            } => write!(
                f,
                "company mismatch: PO '{po_company}' != invoice '{invoice_company}'"
            ),
            Self::PoLineNotFound { po_line_no } => {
                write!(f, "PO line {po_line_no} does not exist")
            }
            Self::PartMismatch {
                po_line_no,
                expected,
                actual,
            } => write!(
                f,
                "PO line {po_line_no} part mismatch: expected '{expected}', got '{actual}'"
            ),
            Self::NonPositiveQuantity { line_no } => {
                write!(f, "invoice line {line_no} has non-positive quantity")
            }
            Self::NegativeUnitPrice { line_no } => {
                write!(f, "invoice line {line_no} has negative unit price")
            }
            Self::NoGoodsReceived { po_line_no } => {
                write!(f, "PO line {po_line_no} has zero goods received")
            }
            Self::BilledQtyExceedsReceived {
                po_line_no,
                cumulative_billed,
                received,
                allowed_max,
            } => write!(
                f,
                "PO line {po_line_no} cumulative billed qty ({cumulative_billed}) exceeds received ({received}; max allowed {allowed_max})"
            ),
            Self::InvoiceLineMathMismatch {
                line_no,
                expected,
                actual,
            } => write!(
                f,
                "invoice line {line_no} explicit amount ({actual}) != qty * unit_price ({expected})"
            ),
            Self::PriceVarianceExceedsTolerance {
                po_line_no,
                po_unit_price,
                invoice_unit_price,
                pct_diff,
                max_pct,
            } => write!(
                f,
                "PO line {po_line_no} price variance {pct_diff} exceeds max {max_pct} (PO {po_unit_price} vs invoice {invoice_unit_price})"
            ),
            Self::AmountVarianceExceedsTolerance {
                po_line_no,
                variance,
                max_abs,
            } => write!(
                f,
                "PO line {po_line_no} absolute variance ({variance}) exceeds tolerance ({max_abs})"
            ),
        }
    }
}

/// Line-level 3-way reconciliation detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineMatchDetail {
    pub invoice_line_no: u32,
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub po_ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub previously_invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub po_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_unit_price: Decimal,
    /// `round(invoiced_qty * po_unit_price)` cleared from GR/IR (`2110`).
    pub gr_ir_clearing_amount: Money,
    /// `round(invoiced_qty * invoiced_unit_price)` credited to AP (`2100`).
    pub invoice_amount: Money,
    /// `invoice_amount - gr_ir_clearing_amount` (+ = unfavorable PPV debit; - = favorable PPV credit).
    pub price_variance: Money,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
}

/// Outcome of 3-way matching a vendor invoice against a PO and its cumulative goods receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ThreeWayMatchResult {
    Matched {
        lines: Vec<LineMatchDetail>,
        journal_entry: JournalEntry,
    },
    MatchedWithVariance {
        lines: Vec<LineMatchDetail>,
        total_ppv: Money,
        journal_entry: JournalEntry,
    },
    Blocked {
        reasons: Vec<MatchBlockReason>,
        lines: Vec<LineMatchDetail>,
    },
}

/// Performs a pure 3-way match comparing PO lines, cumulative goods receipts, and vendor invoice lines
/// against `tolerance`, returning `Matched`, `MatchedWithVariance` (with `DR GR/IR + DR/CR PPV 5100 / CR AP 2100`),
/// or `Blocked { reasons }`.
pub fn three_way_match(
    po: &PurchaseOrder,
    invoice: &VendorInvoice,
    tolerance: &MatchTolerance,
    posted_by: impl Into<String>,
) -> ErpResult<ThreeWayMatchResult> {
    if invoice.invoice_id.trim().is_empty() {
        return Err(ErpError::Validation("invoice_id cannot be empty".into()));
    }
    if invoice.lines.is_empty() {
        return Err(ErpError::Validation(format!(
            "invoice '{}' must contain at least one line",
            invoice.invoice_id
        )));
    }
    if invoice.fx_rate_to_functional <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "invoice '{}' fx_rate_to_functional must be positive",
            invoice.invoice_id
        )));
    }

    let mut reasons = Vec::new();

    if !matches!(
        po.status,
        PoStatus::PartiallyReceived | PoStatus::Received | PoStatus::Invoiced
    ) {
        reasons.push(MatchBlockReason::PoNotMatchableStatus {
            po_id: po.id.clone(),
            status: po.status,
        });
    }
    if po.company != invoice.company {
        reasons.push(MatchBlockReason::CompanyMismatch {
            po_company: po.company.clone(),
            invoice_company: invoice.company.clone(),
        });
    }
    if po.vendor_id != invoice.vendor_id {
        reasons.push(MatchBlockReason::VendorMismatch {
            po_vendor: po.vendor_id.clone(),
            invoice_vendor: invoice.vendor_id.clone(),
        });
    }
    if po.currency != invoice.currency {
        reasons.push(MatchBlockReason::CurrencyMismatch {
            po_currency: po.currency,
            invoice_currency: invoice.currency,
        });
    }

    // Track cumulative billed qty per PO line within this invoice as well (in case multiple invoice
    // lines reference the same PO line).
    let mut invoice_qty_by_po_line: BTreeMap<u32, Decimal> = BTreeMap::new();
    let mut details = Vec::with_capacity(invoice.lines.len());

    for inv_line in &invoice.lines {
        if inv_line.invoiced_qty <= Decimal::ZERO {
            reasons.push(MatchBlockReason::NonPositiveQuantity {
                line_no: inv_line.line_no,
            });
            continue;
        }
        if inv_line.invoiced_unit_price < Decimal::ZERO {
            reasons.push(MatchBlockReason::NegativeUnitPrice {
                line_no: inv_line.line_no,
            });
            continue;
        }

        let Some(po_line) = po.lines.iter().find(|l| l.line_no == inv_line.po_line_no) else {
            reasons.push(MatchBlockReason::PoLineNotFound {
                po_line_no: inv_line.po_line_no,
            });
            continue;
        };

        if po_line.part_id != inv_line.part_id {
            reasons.push(MatchBlockReason::PartMismatch {
                po_line_no: po_line.line_no,
                expected: po_line.part_id.clone(),
                actual: inv_line.part_id.clone(),
            });
        }

        // Cross-check cumulative received directly from PO receipts as well as po_line.received_qty.
        let gr_sum: Decimal = po
            .receipts
            .iter()
            .flat_map(|r| r.lines.iter())
            .filter(|rl| rl.po_line_no == po_line.line_no)
            .map(|rl| rl.quantity_received)
            .sum();
        let effective_received = gr_sum.min(po_line.received_qty);

        let running = invoice_qty_by_po_line
            .entry(po_line.line_no)
            .or_insert(Decimal::ZERO);
        *running += inv_line.invoiced_qty;
        let cumulative_billed = po_line.invoiced_qty + *running;

        if effective_received <= Decimal::ZERO {
            reasons.push(MatchBlockReason::NoGoodsReceived {
                po_line_no: po_line.line_no,
            });
        } else {
            let allowed_max = (effective_received * (Decimal::ONE + tolerance.qty_pct)).normalize();
            if cumulative_billed > allowed_max {
                reasons.push(MatchBlockReason::BilledQtyExceedsReceived {
                    po_line_no: po_line.line_no,
                    cumulative_billed,
                    received: effective_received,
                    allowed_max,
                });
            }
        }

        let computed_inv_amt =
            Money::new(inv_line.invoiced_qty * inv_line.invoiced_unit_price, invoice.currency)
                .rounded();
        let inv_amt = match inv_line.invoiced_amount {
            Some(explicit) => {
                let exp_money = Money::new(explicit, invoice.currency).rounded();
                if exp_money != computed_inv_amt {
                    reasons.push(MatchBlockReason::InvoiceLineMathMismatch {
                        line_no: inv_line.line_no,
                        expected: computed_inv_amt,
                        actual: exp_money,
                    });
                }
                exp_money
            }
            None => computed_inv_amt,
        };

        let gr_ir_amt =
            Money::new(inv_line.invoiced_qty * po_line.unit_price, invoice.currency).rounded();
        let variance = inv_amt.checked_sub(gr_ir_amt)?;

        let pct_diff = if po_line.unit_price.is_zero() {
            if inv_line.invoiced_unit_price.is_zero() {
                Decimal::ZERO
            } else {
                Decimal::MAX
            }
        } else {
            ((inv_line.invoiced_unit_price - po_line.unit_price).abs() / po_line.unit_price)
                .normalize()
        };

        if pct_diff > tolerance.price_pct {
            reasons.push(MatchBlockReason::PriceVarianceExceedsTolerance {
                po_line_no: po_line.line_no,
                po_unit_price: po_line.unit_price,
                invoice_unit_price: inv_line.invoiced_unit_price,
                pct_diff,
                max_pct: tolerance.price_pct,
            });
        }

        if variance.amount.abs() > tolerance.abs_amount {
            reasons.push(MatchBlockReason::AmountVarianceExceedsTolerance {
                po_line_no: po_line.line_no,
                variance,
                max_abs: Money::new(tolerance.abs_amount, invoice.currency).rounded(),
            });
        }

        details.push(LineMatchDetail {
            invoice_line_no: inv_line.line_no,
            po_line_no: po_line.line_no,
            part_id: po_line.part_id.clone(),
            po_ordered_qty: po_line.ordered_qty,
            cumulative_received_qty: effective_received,
            previously_invoiced_qty: po_line.invoiced_qty,
            invoiced_qty: inv_line.invoiced_qty,
            po_unit_price: po_line.unit_price,
            invoiced_unit_price: inv_line.invoiced_unit_price,
            gr_ir_clearing_amount: gr_ir_amt,
            invoice_amount: inv_amt,
            price_variance: variance,
            wbs_id: po_line.wbs_id.clone(),
        });
    }

    if !reasons.is_empty() {
        return Ok(ThreeWayMatchResult::Blocked {
            reasons,
            lines: details,
        });
    }

    // Build balanced journal entry:
    //   DR GR/IR Clearing (2110) = gr_ir_clearing_amount
    //   DR PPV (5100)            = price_variance        (if unfavorable > 0)
    //   CR PPV (5100)            = |price_variance|      (if favorable < 0)
    //   CR AP (2100)             = invoice_amount
    let ccy = invoice.currency;
    let fn_ccy = invoice.functional_currency;
    let fn_dp = fn_ccy.minor_units();
    let fx = if ccy == fn_ccy {
        Decimal::ONE
    } else {
        invoice.fx_rate_to_functional
    };

    let mut j_lines = Vec::with_capacity(details.len() * 3);
    let mut total_ppv = Money::zero(ccy);
    let mut any_line_variance = false;

    for d in &details {
        total_ppv = total_ppv.checked_add(d.price_variance)?;
        if !d.price_variance.is_zero() {
            any_line_variance = true;
        }

        let fn_gr_ir = (d.gr_ir_clearing_amount.amount * fx)
            .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven);
        let fn_ap = (d.invoice_amount.amount * fx)
            .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven);
        let fn_ppv = fn_ap - fn_gr_ir;

        let memo_base = format!(
            "3-way match INV {} PO {} line {} ({})",
            invoice.invoice_id, po.id, d.po_line_no, d.part_id
        );

        let mut dr_gr_ir = JournalLine::debit(
            accounts::GR_IR_CLEARING,
            d.gr_ir_clearing_amount.amount,
            ccy,
            format!("GR/IR clear: {memo_base}"),
        )
        .with_wbs(d.wbs_id.clone())
        .with_part(Some(d.part_id.clone()), None);
        dr_gr_ir.functional_currency = fn_ccy;
        dr_gr_ir.functional_debit = fn_gr_ir;
        dr_gr_ir.functional_credit = Decimal::ZERO;
        j_lines.push(dr_gr_ir);

        if d.price_variance.is_positive() || (d.price_variance.is_zero() && fn_ppv > Decimal::ZERO) {
            let mut dr_ppv = JournalLine::debit(
                accounts::PURCHASE_PRICE_VARIANCE,
                d.price_variance.amount,
                ccy,
                format!("Unfavorable PPV: {memo_base}"),
            )
            .with_wbs(d.wbs_id.clone())
            .with_part(Some(d.part_id.clone()), None);
            dr_ppv.functional_currency = fn_ccy;
            dr_ppv.functional_debit = fn_ppv.max(Decimal::ZERO);
            dr_ppv.functional_credit = (-fn_ppv).max(Decimal::ZERO);
            j_lines.push(dr_ppv);
        } else if d.price_variance.is_negative()
            || (d.price_variance.is_zero() && fn_ppv < Decimal::ZERO)
        {
            let mut cr_ppv = JournalLine::credit(
                accounts::PURCHASE_PRICE_VARIANCE,
                d.price_variance.amount.abs(),
                ccy,
                format!("Favorable PPV: {memo_base}"),
            )
            .with_wbs(d.wbs_id.clone())
            .with_part(Some(d.part_id.clone()), None);
            cr_ppv.functional_currency = fn_ccy;
            cr_ppv.functional_debit = fn_ppv.max(Decimal::ZERO);
            cr_ppv.functional_credit = (-fn_ppv).max(Decimal::ZERO);
            j_lines.push(cr_ppv);
        }

        let mut cr_ap = JournalLine::credit(
            accounts::ACCOUNTS_PAYABLE,
            d.invoice_amount.amount,
            ccy,
            format!("AP payable: {memo_base}"),
        )
        .with_wbs(d.wbs_id.clone())
        .with_part(Some(d.part_id.clone()), None);
        cr_ap.functional_currency = fn_ccy;
        cr_ap.functional_debit = Decimal::ZERO;
        cr_ap.functional_credit = fn_ap;
        j_lines.push(cr_ap);
    }

    let journal_entry = JournalEntry {
        id: format!("JE-INV-{}", invoice.invoice_id),
        company: invoice.company.clone(),
        posting_date: invoice.posting_date,
        document_date: invoice.invoice_date,
        period: FiscalPeriod::from_date(invoice.posting_date),
        reference: format!("AP-INV:{}", invoice.invoice_id),
        source_event_id: None,
        reverses_entry_id: None,
        lines: j_lines,
        posted_by: posted_by.into(),
    };
    journal_entry.validate_balanced()?;

    if any_line_variance {
        Ok(ThreeWayMatchResult::MatchedWithVariance {
            lines: details,
            total_ppv: total_ppv.rounded(),
            journal_entry,
        })
    } else {
        Ok(ThreeWayMatchResult::Matched {
            lines: details,
            journal_entry,
        })
    }
}

/// Runs 3-way match and, when not blocked, updates `po` and persists `po.invoice_matched` to `store`.
pub fn match_and_post_vendor_invoice(
    po: &mut PurchaseOrder,
    invoice: &VendorInvoice,
    tolerance: &MatchTolerance,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<ThreeWayMatchResult> {
    Authorizer::check(
        actor,
        Permission::PostInvoice,
        &po.company,
        Some(&po.plant),
    )?;
    let mut result = three_way_match(po, invoice, tolerance, &actor.id)?;
    match &mut result {
        ThreeWayMatchResult::Matched {
            lines,
            journal_entry,
        }
        | ThreeWayMatchResult::MatchedWithVariance {
            lines,
            journal_entry,
            ..
        } => {
            let qty_updates: Vec<(u32, Decimal)> = lines
                .iter()
                .map(|l| (l.po_line_no, l.invoiced_qty))
                .collect();
            let ev = po.record_invoice_match(
                &invoice.invoice_id,
                &qty_updates,
                &journal_entry.id,
                actor,
                store,
                writer_id,
            )?;
            journal_entry.source_event_id = Some(ev.id);
        }
        ThreeWayMatchResult::Blocked { .. } => {}
    }
    Ok(result)
}
