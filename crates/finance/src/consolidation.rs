use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, CompanyCode, Currency, ErpError, ErpResult, EventStore,
    FxTable, PartId,
};

use crate::fx::period_average_fx_rate;
use crate::gl::{resolve_functional_currency, FinanceEngine};
use crate::statements::{
    build_income_statement_from_accounts, is_inventory_account, BalanceSheet, IncomeStatement,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntercompanyCategory {
    /// Intercompany Receivable (`1250`) vs Intercompany Payable (`2300`).
    ArAp,
    /// Intercompany Revenue (`4050`) vs Intercompany COGS (`5050`).
    RevenueCogs,
}

/// Matched intra-group intercompany elimination entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntercompanyElimination {
    pub category: IntercompanyCategory,
    pub creditor_or_seller: CompanyCode,
    pub debtor_or_buyer: CompanyCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub eliminated_amount: Decimal,
}

/// Flagged unmatched intercompany residual between two entities (e.g., in-transit invoice or FX timing diff).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmatchedIntercompany {
    pub category: IntercompanyCategory,
    pub creditor_or_seller: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debtor_or_buyer: Option<CompanyCode>,
    #[serde(with = "rust_decimal::serde::str")]
    pub creditor_or_seller_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub debtor_or_buyer_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub residual: Decimal,
    pub reason: String,
}

/// Per-entity translation summary (IAS 21 / ASC 830 Current Rate Method).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityTranslationSummary {
    pub company: CompanyCode,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub average_fx_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub closing_fx_rate: Decimal,
    pub local_income_statement: IncomeStatement,
    pub local_balance_sheet: BalanceSheet,
    #[serde(with = "rust_decimal::serde::str")]
    pub translated_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub translated_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub translated_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub translated_equity_before_cta: Decimal,
    /// Entity Cumulative Translation Adjustment (`3200`) reconciling translated BS to exact `0.00`.
    #[serde(with = "rust_decimal::serde::str")]
    pub cta_adjustment: Decimal,
}

/// Post-elimination consolidated Income Statement in group reporting currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidatedIncomeStatement {
    pub reporting_currency: Currency,
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_revenue_eliminated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_cogs_eliminated: Decimal,
    pub statement: IncomeStatement,
}

/// Post-elimination consolidated Balance Sheet in group reporting currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidatedBalanceSheet {
    pub reporting_currency: Currency,
    pub as_of: NaiveDate,
    pub assets: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    pub liabilities: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    pub equity_accounts: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub prior_unclosed_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_period_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cta_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_equity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_arap_eliminated: Decimal,
    /// Guaranteed `Decimal::ZERO` (`total_assets - (total_liabilities + total_equity)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub balance_difference: Decimal,
    pub is_balanced: bool,
}

/// Full multi-entity group consolidation package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationReport {
    pub reporting_currency: Currency,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub entities: Vec<EntityTranslationSummary>,
    pub eliminations: Vec<IntercompanyElimination>,
    pub unmatched_intercompany: Vec<UnmatchedIntercompany>,
    pub income_statement: ConsolidatedIncomeStatement,
    pub balance_sheet: ConsolidatedBalanceSheet,
}

fn translate_amount(amount: Decimal, rate: Decimal, reporting_currency: Currency) -> Decimal {
    if amount.is_zero() {
        return Decimal::ZERO;
    }
    (amount * rate).round_dp_with_strategy(
        reporting_currency.minor_units(),
        RoundingStrategy::MidpointNearestEven,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LayerOrigin {
    External,
    Ic {
        seller: CompanyCode,
        is_prior: bool,
    },
}

#[derive(Debug, Clone)]
struct FifoInvLayer {
    origin: LayerOrigin,
    remaining: Decimal,
}

#[derive(Debug, Clone)]
enum InvExitKind {
    Cogs5000,
    Scrap5120,
    StoDownstream(CompanyCode),
}

#[derive(Debug, Clone, Default)]
struct LayerExitStats {
    received: Decimal,
    exited_cogs_before: Decimal,
    exited_scrap_before: Decimal,
    exited_cogs_in_period: Decimal,
    exited_scrap_in_period: Decimal,
    exited_sto_before: BTreeMap<CompanyCode, Decimal>,
    exited_sto_in_period: BTreeMap<CompanyCode, Decimal>,
}

#[derive(Debug, Clone, Copy, Default)]
struct ExitSplit {
    cogs_frac: Decimal,
    scrap_frac: Decimal,
}

type LayerStatsKey = (CompanyCode, CompanyCode, Option<PartId>, bool);

#[derive(Default)]
struct FifoFlowTracker {
    /// Per `(buyer, seller, opt_part, is_prior)` FIFO receipt and exit breakdown in buyer local currency.
    stats: BTreeMap<LayerStatsKey, LayerExitStats>,
    /// Entity-level ending local functional inventory balance before `from` and at `to` (excluding 1395).
    total_inv_before_by_b: BTreeMap<CompanyCode, Decimal>,
    total_inv_cum_by_b: BTreeMap<CompanyCode, Decimal>,
    /// Entity-level external exits before `from` and in `[from, to]` for untagged fallback.
    total_ext_cogs_before_by_b: BTreeMap<CompanyCode, Decimal>,
    total_ext_scrap_before_by_b: BTreeMap<CompanyCode, Decimal>,
    total_ext_cogs_in_period_by_b: BTreeMap<CompanyCode, Decimal>,
    total_ext_scrap_in_period_by_b: BTreeMap<CompanyCode, Decimal>,
    total_sto_out_before_by_bd: BTreeMap<(CompanyCode, CompanyCode), Decimal>,
    total_sto_out_in_period_by_bd: BTreeMap<(CompanyCode, CompanyCode), Decimal>,
}

impl FifoFlowTracker {
    fn ingest_company_entries(
        &mut self,
        company: &CompanyCode,
        entries_to: &[bomcad_erp_core::JournalEntry],
        from: NaiveDate,
        group_set: &BTreeSet<CompanyCode>,
    ) {
        // Cancel reversal pairs occurring within the same period bucket (< from or [from, to])
        // so reversed receipts/sales leave zero ghost FIFO layers or false exits.
        let by_id: BTreeMap<&str, NaiveDate> = entries_to
            .iter()
            .map(|e| (e.id.as_str(), e.posting_date))
            .collect();
        let mut cancelled_ids: BTreeSet<&str> = BTreeSet::new();
        for e in entries_to {
            if let Some(orig_id) = &e.reverses_entry_id
                && let Some(&orig_date) = by_id.get(orig_id.as_str())
                && (orig_date < from) == (e.posting_date < from)
            {
                cancelled_ids.insert(orig_id.as_str());
                cancelled_ids.insert(e.id.as_str());
            }
        }

        let mut chrono_entries: Vec<(usize, &bomcad_erp_core::JournalEntry)> = entries_to
            .iter()
            .enumerate()
            .filter(|(_, e)| !cancelled_ids.contains(e.id.as_str()))
            .collect();
        chrono_entries.sort_by(|(idx_a, a), (idx_b, b)| {
            a.posting_date.cmp(&b.posting_date).then(idx_a.cmp(idx_b))
        });

        let mut queues: BTreeMap<Option<PartId>, VecDeque<FifoInvLayer>> = BTreeMap::new();

        for (_, entry) in chrono_entries {
            let is_before = entry.posting_date < from;
            let sto_partners_in_entry: BTreeSet<Option<CompanyCode>> = entry
                .lines
                .iter()
                .filter(|l| l.account.as_str() == accounts::INTERCOMPANY_SELLER_COGS)
                .map(|l| l.partner_company.clone())
                .collect();

            let mut inv_net_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
            let mut inv_by_part_partner: BTreeMap<(Option<PartId>, Option<CompanyCode>), Decimal> =
                BTreeMap::new();
            let mut cogs_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
            let mut scrap_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
            let mut sto_out_by_part_down: BTreeMap<(Option<PartId>, CompanyCode), Decimal> =
                BTreeMap::new();
            let mut has_only_inv_and_5110 = !entry.lines.is_empty();

            for line in &entry.lines {
                let code = line.account.as_str();
                let is_inv = is_inventory_account(code)
                    && code != accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM;
                if !is_inv && code != accounts::MFG_USAGE_VARIANCE {
                    has_only_inv_and_5110 = false;
                }
                if is_inv {
                    let net = line.functional_debit - line.functional_credit;
                    if !net.is_zero() {
                        *inv_net_by_part
                            .entry(line.part_id.clone())
                            .or_insert(Decimal::ZERO) += net;
                        let is_seller_in_transit_clear = code == accounts::INTERCOMPANY_IN_TRANSIT
                            && sto_partners_in_entry.contains(&line.partner_company);
                        if !is_seller_in_transit_clear {
                            *inv_by_part_partner
                                .entry((line.part_id.clone(), line.partner_company.clone()))
                                .or_insert(Decimal::ZERO) += net;
                        }
                    }
                } else if code == accounts::COGS {
                    let net = line.functional_debit - line.functional_credit;
                    if !net.is_zero() {
                        *cogs_by_part
                            .entry(line.part_id.clone())
                            .or_insert(Decimal::ZERO) += net;
                        let target = if is_before {
                            &mut self.total_ext_cogs_before_by_b
                        } else {
                            &mut self.total_ext_cogs_in_period_by_b
                        };
                        *target.entry(company.clone()).or_insert(Decimal::ZERO) += net;
                    }
                } else if code == accounts::SCRAP_CYCLE_VARIANCE {
                    let net = line.functional_debit - line.functional_credit;
                    if !net.is_zero() {
                        *scrap_by_part
                            .entry(line.part_id.clone())
                            .or_insert(Decimal::ZERO) += net;
                    }
                } else if code == accounts::INTERCOMPANY_SELLER_COGS {
                    let net = line.functional_debit - line.functional_credit;
                    if !net.is_zero()
                        && let Some(downstream) = &line.partner_company
                        && group_set.contains(downstream)
                    {
                        *sto_out_by_part_down
                            .entry((line.part_id.clone(), downstream.clone()))
                            .or_insert(Decimal::ZERO) += net;
                        let target = if is_before {
                            &mut self.total_sto_out_before_by_bd
                        } else {
                            &mut self.total_sto_out_in_period_by_bd
                        };
                        *target
                            .entry((company.clone(), downstream.clone()))
                            .or_insert(Decimal::ZERO) += net;
                    }
                }
            }

            // Record entity-level scrap exits (only when inventory is actually credited).
            let total_inv_net_entry: Decimal = inv_net_by_part.values().copied().sum();
            let total_scrap_entry: Decimal = scrap_by_part.values().copied().sum();
            if total_inv_net_entry < Decimal::ZERO && total_scrap_entry > Decimal::ZERO {
                let scrap_exit = total_scrap_entry.min(-total_inv_net_entry);
                let target = if is_before {
                    &mut self.total_ext_scrap_before_by_b
                } else {
                    &mut self.total_ext_scrap_in_period_by_b
                };
                *target.entry(company.clone()).or_insert(Decimal::ZERO) += scrap_exit;
            }

            // 1. Handle MR21 standard-cost revaluations (inventory + 5110 only) by scaling existing layers.
            if has_only_inv_and_5110 {
                for (opt_part, net_inv) in &inv_net_by_part {
                    if net_inv.is_zero() {
                        continue;
                    }
                    if let Some(q) = queues.get_mut(opt_part) {
                        let old_sum: Decimal = q.iter().map(|l| l.remaining).sum();
                        if old_sum > Decimal::ZERO {
                            let new_sum = (old_sum + *net_inv).max(Decimal::ZERO);
                            let ratio = new_sum / old_sum;
                            for layer in q.iter_mut() {
                                let old_rem = layer.remaining;
                                let new_rem = (old_rem * ratio).round_dp_with_strategy(
                                    6,
                                    RoundingStrategy::MidpointNearestEven,
                                );
                                let diff = new_rem - old_rem;
                                layer.remaining = new_rem;
                                if let LayerOrigin::Ic { seller, is_prior } = &layer.origin {
                                    let st = self
                                        .stats
                                        .entry((
                                            company.clone(),
                                            seller.clone(),
                                            opt_part.clone(),
                                            *is_prior,
                                        ))
                                        .or_default();
                                    st.received = (st.received + diff).max(Decimal::ZERO);
                                }
                            }
                            q.retain(|l| l.remaining > Decimal::ZERO);
                        }
                    }
                }
                continue;
            }

            // 2. Process net inventory RECEIPTS (push onto FIFO queue).
            for (opt_part, net_inv) in &inv_net_by_part {
                if *net_inv <= Decimal::ZERO {
                    continue;
                }
                let mut pos_slices: Vec<(Option<CompanyCode>, Decimal)> = inv_by_part_partner
                    .iter()
                    .filter(|((p, _), amt)| p == opt_part && **amt > Decimal::ZERO)
                    .map(|((_, partner), amt)| (partner.clone(), *amt))
                    .collect();
                if pos_slices.is_empty() {
                    pos_slices.push((None, *net_inv));
                }
                let slice_sum: Decimal = pos_slices.iter().map(|(_, a)| *a).sum();
                let mut remaining_to_push = *net_inv;
                for (idx, (opt_partner, amt)) in pos_slices.iter().enumerate() {
                    if remaining_to_push <= Decimal::ZERO {
                        break;
                    }
                    let push_amt = if idx + 1 == pos_slices.len() || slice_sum == *net_inv {
                        (*amt).min(remaining_to_push)
                    } else {
                        (*net_inv * *amt / slice_sum).min(remaining_to_push)
                    };
                    if push_amt <= Decimal::ZERO {
                        continue;
                    }
                    remaining_to_push -= push_amt;
                    let origin = match opt_partner {
                        Some(seller) if group_set.contains(seller) => {
                            let st = self
                                .stats
                                .entry((
                                    company.clone(),
                                    seller.clone(),
                                    opt_part.clone(),
                                    is_before,
                                ))
                                .or_default();
                            st.received += push_amt;
                            LayerOrigin::Ic {
                                seller: seller.clone(),
                                is_prior: is_before,
                            }
                        }
                        _ => LayerOrigin::External,
                    };
                    queues
                        .entry(opt_part.clone())
                        .or_default()
                        .push_back(FifoInvLayer {
                            origin,
                            remaining: push_amt,
                        });
                }
            }

            // 3. Process net inventory EXITS (pop FIFO for COGS 5000, Scrap 5120, or Downstream STO 5055).
            let single_part_entry = inv_net_by_part.len() == 1;
            for (opt_part, net_inv) in &inv_net_by_part {
                if *net_inv >= Decimal::ZERO {
                    continue;
                }
                let inv_out = -*net_inv;
                let mut buckets: Vec<(InvExitKind, Decimal)> = Vec::new();

                let cogs_amt = cogs_by_part
                    .get(opt_part)
                    .copied()
                    .or_else(|| {
                        if single_part_entry && opt_part.is_some() {
                            cogs_by_part.get(&None).copied()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(Decimal::ZERO);
                if cogs_amt > Decimal::ZERO {
                    buckets.push((InvExitKind::Cogs5000, cogs_amt));
                }

                let scrap_amt = scrap_by_part
                    .get(opt_part)
                    .copied()
                    .or_else(|| {
                        if single_part_entry && opt_part.is_some() {
                            scrap_by_part.get(&None).copied()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(Decimal::ZERO);
                if scrap_amt > Decimal::ZERO {
                    buckets.push((InvExitKind::Scrap5120, scrap_amt));
                }

                let mut matched_sto_downs = false;
                for ((p, downstream), amt) in &sto_out_by_part_down {
                    if p == opt_part && *amt > Decimal::ZERO {
                        buckets.push((InvExitKind::StoDownstream(downstream.clone()), *amt));
                        matched_sto_downs = true;
                    }
                }
                if !matched_sto_downs && single_part_entry && opt_part.is_some() {
                    for ((p, downstream), amt) in &sto_out_by_part_down {
                        if p.is_none() && *amt > Decimal::ZERO {
                            buckets.push((InvExitKind::StoDownstream(downstream.clone()), *amt));
                        }
                    }
                }

                // If inventory credit was untagged (None) but expense carried a specific part_id,
                // target that part's queue when present.
                let mut target_part = opt_part.clone();
                if buckets.is_empty() && opt_part.is_none() {
                    for (p, amt) in &cogs_by_part {
                        if p.is_some() && *amt > Decimal::ZERO {
                            target_part = p.clone();
                            buckets.push((InvExitKind::Cogs5000, *amt));
                        }
                    }
                    for (p, amt) in &scrap_by_part {
                        if p.is_some() && *amt > Decimal::ZERO {
                            target_part = p.clone();
                            buckets.push((InvExitKind::Scrap5120, *amt));
                        }
                    }
                    for ((p, downstream), amt) in &sto_out_by_part_down {
                        if p.is_some() && *amt > Decimal::ZERO {
                            target_part = p.clone();
                            buckets.push((InvExitKind::StoDownstream(downstream.clone()), *amt));
                        }
                    }
                }

                let bucket_sum: Decimal = buckets.iter().map(|(_, a)| *a).sum();
                if bucket_sum <= Decimal::ZERO {
                    continue;
                }

                let mut rem_total = inv_out;
                for (idx, (exit_kind, amt)) in buckets.iter().enumerate() {
                    if rem_total <= Decimal::ZERO {
                        break;
                    }
                    let mut take_exit = if idx + 1 == buckets.len() {
                        rem_total
                    } else {
                        (inv_out * *amt / bucket_sum).min(rem_total)
                    };
                    rem_total -= take_exit;

                    let Some(queue) = queues.get_mut(&target_part) else {
                        continue;
                    };
                    while take_exit > Decimal::ZERO {
                        let Some(front) = queue.front_mut() else {
                            break;
                        };
                        let take = take_exit.min(front.remaining);
                        front.remaining -= take;
                        take_exit -= take;
                        if let LayerOrigin::Ic { seller, is_prior } = &front.origin {
                            let st = self
                                .stats
                                .entry((
                                    company.clone(),
                                    seller.clone(),
                                    target_part.clone(),
                                    *is_prior,
                                ))
                                .or_default();
                            match exit_kind {
                                InvExitKind::Cogs5000 => {
                                    if is_before {
                                        st.exited_cogs_before += take;
                                    } else {
                                        st.exited_cogs_in_period += take;
                                    }
                                }
                                InvExitKind::Scrap5120 => {
                                    if is_before {
                                        st.exited_scrap_before += take;
                                    } else {
                                        st.exited_scrap_in_period += take;
                                    }
                                }
                                InvExitKind::StoDownstream(downstream) => {
                                    if is_before {
                                        *st.exited_sto_before
                                            .entry(downstream.clone())
                                            .or_insert(Decimal::ZERO) += take;
                                    } else {
                                        *st.exited_sto_in_period
                                            .entry(downstream.clone())
                                            .or_insert(Decimal::ZERO) += take;
                                    }
                                }
                            }
                        }
                        if front.remaining.is_zero() {
                            queue.pop_front();
                        }
                    }
                }
            }
        }
    }
}

struct ComputedFifoExits {
    /// Opening (< from) exit split for prior-period STO receipts keyed by `(buyer, seller, opt_part)`.
    before_splits: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit>,
    /// In-period ([from, to]) exit split for prior-period STO receipts keyed by `(buyer, seller, opt_part)`.
    prior_in_period_splits: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit>,
    /// In-period ([from, to]) exit split for current-period STO receipts keyed by `(buyer, seller, opt_part)`.
    cur_splits: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit>,
    /// Entity-level fallback exit splits (before `from` and in `[from, to]`).
    entity_before: BTreeMap<CompanyCode, ExitSplit>,
    entity_in_period: BTreeMap<CompanyCode, ExitSplit>,
}

fn compute_fifo_exits(
    tracker: &FifoFlowTracker,
    companies: &[CompanyCode],
    group_set: &BTreeSet<CompanyCode>,
) -> ComputedFifoExits {
    let max_iters = companies.len().saturating_add(1).max(2);

    // 1. Opening (< from) exit splits for prior-period (is_prior == true) IC receipts.
    let mut before_splits: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit> =
        BTreeMap::new();
    for _ in 0..max_iters {
        let prev = before_splits.clone();
        for ((buyer, seller, opt_part, is_prior), st) in &tracker.stats {
            if !*is_prior || st.received <= Decimal::ZERO {
                continue;
            }
            let mut cogs_out = st.exited_cogs_before;
            let mut scrap_out = st.exited_scrap_before;
            for (downstream, amt) in &st.exited_sto_before {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = prev
                        .get(&(downstream.clone(), buyer.clone(), opt_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                }
            }
            let cogs_frac = (cogs_out / st.received)
                .max(Decimal::ZERO)
                .min(Decimal::ONE);
            let scrap_frac = (scrap_out / st.received)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cogs_frac).max(Decimal::ZERO));
            before_splits.insert(
                (buyer.clone(), seller.clone(), opt_part.clone()),
                ExitSplit {
                    cogs_frac,
                    scrap_frac,
                },
            );
        }
    }

    // 2. Current-period ([from, to]) exit splits for current-period (is_prior == false) IC receipts.
    let mut cur_splits: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit> =
        BTreeMap::new();
    for _ in 0..max_iters {
        let prev = cur_splits.clone();
        for ((buyer, seller, opt_part, is_prior), st) in &tracker.stats {
            if *is_prior || st.received <= Decimal::ZERO {
                continue;
            }
            let mut cogs_out = st.exited_cogs_in_period;
            let mut scrap_out = st.exited_scrap_in_period;
            for (downstream, amt) in &st.exited_sto_in_period {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = prev
                        .get(&(downstream.clone(), buyer.clone(), opt_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                }
            }
            let cogs_frac = (cogs_out / st.received)
                .max(Decimal::ZERO)
                .min(Decimal::ONE);
            let scrap_frac = (scrap_out / st.received)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cogs_frac).max(Decimal::ZERO));
            cur_splits.insert(
                (buyer.clone(), seller.clone(), opt_part.clone()),
                ExitSplit {
                    cogs_frac,
                    scrap_frac,
                },
            );
        }
    }

    // 3. In-period ([from, to]) exit splits for prior-period (is_prior == true) IC receipts.
    let mut prior_in_period_splits: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit> =
        BTreeMap::new();
    for _ in 0..max_iters {
        let prev = prior_in_period_splits.clone();
        for ((buyer, seller, opt_part, is_prior), st) in &tracker.stats {
            if !*is_prior || st.received <= Decimal::ZERO {
                continue;
            }
            let mut cogs_out = st.exited_cogs_in_period;
            let mut scrap_out = st.exited_scrap_in_period;
            for (downstream, amt) in &st.exited_sto_before {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = prev
                        .get(&(downstream.clone(), buyer.clone(), opt_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                }
            }
            for (downstream, amt) in &st.exited_sto_in_period {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = cur_splits
                        .get(&(downstream.clone(), buyer.clone(), opt_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                }
            }
            let b_split = before_splits
                .get(&(buyer.clone(), seller.clone(), opt_part.clone()))
                .copied()
                .unwrap_or_default();
            let rem_cap = (Decimal::ONE - b_split.cogs_frac - b_split.scrap_frac).max(Decimal::ZERO);
            let cogs_frac = (cogs_out / st.received).max(Decimal::ZERO).min(rem_cap);
            let scrap_frac = (scrap_out / st.received)
                .max(Decimal::ZERO)
                .min((rem_cap - cogs_frac).max(Decimal::ZERO));
            prior_in_period_splits.insert(
                (buyer.clone(), seller.clone(), opt_part.clone()),
                ExitSplit {
                    cogs_frac,
                    scrap_frac,
                },
            );
        }
    }

    // 4. Entity-level fallback splits when neither seller nor buyer tagged part_id or partner_company.
    let compute_entity_splits = |inv_map: &BTreeMap<CompanyCode, Decimal>,
                                 cogs_map: &BTreeMap<CompanyCode, Decimal>,
                                 scrap_map: &BTreeMap<CompanyCode, Decimal>,
                                 sto_map: &BTreeMap<(CompanyCode, CompanyCode), Decimal>|
     -> BTreeMap<CompanyCode, ExitSplit> {
        let mut out: BTreeMap<CompanyCode, ExitSplit> = BTreeMap::new();
        for _ in 0..max_iters {
            let prev = out.clone();
            for buyer in companies {
                let mut eff_cogs = cogs_map
                    .get(buyer)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
                    .max(Decimal::ZERO);
                let mut eff_scrap = scrap_map
                    .get(buyer)
                    .copied()
                    .unwrap_or(Decimal::ZERO)
                    .max(Decimal::ZERO);
                for ((b, d), amt) in sto_map {
                    if b == buyer && group_set.contains(d) && *amt > Decimal::ZERO {
                        let d_sp = prev.get(d).copied().unwrap_or_default();
                        eff_cogs += *amt * d_sp.cogs_frac;
                        eff_scrap += *amt * d_sp.scrap_frac;
                    }
                }
                let b_inv = inv_map.get(buyer).copied().unwrap_or(Decimal::ZERO);
                let total_eff = eff_cogs + eff_scrap;
                let split = if b_inv <= Decimal::ZERO && total_eff > Decimal::ZERO {
                    let cf = (eff_cogs / total_eff).max(Decimal::ZERO).min(Decimal::ONE);
                    ExitSplit {
                        cogs_frac: cf,
                        scrap_frac: (Decimal::ONE - cf).max(Decimal::ZERO),
                    }
                } else {
                    ExitSplit::default()
                };
                out.insert(buyer.clone(), split);
            }
        }
        out
    };

    let entity_before = compute_entity_splits(
        &tracker.total_inv_before_by_b,
        &tracker.total_ext_cogs_before_by_b,
        &tracker.total_ext_scrap_before_by_b,
        &tracker.total_sto_out_before_by_bd,
    );
    let entity_in_period = compute_entity_splits(
        &tracker.total_inv_cum_by_b,
        &tracker.total_ext_cogs_in_period_by_b,
        &tracker.total_ext_scrap_in_period_by_b,
        &tracker.total_sto_out_in_period_by_bd,
    );

    ComputedFifoExits {
        before_splits,
        prior_in_period_splits,
        cur_splits,
        entity_before,
        entity_in_period,
    }
}

type StoPartKey = (CompanyCode, Option<CompanyCode>, Option<PartId>);

fn sto_part_exit_split(
    seller: &CompanyCode,
    buyer: &CompanyCode,
    opt_part: Option<&PartId>,
    fallback_parts: Option<&BTreeSet<PartId>>,
    is_prior: bool,
    stats: &BTreeMap<LayerStatsKey, LayerExitStats>,
    splits: &BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), ExitSplit>,
    entity_splits: &BTreeMap<CompanyCode, ExitSplit>,
) -> ExitSplit {
    if let Some(part) = opt_part {
        let key = (buyer.clone(), seller.clone(), Some(part.clone()));
        let recv = stats
            .get(&(buyer.clone(), seller.clone(), Some(part.clone()), is_prior))
            .map(|s| s.received)
            .unwrap_or(Decimal::ZERO);
        return if recv > Decimal::ZERO {
            splits.get(&key).copied().unwrap_or_default()
        } else {
            // Part-tagged STO that the buyer has not yet received into inventory/in-transit
            // must stay 0% realized rather than falling back to entity-level exit fraction.
            ExitSplit::default()
        };
    }

    if let Some(part_set) = fallback_parts
        && !part_set.is_empty()
    {
        let mut weight_sum = Decimal::ZERO;
        let mut cogs_sum = Decimal::ZERO;
        let mut scrap_sum = Decimal::ZERO;
        for part in part_set {
            let recv = stats
                .get(&(buyer.clone(), seller.clone(), Some(part.clone()), is_prior))
                .map(|s| s.received)
                .unwrap_or(Decimal::ZERO);
            if recv > Decimal::ZERO {
                let sp = splits
                    .get(&(buyer.clone(), seller.clone(), Some(part.clone())))
                    .copied()
                    .unwrap_or_default();
                weight_sum += recv;
                cogs_sum += recv * sp.cogs_frac;
                scrap_sum += recv * sp.scrap_frac;
            }
        }
        return if weight_sum > Decimal::ZERO {
            let cf = (cogs_sum / weight_sum).max(Decimal::ZERO).min(Decimal::ONE);
            let sf = (scrap_sum / weight_sum)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cf).max(Decimal::ZERO));
            ExitSplit {
                cogs_frac: cf,
                scrap_frac: sf,
            }
        } else {
            ExitSplit::default()
        };
    }

    let untagged_recv = stats
        .get(&(buyer.clone(), seller.clone(), None, is_prior))
        .map(|s| s.received)
        .unwrap_or(Decimal::ZERO);
    if untagged_recv > Decimal::ZERO {
        return splits
            .get(&(buyer.clone(), seller.clone(), None))
            .copied()
            .unwrap_or_default();
    }

    entity_splits.get(buyer).copied().unwrap_or_default()
}

fn scaled_profit(profit: Decimal, frac: Decimal, reporting_currency: Currency) -> Decimal {
    if frac.is_zero() || profit.is_zero() {
        Decimal::ZERO
    } else if frac == Decimal::ONE {
        profit
    } else {
        (profit * frac).round_dp_with_strategy(
            reporting_currency.minor_units(),
            RoundingStrategy::MidpointNearestEven,
        )
    }
}

/// Pairs standalone `5055` (SalesDelivery 601 Seller IC COGS with NO `4050` in the same JE)
/// against standalone `4050` (IC AR Revenue) and buyer `5050` for the same `(seller, buyer)` pair,
/// without interfering with same-JE physical STO `4050`/`5055` balances.
///
/// Returns `(seller, buyer, seller_cogs)` tuples where Buyer already expensed the paired IC
/// invoice to `5050` (so Step 5b eliminates `4050` vs `5050`, and Seller's standalone `5055` is
/// reclassified to consolidated `5000` COGS).
#[allow(clippy::too_many_arguments)]
fn pair_separate_sto_revenue_and_cogs(
    group_set: &BTreeSet<CompanyCode>,
    ic_inv_rev_by_pair: &mut BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal>,
    ic_sto_rev_by_pair_part: &mut BTreeMap<StoPartKey, Decimal>,
    ic_buyer_cogs_by_pair: &BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal>,
    ic_standalone_seller_cogs_by_pair: &mut BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal>,
    ic_sto_cogs_by_pair_part: &mut BTreeMap<StoPartKey, Decimal>,
    standalone_parts_by_pair: &BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>>,
    untagged_sto_parts_by_pair: &mut BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>>,
) -> Vec<(CompanyCode, CompanyCode, Decimal)> {
    let mut reclassify_to_cogs = Vec::new();
    let keys: Vec<(CompanyCode, CompanyCode)> = ic_standalone_seller_cogs_by_pair
        .iter()
        .filter_map(|((seller, opt_buyer), amt)| {
            if amt.is_zero() {
                return None;
            }
            opt_buyer
                .as_ref()
                .filter(|b| group_set.contains(*b))
                .map(|b| (seller.clone(), b.clone()))
        })
        .collect();

    for (seller, buyer) in keys {
        let inv_rev = ic_inv_rev_by_pair
            .get(&(seller.clone(), Some(buyer.clone())))
            .copied()
            .unwrap_or(Decimal::ZERO);
        if inv_rev.is_zero() {
            continue;
        }
        let buyer_5050 = ic_buyer_cogs_by_pair
            .get(&(buyer.clone(), Some(seller.clone())))
            .copied()
            .unwrap_or(Decimal::ZERO);

        let target_part = match standalone_parts_by_pair.get(&(seller.clone(), buyer.clone())) {
            Some(parts) if parts.len() == 1 => parts.iter().next().cloned(),
            Some(parts) if !parts.is_empty() => {
                untagged_sto_parts_by_pair
                    .entry((seller.clone(), buyer.clone()))
                    .or_default()
                    .extend(parts.iter().cloned());
                None
            }
            _ => None,
        };

        if buyer_5050.is_zero() {
            // Buyer capitalized the standalone IC shipment into inventory (no 5050):
            // pair standalone 4050 and standalone 5055 into STO elimination.
            ic_inv_rev_by_pair.insert((seller.clone(), Some(buyer.clone())), Decimal::ZERO);
            let seller_cogs = ic_standalone_seller_cogs_by_pair
                .insert((seller.clone(), Some(buyer.clone())), Decimal::ZERO)
                .unwrap_or(Decimal::ZERO);
            *ic_sto_rev_by_pair_part
                .entry((seller.clone(), Some(buyer.clone()), target_part.clone()))
                .or_insert(Decimal::ZERO) += inv_rev;
            *ic_sto_cogs_by_pair_part
                .entry((seller.clone(), Some(buyer.clone()), target_part))
                .or_insert(Decimal::ZERO) += seller_cogs;
        } else if (inv_rev > Decimal::ZERO && buyer_5050 > Decimal::ZERO && inv_rev > buyer_5050)
            || (inv_rev < Decimal::ZERO && buyer_5050 < Decimal::ZERO && inv_rev < buyer_5050)
        {
            // Excess standalone 4050 beyond buyer's expensed 5050 pairs with Seller's standalone 5055.
            let excess = inv_rev - buyer_5050;
            *ic_inv_rev_by_pair
                .entry((seller.clone(), Some(buyer.clone())))
                .or_insert(Decimal::ZERO) -= excess;
            let seller_cogs = ic_standalone_seller_cogs_by_pair
                .insert((seller.clone(), Some(buyer.clone())), Decimal::ZERO)
                .unwrap_or(Decimal::ZERO);
            *ic_sto_rev_by_pair_part
                .entry((seller.clone(), Some(buyer.clone()), target_part.clone()))
                .or_insert(Decimal::ZERO) += excess;
            *ic_sto_cogs_by_pair_part
                .entry((seller.clone(), Some(buyer.clone()), target_part))
                .or_insert(Decimal::ZERO) += seller_cogs;
        } else {
            // Seller booked standalone 601 (5055) + separate IC AR (4050) and Buyer expensed IC AP
            // to 5050: Step 5b eliminates 4050 vs 5050; Seller's standalone 5055 is consolidated 5000 COGS.
            let seller_cogs = ic_standalone_seller_cogs_by_pair
                .insert((seller.clone(), Some(buyer.clone())), Decimal::ZERO)
                .unwrap_or(Decimal::ZERO);
            if !seller_cogs.is_zero() {
                reclassify_to_cogs.push((seller, buyer, seller_cogs));
            }
        }
    }
    reclassify_to_cogs
}

impl FinanceEngine {
    /// Consolidates multiple legal entities into `reporting_currency` for `[from, to]`:
    ///
    /// - Translates each entity's P&L at period average FX rate (with intra-group P&L pairs
    ///   translated at transaction-date spot FX so matched same-day IC invoices eliminate cleanly
    ///   with zero phantom Intercompany COGS) and Balance Sheet assets & liabilities at closing
    ///   FX rate (with historical rate for posted equity), computing exact CTA (`3200`) so every
    ///   entity and the consolidated Balance Sheet balance to `0.00`.
    /// - Automatically eliminates matched intercompany AR/AP (`1250`/`2300`), Intercompany
    ///   Revenue/COGS (`4050`/`5050`), and multi-hop / cross-period STO inventory markup (`1395`).
    /// - Flags every unmatched intercompany residual with exact entity pairs.
    pub fn consolidate_group(
        &self,
        store: &dyn EventStore,
        companies: &[CompanyCode],
        reporting_currency: Currency,
        fx_table: &FxTable,
        from: NaiveDate,
        to: NaiveDate,
    ) -> ErpResult<ConsolidationReport> {
        if companies.is_empty() {
            return Err(ErpError::Validation(
                "consolidate_group requires at least one company".into(),
            ));
        }
        if to < from {
            return Err(ErpError::Validation(format!(
                "consolidation end date {to} precedes start date {from}"
            )));
        }

        let mut group_set: BTreeSet<CompanyCode> = BTreeSet::new();
        for c in companies {
            if !group_set.insert(c.clone()) {
                return Err(ErpError::Validation(format!(
                    "consolidate_group received duplicate company code '{c}'"
                )));
            }
        }

        let mut entity_summaries = Vec::with_capacity(companies.len());
        let mut cons_assets: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut cons_liabilities: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut cons_equity: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut cons_pnl: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut cons_prior_ni = Decimal::ZERO;
        let mut cons_cta = Decimal::ZERO;

        // Translated intercompany balances keyed by (owning_entity, partner_company).
        let mut ic_ar_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> = BTreeMap::new();
        let mut ic_ap_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> = BTreeMap::new();
        // Current-period non-STO IC revenue (4050) vs buyer-side IC COGS (5050).
        let mut ic_inv_rev_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut ic_buyer_cogs_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        // Current-period physical STO seller-side IC revenue (4050) and seller IC COGS (5055)
        // (same-JE pairs), keyed by (seller, buyer, part_id) for exact per-part markup elimination.
        let mut ic_sto_rev_by_pair_part: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
        let mut ic_sto_cogs_by_pair_part: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
        // Current-period standalone SalesDelivery 601 seller IC COGS (5055 with NO 4050 in same JE).
        let mut ic_standalone_seller_cogs_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        // Prior-period (< from) IC/STO balances (translated at opening_rate to match prior_unclosed_net_income).
        let mut prior_ic_inv_rev_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut prior_ic_sto_rev_by_pair_part: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
        let mut prior_ic_buyer_cogs_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut prior_ic_sto_cogs_by_pair_part: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
        let mut prior_ic_standalone_seller_cogs_by_pair: BTreeMap<
            (CompanyCode, Option<CompanyCode>),
            Decimal,
        > = BTreeMap::new();
        // Tagged parts for standalone 4050/5055 and fallback untagged STO pools.
        let mut standalone_parts_by_pair: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
            BTreeMap::new();
        let mut prior_standalone_parts_by_pair: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
            BTreeMap::new();
        let mut untagged_sto_parts_by_pair: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
            BTreeMap::new();
        let mut prior_untagged_sto_parts_by_pair: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
            BTreeMap::new();

        // Buyer-side StandardCost IC STO PPV (5100 tagged with partner_company in group_set),
        // keyed by (seller, buyer, opt_part) in reporting currency.
        let mut ic_sto_ppv_by_pair_part: BTreeMap<(CompanyCode, CompanyCode, Option<PartId>), Decimal> =
            BTreeMap::new();
        let mut prior_ic_sto_ppv_by_pair_part: BTreeMap<
            (CompanyCode, CompanyCode, Option<PartId>),
            Decimal,
        > = BTreeMap::new();

        // Chronological FIFO physical inventory / COGS / scrap / downstream STO layer tracker
        // in each buyer's local functional currency.
        let mut fifo_tracker = FifoFlowTracker::default();

        for company in companies {
            let entries = self.load_journal_entries(store, company)?;
            let entries_to: Vec<_> = entries
                .into_iter()
                .filter(|e| e.posting_date <= to)
                .collect();
            let func_ccy = resolve_functional_currency(company, &entries_to)?;

            let closing_rate = fx_table.rate(func_ccy, reporting_currency, to)?;
            let average_rate = period_average_fx_rate(fx_table, func_ccy, reporting_currency, from, to)?;
            let opening_rate = from
                .pred_opt()
                .and_then(|d| fx_table.rate(func_ccy, reporting_currency, d).ok())
                .unwrap_or(average_rate);

            let local_is = self.income_statement(store, company, from, to)?;
            let local_bs = self.balance_sheet(store, company, to)?;

            // Gather local partner-sliced BS IC balances and tx-spot translated P&L IC balances.
            let mut local_ic_ar: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();
            let mut local_ic_ap: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();
            let mut entity_ic_inv_rev_rep: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();
            let mut entity_ic_sto_rev_rep: BTreeMap<(Option<CompanyCode>, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut entity_ic_buyer_cogs_rep: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut entity_ic_sto_cogs_rep: BTreeMap<(Option<CompanyCode>, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut entity_ic_standalone_seller_cogs_rep: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut entity_ic_sto_ppv_rep: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut local_ic_ppv_in_period = Decimal::ZERO;

            let mut prior_local_ic_inv_rev: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut prior_local_ic_sto_rev: BTreeMap<(Option<CompanyCode>, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut prior_local_ic_buyer_cogs: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut prior_local_ic_sto_cogs: BTreeMap<(Option<CompanyCode>, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut prior_local_ic_standalone_seller_cogs: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut prior_local_ic_sto_ppv: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();

            // Historical equity translation & prior unclosed NI (< from).
            let mut entity_non_cta_eq_rep: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
            let mut prior_local_ni = Decimal::ZERO;
            let mut local_inv_before = Decimal::ZERO;
            let mut local_inv_cum = Decimal::ZERO;

            // Map each entry id -> posting_date so cross-currency reversals translate at the
            // original entry's historical spot FX rate and cancel cleanly to exact 0.00.
            let entry_posting_dates: BTreeMap<String, NaiveDate> = entries_to
                .iter()
                .map(|e| (e.id.clone(), e.posting_date))
                .collect();

            fifo_tracker.ingest_company_entries(company, &entries_to, from, &group_set);

            for entry in &entries_to {
                let fx_date = entry
                    .reverses_entry_id
                    .as_ref()
                    .and_then(|orig_id| entry_posting_dates.get(orig_id))
                    .copied()
                    .unwrap_or(entry.posting_date);
                let hist_rate = fx_table
                    .rate(func_ccy, reporting_currency, fx_date)
                    .unwrap_or(average_rate);
                let in_period = entry.posting_date >= from && entry.posting_date <= to;
                let before_period = entry.posting_date < from;

                // Identify partners that have seller-side STO COGS (5055) and/or IC revenue (4050)
                // in this journal entry so same-JE physical STOs are strictly separated from
                // standalone SalesDelivery 601 (5055) + separate IC AR (4050) entries.
                let sto_partners_in_entry: BTreeSet<Option<CompanyCode>> = entry
                    .lines
                    .iter()
                    .filter(|l| l.account.as_str() == accounts::INTERCOMPANY_SELLER_COGS)
                    .map(|l| l.partner_company.clone())
                    .collect();
                let rev_partners_in_entry: BTreeSet<Option<CompanyCode>> = entry
                    .lines
                    .iter()
                    .filter(|l| l.account.as_str() == accounts::INTERCOMPANY_REVENUE)
                    .map(|l| l.partner_company.clone())
                    .collect();

                // For same-JE physical STO partners, determine consistent part keying across 4050/5055:
                // if all lines carry a part_id (or share a single part_id), key per-part; if multiple
                // distinct parts are mixed with untagged lines in the same JE, fall back to None for that JE.
                let mut entry_sto_part_mode: BTreeMap<Option<CompanyCode>, (bool, Option<PartId>)> =
                    BTreeMap::new();
                for partner in &sto_partners_in_entry {
                    if !rev_partners_in_entry.contains(partner) {
                        continue;
                    }
                    let mut parts_seen: BTreeSet<PartId> = BTreeSet::new();
                    let mut has_untagged = false;
                    for l in &entry.lines {
                        let c = l.account.as_str();
                        if (c == accounts::INTERCOMPANY_REVENUE
                            || c == accounts::INTERCOMPANY_SELLER_COGS)
                            && &l.partner_company == partner
                        {
                            if let Some(p) = &l.part_id {
                                parts_seen.insert(p.clone());
                            } else {
                                has_untagged = true;
                            }
                        }
                    }
                    let mode = if !has_untagged {
                        (true, None)
                    } else if parts_seen.len() == 1 {
                        (true, parts_seen.into_iter().next())
                    } else {
                        if let Some(buyer) = partner {
                            let target = if before_period {
                                &mut prior_untagged_sto_parts_by_pair
                            } else {
                                &mut untagged_sto_parts_by_pair
                            };
                            target
                                .entry((company.clone(), buyer.clone()))
                                .or_default()
                                .extend(parts_seen);
                        }
                        (false, None)
                    };
                    entry_sto_part_mode.insert(partner.clone(), mode);
                }

                for line in &entry.lines {
                    let code = line.account.as_str();
                    if code == accounts::INTERCOMPANY_RECEIVABLE {
                        *local_ic_ar
                            .entry(line.partner_company.clone())
                            .or_insert(Decimal::ZERO) +=
                            line.functional_debit - line.functional_credit;
                    } else if code == accounts::INTERCOMPANY_PAYABLE {
                        *local_ic_ap
                            .entry(line.partner_company.clone())
                            .or_insert(Decimal::ZERO) +=
                            line.functional_credit - line.functional_debit;
                    } else if code == accounts::INTERCOMPANY_REVENUE {
                        let amt = line.functional_credit - line.functional_debit;
                        if in_period {
                            let rep_amt = translate_amount(amt, hist_rate, reporting_currency);
                            if sto_partners_in_entry.contains(&line.partner_company) {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                *entity_ic_sto_rev_rep
                                    .entry((line.partner_company.clone(), eff_part))
                                    .or_insert(Decimal::ZERO) += rep_amt;
                            } else {
                                *entity_ic_inv_rev_rep
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += rep_amt;
                                if let (Some(buyer), Some(part)) =
                                    (&line.partner_company, &line.part_id)
                                {
                                    standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
                            }
                        } else if before_period {
                            if sto_partners_in_entry.contains(&line.partner_company) {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                *prior_local_ic_sto_rev
                                    .entry((line.partner_company.clone(), eff_part))
                                    .or_insert(Decimal::ZERO) += amt;
                            } else {
                                *prior_local_ic_inv_rev
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += amt;
                                if let (Some(buyer), Some(part)) =
                                    (&line.partner_company, &line.part_id)
                                {
                                    prior_standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
                            }
                        }
                    } else if code == accounts::INTERCOMPANY_COGS {
                        let amt = line.functional_debit - line.functional_credit;
                        if in_period {
                            let rep_amt = translate_amount(amt, hist_rate, reporting_currency);
                            *entity_ic_buyer_cogs_rep
                                .entry(line.partner_company.clone())
                                .or_insert(Decimal::ZERO) += rep_amt;
                        } else if before_period {
                            *prior_local_ic_buyer_cogs
                                .entry(line.partner_company.clone())
                                .or_insert(Decimal::ZERO) += amt;
                        }
                    } else if code == accounts::INTERCOMPANY_SELLER_COGS {
                        let amt = line.functional_debit - line.functional_credit;
                        let is_same_je_sto = rev_partners_in_entry.contains(&line.partner_company);
                        if in_period {
                            let rep_amt = translate_amount(amt, hist_rate, reporting_currency);
                            if is_same_je_sto {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                *entity_ic_sto_cogs_rep
                                    .entry((line.partner_company.clone(), eff_part))
                                    .or_insert(Decimal::ZERO) += rep_amt;
                            } else {
                                *entity_ic_standalone_seller_cogs_rep
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += rep_amt;
                                if let (Some(buyer), Some(part)) =
                                    (&line.partner_company, &line.part_id)
                                {
                                    standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
                            }
                            if let Some(buyer) = &line.partner_company
                                && let Some(part) = &line.part_id
                                && !is_same_je_sto
                            {
                                standalone_parts_by_pair
                                    .entry((company.clone(), buyer.clone()))
                                    .or_default()
                                    .insert(part.clone());
                            }
                        } else if before_period {
                            if is_same_je_sto {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                *prior_local_ic_sto_cogs
                                    .entry((line.partner_company.clone(), eff_part))
                                    .or_insert(Decimal::ZERO) += amt;
                            } else {
                                *prior_local_ic_standalone_seller_cogs
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += amt;
                                if let (Some(buyer), Some(part)) =
                                    (&line.partner_company, &line.part_id)
                                {
                                    prior_standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
                            }
                        }
                    } else if code == accounts::PURCHASE_PRICE_VARIANCE
                        && let Some(seller) = &line.partner_company
                        && group_set.contains(seller)
                    {
                        let amt = line.functional_debit - line.functional_credit;
                        if in_period {
                            local_ic_ppv_in_period += amt;
                            let rep_amt = translate_amount(amt, hist_rate, reporting_currency);
                            *entity_ic_sto_ppv_rep
                                .entry((seller.clone(), line.part_id.clone()))
                                .or_insert(Decimal::ZERO) += rep_amt;
                        } else if before_period {
                            *prior_local_ic_sto_ppv
                                .entry((seller.clone(), line.part_id.clone()))
                                .or_insert(Decimal::ZERO) += amt;
                        }
                    } else if is_inventory_account(code)
                        && code != accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                    {
                        let net_recv = line.functional_debit - line.functional_credit;
                        local_inv_cum += net_recv;
                        if before_period {
                            local_inv_before += net_recv;
                        }
                    }

                    match self.coa.classify(&line.account) {
                        AccountType::Equity if code != accounts::CTA_FX_TRANSLATION => {
                            let local_delta = line.functional_credit - line.functional_debit;
                            let rep_delta = translate_amount(local_delta, hist_rate, reporting_currency);
                            *entity_non_cta_eq_rep
                                .entry(line.account.clone())
                                .or_insert(Decimal::ZERO) += rep_delta;
                        }
                        AccountType::Revenue if before_period => {
                            prior_local_ni += line.functional_credit - line.functional_debit;
                        }
                        AccountType::Expense if before_period => {
                            prior_local_ni -= line.functional_debit - line.functional_credit;
                        }
                        _ => {}
                    }
                }
            }

            fifo_tracker
                .total_inv_before_by_b
                .insert(company.clone(), local_inv_before);
            fifo_tracker
                .total_inv_cum_by_b
                .insert(company.clone(), local_inv_cum);

            // Translate prior-period (< from) STO balances at opening_rate (matching prior_local_ni).
            for (partner, pbal) in &prior_local_ic_inv_rev {
                if !pbal.is_zero() {
                    *prior_ic_inv_rev_by_pair
                        .entry((company.clone(), partner.clone()))
                        .or_insert(Decimal::ZERO) +=
                        translate_amount(*pbal, opening_rate, reporting_currency);
                }
            }
            for ((partner, part), pbal) in &prior_local_ic_sto_rev {
                if !pbal.is_zero() {
                    *prior_ic_sto_rev_by_pair_part
                        .entry((company.clone(), partner.clone(), part.clone()))
                        .or_insert(Decimal::ZERO) +=
                        translate_amount(*pbal, opening_rate, reporting_currency);
                }
            }
            for (partner, pbal) in &prior_local_ic_buyer_cogs {
                if !pbal.is_zero() {
                    *prior_ic_buyer_cogs_by_pair
                        .entry((company.clone(), partner.clone()))
                        .or_insert(Decimal::ZERO) +=
                        translate_amount(*pbal, opening_rate, reporting_currency);
                }
            }
            for ((partner, part), pbal) in &prior_local_ic_sto_cogs {
                if !pbal.is_zero() {
                    *prior_ic_sto_cogs_by_pair_part
                        .entry((company.clone(), partner.clone(), part.clone()))
                        .or_insert(Decimal::ZERO) +=
                        translate_amount(*pbal, opening_rate, reporting_currency);
                }
            }
            for (partner, pbal) in &prior_local_ic_standalone_seller_cogs {
                if !pbal.is_zero() {
                    *prior_ic_standalone_seller_cogs_by_pair
                        .entry((company.clone(), partner.clone()))
                        .or_insert(Decimal::ZERO) +=
                        translate_amount(*pbal, opening_rate, reporting_currency);
                }
            }
            for ((seller, part), pbal) in &prior_local_ic_sto_ppv {
                if !pbal.is_zero() {
                    *prior_ic_sto_ppv_by_pair_part
                        .entry((seller.clone(), company.clone(), part.clone()))
                        .or_insert(Decimal::ZERO) +=
                        translate_amount(*pbal, opening_rate, reporting_currency);
                }
            }

            // 1. Translate Assets at closing rate (handling 1250 per partner slice even if net is 0).
            let mut entity_assets_rep = Decimal::ZERO;
            for (acct, bal) in &local_bs.assets {
                if acct.as_str() == accounts::INTERCOMPANY_RECEIVABLE {
                    continue;
                }
                let rep_bal = translate_amount(*bal, closing_rate, reporting_currency);
                if !rep_bal.is_zero() {
                    *cons_assets.entry(acct.clone()).or_insert(Decimal::ZERO) += rep_bal;
                }
                entity_assets_rep += rep_bal;
            }
            {
                let mut ic_ar_sum = Decimal::ZERO;
                for (partner, pbal) in &local_ic_ar {
                    if !pbal.is_zero() {
                        let t = translate_amount(*pbal, closing_rate, reporting_currency);
                        *ic_ar_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += t;
                        ic_ar_sum += t;
                    }
                }
                if !ic_ar_sum.is_zero() {
                    *cons_assets
                        .entry(AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE))
                        .or_insert(Decimal::ZERO) += ic_ar_sum;
                }
                entity_assets_rep += ic_ar_sum;
            }

            // 2. Translate Liabilities at closing rate (handling 2300 per partner slice even if net is 0).
            let mut entity_liab_rep = Decimal::ZERO;
            for (acct, bal) in &local_bs.liabilities {
                if acct.as_str() == accounts::INTERCOMPANY_PAYABLE {
                    continue;
                }
                let rep_bal = translate_amount(*bal, closing_rate, reporting_currency);
                if !rep_bal.is_zero() {
                    *cons_liabilities
                        .entry(acct.clone())
                        .or_insert(Decimal::ZERO) += rep_bal;
                }
                entity_liab_rep += rep_bal;
            }
            {
                let mut ic_ap_sum = Decimal::ZERO;
                for (partner, pbal) in &local_ic_ap {
                    if !pbal.is_zero() {
                        let t = translate_amount(*pbal, closing_rate, reporting_currency);
                        *ic_ap_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += t;
                        ic_ap_sum += t;
                    }
                }
                if !ic_ap_sum.is_zero() {
                    *cons_liabilities
                        .entry(AccountCode::from(accounts::INTERCOMPANY_PAYABLE))
                        .or_insert(Decimal::ZERO) += ic_ap_sum;
                }
                entity_liab_rep += ic_ap_sum;
            }

            // 3. Translate external P&L for [from, to] at period average rate, and intra-group
            //    4050/5050/5055 at transaction-date spot rate (with any average-vs-spot difference
            //    absorbed cleanly into entity CTA 3200).
            let mut entity_rev_rep = Decimal::ZERO;
            let mut entity_exp_rep = Decimal::ZERO;
            for (acct, bal) in &local_is.account_balances {
                if acct.as_str() == accounts::INTERCOMPANY_REVENUE
                    || acct.as_str() == accounts::INTERCOMPANY_COGS
                    || acct.as_str() == accounts::INTERCOMPANY_SELLER_COGS
                    || acct.as_str() == accounts::PURCHASE_PRICE_VARIANCE
                {
                    continue;
                }
                let rep_bal = translate_amount(*bal, average_rate, reporting_currency);
                if !rep_bal.is_zero() {
                    *cons_pnl.entry(acct.clone()).or_insert(Decimal::ZERO) += rep_bal;
                }
                match self.coa.classify(acct) {
                    AccountType::Revenue => entity_rev_rep += rep_bal,
                    AccountType::Expense => entity_exp_rep += rep_bal,
                    _ => {}
                }
            }
            {
                let local_total_ppv = local_is
                    .account_balances
                    .get(&AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let local_ext_ppv = local_total_ppv - local_ic_ppv_in_period;
                let rep_ext_ppv = translate_amount(local_ext_ppv, average_rate, reporting_currency);
                let mut ic_ppv_sum = Decimal::ZERO;
                for ((seller, part), rep_amt) in &entity_ic_sto_ppv_rep {
                    if !rep_amt.is_zero() {
                        *ic_sto_ppv_by_pair_part
                            .entry((seller.clone(), company.clone(), part.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_ppv_sum += *rep_amt;
                    }
                }
                let total_ppv_rep = rep_ext_ppv + ic_ppv_sum;
                if !total_ppv_rep.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE))
                        .or_insert(Decimal::ZERO) += total_ppv_rep;
                }
                entity_exp_rep += total_ppv_rep;

                let mut ic_rev_sum = Decimal::ZERO;
                for (partner, rep_amt) in &entity_ic_inv_rev_rep {
                    if !rep_amt.is_zero() {
                        *ic_inv_rev_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_rev_sum += *rep_amt;
                    }
                }
                for ((partner, part), rep_amt) in &entity_ic_sto_rev_rep {
                    if !rep_amt.is_zero() {
                        *ic_sto_rev_by_pair_part
                            .entry((company.clone(), partner.clone(), part.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_rev_sum += *rep_amt;
                    }
                }
                if !ic_rev_sum.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::INTERCOMPANY_REVENUE))
                        .or_insert(Decimal::ZERO) += ic_rev_sum;
                }
                entity_rev_rep += ic_rev_sum;

                let mut ic_buyer_cogs_sum = Decimal::ZERO;
                for (partner, rep_amt) in &entity_ic_buyer_cogs_rep {
                    if !rep_amt.is_zero() {
                        *ic_buyer_cogs_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_buyer_cogs_sum += *rep_amt;
                    }
                }
                if !ic_buyer_cogs_sum.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::INTERCOMPANY_COGS))
                        .or_insert(Decimal::ZERO) += ic_buyer_cogs_sum;
                }
                entity_exp_rep += ic_buyer_cogs_sum;

                let mut ic_seller_cogs_sum = Decimal::ZERO;
                for ((partner, part), rep_amt) in &entity_ic_sto_cogs_rep {
                    if !rep_amt.is_zero() {
                        *ic_sto_cogs_by_pair_part
                            .entry((company.clone(), partner.clone(), part.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_seller_cogs_sum += *rep_amt;
                    }
                }
                for (partner, rep_amt) in &entity_ic_standalone_seller_cogs_rep {
                    if !rep_amt.is_zero() {
                        *ic_standalone_seller_cogs_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_seller_cogs_sum += *rep_amt;
                    }
                }
                if !ic_seller_cogs_sum.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::INTERCOMPANY_SELLER_COGS))
                        .or_insert(Decimal::ZERO) += ic_seller_cogs_sum;
                }
                entity_exp_rep += ic_seller_cogs_sum;
            }
            let entity_period_ni_rep = entity_rev_rep - entity_exp_rep;

            // 4. Non-CTA Equity + Prior Unclosed NI + Exact CTA (3200).
            let mut entity_non_cta_eq_total = Decimal::ZERO;
            for (acct, rep_bal) in entity_non_cta_eq_rep {
                if !rep_bal.is_zero() {
                    *cons_equity.entry(acct).or_insert(Decimal::ZERO) += rep_bal;
                    entity_non_cta_eq_total += rep_bal;
                }
            }
            let entity_prior_ni_rep =
                translate_amount(prior_local_ni, opening_rate, reporting_currency);
            cons_prior_ni += entity_prior_ni_rep;

            let entity_eq_before_cta =
                entity_non_cta_eq_total + entity_prior_ni_rep + entity_period_ni_rep;
            let cta_adjustment = entity_assets_rep - entity_liab_rep - entity_eq_before_cta;
            cons_cta += cta_adjustment;

            entity_summaries.push(EntityTranslationSummary {
                company: company.clone(),
                functional_currency: func_ccy,
                average_fx_rate: average_rate,
                closing_fx_rate: closing_rate,
                local_income_statement: local_is,
                local_balance_sheet: local_bs,
                translated_net_income: entity_period_ni_rep,
                translated_assets: entity_assets_rep,
                translated_liabilities: entity_liab_rep,
                translated_equity_before_cta: entity_eq_before_cta,
                cta_adjustment,
            });
        }

        if !cons_cta.is_zero() {
            *cons_equity
                .entry(AccountCode::from(accounts::CTA_FX_TRANSLATION))
                .or_insert(Decimal::ZERO) += cons_cta;
        }

        // Pair standalone SalesDelivery 601 (5055) with standalone IC AR Revenue (4050) for the
        // same (seller, buyer) pair before running Steps 5b & 5c, keeping same-JE physical STO
        // 4050/5055 balances strictly isolated.
        let reclassify_5055 = pair_separate_sto_revenue_and_cogs(
            &group_set,
            &mut ic_inv_rev_by_pair,
            &mut ic_sto_rev_by_pair_part,
            &ic_buyer_cogs_by_pair,
            &mut ic_standalone_seller_cogs_by_pair,
            &mut ic_sto_cogs_by_pair_part,
            &standalone_parts_by_pair,
            &mut untagged_sto_parts_by_pair,
        );
        for (_seller, _buyer, seller_cogs) in reclassify_5055 {
            *cons_pnl
                .entry(AccountCode::from(accounts::INTERCOMPANY_SELLER_COGS))
                .or_insert(Decimal::ZERO) -= seller_cogs;
            *cons_pnl
                .entry(AccountCode::from(accounts::COGS))
                .or_insert(Decimal::ZERO) += seller_cogs;
        }
        let _ = pair_separate_sto_revenue_and_cogs(
            &group_set,
            &mut prior_ic_inv_rev_by_pair,
            &mut prior_ic_sto_rev_by_pair_part,
            &prior_ic_buyer_cogs_by_pair,
            &mut prior_ic_standalone_seller_cogs_by_pair,
            &mut prior_ic_sto_cogs_by_pair_part,
            &prior_standalone_parts_by_pair,
            &mut prior_untagged_sto_parts_by_pair,
        );

        // 5. Intercompany Eliminations & Unmatched Residual Detection.
        let mut eliminations = Vec::new();
        let mut unmatched = Vec::new();
        let mut arap_eliminated = Decimal::ZERO;
        let mut ic_rev_eliminated = Decimal::ZERO;
        let mut ic_cogs_eliminated = Decimal::ZERO;

        // 5a. Intercompany AR (1250) vs AP (2300) — handles both positive balances and matched negative credit notes.
        let mut arap_pairs: BTreeSet<(CompanyCode, CompanyCode)> = BTreeSet::new();
        for ((creditor, opt_debtor), amt) in &ic_ar_by_pair {
            if amt.is_zero() {
                continue;
            }
            match opt_debtor {
                Some(debtor) if group_set.contains(debtor) => {
                    arap_pairs.insert((creditor.clone(), debtor.clone()));
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::ArAp,
                        creditor_or_seller: creditor.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: *amt,
                        debtor_or_buyer_amount: Decimal::ZERO,
                        residual: *amt,
                        reason: format!(
                            "Intercompany Receivable (1250) on '{creditor}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {} // External affiliate outside consolidation scope
            }
        }
        for ((debtor, opt_creditor), amt) in &ic_ap_by_pair {
            if amt.is_zero() {
                continue;
            }
            match opt_creditor {
                Some(creditor) if group_set.contains(creditor) => {
                    arap_pairs.insert((creditor.clone(), debtor.clone()));
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::ArAp,
                        creditor_or_seller: debtor.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: Decimal::ZERO,
                        debtor_or_buyer_amount: *amt,
                        residual: -*amt,
                        reason: format!(
                            "Intercompany Payable (2300) on '{debtor}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {}
            }
        }

        for (creditor, debtor) in arap_pairs {
            let rec = ic_ar_by_pair
                .get(&(creditor.clone(), Some(debtor.clone())))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let pay = ic_ap_by_pair
                .get(&(debtor.clone(), Some(creditor.clone())))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let matched = if rec > Decimal::ZERO && pay > Decimal::ZERO {
                rec.min(pay)
            } else if rec < Decimal::ZERO && pay < Decimal::ZERO {
                rec.max(pay)
            } else {
                Decimal::ZERO
            };
            if !matched.is_zero() {
                *cons_assets
                    .entry(AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE))
                    .or_insert(Decimal::ZERO) -= matched;
                *cons_liabilities
                    .entry(AccountCode::from(accounts::INTERCOMPANY_PAYABLE))
                    .or_insert(Decimal::ZERO) -= matched;
                arap_eliminated += matched;
                eliminations.push(IntercompanyElimination {
                    category: IntercompanyCategory::ArAp,
                    creditor_or_seller: creditor.clone(),
                    debtor_or_buyer: debtor.clone(),
                    eliminated_amount: matched,
                });
            }
            let residual = rec - pay;
            if !residual.is_zero() || (rec != matched || pay != matched) {
                unmatched.push(UnmatchedIntercompany {
                    category: IntercompanyCategory::ArAp,
                    creditor_or_seller: creditor.clone(),
                    debtor_or_buyer: Some(debtor.clone()),
                    creditor_or_seller_amount: rec,
                    debtor_or_buyer_amount: pay,
                    residual,
                    reason: format!(
                        "Unmatched intercompany AR/AP between {creditor} (1250={rec}) and {debtor} (2300={pay})"
                    ),
                });
            }
        }

        // 5b. Intercompany Invoice Revenue (4050) vs Buyer-Side IC COGS (5050).
        // Handles both positive invoices and matched negative credit notes.
        let mut rev_cogs_pairs: BTreeSet<(CompanyCode, CompanyCode)> = BTreeSet::new();
        for ((seller, opt_buyer), amt) in &ic_inv_rev_by_pair {
            if amt.is_zero() {
                continue;
            }
            match opt_buyer {
                Some(buyer) if group_set.contains(buyer) => {
                    rev_cogs_pairs.insert((seller.clone(), buyer.clone()));
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::RevenueCogs,
                        creditor_or_seller: seller.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: *amt,
                        debtor_or_buyer_amount: Decimal::ZERO,
                        residual: *amt,
                        reason: format!(
                            "Intercompany Revenue (4050) on '{seller}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {}
            }
        }
        for ((buyer, opt_seller), amt) in &ic_buyer_cogs_by_pair {
            if amt.is_zero() {
                continue;
            }
            match opt_seller {
                Some(seller) if group_set.contains(seller) => {
                    rev_cogs_pairs.insert((seller.clone(), buyer.clone()));
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::RevenueCogs,
                        creditor_or_seller: buyer.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: Decimal::ZERO,
                        debtor_or_buyer_amount: *amt,
                        residual: -*amt,
                        reason: format!(
                            "Intercompany COGS (5050) on '{buyer}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {}
            }
        }

        for (seller, buyer) in rev_cogs_pairs {
            let rev = ic_inv_rev_by_pair
                .get(&(seller.clone(), Some(buyer.clone())))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let cogs = ic_buyer_cogs_by_pair
                .get(&(buyer.clone(), Some(seller.clone())))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let matched = if rev > Decimal::ZERO && cogs > Decimal::ZERO {
                rev.min(cogs)
            } else if rev < Decimal::ZERO && cogs < Decimal::ZERO {
                rev.max(cogs)
            } else {
                Decimal::ZERO
            };
            if !matched.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_REVENUE))
                    .or_insert(Decimal::ZERO) -= matched;
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_COGS))
                    .or_insert(Decimal::ZERO) -= matched;
                ic_rev_eliminated += matched;
                ic_cogs_eliminated += matched;
                eliminations.push(IntercompanyElimination {
                    category: IntercompanyCategory::RevenueCogs,
                    creditor_or_seller: seller.clone(),
                    debtor_or_buyer: buyer.clone(),
                    eliminated_amount: matched,
                });
            }
            let residual = rev - cogs;
            if !residual.is_zero() || (rev != matched || cogs != matched) {
                unmatched.push(UnmatchedIntercompany {
                    category: IntercompanyCategory::RevenueCogs,
                    creditor_or_seller: seller.clone(),
                    debtor_or_buyer: Some(buyer.clone()),
                    creditor_or_seller_amount: rev,
                    debtor_or_buyer_amount: cogs,
                    residual,
                    reason: format!(
                        "Unmatched intercompany Revenue/COGS between {seller} (4050={rev}) and {buyer} (5050={cogs})"
                    ),
                });
            }
        }

        // 5c. Physical Intercompany STO Elimination (IFRS 10 / ASC 810):
        // Compute chronological FIFO opening (< from) and in-period ([from, to]) exit splits
        // across external COGS (5000), scrap/write-off (5120), and multi-hop downstream STO chains.
        let fifo_exits = compute_fifo_exits(&fifo_tracker, companies, &group_set);

        // 5c-i. Carry forward prior-period (< from) unrealized IC inventory profit per (seller, buyer, part)
        // (including buyer StandardCost IC 5100 PPV) so Period 2+ Balance Sheets eliminate unsold
        // prior-period IC markup without cross-part bleeding.
        let mut prior_sto_keys: BTreeSet<(CompanyCode, CompanyCode, Option<PartId>)> =
            BTreeSet::new();
        for ((seller, opt_buyer, opt_part), amt) in &prior_ic_sto_rev_by_pair_part {
            if !amt.is_zero()
                && let Some(buyer) = opt_buyer
                && group_set.contains(buyer)
            {
                prior_sto_keys.insert((seller.clone(), buyer.clone(), opt_part.clone()));
            }
        }
        for (seller, buyer, opt_part) in &prior_sto_keys {
            let prior_rev = prior_ic_sto_rev_by_pair_part
                .get(&(seller.clone(), Some(buyer.clone()), opt_part.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let prior_cogs = prior_ic_sto_cogs_by_pair_part
                .get(&(seller.clone(), Some(buyer.clone()), opt_part.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let mut prior_ic_ppv = prior_ic_sto_ppv_by_pair_part
                .get(&(seller.clone(), buyer.clone(), opt_part.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            if opt_part.is_none() {
                for ((ps, pb, pp), amt) in &prior_ic_sto_ppv_by_pair_part {
                    if ps == seller
                        && pb == buyer
                        && pp.is_some()
                        && !prior_sto_keys.contains(&(seller.clone(), buyer.clone(), pp.clone()))
                    {
                        prior_ic_ppv += *amt;
                    }
                }
            }
            let prior_profit = prior_rev - prior_cogs - prior_ic_ppv;
            if prior_profit.is_zero() {
                continue;
            }
            let fallback_parts = if opt_part.is_none() {
                prior_untagged_sto_parts_by_pair.get(&(seller.clone(), buyer.clone()))
            } else {
                None
            };
            let before_split = sto_part_exit_split(
                seller,
                buyer,
                opt_part.as_ref(),
                fallback_parts,
                true,
                &fifo_tracker.stats,
                &fifo_exits.before_splits,
                &fifo_exits.entity_before,
            );
            let before_total_frac = (before_split.cogs_frac + before_split.scrap_frac)
                .max(Decimal::ZERO)
                .min(Decimal::ONE);
            let realized_before = scaled_profit(prior_profit, before_total_frac, reporting_currency);
            let unrealized_at_opening = prior_profit - realized_before;
            if unrealized_at_opening.is_zero() {
                continue;
            }

            let in_period_split = sto_part_exit_split(
                seller,
                buyer,
                opt_part.as_ref(),
                fallback_parts,
                true,
                &fifo_tracker.stats,
                &fifo_exits.prior_in_period_splits,
                &fifo_exits.entity_in_period,
            );
            let rem_opening_frac = (Decimal::ONE - before_total_frac).max(Decimal::ZERO);
            let (realized_cogs_in_period, realized_scrap_in_period) =
                if rem_opening_frac > Decimal::ZERO {
                    let cogs_share = (in_period_split.cogs_frac / rem_opening_frac)
                        .max(Decimal::ZERO)
                        .min(Decimal::ONE);
                    let scrap_share = (in_period_split.scrap_frac / rem_opening_frac)
                        .max(Decimal::ZERO)
                        .min((Decimal::ONE - cogs_share).max(Decimal::ZERO));
                    let rc = scaled_profit(unrealized_at_opening, cogs_share, reporting_currency);
                    let rs = if cogs_share + scrap_share == Decimal::ONE {
                        unrealized_at_opening - rc
                    } else {
                        scaled_profit(unrealized_at_opening, scrap_share, reporting_currency)
                    };
                    (rc, rs)
                } else {
                    (Decimal::ZERO, Decimal::ZERO)
                };
            let unrealized_at_closing =
                unrealized_at_opening - realized_cogs_in_period - realized_scrap_in_period;

            cons_prior_ni -= unrealized_at_opening;
            if !realized_cogs_in_period.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::COGS))
                    .or_insert(Decimal::ZERO) -= realized_cogs_in_period;
                ic_cogs_eliminated += realized_cogs_in_period;
            }
            if !realized_scrap_in_period.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::SCRAP_CYCLE_VARIANCE))
                    .or_insert(Decimal::ZERO) -= realized_scrap_in_period;
                ic_cogs_eliminated += realized_scrap_in_period;
            }
            if !unrealized_at_closing.is_zero() {
                *cons_assets
                    .entry(AccountCode::from(
                        accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
                    ))
                    .or_insert(Decimal::ZERO) -= unrealized_at_closing;
            }
        }

        // 5c-ii. Current-period ([from, to]) STO eliminations keyed by (seller, buyer, part_id).
        let mut sto_keys: BTreeSet<(CompanyCode, CompanyCode, Option<PartId>)> = BTreeSet::new();
        for ((seller, opt_buyer, opt_part), amt) in &ic_sto_rev_by_pair_part {
            if amt.is_zero() {
                continue;
            }
            match opt_buyer {
                Some(buyer) if group_set.contains(buyer) => {
                    sto_keys.insert((seller.clone(), buyer.clone(), opt_part.clone()));
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::RevenueCogs,
                        creditor_or_seller: seller.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: *amt,
                        debtor_or_buyer_amount: Decimal::ZERO,
                        residual: *amt,
                        reason: format!(
                            "Intercompany STO Revenue (4050) on '{seller}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {}
            }
        }
        for ((seller, opt_buyer, opt_part), amt) in &ic_sto_cogs_by_pair_part {
            if amt.is_zero() {
                continue;
            }
            match opt_buyer {
                Some(buyer) if group_set.contains(buyer) => {
                    sto_keys.insert((seller.clone(), buyer.clone(), opt_part.clone()));
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::RevenueCogs,
                        creditor_or_seller: seller.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: Decimal::ZERO,
                        debtor_or_buyer_amount: *amt,
                        residual: -*amt,
                        reason: format!(
                            "Intercompany Seller COGS (5055) on '{seller}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {}
            }
        }

        let mut sto_elim_by_pair: BTreeMap<(CompanyCode, CompanyCode), Decimal> = BTreeMap::new();
        for (seller, buyer, opt_part) in &sto_keys {
            let sto_rev = ic_sto_rev_by_pair_part
                .get(&(seller.clone(), Some(buyer.clone()), opt_part.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let seller_cogs = ic_sto_cogs_by_pair_part
                .get(&(seller.clone(), Some(buyer.clone()), opt_part.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let mut ic_ppv = ic_sto_ppv_by_pair_part
                .get(&(seller.clone(), buyer.clone(), opt_part.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            if opt_part.is_none() {
                for ((ps, pb, pp), amt) in &ic_sto_ppv_by_pair_part {
                    if ps == seller
                        && pb == buyer
                        && pp.is_some()
                        && !sto_keys.contains(&(seller.clone(), buyer.clone(), pp.clone()))
                    {
                        ic_ppv += *amt;
                    }
                }
            }

            if !sto_rev.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_REVENUE))
                    .or_insert(Decimal::ZERO) -= sto_rev;
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_SELLER_COGS))
                    .or_insert(Decimal::ZERO) -= seller_cogs;
                ic_rev_eliminated += sto_rev;
                ic_cogs_eliminated += seller_cogs;

                if !ic_ppv.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE))
                        .or_insert(Decimal::ZERO) -= ic_ppv;
                    ic_cogs_eliminated += ic_ppv;
                }

                let ic_profit = sto_rev - seller_cogs - ic_ppv;
                if !ic_profit.is_zero() {
                    let fallback_parts = if opt_part.is_none() {
                        untagged_sto_parts_by_pair.get(&(seller.clone(), buyer.clone()))
                    } else {
                        None
                    };
                    let exit_split = sto_part_exit_split(
                        seller,
                        buyer,
                        opt_part.as_ref(),
                        fallback_parts,
                        false,
                        &fifo_tracker.stats,
                        &fifo_exits.cur_splits,
                        &fifo_exits.entity_in_period,
                    );
                    let realized_cogs =
                        scaled_profit(ic_profit, exit_split.cogs_frac, reporting_currency);
                    let realized_scrap = if exit_split.cogs_frac + exit_split.scrap_frac
                        == Decimal::ONE
                    {
                        ic_profit - realized_cogs
                    } else {
                        scaled_profit(ic_profit, exit_split.scrap_frac, reporting_currency)
                    };
                    let unrealized_profit = ic_profit - realized_cogs - realized_scrap;

                    if !realized_cogs.is_zero() {
                        *cons_pnl
                            .entry(AccountCode::from(accounts::COGS))
                            .or_insert(Decimal::ZERO) -= realized_cogs;
                        ic_cogs_eliminated += realized_cogs;
                    }
                    if !realized_scrap.is_zero() {
                        *cons_pnl
                            .entry(AccountCode::from(accounts::SCRAP_CYCLE_VARIANCE))
                            .or_insert(Decimal::ZERO) -= realized_scrap;
                        ic_cogs_eliminated += realized_scrap;
                    }
                    if !unrealized_profit.is_zero() {
                        *cons_assets
                            .entry(AccountCode::from(
                                accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
                            ))
                            .or_insert(Decimal::ZERO) -= unrealized_profit;
                    }
                }

                *sto_elim_by_pair
                    .entry((seller.clone(), buyer.clone()))
                    .or_insert(Decimal::ZERO) += sto_rev;
            } else if !seller_cogs.is_zero() {
                unmatched.push(UnmatchedIntercompany {
                    category: IntercompanyCategory::RevenueCogs,
                    creditor_or_seller: seller.clone(),
                    debtor_or_buyer: Some(buyer.clone()),
                    creditor_or_seller_amount: Decimal::ZERO,
                    debtor_or_buyer_amount: seller_cogs,
                    residual: -seller_cogs,
                    reason: format!(
                        "Unmatched intercompany Seller COGS (5055={seller_cogs}) on {seller} to {buyer} without paired STO IC Revenue (4050)"
                    ),
                });
            }
        }
        for ((seller, buyer), eliminated_amount) in sto_elim_by_pair {
            if !eliminated_amount.is_zero() {
                eliminations.push(IntercompanyElimination {
                    category: IntercompanyCategory::RevenueCogs,
                    creditor_or_seller: seller,
                    debtor_or_buyer: buyer,
                    eliminated_amount,
                });
            }
        }

        // Report any remaining unpaired standalone SalesDelivery 601 (5055) balances as unmatched.
        for ((seller, opt_buyer), amt) in &ic_standalone_seller_cogs_by_pair {
            if amt.is_zero() {
                continue;
            }
            match opt_buyer {
                Some(buyer) if group_set.contains(buyer) => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::RevenueCogs,
                        creditor_or_seller: seller.clone(),
                        debtor_or_buyer: Some(buyer.clone()),
                        creditor_or_seller_amount: Decimal::ZERO,
                        debtor_or_buyer_amount: *amt,
                        residual: -*amt,
                        reason: format!(
                            "Unmatched standalone intercompany Seller COGS (5055={amt}) on {seller} to {buyer} without paired IC Revenue (4050)"
                        ),
                    });
                }
                None => {
                    unmatched.push(UnmatchedIntercompany {
                        category: IntercompanyCategory::RevenueCogs,
                        creditor_or_seller: seller.clone(),
                        debtor_or_buyer: None,
                        creditor_or_seller_amount: Decimal::ZERO,
                        debtor_or_buyer_amount: *amt,
                        residual: -*amt,
                        reason: format!(
                            "Intercompany Seller COGS (5055) on '{seller}' is missing partner_company"
                        ),
                    });
                }
                Some(_) => {}
            }
        }

        // Remove exact-zero accounts from final Balance Sheet & P&L maps for clean presentation.
        cons_assets.retain(|_, v| !v.is_zero());
        cons_liabilities.retain(|_, v| !v.is_zero());
        cons_equity.retain(|_, v| !v.is_zero());
        cons_pnl.retain(|_, v| !v.is_zero());

        let consolidated_is_inner = build_income_statement_from_accounts(
            CompanyCode::new("CONSOLIDATED"),
            from,
            to,
            reporting_currency,
            &self.coa,
            cons_pnl,
        );

        let total_assets: Decimal = cons_assets.values().copied().sum();
        let total_liabilities: Decimal = cons_liabilities.values().copied().sum();
        let posted_equity_total: Decimal = cons_equity.values().copied().sum();
        let current_period_net_income = consolidated_is_inner.net_income;
        let total_equity = posted_equity_total + cons_prior_ni + current_period_net_income;
        let balance_difference = total_assets - (total_liabilities + total_equity);

        if !balance_difference.is_zero() {
            return Err(ErpError::Validation(format!(
                "consolidated balance sheet out of balance by {balance_difference} {reporting_currency}: assets={total_assets}, liabilities={total_liabilities}, equity={total_equity}"
            )));
        }

        Ok(ConsolidationReport {
            reporting_currency,
            from,
            to,
            entities: entity_summaries,
            eliminations,
            unmatched_intercompany: unmatched,
            income_statement: ConsolidatedIncomeStatement {
                reporting_currency,
                from,
                to,
                intercompany_revenue_eliminated: ic_rev_eliminated,
                intercompany_cogs_eliminated: ic_cogs_eliminated,
                statement: consolidated_is_inner,
            },
            balance_sheet: ConsolidatedBalanceSheet {
                reporting_currency,
                as_of: to,
                assets: cons_assets,
                total_assets,
                liabilities: cons_liabilities,
                total_liabilities,
                equity_accounts: cons_equity,
                prior_unclosed_net_income: cons_prior_ni,
                current_period_net_income,
                cta_total: cons_cta,
                total_equity,
                intercompany_arap_eliminated: arap_eliminated,
                balance_difference,
                is_balanced: true,
            },
        })
    }
}
