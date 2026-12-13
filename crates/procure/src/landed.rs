//! Landed Cost Allocation (freight, customs duty, tariff, brokerage) with exact penny conservation
//! and balanced inventory capitalization journal entries.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, CompanyCode, Currency, ErpError, ErpResult, FiscalPeriod, JournalEntry,
    JournalLine, LotId, Money, PartId, VendorId, WbsId,
};

use crate::po::{GoodsReceipt, PurchaseOrder};

/// Basis used to apportion a landed cost charge across goods receipt lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationBasis {
    ByValue,
    ByWeight,
    ByQuantity,
}

/// Classification of an inbound landed cost charge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LandedCostType {
    Freight,
    CustomsDuty,
    Tariff,
    Brokerage,
    Insurance,
    Handling,
    Other(String),
}

impl LandedCostType {
    pub fn label(&self) -> &str {
        match self {
            Self::Freight => "freight",
            Self::CustomsDuty => "customs_duty",
            Self::Tariff => "tariff",
            Self::Brokerage => "brokerage",
            Self::Insurance => "insurance",
            Self::Handling => "handling",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// An inbound freight, customs duty, tariff, or brokerage charge to allocate across receipt lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostCharge {
    pub id: String,
    pub cost_type: LandedCostType,
    pub description: String,
    pub amount: Money,
    pub basis: AllocationBasis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<VendorId>,
    /// Credit clearing/AP account; defaults to [`accounts::GR_IR_CLEARING`] (`2110`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_account: Option<AccountCode>,
}

/// Receipt line participating in landed cost allocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostTargetLine {
    pub gr_id: String,
    pub po_id: String,
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_weight_kg: Decimal,
}

impl LandedCostTargetLine {
    /// Builds target lines directly from a [`PurchaseOrder`] and one of its [`GoodsReceipt`]s.
    pub fn from_goods_receipt(po: &PurchaseOrder, gr: &GoodsReceipt) -> Vec<Self> {
        gr.lines
            .iter()
            .map(|gl| {
                let unit_weight = po
                    .lines
                    .iter()
                    .find(|pl| pl.line_no == gl.po_line_no)
                    .and_then(|pl| pl.weight_kg_per_unit)
                    .unwrap_or(Decimal::ZERO);
                Self {
                    gr_id: gr.gr_id.clone(),
                    po_id: gr.po_id.clone(),
                    po_line_no: gl.po_line_no,
                    part_id: gl.part_id.clone(),
                    lot_id: gl.lot_id.clone(),
                    wbs_id: gl.wbs_id.clone(),
                    quantity: gl.quantity_received,
                    line_value: gl.extended_value.amount,
                    total_weight_kg: (unit_weight * gl.quantity_received).normalize(),
                }
            })
            .collect()
    }

    fn basis_metric(&self, basis: AllocationBasis) -> Decimal {
        match basis {
            AllocationBasis::ByValue => self.line_value,
            AllocationBasis::ByWeight => self.total_weight_kg,
            AllocationBasis::ByQuantity => self.quantity,
        }
    }
}

/// Exact penny-reconciled landed cost allocation assigned to a single receipt line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocatedLineCost {
    pub gr_id: String,
    pub po_id: String,
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub basis_metric: Decimal,
    pub allocated_amount: Money,
    /// Landed cost per unit (`allocated_amount / quantity`, rounded to 6 decimal places for unit costing).
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost_adder: Decimal,
}

/// Result of allocating a single [`LandedCostCharge`] across target lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostAllocationResult {
    pub charge_id: String,
    pub cost_type: LandedCostType,
    pub basis: AllocationBasis,
    pub total_charge: Money,
    pub allocations: Vec<AllocatedLineCost>,
    pub journal_entry: JournalEntry,
}

/// Context needed to generate balanced journal entries for landed cost allocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostPostingContext {
    pub company: CompanyCode,
    pub posting_date: NaiveDate,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub posted_by: String,
}

/// Allocates a single landed cost charge across `targets` by `charge.basis` with exact penny conservation
/// (assigning any rounding remainder to the largest eligible line) and builds a balanced [`JournalEntry`].
pub fn allocate_landed_cost(
    charge: &LandedCostCharge,
    targets: &[LandedCostTargetLine],
    ctx: &LandedCostPostingContext,
) -> ErpResult<LandedCostAllocationResult> {
    if charge.id.trim().is_empty() {
        return Err(ErpError::Validation("landed cost charge id cannot be empty".into()));
    }
    if targets.is_empty() {
        return Err(ErpError::Validation(format!(
            "landed cost charge '{}' has no target receipt lines",
            charge.id
        )));
    }
    if charge.amount.is_negative() {
        return Err(ErpError::Validation(format!(
            "landed cost charge '{}' amount cannot be negative: {}",
            charge.id, charge.amount
        )));
    }
    if ctx.fx_rate_to_functional <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "landed cost fx_rate_to_functional must be positive, got {}",
            ctx.fx_rate_to_functional
        )));
    }

    let ccy = charge.amount.currency;
    let dp = ccy.minor_units();
    let total = charge.amount.rounded().amount;

    let mut metrics = Vec::with_capacity(targets.len());
    let mut metric_sum = Decimal::ZERO;
    for t in targets {
        if t.quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "target line {} on GR '{}' has non-positive quantity {}",
                t.po_line_no, t.gr_id, t.quantity
            )));
        }
        let m = t.basis_metric(charge.basis);
        if m < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "target line {} on GR '{}' has negative {:?} metric {}",
                t.po_line_no, t.gr_id, charge.basis, m
            )));
        }
        metrics.push(m);
        metric_sum = metric_sum.checked_add(m).ok_or_else(|| {
            ErpError::Validation(format!(
                "landed cost charge '{}': numeric overflow summing {:?} basis metrics",
                charge.id, charge.basis
            ))
        })?;
    }

    if metric_sum <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "landed cost charge '{}' cannot allocate {:?}: total basis metric is zero",
            charge.id, charge.basis
        )));
    }

    // Step 1 & 2: Hamilton's largest-remainder allocation in currency minor units so every line
    // share is strictly >= 0 and sums to exact `total` even when rounding remainder would exceed
    // the largest line's share (e.g., $0.03 across 5 equal lines or JPY/FX splits).
    let shares = allocate_largest_remainder(total, &metrics, dp, targets)?;
    debug_assert_eq!(shares.iter().copied().sum::<Decimal>(), total);
    debug_assert!(shares.iter().all(|s| *s >= Decimal::ZERO));

    // Build AllocatedLineCost entries.
    let mut allocations: Vec<AllocatedLineCost> = Vec::with_capacity(targets.len());
    for (i, t) in targets.iter().enumerate() {
        let amt = Money::new(shares[i], ccy);
        let unit_adder = shares[i]
            .checked_div(t.quantity)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "landed cost charge '{}': numeric overflow computing unit_cost_adder on line {}",
                    charge.id, t.po_line_no
                ))
            })?
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize();
        allocations.push(AllocatedLineCost {
            gr_id: t.gr_id.clone(),
            po_id: t.po_id.clone(),
            po_line_no: t.po_line_no,
            part_id: t.part_id.clone(),
            lot_id: t.lot_id.clone(),
            wbs_id: t.wbs_id.clone(),
            basis_metric: metrics[i],
            allocated_amount: amt,
            unit_cost_adder: unit_adder,
        });
    }

    // Step 3: balanced journal entry in both transaction currency and functional currency.
    let fn_ccy = ctx.functional_currency;
    let fn_dp = fn_ccy.minor_units();
    let fx = if ccy == fn_ccy {
        Decimal::ONE
    } else {
        ctx.fx_rate_to_functional
    };
    let fn_total = total
        .checked_mul(fx)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "landed cost charge '{}': numeric overflow converting total {total} at fx {fx}",
                charge.id
            ))
        })?
        .round_dp_with_strategy(fn_dp, RoundingStrategy::MidpointNearestEven);

    let fn_shares = if ccy == fn_ccy {
        shares.clone()
    } else if total.is_zero() {
        vec![Decimal::ZERO; targets.len()]
    } else {
        allocate_largest_remainder(fn_total, &shares, fn_dp, targets)?
    };
    debug_assert_eq!(fn_shares.iter().copied().sum::<Decimal>(), fn_total);
    debug_assert!(fn_shares.iter().all(|s| *s >= Decimal::ZERO));

    let mut j_lines = Vec::with_capacity(targets.len() + 1);
    for (i, alloc) in allocations.iter().enumerate() {
        if alloc.allocated_amount.is_zero() && fn_shares[i].is_zero() {
            continue;
        }
        let inv_account = if alloc.wbs_id.is_some() {
            accounts::INVENTORY_Q_STOCK
        } else {
            accounts::INVENTORY_RAW
        };
        let memo = format!(
            "Landed cost ({}) {} on GR {} PO {} line {} ({})",
            charge.cost_type.label(),
            charge.id,
            alloc.gr_id,
            alloc.po_id,
            alloc.po_line_no,
            alloc.part_id
        );
        let mut dl = JournalLine::debit(inv_account, alloc.allocated_amount.amount, ccy, memo)
            .with_wbs(alloc.wbs_id.clone())
            .with_part(Some(alloc.part_id.clone()), alloc.lot_id.clone());
        dl.functional_currency = fn_ccy;
        dl.functional_debit = fn_shares[i];
        dl.functional_credit = Decimal::ZERO;
        j_lines.push(dl);
    }

    let credit_acct = charge
        .credit_account
        .clone()
        .unwrap_or_else(|| AccountCode::from(accounts::GR_IR_CLEARING));
    let credit_memo = format!(
        "Landed cost clearing ({}) {} - {}",
        charge.cost_type.label(),
        charge.id,
        charge.description
    );

    if j_lines.is_empty() {
        // Explicit zero-amount balanced entry when charge == 0.00.
        let first = &targets[0];
        let inv_account = if first.wbs_id.is_some() {
            accounts::INVENTORY_Q_STOCK
        } else {
            accounts::INVENTORY_RAW
        };
        let mut dl = JournalLine::debit(inv_account, Decimal::ZERO, ccy, credit_memo.clone())
            .with_wbs(first.wbs_id.clone())
            .with_part(Some(first.part_id.clone()), first.lot_id.clone());
        dl.functional_currency = fn_ccy;
        dl.functional_debit = Decimal::ZERO;
        j_lines.push(dl);
    }

    let mut cl = JournalLine::credit(credit_acct, total, ccy, credit_memo);
    cl.functional_currency = fn_ccy;
    cl.functional_debit = Decimal::ZERO;
    cl.functional_credit = fn_total;
    j_lines.push(cl);

    let journal_entry = JournalEntry {
        id: format!("JE-LC-{}", charge.id),
        company: ctx.company.clone(),
        posting_date: ctx.posting_date,
        document_date: ctx.posting_date,
        period: FiscalPeriod::from_date(ctx.posting_date),
        reference: format!("LC:{}", charge.id),
        source_event_id: None,
        reverses_entry_id: None,
        lines: j_lines,
        posted_by: ctx.posted_by.clone(),
    };
    journal_entry.validate_balanced()?;

    Ok(LandedCostAllocationResult {
        charge_id: charge.id.clone(),
        cost_type: charge.cost_type.clone(),
        basis: charge.basis,
        total_charge: Money::new(total, ccy),
        allocations,
        journal_entry,
    })
}

/// Hamilton's largest-remainder allocation in currency minor units: floors each line's exact
/// share and distributes the guaranteed non-negative minor-unit remainder (+1 minor unit per
/// line in descending fractional-remainder order). Every output share is strictly `>= 0` and
/// sums to exact `total`.
fn allocate_largest_remainder(
    total: Decimal,
    weights: &[Decimal],
    dp: u32,
    targets: &[LandedCostTargetLine],
) -> ErpResult<Vec<Decimal>> {
    if total.is_zero() || weights.is_empty() {
        return Ok(vec![Decimal::ZERO; weights.len()]);
    }
    let mut weight_sum = Decimal::ZERO;
    for &w in weights {
        weight_sum = weight_sum.checked_add(w).ok_or_else(|| {
            ErpError::Validation("numeric overflow summing landed cost allocation weights".into())
        })?;
    }
    if weight_sum <= Decimal::ZERO {
        return Ok(vec![Decimal::ZERO; weights.len()]);
    }

    let scale_pow = 10i128.checked_pow(dp).ok_or_else(|| {
        ErpError::Validation(format!("unsupported currency decimal places {dp}"))
    })?;
    let scale_factor = Decimal::from_i128_with_scale(scale_pow, 0);
    let total_minor_dec = total
        .checked_mul(scale_factor)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow scaling landed cost total {total} to {dp} minor units"
            ))
        })?
        .round();
    let total_minor = total_minor_dec
        .to_i128()
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow converting landed cost total {total} to minor units"
            ))
        })?
        .max(0);

    let mut floors: Vec<i128> = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(usize, Decimal)> = Vec::with_capacity(weights.len());
    let mut floor_sum: i128 = 0;

    for (i, &w) in weights.iter().enumerate() {
        if w <= Decimal::ZERO {
            floors.push(0);
            remainders.push((i, Decimal::ZERO));
            continue;
        }
        // Compute exact share in minor units without overflowing `total_minor * w`:
        // prefer exact `(total_minor * w) / weight_sum`, falling back to `total_minor * (w / weight_sum)`
        // when the intermediate product exceeds `Decimal::MAX`.
        let exact_minor = if let Some(num) = total_minor_dec.checked_mul(w) {
            num.checked_div(weight_sum).ok_or_else(|| {
                ErpError::Validation("numeric overflow dividing landed cost share".into())
            })?
        } else {
            let ratio = w.checked_div(weight_sum).ok_or_else(|| {
                ErpError::Validation("numeric overflow computing landed cost weight ratio".into())
            })?;
            total_minor_dec.checked_mul(ratio).ok_or_else(|| {
                ErpError::Validation("numeric overflow multiplying landed cost share".into())
            })?
        };
        let fl_dec = exact_minor.floor();
        let fl = fl_dec
            .to_i128()
            .ok_or_else(|| {
                ErpError::Validation("numeric overflow flooring landed cost share".into())
            })?
            .max(0);
        let frac = exact_minor
            .checked_sub(fl_dec)
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO);
        floors.push(fl);
        remainders.push((i, frac));
        floor_sum = floor_sum.checked_add(fl).ok_or_else(|| {
            ErpError::Validation("numeric overflow summing landed cost minor shares".into())
        })?;
    }

    if floor_sum > total_minor {
        // Guard against any 28-digit ratio upward rounding pushing floor_sum above total_minor.
        let mut excess = floor_sum - total_minor;
        let mut asc_idx: Vec<(usize, Decimal)> = remainders.clone();
        asc_idx.sort_by(|&(ia, fa), &(ib, fb)| {
            fa.cmp(&fb)
                .then_with(|| weights[ia].cmp(&weights[ib]))
                .then_with(|| targets[ib].po_line_no.cmp(&targets[ia].po_line_no))
        });
        while excess > 0 {
            let mut progressed = false;
            for &(idx, _) in &asc_idx {
                if excess == 0 {
                    break;
                }
                if floors[idx] > 0 {
                    floors[idx] -= 1;
                    excess -= 1;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
    } else if total_minor > floor_sum {
        let mut leftover = total_minor - floor_sum;
        remainders.sort_by(|&(ia, fa), &(ib, fb)| {
            fb.cmp(&fa)
                .then_with(|| weights[ib].cmp(&weights[ia]))
                .then_with(|| targets[ib].line_value.cmp(&targets[ia].line_value))
                .then_with(|| targets[ia].po_line_no.cmp(&targets[ib].po_line_no))
        });
        let eligible_count = remainders
            .iter()
            .filter(|&&(idx, _)| weights[idx] > Decimal::ZERO)
            .count() as i128;
        if eligible_count > 0 {
            let full_rounds = leftover / eligible_count;
            if full_rounds > 0 {
                for &(idx, _) in &remainders {
                    if weights[idx] > Decimal::ZERO {
                        floors[idx] = floors[idx].checked_add(full_rounds).ok_or_else(|| {
                            ErpError::Validation(
                                "numeric overflow distributing landed cost remainder".into(),
                            )
                        })?;
                    }
                }
                leftover -= full_rounds * eligible_count;
            }
            for &(idx, _) in &remainders {
                if leftover == 0 {
                    break;
                }
                if weights[idx] > Decimal::ZERO {
                    floors[idx] = floors[idx].checked_add(1).ok_or_else(|| {
                        ErpError::Validation(
                            "numeric overflow distributing landed cost remainder".into(),
                        )
                    })?;
                    leftover -= 1;
                }
            }
        }
    }

    let mut out = Vec::with_capacity(floors.len());
    for minor in floors {
        let dec = Decimal::try_from_i128_with_scale(minor, dp).map_err(|_| {
            ErpError::Validation(format!(
                "numeric overflow representing landed cost share ({minor} minor units)"
            ))
        })?;
        out.push(dec);
    }
    Ok(out)
}

mod line_key_map {
    use super::*;
    use serde::{Deserializer, Serializer};
    use serde::de::Error as _;

    pub fn serialize<S>(
        map: &BTreeMap<(String, u32), Money>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let string_map: BTreeMap<String, &Money> = map
            .iter()
            .map(|((gr_id, line_no), money)| (format!("{gr_id}:{line_no}"), money))
            .collect();
        string_map.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<BTreeMap<(String, u32), Money>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let string_map = BTreeMap::<String, Money>::deserialize(deserializer)?;
        let mut out = BTreeMap::new();
        for (k, v) in string_map {
            let (gr_id, line_str) = k
                .rsplit_once(':')
                .ok_or_else(|| D::Error::custom(format!("invalid landed-cost line key '{k}'")))?;
            let line_no: u32 = line_str
                .parse()
                .map_err(|_| D::Error::custom(format!("invalid line number in key '{k}'")))?;
            out.insert((gr_id.to_string(), line_no), v);
        }
        Ok(out)
    }
}

/// Summary of allocating multiple landed cost charges (e.g. freight + customs + tariff + brokerage)
/// onto a set of receipt lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchLandedCostSummary {
    pub results: Vec<LandedCostAllocationResult>,
    /// Combined allocated landed cost per `(gr_id, po_line_no)` keyed in the charge currency.
    #[serde(with = "line_key_map")]
    pub total_by_line: BTreeMap<(String, u32), Money>,
    pub grand_total: Money,
}

/// Allocates multiple charges sharing the same currency across `targets`, preserving exact penny totals.
pub fn allocate_landed_costs(
    charges: &[LandedCostCharge],
    targets: &[LandedCostTargetLine],
    ctx: &LandedCostPostingContext,
) -> ErpResult<BatchLandedCostSummary> {
    if charges.is_empty() {
        return Err(ErpError::Validation(
            "landed cost batch must contain at least one charge".into(),
        ));
    }
    let ccy = charges[0].amount.currency;
    let mut results = Vec::with_capacity(charges.len());
    let mut total_by_line: BTreeMap<(String, u32), Money> = BTreeMap::new();
    let mut grand_total = Money::zero(ccy);

    for ch in charges {
        if ch.amount.currency != ccy {
            return Err(ErpError::CurrencyMismatch {
                expected: ccy,
                actual: ch.amount.currency,
            });
        }
        let res = allocate_landed_cost(ch, targets, ctx)?;
        grand_total = grand_total.checked_add(res.total_charge)?;
        for a in &res.allocations {
            let key = (a.gr_id.clone(), a.po_line_no);
            let entry = total_by_line.entry(key).or_insert_with(|| Money::zero(ccy));
            *entry = entry.checked_add(a.allocated_amount)?;
        }
        results.push(res);
    }

    Ok(BatchLandedCostSummary {
        results,
        total_by_line,
        grand_total: grand_total.rounded(),
    })
}
