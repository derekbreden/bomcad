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

use crate::po::{
    ensure_period_writable_for_procure, snapshot_po_gr_ir_meta, PoGrIrMetadata, PoStatus,
    PurchaseOrder,
};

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
    let meta = snapshot_po_gr_ir_meta(po);
    three_way_match_with_meta_inner(po, invoice, tolerance, posted_by, &meta).map(|(r, _)| r)
}

/// Computes the exact historical GR/IR clearing amounts `(tx_amount, fn_amount)` for clearing
/// quantity `[skip_qty, skip_qty + clear_qty]` across `po.receipts` FIFO slices for `po_line_no`.
/// Ensures partial-GR penny rounding and historical GR FX rates clear GL `2110` to exact `0.00`.
fn historical_gr_ir_clear(
    po: &PurchaseOrder,
    meta: &PoGrIrMetadata,
    po_line_no: u32,
    skip_qty: Decimal,
    clear_qty: Decimal,
) -> ErpResult<(Decimal, Decimal)> {
    if clear_qty <= Decimal::ZERO {
        return Ok((Decimal::ZERO, Decimal::ZERO));
    }

    let tx_dp = po.currency.minor_units();
    let fn_dp = po.functional_currency.minor_units();
    let mut to_skip = skip_qty.max(Decimal::ZERO);
    let mut to_clear = clear_qty;
    let mut total_tx = Decimal::ZERO;
    let mut total_fn = Decimal::ZERO;

    for receipt in &po.receipts {
        let gr_meta = meta.gr_fx_and_fn.get(&receipt.gr_id);
        let gr_fx = gr_meta.map(|(fx, _)| *fx).unwrap_or(po.fx_rate_to_functional);

        for (line_idx, rl) in receipt.lines.iter().enumerate() {
            if rl.po_line_no != po_line_no || rl.quantity_received <= Decimal::ZERO {
                continue;
            }
            if to_clear <= Decimal::ZERO {
                break;
            }

            let slice_qty = rl.quantity_received;
            let slice_tx = rl.extended_value.amount;
            let slice_fn = match gr_meta
                .and_then(|(_, fns)| {
                    fns.get(line_idx)
                        .filter(|(ln, _)| *ln == po_line_no)
                        .map(|(_, f)| *f)
                })
                .or_else(|| {
                    gr_meta.and_then(|(_, fns)| {
                        fns.iter()
                            .find(|(ln, _)| *ln == po_line_no)
                            .map(|(_, f)| *f)
                    })
                }) {
                Some(f) => f,
                None if po.currency == po.functional_currency => slice_tx,
                None => slice_tx
                    .checked_mul(gr_fx)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "PO '{}' line {}: numeric overflow converting GR/IR slice to functional currency",
                            po.id, po_line_no
                        ))
                    })?
                    .round_dp(fn_dp),
            };

            if to_skip >= slice_qty {
                to_skip -= slice_qty;
                continue;
            }

            // Compute cleared slice amounts via telescoping cumulative rounding:
            //   cum(q) = round(slice * q / slice_qty), take = cum(skip + take) - cum(skip)
            // so the sum across ANY partition of partial invoices equals `slice_tx`/`slice_fn` exactly.
            let skip = to_skip;
            to_skip = Decimal::ZERO;
            let rem_qty = slice_qty.checked_sub(skip).ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO '{}' line {}: numeric overflow computing remaining GR slice quantity",
                    po.id, po_line_no
                ))
            })?;
            let take = to_clear.min(rem_qty);
            let skip_plus_take = skip.checked_add(take).ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO '{}' line {}: numeric overflow summing cleared GR slice quantity",
                    po.id, po_line_no
                ))
            })?;
            let cum_round = |total: Decimal, q: Decimal, dp: u32| -> ErpResult<Decimal> {
                if q <= Decimal::ZERO {
                    Ok(Decimal::ZERO)
                } else if q >= slice_qty {
                    Ok(total)
                } else {
                    let exact = if let Some(num) = total.checked_mul(q) {
                        num.checked_div(slice_qty).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {}: numeric overflow dividing GR/IR clearing share",
                                po.id, po_line_no
                            ))
                        })?
                    } else {
                        let ratio = q.checked_div(slice_qty).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {}: numeric overflow computing GR/IR clearing ratio",
                                po.id, po_line_no
                            ))
                        })?;
                        total.checked_mul(ratio).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {}: numeric overflow multiplying GR/IR clearing share",
                                po.id, po_line_no
                            ))
                        })?
                    };
                    Ok(exact
                        .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
                        .min(total))
                }
            };
            let take_tx = cum_round(slice_tx, skip_plus_take, tx_dp)?
                .checked_sub(cum_round(slice_tx, skip, tx_dp)?)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "PO '{}' line {}: numeric overflow computing cleared GR/IR tx amount",
                        po.id, po_line_no
                    ))
                })?;
            let take_fn = cum_round(slice_fn, skip_plus_take, fn_dp)?
                .checked_sub(cum_round(slice_fn, skip, fn_dp)?)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "PO '{}' line {}: numeric overflow computing cleared GR/IR functional amount",
                        po.id, po_line_no
                    ))
                })?;

            total_tx = total_tx.checked_add(take_tx).ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO '{}' line {}: numeric overflow accumulating cleared GR/IR tx amount",
                    po.id, po_line_no
                ))
            })?;
            total_fn = total_fn.checked_add(take_fn).ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO '{}' line {}: numeric overflow accumulating cleared GR/IR functional amount",
                    po.id, po_line_no
                ))
            })?;
            to_clear -= take;
        }
    }

    Ok((total_tx, total_fn))
}

fn three_way_match_with_meta_inner(
    po: &PurchaseOrder,
    invoice: &VendorInvoice,
    tolerance: &MatchTolerance,
    posted_by: impl Into<String>,
    meta: &PoGrIrMetadata,
) -> ErpResult<(ThreeWayMatchResult, Vec<(u32, Decimal)>)> {
    if invoice.invoice_id.trim().is_empty() {
        return Err(ErpError::Validation("invoice_id cannot be empty".into()));
    }
    if po.id != invoice.po_id {
        return Err(ErpError::Validation(format!(
            "invoice '{}' references PO '{}' which does not match target PO '{}'",
            invoice.invoice_id, invoice.po_id, po.id
        )));
    }
    if meta.matched_invoice_ids.contains(&invoice.invoice_id) {
        return Err(ErpError::Validation(format!(
            "invoice '{}' has already been matched to PO '{}'",
            invoice.invoice_id, po.id
        )));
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
    if invoice.functional_currency != po.functional_currency {
        return Err(ErpError::CurrencyMismatch {
            expected: po.functional_currency,
            actual: invoice.functional_currency,
        });
    }
    if invoice.currency == invoice.functional_currency
        && invoice.fx_rate_to_functional != Decimal::ONE
    {
        return Err(ErpError::Validation(format!(
            "invoice '{}' fx_rate_to_functional must be 1 when currency == functional_currency ({})",
            invoice.invoice_id, invoice.functional_currency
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

    // Track cumulative billed qty AND cumulative cleared GR qty per PO line within this invoice.
    let mut invoice_qty_by_po_line: BTreeMap<u32, Decimal> = BTreeMap::new();
    let mut cleared_gr_in_this_invoice: BTreeMap<u32, Decimal> = BTreeMap::new();
    let mut cleared_gr_updates: Vec<(u32, Decimal)> = Vec::with_capacity(invoice.lines.len());
    let mut details = Vec::with_capacity(invoice.lines.len());
    let mut historical_fn_gr_ir: Vec<Decimal> = Vec::with_capacity(invoice.lines.len());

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
            .try_fold(Decimal::ZERO, |acc, rl| {
                acc.checked_add(rl.quantity_received).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow summing goods receipts for PO line {}",
                        inv_line.line_no, po_line.line_no
                    ))
                })
            })?;
        let effective_received = gr_sum.min(po_line.received_qty);

        let running = invoice_qty_by_po_line
            .entry(po_line.line_no)
            .or_insert(Decimal::ZERO);
        *running = running.checked_add(inv_line.invoiced_qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "invoice line {}: numeric overflow summing invoiced_qty for PO line {}",
                inv_line.line_no, po_line.line_no
            ))
        })?;
        let cumulative_billed = po_line
            .invoiced_qty
            .checked_add(*running)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invoice line {}: numeric overflow computing cumulative_billed for PO line {}",
                    inv_line.line_no, po_line.line_no
                ))
            })?;

        if effective_received <= Decimal::ZERO {
            reasons.push(MatchBlockReason::NoGoodsReceived {
                po_line_no: po_line.line_no,
            });
        } else {
            let tol_factor = Decimal::ONE
                .checked_add(tolerance.qty_pct)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow computing qty tolerance factor",
                        inv_line.line_no
                    ))
                })?;
            let allowed_max = effective_received
                .checked_mul(tol_factor)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow computing allowed_max qty",
                        inv_line.line_no
                    ))
                })?
                .normalize();
            if cumulative_billed > allowed_max {
                reasons.push(MatchBlockReason::BilledQtyExceedsReceived {
                    po_line_no: po_line.line_no,
                    cumulative_billed,
                    received: effective_received,
                    allowed_max,
                });
            }
        }

        let raw_inv_amt = inv_line
            .invoiced_qty
            .checked_mul(inv_line.invoiced_unit_price)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invoice line {}: numeric overflow computing invoiced_qty * invoiced_unit_price",
                    inv_line.line_no
                ))
            })?;
        let computed_inv_amt = Money::new(raw_inv_amt, invoice.currency).rounded();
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

        // Clear 2110 GR/IR up to `min(effective_received, cumulative_billed)` starting from actual
        // previously cleared GR qty (distinct from `invoiced_qty` when prior qty-tolerance
        // overbilling exceeded GR-1), so subsequent GR-2 + INV-2 clears 100% of 2110 and reverses
        // temporary overbilling PPV cleanly.
        let prior_cleared_gr = meta
            .cleared_gr_qty_by_line
            .get(&po_line.line_no)
            .copied()
            .unwrap_or_else(|| po_line.invoiced_qty.min(effective_received));
        let cleared_before_line = prior_cleared_gr
            + cleared_gr_in_this_invoice
                .get(&po_line.line_no)
                .copied()
                .unwrap_or(Decimal::ZERO);
        let target_cum_cleared = effective_received.min(cumulative_billed);
        let billable_against_gr = (target_cum_cleared - cleared_before_line).max(Decimal::ZERO);
        *cleared_gr_in_this_invoice
            .entry(po_line.line_no)
            .or_insert(Decimal::ZERO) += billable_against_gr;
        cleared_gr_updates.push((po_line.line_no, billable_against_gr));

        let (hist_gr_tx, hist_gr_fn) = historical_gr_ir_clear(
            po,
            meta,
            po_line.line_no,
            cleared_before_line,
            billable_against_gr,
        )?;
        let gr_ir_amt = Money::new(hist_gr_tx, invoice.currency).rounded();
        let variance = inv_amt.checked_sub(gr_ir_amt)?;

        // Evaluate price and total absolute variance (capping BOTH unit-price PPV and quantity
        // overbilling PPV against `tolerance.abs_amount`, while allowing sub-cent partial-GR
        // penny rounding on matched quantities).
        let raw_theoretical_po = inv_line
            .invoiced_qty
            .checked_mul(po_line.unit_price)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invoice line {}: numeric overflow computing theoretical PO amount",
                    inv_line.line_no
                ))
            })?;
        let theoretical_po_amt = Money::new(raw_theoretical_po, invoice.currency).rounded();
        let tolerance_variance = inv_amt.checked_sub(theoretical_po_amt)?;
        let raw_theoretical_gr = billable_against_gr
            .checked_mul(po_line.unit_price)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invoice line {}: numeric overflow computing theoretical GR amount",
                    inv_line.line_no
                ))
            })?;
        let theoretical_gr_amt = Money::new(raw_theoretical_gr, invoice.currency).rounded();
        let qty_and_price_variance = inv_amt.checked_sub(theoretical_gr_amt)?;

        let pct_diff = if po_line.unit_price.is_zero() {
            if inv_line.invoiced_unit_price.is_zero() {
                Decimal::ZERO
            } else {
                Decimal::MAX
            }
        } else {
            let price_diff = inv_line
                .invoiced_unit_price
                .checked_sub(po_line.unit_price)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow computing price variance difference",
                        inv_line.line_no
                    ))
                })?
                .abs();
            price_diff
                .checked_div(po_line.unit_price)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow computing price variance percentage",
                        inv_line.line_no
                    ))
                })?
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

        let effective_abs_variance = if inv_line.invoiced_qty > billable_against_gr
            && qty_and_price_variance.amount.abs() > tolerance_variance.amount.abs()
        {
            qty_and_price_variance
        } else {
            tolerance_variance
        };
        if effective_abs_variance.amount.abs() > tolerance.abs_amount {
            reasons.push(MatchBlockReason::AmountVarianceExceedsTolerance {
                po_line_no: po_line.line_no,
                variance: effective_abs_variance,
                max_abs: Money::new(tolerance.abs_amount, invoice.currency).rounded(),
            });
        }

        historical_fn_gr_ir.push(hist_gr_fn);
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
        return Ok((
            ThreeWayMatchResult::Blocked {
                reasons,
                lines: details,
            },
            Vec::new(),
        ));
    }

    // Build balanced journal entry:
    //   DR GR/IR Clearing (2110)   = historical GR tx & functional amount
    //   DR/CR PPV (5100)           = price/rounding/qty-tolerance variance (at invoice FX rate)
    //   DR/CR FX Realized (6100)   = GR-vs-invoice FX delta on historical GR/IR accrual
    //   CR AP (2100)               = invoice_amount (at invoice FX rate)
    let ccy = invoice.currency;
    let fn_ccy = invoice.functional_currency;
    let fn_dp = fn_ccy.minor_units();
    let fx = if ccy == fn_ccy {
        Decimal::ONE
    } else {
        invoice.fx_rate_to_functional
    };

    let mut j_lines = Vec::with_capacity(details.len() * 4);
    let mut total_ppv = Money::zero(ccy);
    let mut any_line_variance = false;

    for (idx, d) in details.iter().enumerate() {
        total_ppv = total_ppv.checked_add(d.price_variance)?;
        if !d.price_variance.is_zero() {
            any_line_variance = true;
        }

        let fn_gr_ir = if ccy == fn_ccy {
            d.gr_ir_clearing_amount.amount
        } else {
            historical_fn_gr_ir[idx]
        };
        let fn_ap = if ccy == fn_ccy {
            d.invoice_amount.amount
        } else {
            d.invoice_amount
                .amount
                .checked_mul(fx)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow converting AP amount to functional currency",
                        d.invoice_line_no
                    ))
                })?
                .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven)
        };
        let fn_ppv = if ccy == fn_ccy {
            d.price_variance.amount
        } else {
            d.price_variance
                .amount
                .checked_mul(fx)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "invoice line {}: numeric overflow converting PPV amount to functional currency",
                        d.invoice_line_no
                    ))
                })?
                .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven)
        };
        // Functional FX delta between historical GR accrual and invoice FX rate.
        let fn_fx_delta = fn_ap
            .checked_sub(fn_gr_ir)
            .and_then(|v| v.checked_sub(fn_ppv))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "invoice line {}: numeric overflow computing functional FX delta",
                    d.invoice_line_no
                ))
            })?;

        let memo_base = format!(
            "3-way match INV {} PO {} line {} ({})",
            invoice.invoice_id, po.id, d.po_line_no, d.part_id
        );

        if !d.gr_ir_clearing_amount.is_zero() || !fn_gr_ir.is_zero() {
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
        }

        if d.price_variance.is_positive() {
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
        } else if d.price_variance.is_negative() {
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

        if fn_fx_delta > Decimal::ZERO {
            // Invoice payable exceeds historical GR functional accrual -> FX loss (DR 6100).
            let mut dr_fx = JournalLine::debit(
                accounts::FX_REALIZED_GAIN_LOSS,
                Decimal::ZERO,
                ccy,
                format!("Realized FX loss on GR/IR clearing: {memo_base}"),
            )
            .with_wbs(d.wbs_id.clone())
            .with_part(Some(d.part_id.clone()), None);
            dr_fx.functional_currency = fn_ccy;
            dr_fx.functional_debit = fn_fx_delta;
            dr_fx.functional_credit = Decimal::ZERO;
            j_lines.push(dr_fx);
        } else if fn_fx_delta < Decimal::ZERO {
            // Invoice payable is below historical GR functional accrual -> FX gain (CR 6100).
            let mut cr_fx = JournalLine::credit(
                accounts::FX_REALIZED_GAIN_LOSS,
                Decimal::ZERO,
                ccy,
                format!("Realized FX gain on GR/IR clearing: {memo_base}"),
            )
            .with_wbs(d.wbs_id.clone())
            .with_part(Some(d.part_id.clone()), None);
            cr_fx.functional_currency = fn_ccy;
            cr_fx.functional_debit = Decimal::ZERO;
            cr_fx.functional_credit = -fn_fx_delta;
            j_lines.push(cr_fx);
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
        Ok((
            ThreeWayMatchResult::MatchedWithVariance {
                lines: details,
                total_ppv: total_ppv.rounded(),
                journal_entry,
            },
            cleared_gr_updates,
        ))
    } else {
        Ok((
            ThreeWayMatchResult::Matched {
                lines: details,
                journal_entry,
            },
            cleared_gr_updates,
        ))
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
    ensure_period_writable_for_procure(store, actor, &po.company, invoice.posting_date)?;
    let meta = po.load_gr_ir_meta_from_store(store)?;
    let (mut result, cleared_gr_updates) =
        three_way_match_with_meta_inner(po, invoice, tolerance, &actor.id, &meta)?;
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
                &cleared_gr_updates,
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
