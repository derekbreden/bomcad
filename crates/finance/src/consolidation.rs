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
use crate::gl::{resolve_functional_currency, sap_alpha_strip, ChartOfAccounts, FinanceEngine};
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

/// Multi-LLC combined Balance Sheet (e.g. `Voss Farm` + `Voss Land`) summing entity assets,
/// liabilities, and equity in `reporting_currency` with automatic matched inter-entity AR/AP
/// elimination and an exact `total_assets == total_liabilities + total_equity` invariant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombinedBalanceSheet {
    pub as_of: NaiveDate,
    pub reporting_currency: Currency,
    pub entities: Vec<BalanceSheet>,
    pub assets: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    pub liabilities: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    pub equity_accounts: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_period_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_equity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_arap_eliminated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub balance_difference: Decimal,
    pub is_balanced: bool,
}

fn common_amount(left: Decimal, right: Decimal) -> Decimal {
    let l = left.normalize();
    let r = right.normalize();
    let scale = l.scale().max(r.scale());
    let to_i128 = |d: Decimal| -> Option<i128> {
        let factor = 10i128.checked_pow(scale - d.scale())?;
        d.mantissa().checked_mul(factor)
    };
    if let (Some(li), Some(ri)) = (to_i128(l), to_i128(r)) {
        let offset = bomcad_erp_kernel::consolidation::reciprocal_offset(li, ri).amount();
        if let Ok(dec) = Decimal::try_from_i128_with_scale(offset, scale) {
            return dec.normalize();
        }
    }
    if l > Decimal::ZERO && r > Decimal::ZERO {
        l.min(r)
    } else if l < Decimal::ZERO && r < Decimal::ZERO {
        l.max(r)
    } else {
        Decimal::ZERO
    }
}

pub(crate) fn trading_partner(line: &bomcad_erp_core::JournalLine) -> Option<&str> {
    line.partner_company.as_ref().map(CompanyCode::as_str).or_else(|| {
        let custom = &line.dimensions.as_ref()?.custom;
        ["RASSC", "rassc", "VBUND", "vbund"].iter()
            .find_map(|key| custom.get(*key).map(String::as_str))
    }).map(str::trim).filter(|code| !code.is_empty())
}

fn resolve_partner(raw: &str, members: &BTreeSet<CompanyCode>) -> CompanyCode {
    let exact = CompanyCode::new(raw);
    if members.contains(&exact) {
        return exact;
    }
    let stripped = sap_alpha_strip(raw);
    members.iter().find(|m| sap_alpha_strip(m.as_str()) == stripped)
        .cloned().unwrap_or(exact)
}

/// Combines pre-computed entity [`BalanceSheet`] snapshots (including from separate per-LLC
/// vaults such as `Voss Farm` + `Voss Land`) into one balanced [`CombinedBalanceSheet`],
/// translating via `fx` when needed and eliminating matched `1250`/`2300` intercompany balances.
pub fn combine_balance_sheets(
    sheets: &[BalanceSheet],
    as_of: NaiveDate,
    reporting_currency: Currency,
    fx: &FxTable,
) -> ErpResult<CombinedBalanceSheet> {
    if sheets.is_empty() {
        return Err(ErpError::Validation(
            "combine_balance_sheets requires at least one entity balance sheet".into(),
        ));
    }

    let mut members = BTreeSet::new();
    for bs in sheets {
        if bs.as_of != as_of || !members.insert(bs.company.clone()) {
            return Err(ErpError::Validation(format!(
                "Expected one balance sheet for {} dated {as_of}", bs.company
            )));
        }
    }
    let mut pairs = BTreeMap::<(CompanyCode, CompanyCode), (Decimal, Decimal)>::new();
    let ic_rec_code = AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE);
    let ic_pay_code = AccountCode::from(accounts::INTERCOMPANY_PAYABLE);
    let mut assets: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut liabilities: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut equity_accounts: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut current_period_net_income = Decimal::ZERO;

    for bs in sheets {
        let rate = fx.rate(bs.functional_currency, reporting_currency, as_of)?;
        let mut ent_assets = Decimal::ZERO;
        let mut ent_liabs = Decimal::ZERO;
        let mut ent_eq = Decimal::ZERO;

        let mut unassigned = crate::IntercompanyBalance::default();
        for (code, val) in &bs.assets {
            if sap_alpha_strip(code.as_str()) == accounts::INTERCOMPANY_RECEIVABLE {
                unassigned.receivable += *val;
                continue;
            }
            let t = translate_amount(*val, rate, reporting_currency);
            *assets.entry(code.clone()).or_default() += t;
            ent_assets += t;
        }
        for (code, val) in &bs.liabilities {
            if sap_alpha_strip(code.as_str()) == accounts::INTERCOMPANY_PAYABLE {
                unassigned.payable += *val;
                continue;
            }
            let t = translate_amount(*val, rate, reporting_currency);
            *liabilities.entry(code.clone()).or_default() += t;
            ent_liabs += t;
        }
        let mut by_partner = BTreeMap::<CompanyCode, crate::IntercompanyBalance>::new();
        for (partner, balance) in &bs.intercompany {
            let id = resolve_partner(partner.as_str(), &members);
            let b = by_partner.entry(id).or_default();
            b.receivable += balance.receivable;
            b.payable += balance.payable;
            unassigned.receivable -= balance.receivable;
            unassigned.payable -= balance.payable;
        }
        // In a two-company rent ledger the only possible internal counterparty
        // is the other company. With more members unassigned lines stay open.
        if members.len() == 2 && bs.intercompany.is_empty()
            && let Some(other) = members.iter().find(|c| **c != bs.company)
        {
            by_partner.insert(other.clone(), std::mem::take(&mut unassigned));
        }
        let translate = |amount| translate_amount(amount, rate, reporting_currency);
        let mut receivable = translate(unassigned.receivable);
        let mut payable = translate(unassigned.payable);
        for (partner, balance) in by_partner {
            let ar = translate(balance.receivable);
            let ap = translate(balance.payable);
            receivable += ar;
            payable += ap;
            if partner != bs.company && members.contains(&partner) {
                pairs.entry((bs.company.clone(), partner.clone())).or_default().0 += ar;
                pairs.entry((partner, bs.company.clone())).or_default().1 += ap;
            }
        }
        *assets.entry(ic_rec_code.clone()).or_default() += receivable;
        *liabilities.entry(ic_pay_code.clone()).or_default() += payable;
        ent_assets += receivable;
        ent_liabs += payable;
        for (code, val) in &bs.equity_accounts {
            let t = translate_amount(*val, rate, reporting_currency);
            *equity_accounts.entry(code.clone()).or_insert(Decimal::ZERO) += t;
            ent_eq += t;
        }
        let ent_ni = translate_amount(bs.current_period_net_income, rate, reporting_currency);
        current_period_net_income += ent_ni;

        // Absorb any sub-cent FX translation rounding residual into CTA (3200) so the combined
        // balance sheet satisfies Assets == Liabilities + Equity to exact 0.00.
        let cta_delta = ent_assets - (ent_liabs + ent_eq + ent_ni);
        if !cta_delta.is_zero() {
            *equity_accounts
                .entry(AccountCode::from(accounts::CTA_FX_TRANSLATION))
                .or_insert(Decimal::ZERO) += cta_delta;
        }
    }

    let intercompany_arap_eliminated: Decimal =
        pairs.values().map(|&(ar, ap)| common_amount(ar, ap)).sum();
    *assets.entry(ic_rec_code).or_default() -= intercompany_arap_eliminated;
    *liabilities.entry(ic_pay_code).or_default() -= intercompany_arap_eliminated;

    assets.retain(|_, v| !v.is_zero());
    liabilities.retain(|_, v| !v.is_zero());
    equity_accounts.retain(|_, v| !v.is_zero());

    let total_assets: Decimal = assets.values().copied().sum();
    let total_liabilities: Decimal = liabilities.values().copied().sum();
    let posted_equity: Decimal = equity_accounts.values().copied().sum();
    let total_equity = posted_equity + current_period_net_income;
    let balance_difference = total_assets - (total_liabilities + total_equity);

    if !balance_difference.is_zero() {
        return Err(ErpError::Validation(format!(
            "combined balance sheet out of balance by {balance_difference} {reporting_currency}"
        )));
    }

    Ok(CombinedBalanceSheet {
        as_of,
        reporting_currency,
        entities: sheets.to_vec(),
        assets,
        total_assets,
        liabilities,
        total_liabilities,
        equity_accounts,
        current_period_net_income,
        total_equity,
        intercompany_arap_eliminated,
        balance_difference,
        is_balanced: true,
    })
}

/// Eliminated unrealized intercompany profit remaining in ending group inventory
/// (IFRS 10 / ASC 810: reduces consolidated Inventory via `1395` and reduces consolidated Net Income
/// cleanly with `balance_difference == 0.00`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnrealizedIcProfitElimination {
    pub seller: CompanyCode,
    pub buyer: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
    /// Unsold quantity remaining in buyer ending inventory (when known).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unsold_qty: Option<Decimal>,
    /// Seller intercompany unit margin in seller functional currency (when known).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_ic_margin_local: Option<Decimal>,
    /// Seller functional currency for `unrealized_profit_local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_currency: Option<Currency>,
    /// Unrealized intercompany profit in seller functional currency (when known).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unrealized_profit_local: Option<Decimal>,
    /// FX rate used to translate seller currency into group reporting currency.
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate: Decimal,
    /// Eliminated unrealized profit in group reporting currency (e.g., `$11,718.00`).
    #[serde(with = "rust_decimal::serde::str")]
    pub eliminated_amount: Decimal,
    pub reporting_currency: Currency,
}

/// Explicit unsold intercompany ending-inventory position (e.g., from SAP `MARD`/`MBEW` +
/// intercompany billing) used to eliminate unrealized intercompany profit in consolidation:
/// `unsold_qty × (transfer_unit_price - seller_unit_cost) × fx_rate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnrealizedIcInventoryPosition {
    pub seller: CompanyCode,
    pub buyer: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub unsold_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub transfer_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub seller_unit_cost: Decimal,
    pub seller_currency: Currency,
}

/// Full multi-entity group consolidation package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationReport {
    pub reporting_currency: Currency,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub entities: Vec<EntityTranslationSummary>,
    pub eliminations: Vec<IntercompanyElimination>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrealized_ic_profit_eliminations: Vec<UnrealizedIcProfitElimination>,
    pub unmatched_intercompany: Vec<UnmatchedIntercompany>,
    pub income_statement: ConsolidatedIncomeStatement,
    pub balance_sheet: ConsolidatedBalanceSheet,
}

impl ConsolidationReport {
    /// Total unrealized intercompany profit eliminated from ending inventory in group currency.
    pub fn total_unrealized_ic_profit_eliminated(&self) -> Decimal {
        self.unrealized_ic_profit_eliminations
            .iter()
            .map(|e| e.eliminated_amount)
            .sum()
    }

    /// Applies explicit [`UnrealizedIcInventoryPosition`] eliminations (`Dr 5000 COGS` /
    /// `Cr 1395 Intercompany Inventory Profit Elimination`) for any `(seller, buyer, part_id)` not
    /// already deferred by FIFO STO tracking, keeping `balance_difference == 0.00`.
    pub fn apply_unrealized_ic_profit_eliminations(
        &mut self,
        positions: &[UnrealizedIcInventoryPosition],
        fx_table: &FxTable,
        as_of: NaiveDate,
        coa: &ChartOfAccounts,
    ) -> ErpResult<Vec<UnrealizedIcProfitElimination>> {
        let mut assets = self.balance_sheet.assets.clone();
        let mut eliminations = self.unrealized_ic_profit_eliminations.clone();
        let mut applied = Vec::new();
        let mut added_pnl_delta = Decimal::ZERO;
        let mut cons_pnl = self.income_statement.statement.account_balances.clone();

        for pos in positions {
            if pos.unsold_qty <= Decimal::ZERO {
                continue;
            }
            let unit_margin = pos.transfer_unit_price - pos.seller_unit_cost;
            let profit_local = (pos.unsold_qty * unit_margin).round_dp_with_strategy(
                pos.seller_currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            );
            if profit_local.is_zero() {
                continue;
            }
            let fx_rate = fx_table.rate(pos.seller_currency, self.reporting_currency, as_of)?;
            let elim_rep = translate_amount(profit_local, fx_rate, self.reporting_currency);
            if elim_rep.is_zero() {
                continue;
            }

            // If FIFO STO tracking already eliminated unrealized profit for this exact
            // (seller, buyer, part_id), enrich its unit/qty metadata without double-eliminating.
            if let Some(existing) = eliminations
                .iter_mut()
                .find(|e| {
                    e.seller == pos.seller
                        && e.buyer == pos.buyer
                        && e.part_id == pos.part_id
                })
            {
                existing.unsold_qty = Some(pos.unsold_qty);
                existing.unit_ic_margin_local = Some(unit_margin);
                existing.local_currency = Some(pos.seller_currency);
                existing.unrealized_profit_local = Some(profit_local);
                existing.fx_rate = fx_rate;
                applied.push(existing.clone());
                continue;
            }

            *assets
                .entry(AccountCode::from(
                    accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
                ))
                .or_insert(Decimal::ZERO) -= elim_rep;
            *cons_pnl
                .entry(AccountCode::from(accounts::COGS))
                .or_insert(Decimal::ZERO) += elim_rep;
            added_pnl_delta += elim_rep;

            let record = UnrealizedIcProfitElimination {
                seller: pos.seller.clone(),
                buyer: pos.buyer.clone(),
                part_id: pos.part_id.clone(),
                unsold_qty: Some(pos.unsold_qty),
                unit_ic_margin_local: Some(unit_margin),
                local_currency: Some(pos.seller_currency),
                unrealized_profit_local: Some(profit_local),
                fx_rate,
                eliminated_amount: elim_rep,
                reporting_currency: self.reporting_currency,
            };
            eliminations.push(record.clone());
            applied.push(record);
        }

        if !added_pnl_delta.is_zero() {
            assets.retain(|_, v| !v.is_zero());
            cons_pnl.retain(|_, v| !v.is_zero());
            let rebuilt_is = build_income_statement_from_accounts(
                CompanyCode::new("CONSOLIDATED"),
                self.from,
                self.to,
                self.reporting_currency,
                coa,
                cons_pnl,
            );
            let total_assets: Decimal = assets.values().copied().sum();
            let total_liabilities: Decimal =
                self.balance_sheet.liabilities.values().copied().sum();
            let posted_equity: Decimal =
                self.balance_sheet.equity_accounts.values().copied().sum();
            let current_period_net_income = rebuilt_is.net_income;
            let total_equity =
                posted_equity + self.balance_sheet.prior_unclosed_net_income + current_period_net_income;
            let balance_difference = total_assets - (total_liabilities + total_equity);
            if !balance_difference.is_zero() {
                return Err(ErpError::Validation(format!(
                    "consolidated balance sheet out of balance after unrealized IC profit elimination by {balance_difference} {}",
                    self.reporting_currency
                )));
            }
            self.income_statement.statement = rebuilt_is;
            self.balance_sheet.total_assets = total_assets;
            self.balance_sheet.total_liabilities = total_liabilities;
            self.balance_sheet.current_period_net_income = current_period_net_income;
            self.balance_sheet.total_equity = total_equity;
            self.balance_sheet.balance_difference = balance_difference;
            self.balance_sheet.is_balanced = true;
        }
        self.balance_sheet.assets = assets;
        self.unrealized_ic_profit_eliminations = eliminations;
        Ok(applied)
    }
}

/// Resolves SAP `RASSC` trading partner & zero-padded canonical IC/inventory/COGS/CTA codes on
/// in-memory journal entries prior to consolidation so both 4-digit industrial and 10-digit SAP
/// `ACDOCA` journals flow through identical elimination & FIFO rules.
fn normalize_sap_entry_for_consolidation(
    entry: &mut bomcad_erp_core::JournalEntry,
    group_set: &BTreeSet<CompanyCode>,
) {
    for line in &mut entry.lines {
        line.partner_company = trading_partner(line).map(|code| resolve_partner(code, group_set));

        let stripped = sap_alpha_strip(line.account.as_str());
        if stripped != line.account.as_str()
            && matches!(
                stripped,
                accounts::INTERCOMPANY_RECEIVABLE
                    | accounts::INTERCOMPANY_PAYABLE
                    | accounts::INTERCOMPANY_REVENUE
                    | accounts::INTERCOMPANY_COGS
                    | accounts::INTERCOMPANY_SELLER_COGS
                    | accounts::COGS
                    | accounts::PURCHASE_PRICE_VARIANCE
                    | accounts::MFG_USAGE_VARIANCE
                    | accounts::SCRAP_CYCLE_VARIANCE
                    | accounts::INVENTORY_RAW
                    | accounts::INVENTORY_WIP
                    | accounts::INVENTORY_FG
                    | accounts::INVENTORY_Q_STOCK
                    | accounts::INVENTORY_QUARANTINE
                    | accounts::INTERCOMPANY_IN_TRANSIT
                    | accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                    | accounts::CTA_FX_TRANSLATION
            )
        {
            line.account = AccountCode::from(stripped);
        }
    }
}

fn line_ksl_or_translate_credit_minus_debit(
    line: &bomcad_erp_core::JournalLine,
    hist_rate: Decimal,
    reporting_currency: Currency,
) -> Decimal {
    if line.group_currency() == Some(reporting_currency)
        && (line.group_debit().is_some() || line.group_credit().is_some())
    {
        return line.group_credit().unwrap_or(Decimal::ZERO)
            - line.group_debit().unwrap_or(Decimal::ZERO);
    }
    let amt = line.functional_credit - line.functional_debit;
    translate_amount(amt, hist_rate, reporting_currency)
}

fn line_ksl_or_translate_debit_minus_credit(
    line: &bomcad_erp_core::JournalLine,
    hist_rate: Decimal,
    reporting_currency: Currency,
) -> Decimal {
    if line.group_currency() == Some(reporting_currency)
        && (line.group_debit().is_some() || line.group_credit().is_some())
    {
        return line.group_debit().unwrap_or(Decimal::ZERO)
            - line.group_credit().unwrap_or(Decimal::ZERO);
    }
    let amt = line.functional_debit - line.functional_credit;
    translate_amount(amt, hist_rate, reporting_currency)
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
struct IcOriginKey {
    seller: CompanyCode,
    /// Original IC `part_id` recorded on the buyer's IC receipt (matching `stats` key).
    origin_part: Option<PartId>,
    is_prior: bool,
}

#[derive(Debug, Clone)]
struct FifoInvLayer {
    /// Remaining carrying value of this inventory layer in the buyer's local currency.
    remaining: Decimal,
    /// Embodied IC receipt value inside `remaining`, keyed by original `(seller, origin_part, is_prior)`.
    /// Direct external receipts have an empty map; direct IC receipts carry `{ key => remaining }`;
    /// manufactured FG layers carry the proportional IC weights transferred through WIP (`1310`).
    ic_weights: BTreeMap<IcOriginKey, Decimal>,
    /// Journal entry ID that created this layer (for exact cross-period reversal removal).
    source_entry_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct WipPool {
    /// Remaining carrying value in WIP (`1310`) for this work order / pool.
    remaining: Decimal,
    /// Embodied IC receipt weights currently held inside this WIP pool.
    ic_weights: BTreeMap<IcOriginKey, Decimal>,
    /// Chronological sequence number of first insertion for deterministic fallback ordering.
    first_seq: usize,
}

#[derive(Debug, Clone)]
enum InvExitKind {
    Cogs5000,
    Scrap5120,
    MfgVar5110,
    StoDownstream {
        downstream: CompanyCode,
        downstream_part: Option<PartId>,
    },
}

#[derive(Debug, Clone)]
enum EntryFifoAction {
    PushedStock {
        part: Option<PartId>,
        direct_ic_received: Vec<(IcOriginKey, Decimal)>,
    },
    PoppedExit {
        part: Option<PartId>,
        exit_kind: InvExitKind,
        layers: Vec<FifoInvLayer>,
    },
    WipIn {
        wip_key: String,
        wip_added: Decimal,
        ic_added: BTreeMap<IcOriginKey, Decimal>,
        ic_exited_5110: BTreeMap<IcOriginKey, Decimal>,
        popped_stock: Vec<(Option<PartId>, Vec<FifoInvLayer>)>,
    },
    WipOut {
        relieved_pools: Vec<(String, Decimal, BTreeMap<IcOriginKey, Decimal>)>,
        wip_exits: Vec<(InvExitKind, BTreeMap<IcOriginKey, Decimal>)>,
    },
    Mr21Reval {
        part: Option<PartId>,
        dropped_layers: Vec<FifoInvLayer>,
        scaled_layers: Vec<(Option<String>, Decimal, Decimal, BTreeMap<IcOriginKey, Decimal>)>,
        total_released_ic: BTreeMap<IcOriginKey, Decimal>,
    },
}

#[derive(Debug, Clone, Default)]
struct LayerExitStats {
    received: Decimal,
    exited_cogs_before: Decimal,
    exited_scrap_before: Decimal,
    exited_mfg_var_before: Decimal,
    exited_cogs_in_period: Decimal,
    exited_scrap_in_period: Decimal,
    exited_mfg_var_in_period: Decimal,
    exited_sto_before: BTreeMap<(CompanyCode, Option<PartId>), Decimal>,
    exited_sto_in_period: BTreeMap<(CompanyCode, Option<PartId>), Decimal>,
}

#[derive(Debug, Clone, Copy, Default)]
struct ExitSplit {
    cogs_frac: Decimal,
    scrap_frac: Decimal,
    mfg_var_frac: Decimal,
}

fn extract_wip_key(entry: &bomcad_erp_core::JournalEntry) -> String {
    for line in &entry.lines {
        if line.account.as_str() != accounts::INVENTORY_WIP {
            continue;
        }
        let memo = line.memo.strip_prefix("REVERSAL: ").unwrap_or(&line.memo);
        for prefix in [
            "WO issue 261 ",
            "WIP absorption ",
            "WIP material kit issue for ",
            "WIP clearance on completion of ",
        ] {
            if let Some(rest) = memo.strip_prefix(prefix) {
                let key = rest.trim();
                if !key.is_empty() {
                    return key.to_string();
                }
            }
        }
        if (memo.starts_with("Direct labor applied op ")
            || memo.starts_with("Machine overhead applied op ")
            || memo.starts_with("Scrap relieved from WIP op "))
            && let Some((_, rest)) = memo.rsplit_once(" on ")
        {
            let key = rest.trim();
            if !key.is_empty() {
                return key.to_string();
            }
        }
    }
    let ref_clean = entry
        .reference
        .strip_prefix("REV:")
        .unwrap_or(&entry.reference)
        .trim();
    if !ref_clean.is_empty() {
        return ref_clean.to_string();
    }
    for line in &entry.lines {
        if line.account.as_str() == accounts::INVENTORY_WIP
            && let Some(wbs) = &line.wbs
        {
            return format!("WBS:{wbs}");
        }
    }
    "__DEFAULT_WIP__".to_string()
}

fn merge_ic_weights(
    target: &mut BTreeMap<IcOriginKey, Decimal>,
    src: &BTreeMap<IcOriginKey, Decimal>,
) {
    for (k, w) in src {
        if !w.is_zero() {
            *target.entry(k.clone()).or_insert(Decimal::ZERO) += *w;
        }
    }
    target.retain(|_, w| *w > Decimal::ZERO);
}

fn split_ic_weights(
    weights: &BTreeMap<IcOriginKey, Decimal>,
    shares: &[Decimal],
) -> Vec<BTreeMap<IcOriginKey, Decimal>> {
    if shares.is_empty() {
        return Vec::new();
    }
    if shares.len() == 1 {
        return vec![weights.clone()];
    }
    let total: Decimal = shares.iter().copied().sum();
    let mut out = vec![BTreeMap::new(); shares.len()];
    if total <= Decimal::ZERO || weights.is_empty() {
        return out;
    }
    for (k, total_w) in weights {
        if *total_w <= Decimal::ZERO {
            continue;
        }
        let mut rem = *total_w;
        for (idx, share_amt) in shares.iter().enumerate() {
            if rem <= Decimal::ZERO {
                break;
            }
            let take = if idx + 1 == shares.len() {
                rem
            } else {
                (*total_w * *share_amt / total)
                    .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                    .min(rem)
            };
            if take > Decimal::ZERO {
                rem -= take;
                *out[idx].entry(k.clone()).or_insert(Decimal::ZERO) += take;
            }
        }
    }
    out
}

fn pop_fifo_layers(
    queue: &mut VecDeque<FifoInvLayer>,
    mut take_exit: Decimal,
) -> Vec<FifoInvLayer> {
    let mut popped = Vec::new();
    while take_exit > Decimal::ZERO {
        let Some(front) = queue.front_mut() else {
            break;
        };
        if front.remaining <= Decimal::ZERO {
            queue.pop_front();
            continue;
        }
        if take_exit >= front.remaining {
            let Some(full) = queue.pop_front() else {
                break;
            };
            take_exit -= full.remaining;
            popped.push(full);
        } else {
            let take = take_exit;
            let old_rem = front.remaining;
            let mut taken_ic = BTreeMap::new();
            for (k, w) in &mut front.ic_weights {
                if *w <= Decimal::ZERO {
                    continue;
                }
                let w_take = (*w * take / old_rem)
                    .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                    .min(*w);
                if w_take > Decimal::ZERO {
                    *w -= w_take;
                    *taken_ic.entry(k.clone()).or_insert(Decimal::ZERO) += w_take;
                }
            }
            front.ic_weights.retain(|_, w| *w > Decimal::ZERO);
            front.remaining -= take;
            take_exit = Decimal::ZERO;
            popped.push(FifoInvLayer {
                remaining: take,
                ic_weights: taken_ic,
                source_entry_id: front.source_entry_id.clone(),
            });
        }
    }
    popped
}

fn relieve_wip_pools(
    wip_pools: &mut BTreeMap<String, WipPool>,
    preferred_key: &str,
    mut take_wip: Decimal,
) -> (
    Vec<(String, Decimal, BTreeMap<IcOriginKey, Decimal>)>,
    BTreeMap<IcOriginKey, Decimal>,
) {
    let mut relieved = Vec::new();
    let mut total_ic = BTreeMap::new();

    let mut candidate_keys: Vec<String> = Vec::new();
    if wip_pools
        .get(preferred_key)
        .is_some_and(|p| p.remaining > Decimal::ZERO)
    {
        candidate_keys.push(preferred_key.to_string());
    }
    let mut fallbacks: Vec<(usize, String)> = wip_pools
        .iter()
        .filter(|(k, p)| k.as_str() != preferred_key && p.remaining > Decimal::ZERO)
        .map(|(k, p)| (p.first_seq, k.clone()))
        .collect();
    fallbacks.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidate_keys.extend(fallbacks.into_iter().map(|(_, k)| k));

    for key in candidate_keys {
        if take_wip <= Decimal::ZERO {
            break;
        }
        let Some(pool) = wip_pools.get_mut(&key) else {
            continue;
        };
        if pool.remaining <= Decimal::ZERO {
            continue;
        }
        let (amt_taken, ic_taken) = if take_wip >= pool.remaining {
            let amt = pool.remaining;
            let ic = std::mem::take(&mut pool.ic_weights);
            pool.remaining = Decimal::ZERO;
            (amt, ic)
        } else {
            let amt = take_wip;
            let old_rem = pool.remaining;
            let mut ic = BTreeMap::new();
            for (k, w) in &mut pool.ic_weights {
                if *w <= Decimal::ZERO {
                    continue;
                }
                let w_take = (*w * amt / old_rem)
                    .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                    .min(*w);
                if w_take > Decimal::ZERO {
                    *w -= w_take;
                    *ic.entry(k.clone()).or_insert(Decimal::ZERO) += w_take;
                }
            }
            pool.ic_weights.retain(|_, w| *w > Decimal::ZERO);
            pool.remaining -= amt;
            (amt, ic)
        };
        take_wip -= amt_taken;
        merge_ic_weights(&mut total_ic, &ic_taken);
        relieved.push((key, amt_taken, ic_taken));
    }

    (relieved, total_ic)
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
    fn record_ic_exit(
        &mut self,
        company: &CompanyCode,
        ic_weights: &BTreeMap<IcOriginKey, Decimal>,
        exit_kind: &InvExitKind,
        is_before: bool,
        sign: Decimal,
    ) {
        for (ic_key, w) in ic_weights {
            let delta = *w * sign;
            if delta.is_zero() {
                continue;
            }
            let st = self
                .stats
                .entry((
                    company.clone(),
                    ic_key.seller.clone(),
                    ic_key.origin_part.clone(),
                    ic_key.is_prior,
                ))
                .or_default();
            match exit_kind {
                InvExitKind::Cogs5000 => {
                    if is_before {
                        st.exited_cogs_before += delta;
                    } else {
                        st.exited_cogs_in_period += delta;
                    }
                }
                InvExitKind::Scrap5120 => {
                    if is_before {
                        st.exited_scrap_before += delta;
                    } else {
                        st.exited_scrap_in_period += delta;
                    }
                }
                InvExitKind::MfgVar5110 => {
                    if is_before {
                        st.exited_mfg_var_before += delta;
                    } else {
                        st.exited_mfg_var_in_period += delta;
                    }
                }
                InvExitKind::StoDownstream {
                    downstream,
                    downstream_part,
                } => {
                    let target = if is_before {
                        &mut st.exited_sto_before
                    } else {
                        &mut st.exited_sto_in_period
                    };
                    *target
                        .entry((downstream.clone(), downstream_part.clone()))
                        .or_insert(Decimal::ZERO) += delta;
                }
            }
        }
    }

    fn ingest_company_entries(
        &mut self,
        company: &CompanyCode,
        entries_to: &[bomcad_erp_core::JournalEntry],
        from: NaiveDate,
        group_set: &BTreeSet<CompanyCode>,
    ) {
        // Cancel reversal pairs occurring within the same period bucket (< from or [from, to])
        // so same-period reversed receipts/sales leave zero ghost FIFO layers or false exits,
        // and index cross-period reversals (< from -> [from, to]) for exact layer undo/restore.
        let by_id: BTreeMap<&str, NaiveDate> = entries_to
            .iter()
            .map(|e| (e.id.as_str(), e.posting_date))
            .collect();
        let mut cancelled_ids: BTreeSet<&str> = BTreeSet::new();
        let mut cross_period_revs: BTreeMap<&str, &str> = BTreeMap::new();
        for e in entries_to {
            if let Some(orig_id) = &e.reverses_entry_id
                && let Some(&orig_date) = by_id.get(orig_id.as_str())
            {
                if (orig_date < from) == (e.posting_date < from) {
                    cancelled_ids.insert(orig_id.as_str());
                    cancelled_ids.insert(e.id.as_str());
                } else if orig_date < from && e.posting_date >= from {
                    cross_period_revs.insert(e.id.as_str(), orig_id.as_str());
                }
            }
        }

        let mut by_date: BTreeMap<NaiveDate, Vec<&bomcad_erp_core::JournalEntry>> =
            BTreeMap::new();
        for e in entries_to {
            if !cancelled_ids.contains(e.id.as_str()) {
                by_date.entry(e.posting_date).or_default().push(e);
            }
        }

        let mut queues: BTreeMap<Option<PartId>, VecDeque<FifoInvLayer>> = BTreeMap::new();
        let mut wip_pools: BTreeMap<String, WipPool> = BTreeMap::new();
        let mut actions_by_entry: BTreeMap<String, Vec<EntryFifoAction>> = BTreeMap::new();
        let mut seq_counter: usize = 0;

        for (_date, day_entries) in by_date {
            // Partition same-day entries so cross-period reversals run first, pure stock receipts
            // run before WIP manufacturing steps, multi-level WIP steps resolve causally, and
            // pure stock exits / MR21 run after receipts and completions.
            let mut stage0_revs = Vec::new();
            let mut stage1_receipts = Vec::new();
            let mut stage2_wip = Vec::new();
            let mut stage3_exits_and_other = Vec::new();

            for entry in day_entries {
                if cross_period_revs.contains_key(entry.id.as_str()) {
                    stage0_revs.push(entry);
                    continue;
                }
                let mut has_wip = false;
                let mut has_pos_stock = false;
                let mut has_neg_stock = false;
                let mut has_5110 = false;
                let mut stock_net_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
                for line in &entry.lines {
                    let code = line.account.as_str();
                    if code == accounts::INVENTORY_WIP {
                        has_wip = true;
                    } else if code == accounts::MFG_USAGE_VARIANCE {
                        has_5110 = true;
                    } else if is_inventory_account(code)
                        && code != accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                    {
                        let net = line.functional_debit - line.functional_credit;
                        if !net.is_zero() {
                            *stock_net_by_part
                                .entry(line.part_id.clone())
                                .or_insert(Decimal::ZERO) += net;
                        }
                    }
                }
                for net in stock_net_by_part.values() {
                    if *net > Decimal::ZERO {
                        has_pos_stock = true;
                    } else if *net < Decimal::ZERO {
                        has_neg_stock = true;
                    }
                }
                if has_wip {
                    stage2_wip.push(entry);
                } else if has_pos_stock && !has_neg_stock && !has_5110 {
                    stage1_receipts.push(entry);
                } else {
                    stage3_exits_and_other.push(entry);
                }
            }

            // Build ordered processing list for this day, resolving same-day WIP dependencies.
            let mut ordered_day: Vec<&bomcad_erp_core::JournalEntry> = Vec::new();
            ordered_day.extend(stage0_revs);
            ordered_day.extend(stage1_receipts);

            for entry in ordered_day.drain(..) {
                seq_counter += 1;
                self.process_single_entry(
                    company,
                    entry,
                    from,
                    group_set,
                    &cross_period_revs,
                    &mut queues,
                    &mut wip_pools,
                    &mut actions_by_entry,
                    seq_counter,
                );
            }

            // Process same-day WIP entries in causal order (issues into WIP before completions of
            // the same WO, and multi-level BOM WOs as intermediate parts become available).
            let mut pending_wip = stage2_wip;
            while !pending_wip.is_empty() {
                let pending_wip_in_keys: BTreeSet<String> = pending_wip
                    .iter()
                    .filter(|e| {
                        let mut dr = Decimal::ZERO;
                        let mut cr = Decimal::ZERO;
                        for l in &e.lines {
                            if l.account.as_str() == accounts::INVENTORY_WIP {
                                dr += l.functional_debit;
                                cr += l.functional_credit;
                            }
                        }
                        dr > Decimal::ZERO && cr.is_zero()
                    })
                    .map(|e| extract_wip_key(e))
                    .collect();

                let mut chosen_idx: Option<usize> = None;
                for (pos, e) in pending_wip.iter().enumerate() {
                    let mut wip_dr = Decimal::ZERO;
                    let mut wip_cr = Decimal::ZERO;
                    let mut neg_parts: Vec<Option<PartId>> = Vec::new();
                    let mut part_nets: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
                    for l in &e.lines {
                        let c = l.account.as_str();
                        if c == accounts::INVENTORY_WIP {
                            wip_dr += l.functional_debit;
                            wip_cr += l.functional_credit;
                        } else if is_inventory_account(c)
                            && c != accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                        {
                            *part_nets.entry(l.part_id.clone()).or_insert(Decimal::ZERO) +=
                                l.functional_debit - l.functional_credit;
                        }
                    }
                    for (p, net) in part_nets {
                        if net < Decimal::ZERO {
                            neg_parts.push(p);
                        }
                    }

                    let is_ready = if wip_dr > Decimal::ZERO && wip_cr.is_zero() {
                        neg_parts.is_empty()
                            || neg_parts.iter().any(|p| {
                                queues
                                    .get(p)
                                    .is_some_and(|q| q.iter().any(|l| l.remaining > Decimal::ZERO))
                            })
                    } else if wip_cr > Decimal::ZERO {
                        let key = extract_wip_key(e);
                        !pending_wip_in_keys.contains(&key)
                            && wip_pools
                                .get(&key)
                                .is_some_and(|p| p.remaining > Decimal::ZERO)
                    } else {
                        true
                    };

                    if is_ready {
                        chosen_idx = Some(pos);
                        break;
                    }
                }

                let pick = chosen_idx.unwrap_or_else(|| {
                    // Fallback: prefer any pending WIP input before WIP output.
                    pending_wip
                        .iter()
                        .position(|e| {
                            e.lines
                                .iter()
                                .any(|l| {
                                    l.account.as_str() == accounts::INVENTORY_WIP
                                        && l.functional_debit > Decimal::ZERO
                                })
                        })
                        .unwrap_or(0)
                });
                let entry = pending_wip.remove(pick);
                seq_counter += 1;
                self.process_single_entry(
                    company,
                    entry,
                    from,
                    group_set,
                    &cross_period_revs,
                    &mut queues,
                    &mut wip_pools,
                    &mut actions_by_entry,
                    seq_counter,
                );
            }

            for entry in stage3_exits_and_other {
                seq_counter += 1;
                self.process_single_entry(
                    company,
                    entry,
                    from,
                    group_set,
                    &cross_period_revs,
                    &mut queues,
                    &mut wip_pools,
                    &mut actions_by_entry,
                    seq_counter,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_single_entry(
        &mut self,
        company: &CompanyCode,
        entry: &bomcad_erp_core::JournalEntry,
        from: NaiveDate,
        group_set: &BTreeSet<CompanyCode>,
        cross_period_revs: &BTreeMap<&str, &str>,
        queues: &mut BTreeMap<Option<PartId>, VecDeque<FifoInvLayer>>,
        wip_pools: &mut BTreeMap<String, WipPool>,
        actions_by_entry: &mut BTreeMap<String, Vec<EntryFifoAction>>,
        seq: usize,
    ) {
        let is_before = entry.posting_date < from;
        let sto_partners_in_entry: BTreeSet<Option<CompanyCode>> = entry
            .lines
            .iter()
            .filter(|l| l.account.as_str() == accounts::INTERCOMPANY_SELLER_COGS)
            .map(|l| l.partner_company.clone())
            .collect();

        let mut stock_inv_net_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
        let mut inv_by_part_partner: BTreeMap<(Option<PartId>, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut cogs_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
        let mut scrap_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
        let mut mfg_var_by_part: BTreeMap<Option<PartId>, Decimal> = BTreeMap::new();
        let mut sto_out_by_part_down: BTreeMap<(Option<PartId>, CompanyCode), Decimal> =
            BTreeMap::new();
        let mut wip_dr = Decimal::ZERO;
        let mut wip_cr = Decimal::ZERO;
        let mut has_wip_line = false;
        let mut has_5110_line = false;
        let mut mfg_var_net = Decimal::ZERO;
        let mut has_only_stock_inv_and_5110 = !entry.lines.is_empty();

        for line in &entry.lines {
            let code = line.account.as_str();
            if code == accounts::INVENTORY_WIP {
                has_wip_line = true;
                has_only_stock_inv_and_5110 = false;
                wip_dr += line.functional_debit;
                wip_cr += line.functional_credit;
                continue;
            }
            let is_stock_inv = is_inventory_account(code)
                && code != accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM;
            if !is_stock_inv && code != accounts::MFG_USAGE_VARIANCE {
                has_only_stock_inv_and_5110 = false;
            }
            if is_stock_inv {
                let net = line.functional_debit - line.functional_credit;
                if !net.is_zero() {
                    *stock_inv_net_by_part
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
            } else if code == accounts::MFG_USAGE_VARIANCE {
                has_5110_line = true;
                let net = line.functional_debit - line.functional_credit;
                mfg_var_net += net;
                if !net.is_zero() {
                    *mfg_var_by_part
                        .entry(line.part_id.clone())
                        .or_insert(Decimal::ZERO) += net;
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

        // Record entity-level scrap exits (and cross-period scrap reversals).
        let total_inv_net_entry: Decimal =
            stock_inv_net_by_part.values().copied().sum::<Decimal>() + (wip_dr - wip_cr);
        let total_scrap_entry: Decimal = scrap_by_part.values().copied().sum();
        if total_inv_net_entry < Decimal::ZERO && total_scrap_entry > Decimal::ZERO {
            let scrap_exit = total_scrap_entry.min(-total_inv_net_entry);
            let target = if is_before {
                &mut self.total_ext_scrap_before_by_b
            } else {
                &mut self.total_ext_scrap_in_period_by_b
            };
            *target.entry(company.clone()).or_insert(Decimal::ZERO) += scrap_exit;
        } else if total_inv_net_entry > Decimal::ZERO && total_scrap_entry < Decimal::ZERO {
            let scrap_rev = (-total_scrap_entry).min(total_inv_net_entry);
            let target = if is_before {
                &mut self.total_ext_scrap_before_by_b
            } else {
                &mut self.total_ext_scrap_in_period_by_b
            };
            *target.entry(company.clone()).or_insert(Decimal::ZERO) -= scrap_rev;
        }

        // 0. Handle cross-period reversals (< from -> [from, to]) by exactly undoing the original
        //    entry's FIFO/WIP actions: remove reversed receipt layers (eliminating zombie IC layers)
        //    and restore reversed COGS/scrap/STO exits (emitting negative in-period exit stats so
        //    Step 5c-i re-defers returned IC profit back into 1395).
        if let Some(&orig_id) = cross_period_revs.get(entry.id.as_str())
            && let Some(orig_actions) = actions_by_entry.get(orig_id).cloned()
            && !orig_actions.is_empty()
        {
            for action in orig_actions.into_iter().rev() {
                match action {
                    EntryFifoAction::PushedStock {
                        part,
                        direct_ic_received,
                    } => {
                        let mut removed_ic: BTreeMap<IcOriginKey, Decimal> = BTreeMap::new();
                        if let Some(q) = queues.get_mut(&part) {
                            q.retain(|layer| {
                                if layer.source_entry_id.as_deref() == Some(orig_id) {
                                    merge_ic_weights(&mut removed_ic, &layer.ic_weights);
                                    false
                                } else {
                                    true
                                }
                            });
                        }
                        for (ic_key, orig_amt) in direct_ic_received {
                            let to_deduct = removed_ic
                                .get(&ic_key)
                                .copied()
                                .unwrap_or(Decimal::ZERO)
                                .min(orig_amt);
                            if to_deduct > Decimal::ZERO
                                && let Some(st) = self.stats.get_mut(&(
                                    company.clone(),
                                    ic_key.seller.clone(),
                                    ic_key.origin_part.clone(),
                                    ic_key.is_prior,
                                ))
                            {
                                st.received = (st.received - to_deduct).max(Decimal::ZERO);
                            }
                        }
                    }
                    EntryFifoAction::PoppedExit {
                        part,
                        exit_kind,
                        layers,
                    } => {
                        let q = queues.entry(part).or_default();
                        for layer in layers.into_iter().rev() {
                            self.record_ic_exit(
                                company,
                                &layer.ic_weights,
                                &exit_kind,
                                false,
                                -Decimal::ONE,
                            );
                            q.push_front(layer);
                        }
                    }
                    EntryFifoAction::WipIn {
                        wip_key,
                        wip_added,
                        ic_added,
                        ic_exited_5110,
                        popped_stock,
                    } => {
                        if let Some(pool) = wip_pools.get_mut(&wip_key) {
                            pool.remaining = (pool.remaining - wip_added).max(Decimal::ZERO);
                            for (k, w) in ic_added {
                                if let Some(cur) = pool.ic_weights.get_mut(&k) {
                                    *cur = (*cur - w).max(Decimal::ZERO);
                                }
                            }
                            pool.ic_weights.retain(|_, w| *w > Decimal::ZERO);
                        }
                        if !ic_exited_5110.is_empty() {
                            self.record_ic_exit(
                                company,
                                &ic_exited_5110,
                                &InvExitKind::MfgVar5110,
                                false,
                                -Decimal::ONE,
                            );
                        }
                        for (raw_part, layers) in popped_stock.into_iter().rev() {
                            let q = queues.entry(raw_part).or_default();
                            for layer in layers.into_iter().rev() {
                                q.push_front(layer);
                            }
                        }
                    }
                    EntryFifoAction::WipOut {
                        relieved_pools,
                        wip_exits,
                    } => {
                        for (wip_key, amt, ic_w) in relieved_pools {
                            let pool = wip_pools.entry(wip_key).or_insert_with(|| WipPool {
                                first_seq: seq,
                                ..Default::default()
                            });
                            pool.remaining += amt;
                            merge_ic_weights(&mut pool.ic_weights, &ic_w);
                        }
                        for (exit_kind, ic_w) in wip_exits {
                            self.record_ic_exit(company, &ic_w, &exit_kind, false, -Decimal::ONE);
                        }
                    }
                    EntryFifoAction::Mr21Reval {
                        part,
                        dropped_layers,
                        scaled_layers,
                        total_released_ic,
                    } => {
                        if !total_released_ic.is_empty() {
                            self.record_ic_exit(
                                company,
                                &total_released_ic,
                                &InvExitKind::MfgVar5110,
                                false,
                                -Decimal::ONE,
                            );
                        }
                        let q = queues.entry(part).or_default();
                        let mut restored_slots = vec![false; q.len()];
                        for (src_id, old_rem, new_rem, released_ic) in scaled_layers {
                            let rem_restore = old_rem - new_rem;
                            let match_idx = q
                                .iter()
                                .enumerate()
                                .find(|(i, l)| {
                                    !restored_slots[*i]
                                        && l.source_entry_id == src_id
                                        && l.remaining == new_rem
                                })
                                .or_else(|| {
                                    q.iter().enumerate().find(|(i, l)| {
                                        !restored_slots[*i] && l.source_entry_id == src_id
                                    })
                                })
                                .map(|(i, _)| i);
                            if let Some(idx) = match_idx {
                                restored_slots[idx] = true;
                                if let Some(layer) = q.get_mut(idx) {
                                    layer.remaining =
                                        (layer.remaining + rem_restore).max(Decimal::ZERO);
                                    merge_ic_weights(&mut layer.ic_weights, &released_ic);
                                }
                            } else if rem_restore > Decimal::ZERO || !released_ic.is_empty() {
                                q.push_back(FifoInvLayer {
                                    remaining: rem_restore.max(Decimal::ZERO),
                                    ic_weights: released_ic,
                                    source_entry_id: src_id,
                                });
                            }
                        }
                        q.retain(|l| l.remaining > Decimal::ZERO);
                        for layer in dropped_layers.into_iter().rev() {
                            q.push_front(layer);
                        }
                    }
                }
            }
            return;
        }

        let mut recorded_actions: Vec<EntryFifoAction> = Vec::new();
        let mut wip_consumed_neg_parts: BTreeSet<Option<PartId>> = BTreeSet::new();
        let mut wip_produced_pos_parts: BTreeSet<Option<PartId>> = BTreeSet::new();

        // Distinguish 261 WO usage-variance issues with planned_qty == 0 (DR 5110 / CR inv,
        // no WIP line) from MR21 standard-cost revaluations (also non-WIP inv + 5110 only).
        let is_261_usage_only = has_only_stock_inv_and_5110
            && has_5110_line
            && mfg_var_net > Decimal::ZERO
            && entry.lines.iter().any(|l| {
                let memo = l.memo.strip_prefix("REVERSAL: ").unwrap_or(&l.memo);
                memo.starts_with("Inventory issue 261 ")
                    || memo.starts_with("WO issue 261 ")
                    || memo.starts_with("Mfg usage variance ")
            })
            && !entry.lines.iter().any(|l| {
                let memo = l.memo.strip_prefix("REVERSAL: ").unwrap_or(&l.memo);
                memo.contains("MR21") || memo.starts_with("Std cost ")
            });

        // 1. Handle MR21 standard-cost revaluations (non-WIP inventory + 5110 only) by scaling
        //    layer carrying values. On write-downs (*net_inv < 0), proportionally scale each layer's
        //    embodied IC weights down by `ratio` and release the written-down delta to MfgVar5110
        //    so consolidated inventory and subsequent external COGS remain non-negative and
        //    continuous with a full write-down to zero. Upward write-ups preserve embodied IC weights.
        if has_only_stock_inv_and_5110 && has_5110_line && !is_261_usage_only {
            for (opt_part, net_inv) in &stock_inv_net_by_part {
                if net_inv.is_zero() {
                    continue;
                }
                if let Some(q) = queues.get_mut(opt_part) {
                    let old_sum: Decimal = q.iter().map(|l| l.remaining).sum();
                    if old_sum > Decimal::ZERO {
                        let new_sum = (old_sum + *net_inv).max(Decimal::ZERO);
                        let ratio = new_sum / old_sum;
                        let is_writedown = *net_inv < Decimal::ZERO;
                        let mut dropped_layers: Vec<FifoInvLayer> = Vec::new();
                        let mut scaled_layers: Vec<(
                            Option<String>,
                            Decimal,
                            Decimal,
                            BTreeMap<IcOriginKey, Decimal>,
                        )> = Vec::new();
                        let mut total_released_ic: BTreeMap<IcOriginKey, Decimal> = BTreeMap::new();
                        for layer in q.iter_mut() {
                            let old_rem = layer.remaining;
                            let scaled = (layer.remaining * ratio)
                                .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven);
                            if scaled <= Decimal::ZERO {
                                merge_ic_weights(&mut total_released_ic, &layer.ic_weights);
                                dropped_layers.push(layer.clone());
                                layer.remaining = Decimal::ZERO;
                            } else {
                                layer.remaining = scaled;
                                let mut layer_released_ic: BTreeMap<IcOriginKey, Decimal> =
                                    BTreeMap::new();
                                if is_writedown && ratio < Decimal::ONE {
                                    for (k, w) in &mut layer.ic_weights {
                                        if *w <= Decimal::ZERO {
                                            continue;
                                        }
                                        let new_w = (*w * ratio)
                                            .round_dp_with_strategy(
                                                6,
                                                RoundingStrategy::MidpointNearestEven,
                                            )
                                            .min(*w)
                                            .max(Decimal::ZERO);
                                        let released = *w - new_w;
                                        if released > Decimal::ZERO {
                                            *w = new_w;
                                            *layer_released_ic
                                                .entry(k.clone())
                                                .or_insert(Decimal::ZERO) += released;
                                            *total_released_ic
                                                .entry(k.clone())
                                                .or_insert(Decimal::ZERO) += released;
                                        }
                                    }
                                    layer.ic_weights.retain(|_, w| *w > Decimal::ZERO);
                                }
                                scaled_layers.push((
                                    layer.source_entry_id.clone(),
                                    old_rem,
                                    scaled,
                                    layer_released_ic,
                                ));
                            }
                        }
                        q.retain(|l| l.remaining > Decimal::ZERO);
                        if !total_released_ic.is_empty() {
                            self.record_ic_exit(
                                company,
                                &total_released_ic,
                                &InvExitKind::MfgVar5110,
                                is_before,
                                Decimal::ONE,
                            );
                        }
                        if !dropped_layers.is_empty() || !scaled_layers.is_empty() {
                            recorded_actions.push(EntryFifoAction::Mr21Reval {
                                part: opt_part.clone(),
                                dropped_layers,
                                scaled_layers,
                                total_released_ic,
                            });
                        }
                    }
                }
            }
            if !recorded_actions.is_empty() {
                actions_by_entry.insert(entry.id.clone(), recorded_actions);
            }
            return;
        }

        // 2. Handle WIP (1310) manufacturing flows (261 issues, labor/overhead, 101-WO FG receipts,
        //    and direct WIP scrap / 5110 yield write-offs).
        if has_wip_line {
            let wip_key = extract_wip_key(entry);

            // 2a. WIP Inputs (DR 1310): transfer popped raw/component IC weights into WIP pool,
            //     splitting proportionally to MfgVar5110 when a 261 issue expenses excess usage
            //     (DR 1310 + DR 5110 / CR inventory).
            if wip_dr > Decimal::ZERO {
                let mut total_popped_ic: BTreeMap<IcOriginKey, Decimal> = BTreeMap::new();
                let mut popped_stock: Vec<(Option<PartId>, Vec<FifoInvLayer>)> = Vec::new();
                let mut total_inv_out = Decimal::ZERO;
                for (raw_part, net_inv) in &stock_inv_net_by_part {
                    if *net_inv >= Decimal::ZERO {
                        continue;
                    }
                    let inv_out = -*net_inv;
                    total_inv_out += inv_out;
                    if let Some(q) = queues.get_mut(raw_part) {
                        let popped = pop_fifo_layers(q, inv_out);
                        for l in &popped {
                            merge_ic_weights(&mut total_popped_ic, &l.ic_weights);
                        }
                        if !popped.is_empty() {
                            popped_stock.push((raw_part.clone(), popped));
                        }
                    }
                    wip_consumed_neg_parts.insert(raw_part.clone());
                }
                let var_5110_dr =
                    if total_inv_out > wip_dr && wip_cr.is_zero() && mfg_var_net > Decimal::ZERO {
                        mfg_var_net.min(total_inv_out - wip_dr)
                    } else {
                        Decimal::ZERO
                    };
                let (ic_into_wip, ic_exited_5110) = if var_5110_dr > Decimal::ZERO {
                    let split = split_ic_weights(&total_popped_ic, &[wip_dr, var_5110_dr]);
                    (
                        split.first().cloned().unwrap_or_default(),
                        split.get(1).cloned().unwrap_or_default(),
                    )
                } else {
                    (total_popped_ic, BTreeMap::new())
                };
                if !ic_exited_5110.is_empty() {
                    self.record_ic_exit(
                        company,
                        &ic_exited_5110,
                        &InvExitKind::MfgVar5110,
                        is_before,
                        Decimal::ONE,
                    );
                }
                let pool = wip_pools.entry(wip_key.clone()).or_insert_with(|| WipPool {
                    first_seq: seq,
                    ..Default::default()
                });
                pool.remaining += wip_dr;
                merge_ic_weights(&mut pool.ic_weights, &ic_into_wip);
                recorded_actions.push(EntryFifoAction::WipIn {
                    wip_key: wip_key.clone(),
                    wip_added: wip_dr,
                    ic_added: ic_into_wip,
                    ic_exited_5110,
                    popped_stock,
                });
            }

            // 2b. WIP Outputs (CR 1310): transfer proportional embodied IC weights from WIP pool
            //     into completed FG stock layers (101-WO) and/or WIP scrap (5120) / write-off (5110).
            if wip_cr > Decimal::ZERO {
                let (relieved_pools, taken_ic) = relieve_wip_pools(wip_pools, &wip_key, wip_cr);
                let pos_stock_parts: Vec<(Option<PartId>, Decimal)> = stock_inv_net_by_part
                    .iter()
                    .filter(|(_, amt)| **amt > Decimal::ZERO)
                    .map(|(p, amt)| (p.clone(), *amt))
                    .collect();
                let scrap_out = total_scrap_entry.max(Decimal::ZERO);
                let cogs_out = cogs_by_part
                    .values()
                    .copied()
                    .sum::<Decimal>()
                    .max(Decimal::ZERO);

                let mut dest_shares: Vec<Decimal> =
                    pos_stock_parts.iter().map(|(_, a)| *a).collect();
                let mut exit_kinds: Vec<InvExitKind> = Vec::new();
                if cogs_out > Decimal::ZERO {
                    dest_shares.push(cogs_out);
                    exit_kinds.push(InvExitKind::Cogs5000);
                }
                if scrap_out > Decimal::ZERO {
                    dest_shares.push(scrap_out);
                    exit_kinds.push(InvExitKind::Scrap5120);
                }
                let other_dest_sum: Decimal = dest_shares.iter().copied().sum();
                if mfg_var_net > Decimal::ZERO
                    && (dest_shares.is_empty() || wip_cr > other_dest_sum)
                {
                    let var_share = if dest_shares.is_empty() {
                        mfg_var_net
                    } else {
                        mfg_var_net.min(wip_cr - other_dest_sum)
                    };
                    if var_share > Decimal::ZERO {
                        dest_shares.push(var_share);
                        exit_kinds.push(InvExitKind::MfgVar5110);
                    }
                }

                let split_weights = split_ic_weights(&taken_ic, &dest_shares);
                let mut wip_exits: Vec<(InvExitKind, BTreeMap<IcOriginKey, Decimal>)> = Vec::new();
                for (i, exit_kind) in exit_kinds.into_iter().enumerate() {
                    let w_map = split_weights
                        .get(pos_stock_parts.len() + i)
                        .cloned()
                        .unwrap_or_default();
                    if !w_map.is_empty() {
                        self.record_ic_exit(company, &w_map, &exit_kind, is_before, Decimal::ONE);
                        wip_exits.push((exit_kind, w_map));
                    }
                }
                recorded_actions.push(EntryFifoAction::WipOut {
                    relieved_pools,
                    wip_exits,
                });

                for (i, (fg_part, fg_amt)) in pos_stock_parts.into_iter().enumerate() {
                    let fg_ic = split_weights.get(i).cloned().unwrap_or_default();
                    queues
                        .entry(fg_part.clone())
                        .or_default()
                        .push_back(FifoInvLayer {
                            remaining: fg_amt,
                            ic_weights: fg_ic,
                            source_entry_id: Some(entry.id.clone()),
                        });
                    recorded_actions.push(EntryFifoAction::PushedStock {
                        part: fg_part.clone(),
                        direct_ic_received: Vec::new(),
                    });
                    wip_produced_pos_parts.insert(fg_part);
                }
            }
        }

        // 3. Process net non-WIP inventory RECEIPTS (push onto FIFO queue).
        for (opt_part, net_inv) in &stock_inv_net_by_part {
            if *net_inv <= Decimal::ZERO || wip_produced_pos_parts.contains(opt_part) {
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
            let mut direct_ic_received: Vec<(IcOriginKey, Decimal)> = Vec::new();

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
                let mut ic_weights = BTreeMap::new();
                if let Some(seller) = opt_partner
                    && group_set.contains(seller)
                {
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
                    let key = IcOriginKey {
                        seller: seller.clone(),
                        origin_part: opt_part.clone(),
                        is_prior: is_before,
                    };
                    ic_weights.insert(key.clone(), push_amt);
                    direct_ic_received.push((key, push_amt));
                }
                queues
                    .entry(opt_part.clone())
                    .or_default()
                    .push_back(FifoInvLayer {
                        remaining: push_amt,
                        ic_weights,
                        source_entry_id: Some(entry.id.clone()),
                    });
            }
            recorded_actions.push(EntryFifoAction::PushedStock {
                part: opt_part.clone(),
                direct_ic_received,
            });
        }

        // 4. Process net non-WIP inventory EXITS (pop FIFO for COGS 5000, Scrap 5120, or Downstream STO 5055).
        let single_part_entry = stock_inv_net_by_part.len() == 1;
        for (opt_part, net_inv) in &stock_inv_net_by_part {
            if *net_inv >= Decimal::ZERO || wip_consumed_neg_parts.contains(opt_part) {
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

            let mfg_var_amt = mfg_var_by_part
                .get(opt_part)
                .copied()
                .or_else(|| {
                    if single_part_entry && opt_part.is_some() {
                        mfg_var_by_part.get(&None).copied()
                    } else {
                        None
                    }
                })
                .unwrap_or(Decimal::ZERO);
            if mfg_var_amt > Decimal::ZERO {
                buckets.push((InvExitKind::MfgVar5110, mfg_var_amt));
            }

            let mut matched_sto_downs = false;
            for ((p, downstream), amt) in &sto_out_by_part_down {
                if p == opt_part && *amt > Decimal::ZERO {
                    buckets.push((
                        InvExitKind::StoDownstream {
                            downstream: downstream.clone(),
                            downstream_part: opt_part.clone(),
                        },
                        *amt,
                    ));
                    matched_sto_downs = true;
                }
            }
            if !matched_sto_downs && single_part_entry && opt_part.is_some() {
                for ((p, downstream), amt) in &sto_out_by_part_down {
                    if p.is_none() && *amt > Decimal::ZERO {
                        buckets.push((
                            InvExitKind::StoDownstream {
                                downstream: downstream.clone(),
                                downstream_part: opt_part.clone(),
                            },
                            *amt,
                        ));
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
                for (p, amt) in &mfg_var_by_part {
                    if p.is_some() && *amt > Decimal::ZERO {
                        target_part = p.clone();
                        buckets.push((InvExitKind::MfgVar5110, *amt));
                    }
                }
                for ((p, downstream), amt) in &sto_out_by_part_down {
                    if p.is_some() && *amt > Decimal::ZERO {
                        target_part = p.clone();
                        buckets.push((
                            InvExitKind::StoDownstream {
                                downstream: downstream.clone(),
                                downstream_part: p.clone(),
                            },
                            *amt,
                        ));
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
                let take_exit = if idx + 1 == buckets.len() {
                    rem_total
                } else {
                    (inv_out * *amt / bucket_sum).min(rem_total)
                };
                rem_total -= take_exit;

                let Some(queue) = queues.get_mut(&target_part) else {
                    continue;
                };
                let popped = pop_fifo_layers(queue, take_exit);
                for layer in &popped {
                    self.record_ic_exit(
                        company,
                        &layer.ic_weights,
                        exit_kind,
                        is_before,
                        Decimal::ONE,
                    );
                }
                if !popped.is_empty() {
                    recorded_actions.push(EntryFifoAction::PoppedExit {
                        part: target_part.clone(),
                        exit_kind: exit_kind.clone(),
                        layers: popped,
                    });
                }
            }
        }

        if !recorded_actions.is_empty() {
            actions_by_entry.insert(entry.id.clone(), recorded_actions);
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
            let mut mfg_var_out = st.exited_mfg_var_before;
            for ((downstream, down_part), amt) in &st.exited_sto_before {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = prev
                        .get(&(downstream.clone(), buyer.clone(), down_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                    mfg_var_out += *amt * d_split.mfg_var_frac;
                }
            }
            let cogs_frac = (cogs_out / st.received)
                .max(Decimal::ZERO)
                .min(Decimal::ONE);
            let scrap_frac = (scrap_out / st.received)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cogs_frac).max(Decimal::ZERO));
            let mfg_var_frac = (mfg_var_out / st.received)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cogs_frac - scrap_frac).max(Decimal::ZERO));
            before_splits.insert(
                (buyer.clone(), seller.clone(), opt_part.clone()),
                ExitSplit {
                    cogs_frac,
                    scrap_frac,
                    mfg_var_frac,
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
            let mut mfg_var_out = st.exited_mfg_var_in_period;
            for ((downstream, down_part), amt) in &st.exited_sto_in_period {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = prev
                        .get(&(downstream.clone(), buyer.clone(), down_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                    mfg_var_out += *amt * d_split.mfg_var_frac;
                }
            }
            let cogs_frac = (cogs_out / st.received)
                .max(Decimal::ZERO)
                .min(Decimal::ONE);
            let scrap_frac = (scrap_out / st.received)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cogs_frac).max(Decimal::ZERO));
            let mfg_var_frac = (mfg_var_out / st.received)
                .max(Decimal::ZERO)
                .min((Decimal::ONE - cogs_frac - scrap_frac).max(Decimal::ZERO));
            cur_splits.insert(
                (buyer.clone(), seller.clone(), opt_part.clone()),
                ExitSplit {
                    cogs_frac,
                    scrap_frac,
                    mfg_var_frac,
                },
            );
        }
    }

    // 3. In-period ([from, to]) exit splits for prior-period (is_prior == true) IC receipts.
    //    Signed fractions allow negative adjustments when prior-period external sales/scrap are
    //    returned/reversed in the current period, re-deferring unrealized IC markup back to 1395.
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
            let mut mfg_var_out = st.exited_mfg_var_in_period;
            for ((downstream, down_part), amt) in &st.exited_sto_before {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = prev
                        .get(&(downstream.clone(), buyer.clone(), down_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                    mfg_var_out += *amt * d_split.mfg_var_frac;
                }
            }
            for ((downstream, down_part), amt) in &st.exited_sto_in_period {
                if *amt > Decimal::ZERO && group_set.contains(downstream) {
                    let d_split = cur_splits
                        .get(&(downstream.clone(), buyer.clone(), down_part.clone()))
                        .copied()
                        .unwrap_or_default();
                    cogs_out += *amt * d_split.cogs_frac;
                    scrap_out += *amt * d_split.scrap_frac;
                    mfg_var_out += *amt * d_split.mfg_var_frac;
                }
            }
            let b_split = before_splits
                .get(&(buyer.clone(), seller.clone(), opt_part.clone()))
                .copied()
                .unwrap_or_default();
            let mut cogs_frac = (cogs_out / st.received)
                .max(-b_split.cogs_frac)
                .min((Decimal::ONE - b_split.cogs_frac).max(Decimal::ZERO));
            let mut scrap_frac = (scrap_out / st.received)
                .max(-b_split.scrap_frac)
                .min((Decimal::ONE - b_split.scrap_frac).max(Decimal::ZERO));
            let mut mfg_var_frac = (mfg_var_out / st.received)
                .max(-b_split.mfg_var_frac)
                .min((Decimal::ONE - b_split.mfg_var_frac).max(Decimal::ZERO));
            let cum_total = b_split.cogs_frac
                + b_split.scrap_frac
                + b_split.mfg_var_frac
                + cogs_frac
                + scrap_frac
                + mfg_var_frac;
            if cum_total > Decimal::ONE {
                let mut excess = cum_total - Decimal::ONE;
                if mfg_var_frac > Decimal::ZERO {
                    let cut = mfg_var_frac.min(excess);
                    mfg_var_frac -= cut;
                    excess -= cut;
                }
                if excess > Decimal::ZERO && scrap_frac > Decimal::ZERO {
                    let cut = scrap_frac.min(excess);
                    scrap_frac -= cut;
                    excess -= cut;
                }
                if excess > Decimal::ZERO {
                    cogs_frac = (cogs_frac - excess).max(-b_split.cogs_frac);
                }
            }
            prior_in_period_splits.insert(
                (buyer.clone(), seller.clone(), opt_part.clone()),
                ExitSplit {
                    cogs_frac,
                    scrap_frac,
                    mfg_var_frac,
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
                        mfg_var_frac: Decimal::ZERO,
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
    let fallback_to_pair_untagged = || -> ExitSplit {
        let has_any_part_tagged = stats.iter().any(|((b, s, p, pr), st)| {
            b == buyer && s == seller && p.is_some() && *pr == is_prior && st.received > Decimal::ZERO
        });
        if !has_any_part_tagged {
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
        }
        // Part-tagged STO that the buyer has not yet received into inventory/in-transit
        // must stay 0% realized rather than falling back to entity-level exit fraction.
        ExitSplit::default()
    };

    if let Some(part) = opt_part {
        let key = (buyer.clone(), seller.clone(), Some(part.clone()));
        let recv = stats
            .get(&(buyer.clone(), seller.clone(), Some(part.clone()), is_prior))
            .map(|s| s.received)
            .unwrap_or(Decimal::ZERO);
        return if recv > Decimal::ZERO {
            splits.get(&key).copied().unwrap_or_default()
        } else {
            fallback_to_pair_untagged()
        };
    }

    if let Some(part_set) = fallback_parts
        && !part_set.is_empty()
    {
        let mut weight_sum = Decimal::ZERO;
        let mut cogs_sum = Decimal::ZERO;
        let mut scrap_sum = Decimal::ZERO;
        let mut mfg_var_sum = Decimal::ZERO;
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
                mfg_var_sum += recv * sp.mfg_var_frac;
            }
        }
        return if weight_sum > Decimal::ZERO {
            let cf = (cogs_sum / weight_sum).max(-Decimal::ONE).min(Decimal::ONE);
            let sf = (scrap_sum / weight_sum)
                .max(-Decimal::ONE)
                .min(Decimal::ONE);
            let mf = (mfg_var_sum / weight_sum)
                .max(-Decimal::ONE)
                .min(Decimal::ONE);
            ExitSplit {
                cogs_frac: cf,
                scrap_frac: sf,
                mfg_var_frac: mf,
            }
        } else {
            fallback_to_pair_untagged()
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
    } else if frac == -Decimal::ONE {
        -profit
    } else {
        (profit * frac).round_dp_with_strategy(
            reporting_currency.minor_units(),
            RoundingStrategy::MidpointNearestEven,
        )
    }
}

fn realize_three_way(
    profit: Decimal,
    split: ExitSplit,
    exact_target: Option<Decimal>,
    reporting_currency: Currency,
) -> (Decimal, Decimal, Decimal) {
    let mut rc = scaled_profit(profit, split.cogs_frac, reporting_currency);
    let mut rs = scaled_profit(profit, split.scrap_frac, reporting_currency);
    let mut rm = scaled_profit(profit, split.mfg_var_frac, reporting_currency);
    if let Some(target) = exact_target {
        if !split.mfg_var_frac.is_zero() {
            rm = target - rc - rs;
        } else if !split.scrap_frac.is_zero() {
            rs = target - rc;
            rm = Decimal::ZERO;
        } else if !split.cogs_frac.is_zero() {
            rc = target;
            rs = Decimal::ZERO;
            rm = Decimal::ZERO;
        }
    }
    (rc, rs, rm)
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
    /// Consolidates multiple legal entities into `reporting_currency` for `[from, to]` on leading
    /// ledger `"0L"`:
    ///
    /// - Translates each entity's P&L at period average FX rate (with intra-group P&L pairs
    ///   translated at exact `KSL` or transaction-date spot FX so matched same-day IC invoices
    ///   eliminate cleanly with zero phantom Intercompany COGS) and Balance Sheet assets &
    ///   liabilities at closing FX rate (with historical rate for posted equity), computing exact
    ///   CTA (`3200`) so every entity and the consolidated Balance Sheet balance to `0.00`.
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
        self.consolidate_group_for_ledger(
            store,
            companies,
            reporting_currency,
            fx_table,
            from,
            to,
            "0L",
        )
    }

    /// Consolidates multiple legal entities strictly for `ledger` (`RLDNR`, e.g., `"0L"` IFRS or
    /// `"2L"` US GAAP) and additionally eliminates any explicit unsold intercompany ending
    /// inventory positions via [`ConsolidationReport::apply_unrealized_ic_profit_eliminations`].
    #[allow(clippy::too_many_arguments)]
    pub fn consolidate_group_for_ledger_with_ic_inventory(
        &self,
        store: &dyn EventStore,
        companies: &[CompanyCode],
        reporting_currency: Currency,
        fx_table: &FxTable,
        from: NaiveDate,
        to: NaiveDate,
        ledger: &str,
        positions: &[UnrealizedIcInventoryPosition],
    ) -> ErpResult<ConsolidationReport> {
        let mut report = self.consolidate_group_for_ledger(
            store,
            companies,
            reporting_currency,
            fx_table,
            from,
            to,
            ledger,
        )?;
        if !positions.is_empty() {
            report.apply_unrealized_ic_profit_eliminations(positions, fx_table, to, &self.coa)?;
        }
        Ok(report)
    }

    /// Consolidates multiple legal entities into `reporting_currency` for `[from, to]` strictly
    /// within SAP ledger `ledger` (`RLDNR`, e.g., `"0L"` IFRS or `"2L"` US GAAP).
    #[allow(clippy::too_many_arguments)]
    pub fn consolidate_group_for_ledger(
        &self,
        store: &dyn EventStore,
        companies: &[CompanyCode],
        reporting_currency: Currency,
        fx_table: &FxTable,
        from: NaiveDate,
        to: NaiveDate,
        ledger: &str,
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

        // Cross-period reversed physical IC STOs (< from reversed in [from, to]), tracked
        // separately so opening unrealized profit (at opening_rate) and Period 2 reversal P&L
        // (at original transaction hist_rate) cancel cleanly with any FX difference routed to CTA 3200
        // instead of leaving a phantom opening_rate - hist_rate residual in 1395.
        let mut prior_rev_ic_sto_seller_profit_open: BTreeMap<
            (CompanyCode, CompanyCode, Option<PartId>),
            Decimal,
        > = BTreeMap::new();
        let mut prior_rev_ic_sto_ppv_open: BTreeMap<
            (CompanyCode, CompanyCode, Option<PartId>),
            Decimal,
        > = BTreeMap::new();
        let mut cur_rev_ic_sto_rev_by_pair_part: BTreeMap<
            (CompanyCode, CompanyCode, Option<PartId>),
            Decimal,
        > = BTreeMap::new();
        let mut cur_rev_ic_sto_cogs_by_pair_part: BTreeMap<
            (CompanyCode, CompanyCode, Option<PartId>),
            Decimal,
        > = BTreeMap::new();
        let mut cur_rev_ic_sto_ppv_by_pair_part: BTreeMap<
            (CompanyCode, CompanyCode, Option<PartId>),
            Decimal,
        > = BTreeMap::new();
        // Cross-period reversed standalone IC AR (4050) / standalone 601 (5055) / buyer IC COGS (5050)
        // buckets so standalone two-JE IC sales reversed across periods isolate cleanly into Step 5c-0.
        let mut cur_rev_ic_inv_rev_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut cur_rev_ic_buyer_cogs_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut cur_rev_ic_standalone_seller_cogs_by_pair: BTreeMap<
            (CompanyCode, Option<CompanyCode>),
            Decimal,
        > = BTreeMap::new();
        let mut prior_rev_ic_inv_rev_by_pair: BTreeMap<(CompanyCode, Option<CompanyCode>), Decimal> =
            BTreeMap::new();
        let mut prior_rev_ic_buyer_cogs_by_pair: BTreeMap<
            (CompanyCode, Option<CompanyCode>),
            Decimal,
        > = BTreeMap::new();
        let mut prior_rev_ic_standalone_seller_cogs_by_pair: BTreeMap<
            (CompanyCode, Option<CompanyCode>),
            Decimal,
        > = BTreeMap::new();
        let mut prior_rev_local_standalone_inv_rev_by_pair: BTreeMap<
            (CompanyCode, CompanyCode),
            Decimal,
        > = BTreeMap::new();
        let mut prior_rev_local_standalone_cogs_by_pair: BTreeMap<
            (CompanyCode, CompanyCode),
            Decimal,
        > = BTreeMap::new();
        let mut opening_rate_by_company: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut closing_rate_by_company: BTreeMap<CompanyCode, Decimal> = BTreeMap::new();
        let mut func_ccy_by_company: BTreeMap<CompanyCode, Currency> = BTreeMap::new();
        let mut rev_standalone_parts_by_pair: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
            BTreeMap::new();
        let mut prior_rev_standalone_parts_by_pair: BTreeMap<
            (CompanyCode, CompanyCode),
            BTreeSet<PartId>,
        > = BTreeMap::new();

        // Chronological FIFO physical inventory / COGS / scrap / downstream STO layer tracker
        // in each buyer's local functional currency.
        let mut fifo_tracker = FifoFlowTracker::default();

        for company in companies {
            let entries = self.load_journal_entries_for_ledger(store, company, ledger)?;
            let mut entries_to: Vec<_> = entries
                .into_iter()
                .filter(|e| e.posting_date <= to)
                .collect();
            for e in &mut entries_to {
                normalize_sap_entry_for_consolidation(e, &group_set);
            }
            let func_ccy = if entries_to.is_empty() {
                let all = self.load_journal_entries(store, company)?;
                resolve_functional_currency(company, &all)?
            } else {
                resolve_functional_currency(company, &entries_to)?
            };

            let closing_rate = fx_table.rate(func_ccy, reporting_currency, to)?;
            let average_rate = period_average_fx_rate(fx_table, func_ccy, reporting_currency, from, to)?;
            let opening_rate = from
                .pred_opt()
                .and_then(|d| fx_table.rate(func_ccy, reporting_currency, d).ok())
                .unwrap_or(average_rate);
            opening_rate_by_company.insert(company.clone(), opening_rate);
            closing_rate_by_company.insert(company.clone(), closing_rate);
            func_ccy_by_company.insert(company.clone(), func_ccy);

            let local_is = self.income_statement_for_ledger(store, company, from, to, ledger)?;
            let local_bs = self.balance_sheet_for_ledger(store, company, to, ledger)?;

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
            let mut entity_rev_ic_sto_rev_rep: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut entity_rev_ic_sto_cogs_rep: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut entity_rev_ic_sto_ppv_rep: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut entity_rev_ic_inv_rev_rep: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut entity_rev_ic_buyer_cogs_rep: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut entity_rev_ic_standalone_seller_cogs_rep: BTreeMap<
                Option<CompanyCode>,
                Decimal,
            > = BTreeMap::new();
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
            let mut prior_rev_local_ic_sto_rev: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut prior_rev_local_ic_sto_cogs: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut prior_rev_local_ic_sto_ppv: BTreeMap<(CompanyCode, Option<PartId>), Decimal> =
                BTreeMap::new();
            let mut prior_rev_local_ic_inv_rev: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut prior_rev_local_ic_buyer_cogs: BTreeMap<Option<CompanyCode>, Decimal> =
                BTreeMap::new();
            let mut prior_rev_local_ic_standalone_seller_cogs: BTreeMap<
                Option<CompanyCode>,
                Decimal,
            > = BTreeMap::new();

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

            // Identify cross-period reversal pairs (< from reversed in [from, to]).
            let mut cross_period_rev_orig_ids: BTreeSet<String> = BTreeSet::new();
            let mut cross_period_rev_entry_ids: BTreeSet<String> = BTreeSet::new();
            for e in &entries_to {
                if e.posting_date >= from
                    && let Some(orig_id) = &e.reverses_entry_id
                    && let Some(&orig_date) = entry_posting_dates.get(orig_id)
                    && orig_date < from
                {
                    cross_period_rev_orig_ids.insert(orig_id.clone());
                    cross_period_rev_entry_ids.insert(e.id.clone());
                }
            }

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
                let is_cross_period_rev_orig =
                    before_period && cross_period_rev_orig_ids.contains(&entry.id);
                let is_cross_period_rev_entry =
                    in_period && cross_period_rev_entry_ids.contains(&entry.id);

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
                            let rep_amt = line_ksl_or_translate_credit_minus_debit(
                                line,
                                hist_rate,
                                reporting_currency,
                            );
                            if sto_partners_in_entry.contains(&line.partner_company) {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                if is_cross_period_rev_entry
                                    && let Some(buyer) = &line.partner_company
                                    && group_set.contains(buyer)
                                {
                                    *entity_rev_ic_sto_rev_rep
                                        .entry((buyer.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += rep_amt;
                                } else {
                                    *entity_ic_sto_rev_rep
                                        .entry((line.partner_company.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += rep_amt;
                                }
                            } else if is_cross_period_rev_entry
                                && let Some(buyer) = &line.partner_company
                                && group_set.contains(buyer)
                            {
                                *entity_rev_ic_inv_rev_rep
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += rep_amt;
                                if let Some(part) = &line.part_id {
                                    rev_standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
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
                                if is_cross_period_rev_orig
                                    && let Some(buyer) = &line.partner_company
                                    && group_set.contains(buyer)
                                {
                                    *prior_rev_local_ic_sto_rev
                                        .entry((buyer.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += amt;
                                } else {
                                    *prior_local_ic_sto_rev
                                        .entry((line.partner_company.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += amt;
                                }
                            } else if is_cross_period_rev_orig
                                && let Some(buyer) = &line.partner_company
                                && group_set.contains(buyer)
                            {
                                *prior_rev_local_ic_inv_rev
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += amt;
                                if let Some(part) = &line.part_id {
                                    prior_rev_standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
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
                            let rep_amt = line_ksl_or_translate_debit_minus_credit(
                                line,
                                hist_rate,
                                reporting_currency,
                            );
                            if is_cross_period_rev_entry
                                && let Some(seller) = &line.partner_company
                                && group_set.contains(seller)
                            {
                                *entity_rev_ic_buyer_cogs_rep
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += rep_amt;
                            } else {
                                *entity_ic_buyer_cogs_rep
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += rep_amt;
                            }
                        } else if before_period {
                            if is_cross_period_rev_orig
                                && let Some(seller) = &line.partner_company
                                && group_set.contains(seller)
                            {
                                *prior_rev_local_ic_buyer_cogs
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += amt;
                            } else {
                                *prior_local_ic_buyer_cogs
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += amt;
                            }
                        }
                    } else if code == accounts::INTERCOMPANY_SELLER_COGS {
                        let amt = line.functional_debit - line.functional_credit;
                        let is_same_je_sto = rev_partners_in_entry.contains(&line.partner_company);
                        if in_period {
                            let rep_amt = line_ksl_or_translate_debit_minus_credit(
                                line,
                                hist_rate,
                                reporting_currency,
                            );
                            if is_same_je_sto {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                if is_cross_period_rev_entry
                                    && let Some(buyer) = &line.partner_company
                                    && group_set.contains(buyer)
                                {
                                    *entity_rev_ic_sto_cogs_rep
                                        .entry((buyer.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += rep_amt;
                                } else {
                                    *entity_ic_sto_cogs_rep
                                        .entry((line.partner_company.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += rep_amt;
                                }
                            } else if is_cross_period_rev_entry
                                && let Some(buyer) = &line.partner_company
                                && group_set.contains(buyer)
                            {
                                *entity_rev_ic_standalone_seller_cogs_rep
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += rep_amt;
                                if let Some(part) = &line.part_id {
                                    rev_standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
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
                        } else if before_period {
                            if is_same_je_sto {
                                let eff_part = match entry_sto_part_mode.get(&line.partner_company) {
                                    Some((true, fallback)) => {
                                        line.part_id.clone().or_else(|| fallback.clone())
                                    }
                                    _ => None,
                                };
                                if is_cross_period_rev_orig
                                    && let Some(buyer) = &line.partner_company
                                    && group_set.contains(buyer)
                                {
                                    *prior_rev_local_ic_sto_cogs
                                        .entry((buyer.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += amt;
                                } else {
                                    *prior_local_ic_sto_cogs
                                        .entry((line.partner_company.clone(), eff_part))
                                        .or_insert(Decimal::ZERO) += amt;
                                }
                            } else if is_cross_period_rev_orig
                                && let Some(buyer) = &line.partner_company
                                && group_set.contains(buyer)
                            {
                                *prior_rev_local_ic_standalone_seller_cogs
                                    .entry(line.partner_company.clone())
                                    .or_insert(Decimal::ZERO) += amt;
                                if let Some(part) = &line.part_id {
                                    prior_rev_standalone_parts_by_pair
                                        .entry((company.clone(), buyer.clone()))
                                        .or_default()
                                        .insert(part.clone());
                                }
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
                            let rep_amt = line_ksl_or_translate_debit_minus_credit(
                                line,
                                hist_rate,
                                reporting_currency,
                            );
                            if is_cross_period_rev_entry {
                                *entity_rev_ic_sto_ppv_rep
                                    .entry((seller.clone(), line.part_id.clone()))
                                    .or_insert(Decimal::ZERO) += rep_amt;
                            } else {
                                *entity_ic_sto_ppv_rep
                                    .entry((seller.clone(), line.part_id.clone()))
                                    .or_insert(Decimal::ZERO) += rep_amt;
                            }
                        } else if before_period {
                            if is_cross_period_rev_orig {
                                *prior_rev_local_ic_sto_ppv
                                    .entry((seller.clone(), line.part_id.clone()))
                                    .or_insert(Decimal::ZERO) += amt;
                            } else {
                                *prior_local_ic_sto_ppv
                                    .entry((seller.clone(), line.part_id.clone()))
                                    .or_insert(Decimal::ZERO) += amt;
                            }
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
            {
                let mut rev_keys: BTreeSet<(CompanyCode, Option<PartId>)> = BTreeSet::new();
                rev_keys.extend(prior_rev_local_ic_sto_rev.keys().cloned());
                rev_keys.extend(prior_rev_local_ic_sto_cogs.keys().cloned());
                for (buyer, part) in rev_keys {
                    let lrev = prior_rev_local_ic_sto_rev
                        .get(&(buyer.clone(), part.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    let lcogs = prior_rev_local_ic_sto_cogs
                        .get(&(buyer.clone(), part.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    let lprofit = lrev - lcogs;
                    if !lprofit.is_zero() {
                        *prior_rev_ic_sto_seller_profit_open
                            .entry((company.clone(), buyer, part))
                            .or_insert(Decimal::ZERO) +=
                            translate_amount(lprofit, opening_rate, reporting_currency);
                    }
                }
                for ((seller, part), pbal) in &prior_rev_local_ic_sto_ppv {
                    if !pbal.is_zero() {
                        *prior_rev_ic_sto_ppv_open
                            .entry((seller.clone(), company.clone(), part.clone()))
                            .or_insert(Decimal::ZERO) +=
                            translate_amount(*pbal, opening_rate, reporting_currency);
                    }
                }
                for (partner, pbal) in &prior_rev_local_ic_inv_rev {
                    if !pbal.is_zero() {
                        *prior_rev_ic_inv_rev_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) +=
                            translate_amount(*pbal, opening_rate, reporting_currency);
                        if let Some(buyer) = partner {
                            *prior_rev_local_standalone_inv_rev_by_pair
                                .entry((company.clone(), buyer.clone()))
                                .or_insert(Decimal::ZERO) += *pbal;
                        }
                    }
                }
                for (partner, pbal) in &prior_rev_local_ic_buyer_cogs {
                    if !pbal.is_zero() {
                        *prior_rev_ic_buyer_cogs_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) +=
                            translate_amount(*pbal, opening_rate, reporting_currency);
                    }
                }
                for (partner, pbal) in &prior_rev_local_ic_standalone_seller_cogs {
                    if !pbal.is_zero() {
                        *prior_rev_ic_standalone_seller_cogs_by_pair
                            .entry((company.clone(), partner.clone()))
                            .or_insert(Decimal::ZERO) +=
                            translate_amount(*pbal, opening_rate, reporting_currency);
                        if let Some(buyer) = partner {
                            *prior_rev_local_standalone_cogs_by_pair
                                .entry((company.clone(), buyer.clone()))
                                .or_insert(Decimal::ZERO) += *pbal;
                        }
                    }
                }
            }

            // 1. Translate Assets at closing rate (handling 1250 per partner slice even if net is 0).
            let mut entity_assets_rep = Decimal::ZERO;
            for (acct, bal) in &local_bs.assets {
                if sap_alpha_strip(acct.as_str()) == accounts::INTERCOMPANY_RECEIVABLE {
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
                if sap_alpha_strip(acct.as_str()) == accounts::INTERCOMPANY_PAYABLE {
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
            //    4050/5050/5055 at exact KSL or transaction-date spot rate (with any average-vs-spot
            //    difference absorbed cleanly into entity CTA 3200).
            let mut entity_rev_rep = Decimal::ZERO;
            let mut entity_exp_rep = Decimal::ZERO;
            for (acct, bal) in &local_is.account_balances {
                let stripped = sap_alpha_strip(acct.as_str());
                if stripped == accounts::INTERCOMPANY_REVENUE
                    || stripped == accounts::INTERCOMPANY_COGS
                    || stripped == accounts::INTERCOMPANY_SELLER_COGS
                    || stripped == accounts::PURCHASE_PRICE_VARIANCE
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
                let local_total_ppv: Decimal = local_is
                    .account_balances
                    .iter()
                    .filter(|(k, _)| sap_alpha_strip(k.as_str()) == accounts::PURCHASE_PRICE_VARIANCE)
                    .map(|(_, v)| *v)
                    .sum();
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
                for ((seller, part), rep_amt) in &entity_rev_ic_sto_ppv_rep {
                    if !rep_amt.is_zero() {
                        *cur_rev_ic_sto_ppv_by_pair_part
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
                for ((buyer, part), rep_amt) in &entity_rev_ic_sto_rev_rep {
                    if !rep_amt.is_zero() {
                        *cur_rev_ic_sto_rev_by_pair_part
                            .entry((company.clone(), buyer.clone(), part.clone()))
                            .or_insert(Decimal::ZERO) += *rep_amt;
                        ic_rev_sum += *rep_amt;
                    }
                }
                for (partner, rep_amt) in &entity_rev_ic_inv_rev_rep {
                    if !rep_amt.is_zero() {
                        *cur_rev_ic_inv_rev_by_pair
                            .entry((company.clone(), partner.clone()))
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
                for (partner, rep_amt) in &entity_rev_ic_buyer_cogs_rep {
                    if !rep_amt.is_zero() {
                        *cur_rev_ic_buyer_cogs_by_pair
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
                for ((buyer, part), rep_amt) in &entity_rev_ic_sto_cogs_rep {
                    if !rep_amt.is_zero() {
                        *cur_rev_ic_sto_cogs_by_pair_part
                            .entry((company.clone(), buyer.clone(), part.clone()))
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
                for (partner, rep_amt) in &entity_rev_ic_standalone_seller_cogs_rep {
                    if !rep_amt.is_zero() {
                        *cur_rev_ic_standalone_seller_cogs_by_pair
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

        // Pair cross-period reversed standalone SalesDelivery 601 (5055) with cross-period
        // reversed standalone IC AR Revenue (4050) and route paired reversals into Step 5c-0
        // so opening_rate - hist_rate FX differences flow cleanly into CTA instead of 1395.
        {
            let mut cur_rev_sto_rev_temp: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
            let mut cur_rev_sto_cogs_temp: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
            let mut cur_rev_untagged_temp: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
                BTreeMap::new();
            let reclassify_rev_5055 = pair_separate_sto_revenue_and_cogs(
                &group_set,
                &mut cur_rev_ic_inv_rev_by_pair,
                &mut cur_rev_sto_rev_temp,
                &cur_rev_ic_buyer_cogs_by_pair,
                &mut cur_rev_ic_standalone_seller_cogs_by_pair,
                &mut cur_rev_sto_cogs_temp,
                &rev_standalone_parts_by_pair,
                &mut cur_rev_untagged_temp,
            );
            for (_seller, _buyer, seller_cogs) in reclassify_rev_5055 {
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_SELLER_COGS))
                    .or_insert(Decimal::ZERO) -= seller_cogs;
                *cons_pnl
                    .entry(AccountCode::from(accounts::COGS))
                    .or_insert(Decimal::ZERO) += seller_cogs;
            }
            for ((seller, opt_buyer, part), amt) in cur_rev_sto_rev_temp {
                if !amt.is_zero()
                    && let Some(buyer) = opt_buyer
                {
                    *cur_rev_ic_sto_rev_by_pair_part
                        .entry((seller, buyer, part))
                        .or_insert(Decimal::ZERO) += amt;
                }
            }
            for ((seller, opt_buyer, part), amt) in cur_rev_sto_cogs_temp {
                if !amt.is_zero()
                    && let Some(buyer) = opt_buyer
                {
                    *cur_rev_ic_sto_cogs_by_pair_part
                        .entry((seller, buyer, part))
                        .or_insert(Decimal::ZERO) += amt;
                }
            }
            // Merge any unpaired cross-period reversal standalone balances back into active buckets.
            for (k, amt) in cur_rev_ic_inv_rev_by_pair {
                if !amt.is_zero() {
                    *ic_inv_rev_by_pair.entry(k).or_insert(Decimal::ZERO) += amt;
                }
            }
            for (k, amt) in cur_rev_ic_buyer_cogs_by_pair {
                if !amt.is_zero() {
                    *ic_buyer_cogs_by_pair.entry(k).or_insert(Decimal::ZERO) += amt;
                }
            }
            for (k, amt) in cur_rev_ic_standalone_seller_cogs_by_pair {
                if !amt.is_zero() {
                    *ic_standalone_seller_cogs_by_pair
                        .entry(k)
                        .or_insert(Decimal::ZERO) += amt;
                }
            }

            let mut prior_rev_sto_rev_temp: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
            let mut prior_rev_sto_cogs_temp: BTreeMap<StoPartKey, Decimal> = BTreeMap::new();
            let mut prior_rev_untagged_temp: BTreeMap<(CompanyCode, CompanyCode), BTreeSet<PartId>> =
                BTreeMap::new();
            let _ = pair_separate_sto_revenue_and_cogs(
                &group_set,
                &mut prior_rev_ic_inv_rev_by_pair,
                &mut prior_rev_sto_rev_temp,
                &prior_rev_ic_buyer_cogs_by_pair,
                &mut prior_rev_ic_standalone_seller_cogs_by_pair,
                &mut prior_rev_sto_cogs_temp,
                &prior_rev_standalone_parts_by_pair,
                &mut prior_rev_untagged_temp,
            );
            let mut prior_rev_paired_keys: BTreeSet<(CompanyCode, CompanyCode, Option<PartId>)> =
                BTreeSet::new();
            for ((seller, opt_buyer, part), amt) in &prior_rev_sto_rev_temp {
                if !amt.is_zero()
                    && let Some(buyer) = opt_buyer
                {
                    prior_rev_paired_keys.insert((seller.clone(), buyer.clone(), part.clone()));
                }
            }
            for ((seller, opt_buyer, part), amt) in &prior_rev_sto_cogs_temp {
                if !amt.is_zero()
                    && let Some(buyer) = opt_buyer
                {
                    prior_rev_paired_keys.insert((seller.clone(), buyer.clone(), part.clone()));
                }
            }
            for (seller, buyer, part) in prior_rev_paired_keys {
                let buyer_5050 = prior_rev_ic_buyer_cogs_by_pair
                    .get(&(buyer.clone(), Some(seller.clone())))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let profit_open = if buyer_5050.is_zero()
                    && let Some(&open_rate) = opening_rate_by_company.get(&seller)
                {
                    let lrev = prior_rev_local_standalone_inv_rev_by_pair
                        .get(&(seller.clone(), buyer.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    let lcogs = prior_rev_local_standalone_cogs_by_pair
                        .get(&(seller.clone(), buyer.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    translate_amount(lrev - lcogs, open_rate, reporting_currency)
                } else {
                    let rev_rep = prior_rev_sto_rev_temp
                        .get(&(seller.clone(), Some(buyer.clone()), part.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    let cogs_rep = prior_rev_sto_cogs_temp
                        .get(&(seller.clone(), Some(buyer.clone()), part.clone()))
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    rev_rep - cogs_rep
                };
                if !profit_open.is_zero() {
                    *prior_rev_ic_sto_seller_profit_open
                        .entry((seller, buyer, part))
                        .or_insert(Decimal::ZERO) += profit_open;
                }
            }
            // Merge any unpaired prior cross-period reversal standalone balances back into prior active buckets.
            for (k, amt) in prior_rev_ic_inv_rev_by_pair {
                if !amt.is_zero() {
                    *prior_ic_inv_rev_by_pair.entry(k).or_insert(Decimal::ZERO) += amt;
                }
            }
            for (k, amt) in prior_rev_ic_buyer_cogs_by_pair {
                if !amt.is_zero() {
                    *prior_ic_buyer_cogs_by_pair
                        .entry(k)
                        .or_insert(Decimal::ZERO) += amt;
                }
            }
            for (k, amt) in prior_rev_ic_standalone_seller_cogs_by_pair {
                if !amt.is_zero() {
                    *prior_ic_standalone_seller_cogs_by_pair
                        .entry(k)
                        .or_insert(Decimal::ZERO) += amt;
                }
            }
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
        let mut unrealized_ic_profit_eliminations = Vec::new();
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
            let matched = common_amount(rec, pay);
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
            let matched = common_amount(rev, cogs);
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
        // across external COGS (5000), scrap/write-off (5120), WIP manufacturing (261/101-WO/5110),
        // and multi-hop downstream STO chains.
        let fifo_exits = compute_fifo_exits(&fifo_tracker, companies, &group_set);
        let mut sto_elim_by_pair: BTreeMap<(CompanyCode, CompanyCode), Decimal> = BTreeMap::new();

        // 5c-0. Cross-period reversed physical IC STOs (< from reversed in [from, to]):
        // Eliminate opening unrealized profit from `cons_prior_ni` (at opening_rate), eliminate
        // the current-period reversal P&L lines (at original transaction hist_rate), and route any
        // `opening_rate - hist_rate` FX translation difference through CTA (`3200`) rather than `1395`.
        let mut rev_sto_keys: BTreeSet<(CompanyCode, CompanyCode, Option<PartId>)> =
            BTreeSet::new();
        for (k, amt) in &prior_rev_ic_sto_seller_profit_open {
            if !amt.is_zero() {
                rev_sto_keys.insert(k.clone());
            }
        }
        for (k, amt) in &cur_rev_ic_sto_rev_by_pair_part {
            if !amt.is_zero() {
                rev_sto_keys.insert(k.clone());
            }
        }
        for (k, amt) in &cur_rev_ic_sto_cogs_by_pair_part {
            if !amt.is_zero() {
                rev_sto_keys.insert(k.clone());
            }
        }
        for (seller, buyer, opt_part) in &rev_sto_keys {
            let key = (seller.clone(), buyer.clone(), opt_part.clone());
            let prior_seller_profit_open = prior_rev_ic_sto_seller_profit_open
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let mut prior_ppv_open = prior_rev_ic_sto_ppv_open
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if opt_part.is_none() {
                for ((ps, pb, pp), amt) in &prior_rev_ic_sto_ppv_open {
                    if ps == seller
                        && pb == buyer
                        && pp.is_some()
                        && !rev_sto_keys.contains(&(seller.clone(), buyer.clone(), pp.clone()))
                    {
                        prior_ppv_open += *amt;
                    }
                }
            }
            let prior_profit_open = prior_seller_profit_open - prior_ppv_open;

            let cur_rev = cur_rev_ic_sto_rev_by_pair_part
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let cur_cogs = cur_rev_ic_sto_cogs_by_pair_part
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let mut cur_ppv = cur_rev_ic_sto_ppv_by_pair_part
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if opt_part.is_none() {
                for ((ps, pb, pp), amt) in &cur_rev_ic_sto_ppv_by_pair_part {
                    if ps == seller
                        && pb == buyer
                        && pp.is_some()
                        && !rev_sto_keys.contains(&(seller.clone(), buyer.clone(), pp.clone()))
                    {
                        cur_ppv += *amt;
                    }
                }
            }
            let cur_rev_profit_hist = cur_rev - cur_cogs - cur_ppv;

            if !prior_profit_open.is_zero() {
                cons_prior_ni -= prior_profit_open;
            }
            if !cur_rev.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_REVENUE))
                    .or_insert(Decimal::ZERO) -= cur_rev;
                ic_rev_eliminated += cur_rev;
                *sto_elim_by_pair
                    .entry((seller.clone(), buyer.clone()))
                    .or_insert(Decimal::ZERO) += cur_rev;
            }
            if !cur_cogs.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::INTERCOMPANY_SELLER_COGS))
                    .or_insert(Decimal::ZERO) -= cur_cogs;
                ic_cogs_eliminated += cur_cogs;
            }
            if !cur_ppv.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::PURCHASE_PRICE_VARIANCE))
                    .or_insert(Decimal::ZERO) -= cur_ppv;
                ic_cogs_eliminated += cur_ppv;
            }
            let cta_fx_diff = prior_profit_open + cur_rev_profit_hist;
            if !cta_fx_diff.is_zero() {
                cons_cta += cta_fx_diff;
                *cons_equity
                    .entry(AccountCode::from(accounts::CTA_FX_TRANSLATION))
                    .or_insert(Decimal::ZERO) += cta_fx_diff;
            }
        }

        // 5c-i. Carry forward prior-period (< from) unrealized IC inventory profit per (seller, buyer, part)
        // (including buyer StandardCost IC 5100 PPV) so Period 2+ Balance Sheets eliminate unsold
        // prior-period IC markup without cross-part bleeding, and re-defer returned IC goods (RMA).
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
            let before_total_frac =
                (before_split.cogs_frac + before_split.scrap_frac + before_split.mfg_var_frac)
                    .max(Decimal::ZERO)
                    .min(Decimal::ONE);
            let realized_before = scaled_profit(prior_profit, before_total_frac, reporting_currency);
            let unrealized_at_opening = prior_profit - realized_before;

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
            if unrealized_at_opening.is_zero()
                && in_period_split.cogs_frac.is_zero()
                && in_period_split.scrap_frac.is_zero()
                && in_period_split.mfg_var_frac.is_zero()
            {
                continue;
            }

            let ending_total_frac = before_total_frac
                + in_period_split.cogs_frac
                + in_period_split.scrap_frac
                + in_period_split.mfg_var_frac;
            let exact_target = if ending_total_frac == Decimal::ONE {
                Some(unrealized_at_opening)
            } else if ending_total_frac.is_zero() {
                Some(-realized_before)
            } else {
                None
            };
            let (realized_cogs_in_period, realized_scrap_in_period, realized_mfg_var_in_period) =
                realize_three_way(prior_profit, in_period_split, exact_target, reporting_currency);
            let unrealized_at_closing = unrealized_at_opening
                - realized_cogs_in_period
                - realized_scrap_in_period
                - realized_mfg_var_in_period;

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
            if !realized_mfg_var_in_period.is_zero() {
                *cons_pnl
                    .entry(AccountCode::from(accounts::MFG_USAGE_VARIANCE))
                    .or_insert(Decimal::ZERO) -= realized_mfg_var_in_period;
                ic_cogs_eliminated += realized_mfg_var_in_period;
            }
            if !unrealized_at_closing.is_zero() {
                *cons_assets
                    .entry(AccountCode::from(
                        accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
                    ))
                    .or_insert(Decimal::ZERO) -= unrealized_at_closing;
                let fx_rate = opening_rate_by_company
                    .get(seller)
                    .copied()
                    .unwrap_or(Decimal::ONE);
                let local_ccy = func_ccy_by_company.get(seller).copied();
                unrealized_ic_profit_eliminations.push(UnrealizedIcProfitElimination {
                    seller: seller.clone(),
                    buyer: buyer.clone(),
                    part_id: opt_part.clone(),
                    unsold_qty: None,
                    unit_ic_margin_local: None,
                    local_currency: local_ccy,
                    unrealized_profit_local: None,
                    fx_rate,
                    eliminated_amount: unrealized_at_closing,
                    reporting_currency,
                });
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
                    let total_exit =
                        exit_split.cogs_frac + exit_split.scrap_frac + exit_split.mfg_var_frac;
                    let exact_target = if total_exit == Decimal::ONE {
                        Some(ic_profit)
                    } else {
                        None
                    };
                    let (realized_cogs, realized_scrap, realized_mfg_var) =
                        realize_three_way(ic_profit, exit_split, exact_target, reporting_currency);
                    let unrealized_profit =
                        ic_profit - realized_cogs - realized_scrap - realized_mfg_var;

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
                    if !realized_mfg_var.is_zero() {
                        *cons_pnl
                            .entry(AccountCode::from(accounts::MFG_USAGE_VARIANCE))
                            .or_insert(Decimal::ZERO) -= realized_mfg_var;
                        ic_cogs_eliminated += realized_mfg_var;
                    }
                    if !unrealized_profit.is_zero() {
                        *cons_assets
                            .entry(AccountCode::from(
                                accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
                            ))
                            .or_insert(Decimal::ZERO) -= unrealized_profit;
                        let fx_rate = closing_rate_by_company
                            .get(seller)
                            .copied()
                            .unwrap_or(Decimal::ONE);
                        let local_ccy = func_ccy_by_company.get(seller).copied();
                        let local_amt = if fx_rate > Decimal::ZERO
                            && let Some(ccy) = local_ccy
                        {
                            Some(
                                (unrealized_profit / fx_rate).round_dp_with_strategy(
                                    ccy.minor_units(),
                                    RoundingStrategy::MidpointNearestEven,
                                ),
                            )
                        } else {
                            None
                        };
                        unrealized_ic_profit_eliminations.push(UnrealizedIcProfitElimination {
                            seller: seller.clone(),
                            buyer: buyer.clone(),
                            part_id: opt_part.clone(),
                            unsold_qty: None,
                            unit_ic_margin_local: None,
                            local_currency: local_ccy,
                            unrealized_profit_local: local_amt,
                            fx_rate,
                            eliminated_amount: unrealized_profit,
                            reporting_currency,
                        });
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
            unrealized_ic_profit_eliminations,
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

    /// Generates a combined multi-entity Balance Sheet (e.g. `Voss Farm` + `Voss Land`) as of
    /// `as_of` in `reporting_currency` on leading ledger `"0L"`, automatically eliminating matched
    /// `1250`/`2300` balances.
    pub fn combine_entities_balance_sheet(
        &self,
        store: &dyn EventStore,
        companies: &[CompanyCode],
        as_of: NaiveDate,
        reporting_currency: Currency,
        fx: &FxTable,
    ) -> ErpResult<CombinedBalanceSheet> {
        self.combine_entities_balance_sheet_for_ledger(
            store,
            companies,
            as_of,
            reporting_currency,
            fx,
            "0L",
        )
    }

    /// Generates a combined multi-entity Balance Sheet strictly for `ledger` (`RLDNR`).
    pub fn combine_entities_balance_sheet_for_ledger(
        &self,
        store: &dyn EventStore,
        companies: &[CompanyCode],
        as_of: NaiveDate,
        reporting_currency: Currency,
        fx: &FxTable,
        ledger: &str,
    ) -> ErpResult<CombinedBalanceSheet> {
        if companies.is_empty() {
            return Err(ErpError::Validation(
                "combine_entities_balance_sheet requires at least one company".into(),
            ));
        }
        let mut sheets = Vec::with_capacity(companies.len());
        for co in companies {
            sheets.push(self.balance_sheet_for_ledger(store, co, as_of, ledger)?);
        }
        combine_balance_sheets(&sheets, as_of, reporting_currency, fx)
    }
}
