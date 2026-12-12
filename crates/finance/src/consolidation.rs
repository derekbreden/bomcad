use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, CompanyCode, Currency, ErpError, ErpResult, EventStore,
    FxTable,
};

use crate::fx::period_average_fx_rate;
use crate::gl::{resolve_functional_currency, FinanceEngine};
use crate::statements::{build_income_statement_from_accounts, BalanceSheet, IncomeStatement};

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

impl FinanceEngine {
    /// Consolidates multiple legal entities into `reporting_currency` for `[from, to]`:
    ///
    /// - Translates each entity's P&L at period average FX rate and Balance Sheet assets &
    ///   liabilities at closing FX rate (with historical rate for posted equity), computing
    ///   exact CTA (`3200`) so every entity and the consolidated Balance Sheet balance to `0.00`.
    /// - Automatically eliminates matched intercompany AR/AP (`1250`/`2300`) and Intercompany
    ///   Revenue/COGS (`4050`/`5050`).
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

        let group_set: BTreeSet<CompanyCode> = companies.iter().cloned().collect();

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
        let mut ic_rev_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut ic_cogs_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();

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

            // Gather local partner-sliced intercompany balances so per-partner translation and
            // consolidated account totals agree to exact minor units.
            let mut local_ic_ar: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();
            let mut local_ic_ap: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();
            let mut local_ic_rev: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();
            let mut local_ic_cogs: BTreeMap<Option<CompanyCode>, Decimal> = BTreeMap::new();

            // Historical equity translation & prior unclosed NI (< from).
            let mut entity_non_cta_eq_rep: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
            let mut prior_local_ni = Decimal::ZERO;

            for entry in &entries_to {
                let hist_rate = fx_table
                    .rate(func_ccy, reporting_currency, entry.posting_date)
                    .unwrap_or(average_rate);
                let in_period = entry.posting_date >= from && entry.posting_date <= to;
                let before_period = entry.posting_date < from;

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
                    } else if code == accounts::INTERCOMPANY_REVENUE && in_period {
                        *local_ic_rev
                            .entry(line.partner_company.clone())
                            .or_insert(Decimal::ZERO) +=
                            line.functional_credit - line.functional_debit;
                    } else if code == accounts::INTERCOMPANY_COGS && in_period {
                        *local_ic_cogs
                            .entry(line.partner_company.clone())
                            .or_insert(Decimal::ZERO) +=
                            line.functional_debit - line.functional_credit;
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

            // 3. Translate P&L for [from, to] at period average rate (handling 4050/5050 per partner slice).
            let mut entity_rev_rep = Decimal::ZERO;
            let mut entity_exp_rep = Decimal::ZERO;
            for (acct, bal) in &local_is.account_balances {
                if acct.as_str() == accounts::INTERCOMPANY_REVENUE
                    || acct.as_str() == accounts::INTERCOMPANY_COGS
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
                let mut ic_rev_sum = Decimal::ZERO;
                for (partner, pbal) in &local_ic_rev {
                    if !pbal.is_zero() {
                        let t = translate_amount(*pbal, average_rate, reporting_currency);
                        *ic_rev_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += t;
                        ic_rev_sum += t;
                    }
                }
                if !ic_rev_sum.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::INTERCOMPANY_REVENUE))
                        .or_insert(Decimal::ZERO) += ic_rev_sum;
                }
                entity_rev_rep += ic_rev_sum;

                let mut ic_cogs_sum = Decimal::ZERO;
                for (partner, pbal) in &local_ic_cogs {
                    if !pbal.is_zero() {
                        let t = translate_amount(*pbal, average_rate, reporting_currency);
                        *ic_cogs_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) += t;
                        ic_cogs_sum += t;
                    }
                }
                if !ic_cogs_sum.is_zero() {
                    *cons_pnl
                        .entry(AccountCode::from(accounts::INTERCOMPANY_COGS))
                        .or_insert(Decimal::ZERO) += ic_cogs_sum;
                }
                entity_exp_rep += ic_cogs_sum;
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

        // 5. Intercompany Eliminations & Unmatched Residual Detection.
        let mut eliminations = Vec::new();
        let mut unmatched = Vec::new();
        let mut arap_eliminated = Decimal::ZERO;
        let mut ic_rev_eliminated = Decimal::ZERO;
        let mut ic_cogs_eliminated = Decimal::ZERO;

        // 5a. Intercompany AR (1250) vs AP (2300)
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
            } else {
                Decimal::ZERO
            };
            if matched > Decimal::ZERO {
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

        // 5b. Intercompany Revenue (4050) vs COGS (5050)
        let mut rev_cogs_pairs: BTreeSet<(CompanyCode, CompanyCode)> = BTreeSet::new();
        for ((seller, opt_buyer), amt) in &ic_rev_by_pair {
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
        for ((buyer, opt_seller), amt) in &ic_cogs_by_pair {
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
            let rev = ic_rev_by_pair
                .get(&(seller.clone(), Some(buyer.clone())))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let cogs = ic_cogs_by_pair
                .get(&(buyer.clone(), Some(seller.clone())))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let matched = if rev > Decimal::ZERO && cogs > Decimal::ZERO {
                rev.min(cogs)
            } else {
                Decimal::ZERO
            };
            if matched > Decimal::ZERO {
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
