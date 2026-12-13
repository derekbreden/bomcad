//! SAP HANA Universal Journal (`ACDOCA`), dual-ledger (`0L`/`2L`), open items (`FBL1N`/`FBL5N`),
//! `MIRO`/`WRX` GR/IR aging, Controlling P&L (`RCNTR`/`PRCTR`/`PS_POSID`/`ZZ_PRODUCT_LINE`),
//! dual-book fixed assets (`ANLA`/`ANLC`), and Material Ledger (`CKMLHD`/`CKMLCR`) analytics.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, CompanyCode, Currency, ErpError, ErpResult, EventStore,
    FxTable, JournalEntry, JournalLine,
};

use crate::consolidation::{ConsolidationReport, UnrealizedIcInventoryPosition};
use crate::gl::{resolve_functional_currency, sap_alpha_strip, FinanceEngine};
use crate::statements::TrialBalance;

fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
}

fn line_ksl_amounts(
    line: &JournalLine,
    posting_date: NaiveDate,
    as_of: NaiveDate,
    group_currency: Currency,
    fx_table: Option<&FxTable>,
) -> ErpResult<(Decimal, Decimal)> {
    if line.group_currency() == Some(group_currency)
        && (line.group_debit().is_some() || line.group_credit().is_some())
    {
        return Ok((
            line.group_debit().unwrap_or(Decimal::ZERO),
            line.group_credit().unwrap_or(Decimal::ZERO),
        ));
    }
    if line.functional_currency == group_currency {
        return Ok((line.functional_debit, line.functional_credit));
    }
    if let Some(fx) = fx_table {
        let rate = fx
            .rate(line.functional_currency, group_currency, posting_date)
            .or_else(|_| fx.rate(line.functional_currency, group_currency, as_of))?;
        return Ok((
            round_ccy(line.functional_debit * rate, group_currency),
            round_ccy(line.functional_credit * rate, group_currency),
        ));
    }
    Ok((Decimal::ZERO, Decimal::ZERO))
}

fn custom_tag<'a>(line: &'a JournalLine, keys: &[&str]) -> Option<&'a str> {
    let dims = line.dimensions.as_ref()?;
    for key in keys {
        if let Some(val) = dims.custom.get(*key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

// ============================================================================
// 1. Dual-Ledger Comparison (0L IFRS vs 2L US GAAP / HGB in HSL & KSL)
// ============================================================================

/// Per-account comparison row between leading ledger (`0L`) and parallel ledger (`2L`)
/// in both company functional currency (`HSL`) and group reporting currency (`KSL`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerAccountComparison {
    pub account: AccountCode,
    /// `ALPHA` leading-zero-stripped display code (e.g., `"113100"` for `"0000113100"`).
    pub account_display: String,
    pub name: String,
    pub account_type: AccountType,
    /// Signed net balance (`Dr - Cr`) in company currency (`HSL`) for leading ledger (`0L`).
    #[serde(with = "rust_decimal::serde::str")]
    pub leading_hsl: Decimal,
    /// Signed net balance (`Dr - Cr`) in company currency (`HSL`) for parallel ledger (`2L`).
    #[serde(with = "rust_decimal::serde::str")]
    pub parallel_hsl: Decimal,
    /// Exact `HSL` delta (`parallel_hsl - leading_hsl`).
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_hsl: Decimal,
    /// Signed net balance (`Dr - Cr`) in group currency (`KSL`) for leading ledger (`0L`).
    #[serde(with = "rust_decimal::serde::str")]
    pub leading_ksl: Decimal,
    /// Signed net balance (`Dr - Cr`) in group currency (`KSL`) for parallel ledger (`2L`).
    #[serde(with = "rust_decimal::serde::str")]
    pub parallel_ksl: Decimal,
    /// Exact `KSL` delta (`parallel_ksl - leading_ksl`).
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_ksl: Decimal,
    pub has_difference: bool,
}

/// Side-by-side comparison report across two SAP Universal Journal ledgers (default `0L` vs `2L`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerComparisonReport {
    pub company: CompanyCode,
    pub as_of: NaiveDate,
    pub leading_ledger: String,
    pub parallel_ledger: String,
    pub functional_currency: Currency,
    pub group_currency: Currency,
    pub leading_trial_balance: TrialBalance,
    pub parallel_trial_balance: TrialBalance,
    #[serde(with = "rust_decimal::serde::str")]
    pub leading_total_ksl_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub leading_total_ksl_credits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub parallel_total_ksl_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub parallel_total_ksl_credits: Decimal,
    pub leading_ksl_balanced: bool,
    pub parallel_ksl_balanced: bool,
    pub accounts: Vec<LedgerAccountComparison>,
    pub accounts_with_differences: usize,
}

impl LedgerComparisonReport {
    /// Finds a comparison row by exact code or `ALPHA`-stripped equivalent.
    pub fn account(&self, code: &str) -> Option<&LedgerAccountComparison> {
        if let Some(row) = self.accounts.iter().find(|r| r.account.as_str() == code) {
            return Some(row);
        }
        let target = sap_alpha_strip(code);
        self.accounts.iter().find(|r| r.account_display == target)
    }
}

/// Compares leading ledger `"0L"` (IFRS) vs parallel ledger `"2L"` (US GAAP / HGB) in company
/// currency (`HSL`) and group currency `USD` (`KSL`), proving zero double-counting and exact
/// per-account deltas.
pub fn compare_ledgers_0l_vs_2l(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    fx_table: Option<&FxTable>,
) -> ErpResult<LedgerComparisonReport> {
    compare_ledgers_0l_vs_2l_in_currency(engine, store, company, as_of, Currency::USD, fx_table)
}

/// Compares leading ledger `"0L"` vs parallel ledger `"2L"` in company currency (`HSL`) and an
/// explicit `group_currency` (`KSL`, e.g., `Currency::NOK`, `Currency::EUR`, `Currency::USD`).
pub fn compare_ledgers_0l_vs_2l_in_currency(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    group_currency: Currency,
    fx_table: Option<&FxTable>,
) -> ErpResult<LedgerComparisonReport> {
    compare_ledgers(
        engine,
        store,
        company,
        as_of,
        "0L",
        "2L",
        group_currency,
        fx_table,
    )
}

/// Consolidates multiple legal entities for `ledger` into an explicit `group_currency`
/// (e.g. `NOK`, `EUR`, `USD`) derived from SAP `FINSC_LEDGER`/`T000.MWAER`.
#[allow(clippy::too_many_arguments)]
pub fn consolidate_group_for_ledger_in_currency(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    companies: &[CompanyCode],
    group_currency: Currency,
    fx_table: &FxTable,
    from: NaiveDate,
    to: NaiveDate,
    ledger: &str,
) -> ErpResult<ConsolidationReport> {
    engine.consolidate_group_for_ledger(
        store,
        companies,
        group_currency,
        fx_table,
        from,
        to,
        ledger,
    )
}

/// Consolidates multiple legal entities for `ledger` into `group_currency` with explicit unsold
/// intercompany inventory profit elimination.
#[allow(clippy::too_many_arguments)]
pub fn consolidate_group_for_ledger_with_ic_inventory_in_currency(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    companies: &[CompanyCode],
    group_currency: Currency,
    fx_table: &FxTable,
    from: NaiveDate,
    to: NaiveDate,
    ledger: &str,
    positions: &[UnrealizedIcInventoryPosition],
) -> ErpResult<ConsolidationReport> {
    engine.consolidate_group_for_ledger_with_ic_inventory(
        store,
        companies,
        group_currency,
        fx_table,
        from,
        to,
        ledger,
        positions,
    )
}

/// Generic dual-ledger comparison between `leading_ledger` and `parallel_ledger` in `HSL` and
/// `group_currency` (`KSL`).
#[allow(clippy::too_many_arguments)]
pub fn compare_ledgers(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    leading_ledger: &str,
    parallel_ledger: &str,
    group_currency: Currency,
    fx_table: Option<&FxTable>,
) -> ErpResult<LedgerComparisonReport> {
    let leading_tb = engine.trial_balance_for_ledger(store, company, as_of, leading_ledger)?;
    let parallel_tb = engine.trial_balance_for_ledger(store, company, as_of, parallel_ledger)?;
    let functional_currency = leading_tb.functional_currency;

    let accumulate_ksl = |ledger: &str| -> ErpResult<(
        BTreeMap<AccountCode, Decimal>,
        Decimal,
        Decimal,
    )> {
        let entries = engine.load_journal_entries_for_ledger(store, company, ledger)?;
        let mut by_acct: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        let mut tot_dr = Decimal::ZERO;
        let mut tot_cr = Decimal::ZERO;
        for entry in entries.into_iter().filter(|e| e.posting_date <= as_of) {
            for line in &entry.lines {
                let (kdr, kcr) = line_ksl_amounts(
                    line,
                    entry.posting_date,
                    as_of,
                    group_currency,
                    fx_table,
                )?;
                tot_dr += kdr;
                tot_cr += kcr;
                *by_acct.entry(line.account.clone()).or_insert(Decimal::ZERO) += kdr - kcr;
            }
        }
        Ok((by_acct, tot_dr, tot_cr))
    };

    let (lead_ksl, lead_ksl_dr, lead_ksl_cr) = accumulate_ksl(leading_ledger)?;
    let (par_ksl, par_ksl_dr, par_ksl_cr) = accumulate_ksl(parallel_ledger)?;

    let mut lead_hsl: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for line in &leading_tb.lines {
        lead_hsl.insert(line.account.clone(), line.total_debit - line.total_credit);
    }
    let mut par_hsl: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for line in &parallel_tb.lines {
        par_hsl.insert(line.account.clone(), line.total_debit - line.total_credit);
    }

    let mut all_accounts: BTreeSet<AccountCode> = BTreeSet::new();
    all_accounts.extend(lead_hsl.keys().cloned());
    all_accounts.extend(par_hsl.keys().cloned());
    all_accounts.extend(lead_ksl.keys().cloned());
    all_accounts.extend(par_ksl.keys().cloned());

    let mut accounts = Vec::with_capacity(all_accounts.len());
    let mut accounts_with_differences = 0usize;

    for acct in all_accounts {
        let lh = lead_hsl.get(&acct).copied().unwrap_or(Decimal::ZERO);
        let ph = par_hsl.get(&acct).copied().unwrap_or(Decimal::ZERO);
        let dh = ph - lh;
        let lk = lead_ksl.get(&acct).copied().unwrap_or(Decimal::ZERO);
        let pk = par_ksl.get(&acct).copied().unwrap_or(Decimal::ZERO);
        let dk = pk - lk;
        let has_difference = !dh.is_zero() || !dk.is_zero();
        if has_difference {
            accounts_with_differences += 1;
        }
        accounts.push(LedgerAccountComparison {
            account_display: sap_alpha_strip(acct.as_str()).to_string(),
            name: engine.coa().name_or_code(&acct),
            account_type: engine.coa().classify(&acct),
            account: acct,
            leading_hsl: lh,
            parallel_hsl: ph,
            delta_hsl: dh,
            leading_ksl: lk,
            parallel_ksl: pk,
            delta_ksl: dk,
            has_difference,
        });
    }

    Ok(LedgerComparisonReport {
        company: company.clone(),
        as_of,
        leading_ledger: leading_ledger.to_string(),
        parallel_ledger: parallel_ledger.to_string(),
        functional_currency,
        group_currency,
        leading_trial_balance: leading_tb,
        parallel_trial_balance: parallel_tb,
        leading_total_ksl_debits: lead_ksl_dr,
        leading_total_ksl_credits: lead_ksl_cr,
        parallel_total_ksl_debits: par_ksl_dr,
        parallel_total_ksl_credits: par_ksl_cr,
        leading_ksl_balanced: lead_ksl_dr == lead_ksl_cr,
        parallel_ksl_balanced: par_ksl_dr == par_ksl_cr,
        accounts,
        accounts_with_differences,
    })
}

// ============================================================================
// 2. Open-Item Subledger Analytics (FBL1N AP / FBL5N AR via AUGBL/AUGDT/REBZG)
// ============================================================================

/// Subledger side inspected by [`build_open_items_report`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SapOpenItemKind {
    /// Accounts Payable (`FBL1N` — `2100`/`2300`, Credit-positive).
    Ap,
    /// Accounts Receivable (`FBL5N` — `1200`/`1250`, Debit-positive).
    Ar,
}

/// Lifecycle state reconstructed from `ACDOCA` `AUGBL` / `AUGDT` / `REBZG`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenItemStatus {
    /// Uncleared open line with no `AUGBL` clearing document and no `REBZG` residual parent.
    Open,
    /// Cleared line carrying `AUGBL` (with `AUGDT <= as_of`).
    Cleared,
    /// Open residual / partial-settlement item carrying `REBZG` and no clearing document.
    Residual,
}

/// Individual AP/AR open, cleared, or residual line reconstructed from `ACDOCA`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItemEntry {
    pub entry_id: String,
    pub document_number: String,
    pub line_item: String,
    pub posting_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_type: Option<String>,
    pub account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party_id: Option<String>,
    pub status: OpenItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearing_doc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearing_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual_ref: Option<String>,
    pub tx_currency: Currency,
    /// Signed transaction currency amount (`WSL`: `Cr - Dr` for AP, `Dr - Cr` for AR).
    #[serde(with = "rust_decimal::serde::str")]
    pub tx_amount: Decimal,
    pub functional_currency: Currency,
    /// Signed company functional currency amount (`HSL`: `Cr - Dr` for AP, `Dr - Cr` for AR).
    #[serde(with = "rust_decimal::serde::str")]
    pub functional_amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_currency: Option<Currency>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub group_amount: Option<Decimal>,
    pub days_open: i64,
    pub memo: String,
}

/// Realized FX gain/loss detected on a clearing/settlement document (`6100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettlementFxEntry {
    pub entry_id: String,
    pub document_number: String,
    pub posting_date: NaiveDate,
    pub functional_currency: Currency,
    /// Positive = realized FX loss (`Dr - Cr` on `6100`); negative = realized FX gain.
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_fx_loss: Decimal,
    /// Positive = realized FX gain (`Cr - Dr` on `6100`); negative = realized FX loss.
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_fx_gain_loss: Decimal,
    pub memo: String,
}

/// Reconstructed `FBL1N`/`FBL5N` open-item report tied to the `ACDOCA` GL control balance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItemReport {
    pub company: CompanyCode,
    pub ledger: String,
    pub kind: SapOpenItemKind,
    pub as_of: NaiveDate,
    pub functional_currency: Currency,
    pub items: Vec<OpenItemEntry>,
    pub cleared_count: usize,
    pub open_count: usize,
    pub residual_count: usize,
    /// Net sum of all `Open` and `Residual` items in functional currency (`HSL`).
    #[serde(with = "rust_decimal::serde::str")]
    pub total_open_functional: Decimal,
    /// Sum of `Residual` items in functional currency (`HSL`).
    #[serde(with = "rust_decimal::serde::str")]
    pub total_residual_functional: Decimal,
    /// Net open + residual totals grouped by transaction currency (`WSL`).
    pub total_open_by_tx_currency: BTreeMap<Currency, Decimal>,
    /// Settlement documents carrying realized FX gain/loss (`6100`).
    pub settlement_fx: Vec<SettlementFxEntry>,
    /// Total realized FX loss (`Dr - Cr` on `6100` across settlements; positive = loss).
    #[serde(with = "rust_decimal::serde::str")]
    pub total_realized_fx_loss_functional: Decimal,
    /// Total realized FX gain/(loss) (`Cr - Dr` on `6100`; negative = loss).
    #[serde(with = "rust_decimal::serde::str")]
    pub total_realized_fx_gain_loss_functional: Decimal,
    /// GL control balance in `HSL` from `ACDOCA` as of `as_of`.
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_control_balance_functional: Decimal,
    /// `total_open_functional - gl_control_balance_functional` (`0` when fully reconciled).
    #[serde(with = "rust_decimal::serde::str")]
    pub reconciliation_delta: Decimal,
    pub reconciles_to_gl: bool,
}

impl OpenItemReport {
    pub fn open_and_residual_items(&self) -> Vec<&OpenItemEntry> {
        self.items
            .iter()
            .filter(|i| i.status != OpenItemStatus::Cleared)
            .collect()
    }

    pub fn residual_items(&self) -> Vec<&OpenItemEntry> {
        self.items
            .iter()
            .filter(|i| i.status == OpenItemStatus::Residual)
            .collect()
    }

    pub fn cleared_items(&self) -> Vec<&OpenItemEntry> {
        self.items
            .iter()
            .filter(|i| i.status == OpenItemStatus::Cleared)
            .collect()
    }
}

/// Dynamic AP/AR reconciliation account filter populated from SAP `SKB1.MITKZ` (`D` = AR,
/// `K` = AP) and `KNB1`/`LFB1.AKONT` (e.g. SKR04 `1400`/`1600` or NS4102 `1500`/`2400`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconAccountFilter {
    pub ar_accounts: BTreeSet<AccountCode>,
    pub ap_accounts: BTreeSet<AccountCode>,
}

impl Default for ReconAccountFilter {
    fn default() -> Self {
        let mut ar_accounts = BTreeSet::new();
        ar_accounts.insert(AccountCode::from(accounts::ACCOUNTS_RECEIVABLE));
        ar_accounts.insert(AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE));
        let mut ap_accounts = BTreeSet::new();
        ap_accounts.insert(AccountCode::from(accounts::ACCOUNTS_PAYABLE));
        ap_accounts.insert(AccountCode::from(accounts::INTERCOMPANY_PAYABLE));
        Self {
            ar_accounts,
            ap_accounts,
        }
    }
}

impl ReconAccountFilter {
    pub fn empty() -> Self {
        Self {
            ar_accounts: BTreeSet::new(),
            ap_accounts: BTreeSet::new(),
        }
    }

    pub fn with_ar_accounts(
        mut self,
        codes: impl IntoIterator<Item = impl Into<AccountCode>>,
    ) -> Self {
        for c in codes {
            self.ar_accounts.insert(c.into());
        }
        self
    }

    pub fn with_ap_accounts(
        mut self,
        codes: impl IntoIterator<Item = impl Into<AccountCode>>,
    ) -> Self {
        for c in codes {
            self.ap_accounts.insert(c.into());
        }
        self
    }

    /// Builds a [`ReconAccountFilter`] from SAP `SKB1` `(saknr, mitkz)` rows (`"D"` -> AR, `"K"` -> AP).
    pub fn from_skb1_mitkz<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut filter = Self::empty();
        for (saknr, mitkz) in rows {
            let trimmed = saknr.trim();
            if trimmed.is_empty() {
                continue;
            }
            match mitkz.trim().to_ascii_uppercase().as_str() {
                "D" => {
                    filter.ar_accounts.insert(AccountCode::new(trimmed));
                }
                "K" => {
                    filter.ap_accounts.insert(AccountCode::new(trimmed));
                }
                _ => {}
            }
        }
        filter
    }

    /// Returns `true` if `account` matches this filter for `kind` (exact or `ALPHA`-stripped).
    pub fn matches_account(&self, account: &AccountCode, kind: SapOpenItemKind) -> bool {
        let target_set = match kind {
            SapOpenItemKind::Ap => &self.ap_accounts,
            SapOpenItemKind::Ar => &self.ar_accounts,
        };
        if target_set.is_empty() {
            return false;
        }
        if target_set.contains(account) {
            return true;
        }
        let stripped = sap_alpha_strip(account.as_str());
        target_set
            .iter()
            .any(|c| sap_alpha_strip(c.as_str()) == stripped)
    }
}

fn matches_open_item_account(
    engine: &FinanceEngine,
    account: &AccountCode,
    kind: SapOpenItemKind,
    recon_filter: Option<&ReconAccountFilter>,
) -> bool {
    if let Some(filter) = recon_filter {
        let has_explicit = match kind {
            SapOpenItemKind::Ap => !filter.ap_accounts.is_empty(),
            SapOpenItemKind::Ar => !filter.ar_accounts.is_empty(),
        };
        if has_explicit {
            return filter.matches_account(account, kind);
        }
    }
    let stripped = sap_alpha_strip(account.as_str());
    let fsv = engine.coa().fsv_node(account).map(|s| s.to_ascii_lowercase());
    match kind {
        SapOpenItemKind::Ap => {
            matches!(
                stripped,
                accounts::ACCOUNTS_PAYABLE | accounts::INTERCOMPANY_PAYABLE
            ) || matches!(fsv.as_deref(), Some("ap" | "payable" | "ic_ap"))
        }
        SapOpenItemKind::Ar => {
            matches!(
                stripped,
                accounts::ACCOUNTS_RECEIVABLE | accounts::INTERCOMPANY_RECEIVABLE
            ) || matches!(fsv.as_deref(), Some("ar" | "receivable" | "ic_ar"))
        }
    }
}

/// Reconstructs AP (`FBL1N`) `Cleared`, `Open`, and `Residual` items + realized FX settlement
/// deltas from `ACDOCA` `AUGBL`/`AUGDT`/`REBZG` on `ledger` as of `as_of`.
pub fn build_open_items_fbl1n(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
) -> ErpResult<OpenItemReport> {
    build_open_items_report_with_recon(engine, store, company, as_of, ledger, SapOpenItemKind::Ap, None)
}

/// Reconstructs AP (`FBL1N`) open items using explicit dynamic `SKB1.MITKZ` / `LFB1.AKONT`
/// reconciliation accounts (`recon_filter`).
pub fn build_open_items_fbl1n_with_recon(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
    recon_filter: &ReconAccountFilter,
) -> ErpResult<OpenItemReport> {
    build_open_items_report_with_recon(
        engine,
        store,
        company,
        as_of,
        ledger,
        SapOpenItemKind::Ap,
        Some(recon_filter),
    )
}

/// Reconstructs AR (`FBL5N`) `Cleared`, `Open`, and `Residual` items + realized FX settlement
/// deltas from `ACDOCA` `AUGBL`/`AUGDT`/`REBZG` on `ledger` as of `as_of`.
pub fn build_open_items_fbl5n(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
) -> ErpResult<OpenItemReport> {
    build_open_items_report_with_recon(engine, store, company, as_of, ledger, SapOpenItemKind::Ar, None)
}

/// Reconstructs AR (`FBL5N`) open items using explicit dynamic `SKB1.MITKZ` / `KNB1.AKONT`
/// reconciliation accounts (`recon_filter`).
pub fn build_open_items_fbl5n_with_recon(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
    recon_filter: &ReconAccountFilter,
) -> ErpResult<OpenItemReport> {
    build_open_items_report_with_recon(
        engine,
        store,
        company,
        as_of,
        ledger,
        SapOpenItemKind::Ar,
        Some(recon_filter),
    )
}

/// Generic `ACDOCA` open-item reconstruction engine backing [`build_open_items_fbl1n`] and
/// [`build_open_items_fbl5n`].
pub fn build_open_items_report(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
    kind: SapOpenItemKind,
) -> ErpResult<OpenItemReport> {
    build_open_items_report_with_recon(engine, store, company, as_of, ledger, kind, None)
}

/// Generic `ACDOCA` open-item reconstruction engine with optional dynamic [`ReconAccountFilter`].
pub fn build_open_items_report_with_recon(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
    kind: SapOpenItemKind,
    recon_filter: Option<&ReconAccountFilter>,
) -> ErpResult<OpenItemReport> {
    let entries = engine.load_journal_entries_for_ledger(store, company, ledger)?;
    let filtered: Vec<JournalEntry> = entries
        .into_iter()
        .filter(|e| e.posting_date <= as_of)
        .collect();
    let functional_currency = if filtered.is_empty() {
        let all = engine.load_journal_entries(store, company)?;
        resolve_functional_currency(company, &all)?
    } else {
        resolve_functional_currency(company, &filtered)?
    };

    let mut items = Vec::new();
    let mut cleared_docs_seen: BTreeSet<String> = BTreeSet::new();
    let mut gl_control_balance_functional = Decimal::ZERO;

    for entry in &filtered {
        let doc_num_fallback = entry.id.as_str();
        for (idx, line) in entry.lines.iter().enumerate() {
            if !matches_open_item_account(engine, &line.account, kind, recon_filter) {
                continue;
            }
            let (tx_amount, fn_amount, grp_amount) = match kind {
                SapOpenItemKind::Ap => {
                    let tx = line.credit - line.debit;
                    let func = line.functional_credit - line.functional_debit;
                    let grp = if line.group_debit().is_some() || line.group_credit().is_some() {
                        Some(
                            line.group_credit().unwrap_or(Decimal::ZERO)
                                - line.group_debit().unwrap_or(Decimal::ZERO),
                        )
                    } else {
                        None
                    };
                    (tx, func, grp)
                }
                SapOpenItemKind::Ar => {
                    let tx = line.debit - line.credit;
                    let func = line.functional_debit - line.functional_credit;
                    let grp = if line.group_debit().is_some() || line.group_credit().is_some() {
                        Some(
                            line.group_debit().unwrap_or(Decimal::ZERO)
                                - line.group_credit().unwrap_or(Decimal::ZERO),
                        )
                    } else {
                        None
                    };
                    (tx, func, grp)
                }
            };
            gl_control_balance_functional += fn_amount;

            let clearing_doc = line
                .clearing_doc()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let clearing_date = line.clearing_date();
            let residual_ref = line
                .residual_ref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let is_cleared = clearing_doc.is_some()
                && clearing_date.map(|d| d <= as_of).unwrap_or(true);
            let status = if is_cleared {
                if let Some(ref cdoc) = clearing_doc {
                    cleared_docs_seen.insert(cdoc.clone());
                }
                OpenItemStatus::Cleared
            } else if residual_ref.is_some() {
                OpenItemStatus::Residual
            } else {
                OpenItemStatus::Open
            };

            let end_ref_date = if status == OpenItemStatus::Cleared {
                clearing_date.unwrap_or(as_of)
            } else {
                as_of
            };
            let days_open = (end_ref_date - entry.posting_date).num_days().max(0);
            let document_number = custom_tag(line, &["BELNR", "belnr"])
                .unwrap_or(doc_num_fallback)
                .to_string();
            let line_item = custom_tag(line, &["DOCLN", "docln", "BUZEI", "buzei", "line_no"])
                .map(str::to_string)
                .unwrap_or_else(|| format!("{:06}", idx + 1));
            let party_id = match kind {
                SapOpenItemKind::Ap => custom_tag(line, &["LIFNR", "lifnr", "vendor", "party_id"])
                    .map(str::to_string)
                    .or_else(|| line.partner_company.as_ref().map(|c| c.to_string())),
                SapOpenItemKind::Ar => custom_tag(line, &["KUNNR", "kunnr", "customer", "party_id"])
                    .map(str::to_string)
                    .or_else(|| line.partner_company.as_ref().map(|c| c.to_string())),
            };

            items.push(OpenItemEntry {
                entry_id: entry.id.clone(),
                document_number,
                line_item,
                posting_date: entry.posting_date,
                doc_type: line.doc_type().map(str::to_string),
                account: line.account.clone(),
                party_id,
                status,
                clearing_doc: if is_cleared { clearing_doc } else { None },
                clearing_date: if is_cleared { clearing_date } else { None },
                residual_ref,
                tx_currency: line.currency,
                tx_amount,
                functional_currency: line.functional_currency,
                functional_amount: fn_amount,
                group_currency: line.group_currency(),
                group_amount: grp_amount,
                days_open,
                memo: line.memo.clone(),
            });
        }
    }

    // Collect realized FX gain/loss (6100) posted on settlement/clearing documents.
    let mut settlement_fx = Vec::new();
    let mut total_realized_fx_loss_functional = Decimal::ZERO;
    for entry in &filtered {
        let touches_kind = entry
            .lines
            .iter()
            .any(|l| matches_open_item_account(engine, &l.account, kind, recon_filter));
        let entry_doc_num = entry
            .lines
            .iter()
            .find_map(|l| custom_tag(l, &["BELNR", "belnr"]))
            .unwrap_or(entry.id.as_str());
        let is_clearing_entry = touches_kind
            || cleared_docs_seen.contains(entry_doc_num)
            || cleared_docs_seen.contains(entry.id.as_str());
        if !is_clearing_entry {
            continue;
        }
        for line in &entry.lines {
            let stripped = sap_alpha_strip(line.account.as_str());
            let is_fx_realized = stripped == accounts::FX_REALIZED_GAIN_LOSS
                || engine
                    .coa()
                    .fsv_node(&line.account)
                    .is_some_and(|n| n.eq_ignore_ascii_case("fx_realized"));
            if !is_fx_realized {
                continue;
            }
            let fx_loss = line.functional_debit - line.functional_credit;
            if fx_loss.is_zero() {
                continue;
            }
            total_realized_fx_loss_functional += fx_loss;
            settlement_fx.push(SettlementFxEntry {
                entry_id: entry.id.clone(),
                document_number: custom_tag(line, &["BELNR", "belnr"])
                    .unwrap_or(entry_doc_num)
                    .to_string(),
                posting_date: entry.posting_date,
                functional_currency: line.functional_currency,
                realized_fx_loss: fx_loss,
                realized_fx_gain_loss: -fx_loss,
                memo: line.memo.clone(),
            });
        }
    }

    let mut cleared_count = 0usize;
    let mut open_count = 0usize;
    let mut residual_count = 0usize;
    let mut total_open_functional = Decimal::ZERO;
    let mut total_residual_functional = Decimal::ZERO;
    let mut total_open_by_tx_currency: BTreeMap<Currency, Decimal> = BTreeMap::new();

    for item in &items {
        match item.status {
            OpenItemStatus::Cleared => cleared_count += 1,
            OpenItemStatus::Open => {
                open_count += 1;
                total_open_functional += item.functional_amount;
                *total_open_by_tx_currency
                    .entry(item.tx_currency)
                    .or_insert(Decimal::ZERO) += item.tx_amount;
            }
            OpenItemStatus::Residual => {
                residual_count += 1;
                total_open_functional += item.functional_amount;
                total_residual_functional += item.functional_amount;
                *total_open_by_tx_currency
                    .entry(item.tx_currency)
                    .or_insert(Decimal::ZERO) += item.tx_amount;
            }
        }
    }
    total_open_by_tx_currency.retain(|_, v| !v.is_zero());

    let reconciliation_delta = total_open_functional - gl_control_balance_functional;
    Ok(OpenItemReport {
        company: company.clone(),
        ledger: ledger.to_string(),
        kind,
        as_of,
        functional_currency,
        items,
        cleared_count,
        open_count,
        residual_count,
        total_open_functional,
        total_residual_functional,
        total_open_by_tx_currency,
        settlement_fx,
        total_realized_fx_loss_functional,
        total_realized_fx_gain_loss_functional: -total_realized_fx_loss_functional,
        gl_control_balance_functional,
        reconciliation_delta,
        reconciles_to_gl: reconciliation_delta.is_zero(),
    })
}

// ============================================================================
// 3. MIRO Blocked Invoices (RBKP/RSEG SPGRP/SPGRM) & WRX GR/IR Aging (2110)
// ============================================================================

/// SAP `RBKP` Logistics Invoice Verification (`MIRO`) header record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapRbkpHeader {
    /// Invoice document number (`BELNR`, e.g. `"5105610402"`).
    pub belnr: String,
    /// Fiscal year (`GJAHR`).
    pub gjahr: i32,
    /// Company code (`BUKRS`).
    pub bukrs: CompanyCode,
    /// Vendor (`LIFNR`).
    pub lifnr: String,
    #[serde(default)]
    pub vendor_name: String,
    /// Posting date (`BUDAT`).
    pub budat: NaiveDate,
    /// Document date (`BLDAT`).
    pub bldat: NaiveDate,
    /// Currency (`WAERS`).
    pub waers: Currency,
    /// Gross invoice amount (`RMWWR`).
    #[serde(with = "rust_decimal::serde::str")]
    pub rmwwr: Decimal,
    /// Invoice status (`RBSTAT`, e.g. `"5"` = Posted).
    #[serde(default)]
    pub rbstat: String,
    /// Payment block key (`ZLSPR`, e.g. `"R"` = Invoice verification block).
    #[serde(default)]
    pub zlspr: String,
    /// Vendor invoice reference (`XBLNR`).
    #[serde(default)]
    pub xblnr: String,
}

/// SAP `RSEG` Logistics Invoice Verification (`MIRO`) item record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapRsegLine {
    pub belnr: String,
    pub gjahr: i32,
    /// Invoice item (`BUZEI`, e.g. `"0001"`).
    pub buzei: String,
    /// PO number (`EBELN`).
    pub ebeln: String,
    /// PO item (`EBELP`).
    pub ebelp: String,
    #[serde(default)]
    pub matnr: String,
    #[serde(default)]
    pub werks: String,
    /// Invoiced quantity (`MENGE`).
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    /// Invoiced net line amount (`WRBTR`).
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_amount: Decimal,
    /// PO unit price (`EKPO.NETPR / PEINH`) for price-variance math.
    #[serde(with = "rust_decimal::serde::str")]
    pub po_unit_price: Decimal,
    /// Net goods-received quantity (`EKBE` 101 - 122) for qty-variance math.
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_received_qty: Decimal,
    /// Blocking reason: Price (`SPGRP = 'X'`).
    #[serde(default)]
    pub spgrp: bool,
    /// Blocking reason: Quantity (`SPGRM = 'X'`).
    #[serde(default)]
    pub spgrm: bool,
    /// Blocking reason: Date (`SPGRT = 'X'`).
    #[serde(default)]
    pub spgrt: bool,
    /// Blocking reason: Quality (`SPGRQ = 'X'`).
    #[serde(default)]
    pub spgrq: bool,
    /// Blocking reason: Manual (`SPGRS` / `SPGRG`).
    #[serde(default)]
    pub spgr_manual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MiroBlockReason {
    /// `RSEG.SPGRP = 'X'` (Price variance exceeds tolerance).
    PriceSpgrp,
    /// `RSEG.SPGRM = 'X'` (Quantity billed exceeds goods received).
    QuantitySpgrm,
    /// `RSEG.SPGRT = 'X'` (Schedule date variance).
    DateSpgrt,
    /// `RSEG.SPGRQ = 'X'` (Quality inspection hold).
    QualitySpgrq,
    /// Manual payment/invoice block (`ZLSPR`/`SPGRS`).
    ManualBlock,
}

/// Analyzed `RSEG` invoice verification line with exact 3-way price & quantity variance math.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiroBlockedLine {
    pub buzei: String,
    pub ebeln: String,
    pub ebelp: String,
    pub matnr: String,
    pub werks: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_variance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub po_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub po_expected_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_variance_amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_variance_pct: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_variance_value: Decimal,
    pub spgrp: bool,
    pub spgrm: bool,
    pub spgrt: bool,
    pub spgrq: bool,
    pub spgr_manual: bool,
    pub block_reasons: Vec<MiroBlockReason>,
    pub is_blocked: bool,
}

/// Analyzed `MRBR` blocked logistics invoice (`RBKP` + `RSEG`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiroBlockedInvoice {
    pub belnr: String,
    pub gjahr: i32,
    pub bukrs: CompanyCode,
    pub lifnr: String,
    pub vendor_name: String,
    pub budat: NaiveDate,
    pub bldat: NaiveDate,
    pub waers: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub rmwwr: Decimal,
    pub rbstat: String,
    pub zlspr: String,
    pub xblnr: String,
    pub is_payment_blocked: bool,
    pub has_price_block: bool,
    pub has_qty_block: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_price_variance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_qty_variance: Decimal,
    pub lines: Vec<MiroBlockedLine>,
}

/// Evaluates `RBKP`/`RSEG` `MIRO` invoices and returns all blocked invoices with exact `SPGRP`
/// price variance (`amount` & `%`) and `SPGRM` quantity variance math.
pub fn analyze_miro_blocks(
    headers: &[SapRbkpHeader],
    lines: &[SapRsegLine],
) -> Vec<MiroBlockedInvoice> {
    let mut lines_by_doc: BTreeMap<(&str, i32), Vec<&SapRsegLine>> = BTreeMap::new();
    for line in lines {
        lines_by_doc
            .entry((line.belnr.as_str(), line.gjahr))
            .or_default()
            .push(line);
    }

    let mut out = Vec::new();
    for hdr in headers {
        let mut raw_lines = lines_by_doc
            .get(&(hdr.belnr.as_str(), hdr.gjahr))
            .cloned()
            .unwrap_or_default();
        raw_lines.sort_by(|a, b| a.buzei.cmp(&b.buzei));

        let mut analyzed_lines = Vec::with_capacity(raw_lines.len());
        let mut total_price_variance = Decimal::ZERO;
        let mut total_qty_variance = Decimal::ZERO;

        for rl in raw_lines {
            let invoiced_unit_price = if rl.invoiced_qty > Decimal::ZERO {
                (rl.invoiced_amount / rl.invoiced_qty)
                    .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            } else {
                Decimal::ZERO
            };
            let po_expected_amount = round_ccy(rl.invoiced_qty * rl.po_unit_price, hdr.waers);
            let price_variance_amount =
                round_ccy(rl.invoiced_amount - po_expected_amount, hdr.waers);
            let price_variance_pct = if rl.po_unit_price > Decimal::ZERO {
                Some(
                    ((invoiced_unit_price - rl.po_unit_price) / rl.po_unit_price
                        * Decimal::from(100))
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
                )
            } else {
                None
            };
            let qty_variance = rl.invoiced_qty - rl.gr_received_qty;
            let qty_variance_value = round_ccy(qty_variance * rl.po_unit_price, hdr.waers);

            let mut block_reasons = Vec::new();
            if rl.spgrp {
                block_reasons.push(MiroBlockReason::PriceSpgrp);
            }
            if rl.spgrm {
                block_reasons.push(MiroBlockReason::QuantitySpgrm);
            }
            if rl.spgrt {
                block_reasons.push(MiroBlockReason::DateSpgrt);
            }
            if rl.spgrq {
                block_reasons.push(MiroBlockReason::QualitySpgrq);
            }
            if rl.spgr_manual {
                block_reasons.push(MiroBlockReason::ManualBlock);
            }
            let is_blocked = !block_reasons.is_empty();
            total_price_variance += price_variance_amount;
            total_qty_variance += qty_variance;

            analyzed_lines.push(MiroBlockedLine {
                buzei: rl.buzei.clone(),
                ebeln: rl.ebeln.clone(),
                ebelp: rl.ebelp.clone(),
                matnr: rl.matnr.clone(),
                werks: rl.werks.clone(),
                invoiced_qty: rl.invoiced_qty,
                gr_received_qty: rl.gr_received_qty,
                qty_variance,
                invoiced_unit_price,
                po_unit_price: rl.po_unit_price,
                invoiced_amount: rl.invoiced_amount,
                po_expected_amount,
                price_variance_amount,
                price_variance_pct,
                qty_variance_value,
                spgrp: rl.spgrp,
                spgrm: rl.spgrm,
                spgrt: rl.spgrt,
                spgrq: rl.spgrq,
                spgr_manual: rl.spgr_manual,
                block_reasons,
                is_blocked,
            });
        }

        let has_price_block = analyzed_lines.iter().any(|l| l.spgrp);
        let has_qty_block = analyzed_lines.iter().any(|l| l.spgrm);
        let is_payment_blocked =
            !hdr.zlspr.trim().is_empty() || analyzed_lines.iter().any(|l| l.is_blocked);

        if is_payment_blocked {
            out.push(MiroBlockedInvoice {
                belnr: hdr.belnr.clone(),
                gjahr: hdr.gjahr,
                bukrs: hdr.bukrs.clone(),
                lifnr: hdr.lifnr.clone(),
                vendor_name: hdr.vendor_name.clone(),
                budat: hdr.budat,
                bldat: hdr.bldat,
                waers: hdr.waers,
                rmwwr: hdr.rmwwr,
                rbstat: hdr.rbstat.clone(),
                zlspr: hdr.zlspr.clone(),
                xblnr: hdr.xblnr.clone(),
                is_payment_blocked,
                has_price_block,
                has_qty_block,
                total_price_variance,
                total_qty_variance,
                lines: analyzed_lines,
            });
        }
    }

    out.sort_by(|a, b| {
        a.bukrs
            .cmp(&b.bukrs)
            .then_with(|| a.budat.cmp(&b.budat))
            .then_with(|| a.belnr.cmp(&b.belnr))
    });
    out
}

/// GR/IR aging bucket (`F.13` / `MR11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrIrAgingBucket {
    Days0To30,
    Days31To60,
    Days61To90,
    Days90Plus,
}

/// Open GR/IR (`2110` / `WRX`) clearing balance grouped by `(EBELN, EBELP)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrIrPoLineAging {
    pub ebeln: String,
    pub ebelp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<String>,
    /// Cumulative GR credits (`Cr` on `2110`).
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_credits: Decimal,
    /// Cumulative IR debits (`Dr` on `2110`).
    #[serde(with = "rust_decimal::serde::str")]
    pub ir_debits: Decimal,
    /// Net credit-positive balance (`gr_credits - ir_debits`; positive = GRNI, negative = IR > GR).
    #[serde(with = "rust_decimal::serde::str")]
    pub net_balance: Decimal,
    pub earliest_posting_date: NaiveDate,
    pub latest_posting_date: NaiveDate,
    pub age_days: i64,
    pub bucket: GrIrAgingBucket,
    /// `true` when `age_days > 90` (candidate for SAP `MR11` GR/IR maintenance write-off).
    pub requires_mr11_review: bool,
    pub line_count: usize,
}

/// PO-level `WRX` GR/IR Clearing (`2110`) aging report reconciled strictly against `ACDOCA`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrIrAgingReport {
    pub company: CompanyCode,
    pub ledger: String,
    pub as_of: NaiveDate,
    pub functional_currency: Currency,
    pub open_po_lines: Vec<GrIrPoLineAging>,
    pub cleared_po_line_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub bucket_0_30: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bucket_31_60: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bucket_61_90: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bucket_90_plus: Decimal,
    pub stale_90_plus_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_balance: Decimal,
    /// `ACDOCA` GL `2110` (`Cr - Dr`) balance as of `as_of`.
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_2110_balance: Decimal,
    /// `total_net_balance - gl_2110_balance` (`0.00` when reconciled).
    #[serde(with = "rust_decimal::serde::str")]
    pub reconciliation_delta: Decimal,
    pub reconciles_to_gl: bool,
}

fn is_wrx_gr_ir_line(engine: &FinanceEngine, line: &JournalLine) -> bool {
    sap_alpha_strip(line.account.as_str()) == accounts::GR_IR_CLEARING
        || line
            .tx_key()
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("WRX"))
        || engine
            .coa()
            .fsv_node(&line.account)
            .is_some_and(|n| n.eq_ignore_ascii_case("gr_ir") || n.eq_ignore_ascii_case("wrx"))
}

/// Builds the PO-level `(EBELN, EBELP)` `WRX` GR/IR aging schedule across `0–30 / 31–60 / 61–90 /
/// 90+` days and reconciles it strictly (`Δ = 0.00`) to `ACDOCA` GL `2110`.
pub fn build_wrx_gr_ir_aging(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    as_of: NaiveDate,
    ledger: &str,
) -> ErpResult<GrIrAgingReport> {
    let entries = engine.load_journal_entries_for_ledger(store, company, ledger)?;
    let filtered: Vec<JournalEntry> = entries
        .into_iter()
        .filter(|e| e.posting_date <= as_of)
        .collect();
    let functional_currency = if filtered.is_empty() {
        let all = engine.load_journal_entries(store, company)?;
        resolve_functional_currency(company, &all)?
    } else {
        resolve_functional_currency(company, &filtered)?
    };

    #[derive(Default)]
    struct PoAgg {
        gr_credits: Decimal,
        ir_debits: Decimal,
        earliest_date: Option<NaiveDate>,
        latest_date: Option<NaiveDate>,
        vendor_id: Option<String>,
        part_id: Option<String>,
        line_count: usize,
    }

    let mut by_po: BTreeMap<(String, String), PoAgg> = BTreeMap::new();
    let mut gl_2110_balance = Decimal::ZERO;

    for entry in &filtered {
        for line in &entry.lines {
            if !is_wrx_gr_ir_line(engine, line) {
                continue;
            }
            gl_2110_balance += line.functional_credit - line.functional_debit;

            let ebeln = line
                .po_number()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| custom_tag(line, &["EBELN", "ebeln", "ZUONR", "zuonr"]))
                .unwrap_or("UNASSIGNED")
                .to_string();
            let ebelp = line
                .po_line()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| custom_tag(line, &["EBELP", "ebelp"]))
                .unwrap_or("00000")
                .to_string();

            let agg = by_po.entry((ebeln, ebelp)).or_default();
            agg.gr_credits += line.functional_credit;
            agg.ir_debits += line.functional_debit;
            agg.line_count += 1;
            agg.earliest_date = Some(
                agg.earliest_date
                    .map(|d| d.min(entry.posting_date))
                    .unwrap_or(entry.posting_date),
            );
            agg.latest_date = Some(
                agg.latest_date
                    .map(|d| d.max(entry.posting_date))
                    .unwrap_or(entry.posting_date),
            );
            if agg.vendor_id.is_none() {
                agg.vendor_id =
                    custom_tag(line, &["LIFNR", "lifnr", "vendor"]).map(str::to_string);
            }
            if agg.part_id.is_none() {
                agg.part_id = line
                    .part_id
                    .as_ref()
                    .map(|p| p.to_string())
                    .or_else(|| custom_tag(line, &["MATNR", "matnr"]).map(str::to_string));
            }
        }
    }

    let mut open_po_lines = Vec::new();
    let mut cleared_po_line_count = 0usize;
    let mut bucket_0_30 = Decimal::ZERO;
    let mut bucket_31_60 = Decimal::ZERO;
    let mut bucket_61_90 = Decimal::ZERO;
    let mut bucket_90_plus = Decimal::ZERO;
    let mut stale_90_plus_count = 0usize;

    for ((ebeln, ebelp), agg) in by_po {
        let net_balance = agg.gr_credits - agg.ir_debits;
        if net_balance.is_zero() {
            cleared_po_line_count += 1;
            continue;
        }
        let earliest_posting_date = agg.earliest_date.unwrap_or(as_of);
        let latest_posting_date = agg.latest_date.unwrap_or(as_of);
        let age_days = (as_of - earliest_posting_date).num_days().max(0);
        let (bucket, requires_mr11_review) = match age_days {
            0..=30 => {
                bucket_0_30 += net_balance;
                (GrIrAgingBucket::Days0To30, false)
            }
            31..=60 => {
                bucket_31_60 += net_balance;
                (GrIrAgingBucket::Days31To60, false)
            }
            61..=90 => {
                bucket_61_90 += net_balance;
                (GrIrAgingBucket::Days61To90, false)
            }
            _ => {
                bucket_90_plus += net_balance;
                stale_90_plus_count += 1;
                (GrIrAgingBucket::Days90Plus, true)
            }
        };
        open_po_lines.push(GrIrPoLineAging {
            ebeln,
            ebelp,
            vendor_id: agg.vendor_id,
            part_id: agg.part_id,
            gr_credits: agg.gr_credits,
            ir_debits: agg.ir_debits,
            net_balance,
            earliest_posting_date,
            latest_posting_date,
            age_days,
            bucket,
            requires_mr11_review,
            line_count: agg.line_count,
        });
    }

    let total_net_balance = bucket_0_30 + bucket_31_60 + bucket_61_90 + bucket_90_plus;
    let reconciliation_delta = total_net_balance - gl_2110_balance;

    Ok(GrIrAgingReport {
        company: company.clone(),
        ledger: ledger.to_string(),
        as_of,
        functional_currency,
        open_po_lines,
        cleared_po_line_count,
        bucket_0_30,
        bucket_31_60,
        bucket_61_90,
        bucket_90_plus,
        stale_90_plus_count,
        total_net_balance,
        gl_2110_balance,
        reconciliation_delta,
        reconciles_to_gl: reconciliation_delta.is_zero(),
    })
}

// ============================================================================
// 4. Controlling P&L (RCNTR / PRCTR / PS_POSID / SEGMENT / ZZ_PRODUCT_LINE)
// ============================================================================

/// Optional multi-dimensional filter for [`build_controlling_pnl`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingPnlFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
}

impl ControllingPnlFilter {
    pub fn with_cost_center(mut self, rcntr: impl Into<String>) -> Self {
        self.cost_center = Some(rcntr.into());
        self
    }

    pub fn with_profit_center(mut self, prctr: impl Into<String>) -> Self {
        self.profit_center = Some(prctr.into());
        self
    }

    pub fn with_wbs(mut self, ps_posid: impl Into<String>) -> Self {
        self.wbs = Some(ps_posid.into());
        self
    }

    pub fn with_product_line(mut self, zz_product_line: impl Into<String>) -> Self {
        self.product_line = Some(zz_product_line.into());
        self
    }

    pub fn with_segment(mut self, segment: impl Into<String>) -> Self {
        self.segment = Some(segment.into());
        self
    }
}

/// Aggregated P&L slice for one Controlling dimension value (e.g., `RCNTR='CC-2010-ASM'`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingSlice {
    pub dimension_key: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub opex_and_other_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_margin: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_pct: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_currency: Option<Currency>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub net_margin_ksl: Option<Decimal>,
    pub line_count: usize,
    pub account_balances: BTreeMap<AccountCode, Decimal>,
}

/// Multi-dimensional Controlling P&L sliced live from `ACDOCA` across `RCNTR`, `PRCTR`,
/// `PS_POSID` (WBS), `SEGMENT`, and custom `ZZ_PRODUCT_LINE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingPnlReport {
    pub company: CompanyCode,
    pub ledger: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub functional_currency: Currency,
    pub filter: ControllingPnlFilter,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_opex: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_margin: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_pct: Option<Decimal>,
    pub matched_line_count: usize,
    pub by_cost_center: Vec<ControllingSlice>,
    pub by_profit_center: Vec<ControllingSlice>,
    pub by_wbs: Vec<ControllingSlice>,
    pub by_product_line: Vec<ControllingSlice>,
    pub by_segment: Vec<ControllingSlice>,
}

impl ControllingPnlReport {
    pub fn cost_center(&self, rcntr: &str) -> Option<&ControllingSlice> {
        self.by_cost_center
            .iter()
            .find(|s| s.dimension_key == rcntr)
    }

    pub fn profit_center(&self, prctr: &str) -> Option<&ControllingSlice> {
        self.by_profit_center
            .iter()
            .find(|s| s.dimension_key == prctr)
    }

    pub fn wbs(&self, ps_posid: &str) -> Option<&ControllingSlice> {
        self.by_wbs.iter().find(|s| s.dimension_key == ps_posid)
    }

    pub fn product_line(&self, zz_product_line: &str) -> Option<&ControllingSlice> {
        self.by_product_line
            .iter()
            .find(|s| s.dimension_key == zz_product_line)
    }
}

#[derive(Default)]
struct SliceAcc {
    revenue: Decimal,
    cogs: Decimal,
    opex: Decimal,
    group_currency: Option<Currency>,
    ksl_margin: Option<Decimal>,
    line_count: usize,
    account_balances: BTreeMap<AccountCode, Decimal>,
}

impl SliceAcc {
    fn add_revenue(&mut self, account: &AccountCode, fn_amt: Decimal, grp: Option<(Currency, Decimal)>) {
        self.revenue += fn_amt;
        self.line_count += 1;
        *self
            .account_balances
            .entry(account.clone())
            .or_insert(Decimal::ZERO) += fn_amt;
        if let Some((ccy, k_amt)) = grp {
            self.group_currency.get_or_insert(ccy);
            *self.ksl_margin.get_or_insert(Decimal::ZERO) += k_amt;
        }
    }

    fn add_expense(
        &mut self,
        account: &AccountCode,
        is_cogs: bool,
        fn_amt: Decimal,
        grp: Option<(Currency, Decimal)>,
    ) {
        if is_cogs {
            self.cogs += fn_amt;
        } else {
            self.opex += fn_amt;
        }
        self.line_count += 1;
        *self
            .account_balances
            .entry(account.clone())
            .or_insert(Decimal::ZERO) += fn_amt;
        if let Some((ccy, k_amt)) = grp {
            self.group_currency.get_or_insert(ccy);
            *self.ksl_margin.get_or_insert(Decimal::ZERO) -= k_amt;
        }
    }

    fn finish(self, key: String) -> ControllingSlice {
        let total_expenses = self.cogs + self.opex;
        let net_margin = self.revenue - total_expenses;
        let margin_pct = if self.revenue.is_zero() {
            None
        } else {
            Some(
                (net_margin / self.revenue * Decimal::from(100))
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
            )
        };
        ControllingSlice {
            dimension_key: key,
            revenue: self.revenue,
            cogs: self.cogs,
            opex_and_other_expenses: self.opex,
            total_expenses,
            net_margin,
            margin_pct,
            group_currency: self.group_currency,
            net_margin_ksl: self.ksl_margin,
            line_count: self.line_count,
            account_balances: self.account_balances,
        }
    }
}

fn is_cogs_account(engine: &FinanceEngine, code: &AccountCode) -> bool {
    let stripped = sap_alpha_strip(code.as_str());
    matches!(
        stripped,
        accounts::COGS
            | accounts::SUBCONTRACT_COGS
            | accounts::INTERCOMPANY_COGS
            | accounts::INTERCOMPANY_SELLER_COGS
    ) || engine.coa().fsv_node(code).is_some_and(|n| {
        matches!(
            n.to_ascii_lowercase().as_str(),
            "cogs" | "cost_of_sales" | "subcontract_cogs" | "ic_cogs" | "intercompany_cogs"
        )
    })
}

/// Builds a multi-dimensional Controlling P&L sliced by `RCNTR` Cost Center, `PRCTR` Profit
/// Center, `PS_POSID` WBS element, `SEGMENT`, and custom `ZZ_PRODUCT_LINE` for `[from, to]`.
pub fn build_controlling_pnl(
    engine: &FinanceEngine,
    store: &dyn EventStore,
    company: &CompanyCode,
    from: NaiveDate,
    to: NaiveDate,
    ledger: &str,
    filter: &ControllingPnlFilter,
) -> ErpResult<ControllingPnlReport> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "controlling P&L end date {to} precedes start date {from}"
        )));
    }
    let entries = engine.load_journal_entries_for_ledger(store, company, ledger)?;
    let functional_currency = if entries.is_empty() {
        let all = engine.load_journal_entries(store, company)?;
        resolve_functional_currency(company, &all)?
    } else {
        resolve_functional_currency(company, &entries)?
    };

    let mut total_acc = SliceAcc::default();
    let mut by_cc: BTreeMap<String, SliceAcc> = BTreeMap::new();
    let mut by_pc: BTreeMap<String, SliceAcc> = BTreeMap::new();
    let mut by_wbs: BTreeMap<String, SliceAcc> = BTreeMap::new();
    let mut by_pl: BTreeMap<String, SliceAcc> = BTreeMap::new();
    let mut by_seg: BTreeMap<String, SliceAcc> = BTreeMap::new();

    for entry in &entries {
        if entry.posting_date < from || entry.posting_date > to {
            continue;
        }
        for line in &entry.lines {
            let acct_type = engine.coa().classify(&line.account);
            if !matches!(acct_type, AccountType::Revenue | AccountType::Expense) {
                continue;
            }

            let rcntr = line
                .cost_center
                .as_ref()
                .map(|c| c.0.as_str())
                .or_else(|| custom_tag(line, &["RCNTR", "rcntr", "KOSTL", "kostl"]));
            let prctr = line
                .profit_center()
                .or_else(|| custom_tag(line, &["PRCTR", "prctr"]));
            let wbs = line
                .wbs
                .as_ref()
                .map(|w| w.0.as_str())
                .or_else(|| custom_tag(line, &["PS_POSID", "ps_posid", "WBS", "wbs"]));
            let prod_line = custom_tag(
                line,
                &[
                    "ZZ_PRODUCT_LINE",
                    "zz_product_line",
                    "PRODUCT_LINE",
                    "product_line",
                ],
            );
            let segment = line
                .segment()
                .or_else(|| custom_tag(line, &["SEGMENT", "segment"]));

            if let Some(ref want) = filter.cost_center
                && rcntr != Some(want.as_str())
            {
                continue;
            }
            if let Some(ref want) = filter.profit_center
                && prctr != Some(want.as_str())
            {
                continue;
            }
            if let Some(ref want) = filter.wbs
                && wbs != Some(want.as_str())
            {
                continue;
            }
            if let Some(ref want) = filter.product_line
                && prod_line != Some(want.as_str())
            {
                continue;
            }
            if let Some(ref want) = filter.segment
                && segment != Some(want.as_str())
            {
                continue;
            }

            match acct_type {
                AccountType::Revenue => {
                    let amt = line.functional_credit - line.functional_debit;
                    let grp = line.group_currency().and_then(|ccy| {
                        if line.group_debit().is_some() || line.group_credit().is_some() {
                            Some((
                                ccy,
                                line.group_credit().unwrap_or(Decimal::ZERO)
                                    - line.group_debit().unwrap_or(Decimal::ZERO),
                            ))
                        } else {
                            None
                        }
                    });
                    total_acc.add_revenue(&line.account, amt, grp);
                    if let Some(k) = rcntr {
                        by_cc
                            .entry(k.to_string())
                            .or_default()
                            .add_revenue(&line.account, amt, grp);
                    }
                    if let Some(k) = prctr {
                        by_pc
                            .entry(k.to_string())
                            .or_default()
                            .add_revenue(&line.account, amt, grp);
                    }
                    if let Some(k) = wbs {
                        by_wbs
                            .entry(k.to_string())
                            .or_default()
                            .add_revenue(&line.account, amt, grp);
                    }
                    if let Some(k) = prod_line {
                        by_pl
                            .entry(k.to_string())
                            .or_default()
                            .add_revenue(&line.account, amt, grp);
                    }
                    if let Some(k) = segment {
                        by_seg
                            .entry(k.to_string())
                            .or_default()
                            .add_revenue(&line.account, amt, grp);
                    }
                }
                AccountType::Expense => {
                    let amt = line.functional_debit - line.functional_credit;
                    let is_cogs = is_cogs_account(engine, &line.account);
                    let grp = line.group_currency().and_then(|ccy| {
                        if line.group_debit().is_some() || line.group_credit().is_some() {
                            Some((
                                ccy,
                                line.group_debit().unwrap_or(Decimal::ZERO)
                                    - line.group_credit().unwrap_or(Decimal::ZERO),
                            ))
                        } else {
                            None
                        }
                    });
                    total_acc.add_expense(&line.account, is_cogs, amt, grp);
                    if let Some(k) = rcntr {
                        by_cc
                            .entry(k.to_string())
                            .or_default()
                            .add_expense(&line.account, is_cogs, amt, grp);
                    }
                    if let Some(k) = prctr {
                        by_pc
                            .entry(k.to_string())
                            .or_default()
                            .add_expense(&line.account, is_cogs, amt, grp);
                    }
                    if let Some(k) = wbs {
                        by_wbs
                            .entry(k.to_string())
                            .or_default()
                            .add_expense(&line.account, is_cogs, amt, grp);
                    }
                    if let Some(k) = prod_line {
                        by_pl
                            .entry(k.to_string())
                            .or_default()
                            .add_expense(&line.account, is_cogs, amt, grp);
                    }
                    if let Some(k) = segment {
                        by_seg
                            .entry(k.to_string())
                            .or_default()
                            .add_expense(&line.account, is_cogs, amt, grp);
                    }
                }
                _ => {}
            }
        }
    }

    let total_slice = total_acc.finish("TOTAL".into());
    Ok(ControllingPnlReport {
        company: company.clone(),
        ledger: ledger.to_string(),
        from,
        to,
        functional_currency,
        filter: filter.clone(),
        total_revenue: total_slice.revenue,
        total_cogs: total_slice.cogs,
        total_opex: total_slice.opex_and_other_expenses,
        total_expenses: total_slice.total_expenses,
        net_margin: total_slice.net_margin,
        margin_pct: total_slice.margin_pct,
        matched_line_count: total_slice.line_count,
        by_cost_center: by_cc.into_iter().map(|(k, v)| v.finish(k)).collect(),
        by_profit_center: by_pc.into_iter().map(|(k, v)| v.finish(k)).collect(),
        by_wbs: by_wbs.into_iter().map(|(k, v)| v.finish(k)).collect(),
        by_product_line: by_pl.into_iter().map(|(k, v)| v.finish(k)).collect(),
        by_segment: by_seg.into_iter().map(|(k, v)| v.finish(k)).collect(),
    })
}

// ============================================================================
// 5. Dual-Book Fixed Assets (ANLA / ANLC Area 01 0L IFRS vs Area 30 2L Tax/HGB)
// ============================================================================

/// SAP `ANLA` Asset Master Record Segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapAnlaAsset {
    /// Company code (`BUKRS`, e.g. `"2000"`).
    pub bukrs: CompanyCode,
    /// Main asset number (`ANLN1`, e.g. `"000001000420"`).
    pub anln1: String,
    /// Asset subnumber (`ANLN2`, defaults to `"0000"`).
    #[serde(default)]
    pub anln2: String,
    /// Asset class (`ANLKL`).
    #[serde(default)]
    pub anlkl: String,
    /// Asset description (`TXT50`).
    pub txt50: String,
    /// Capitalization date (`AKTIV`).
    pub aktiv: NaiveDate,
    /// Cost center (`KOSTL`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kostl: Option<String>,
    /// Functional currency.
    pub currency: Currency,
}

/// SAP `ANLC` Asset Value Fields per Depreciation Area (`AFABE`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapAnlcValue {
    pub bukrs: CompanyCode,
    pub anln1: String,
    #[serde(default)]
    pub anln2: String,
    pub gjahr: i32,
    /// Real depreciation area (`AFABE`, e.g. `"01"` = Book/IFRS `0L`, `"30"` = Tax/HGB `2L`).
    pub afabe: String,
    #[serde(default)]
    pub ledger: String,
    /// Depreciation key (`AFASL`, e.g. `"LINR"` 10-yr SL, `"DG20"` 7-yr DB).
    #[serde(default)]
    pub depreciation_key: String,
    /// Useful life in years (`NDJAR`).
    #[serde(default)]
    pub useful_life_years: u32,
    /// Cumulative acquisition & production costs (`KANSW`).
    #[serde(with = "rust_decimal::serde::str")]
    pub kansw: Decimal,
    /// Current-year asset additions/transactions (`ANSWL`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub answl: Decimal,
    /// Cumulative ordinary depreciation at fiscal-year start (`KNAFA`, positive or negative).
    #[serde(with = "rust_decimal::serde::str")]
    pub knafa: Decimal,
    /// Current-year posted ordinary depreciation (`NAFAP`, positive or negative).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub nafap: Decimal,
}

/// Dual-book valuation comparison row for one Fixed Asset (`Area 01` IFRS vs `Area 30` Tax/HGB).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualBookAssetRow {
    pub bukrs: CompanyCode,
    pub anln1: String,
    pub anln1_display: String,
    pub anln2: String,
    pub anlkl: String,
    pub description: String,
    pub capitalization_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    pub currency: Currency,
    pub book_area: String,
    pub book_ledger: String,
    pub book_depreciation_key: String,
    pub book_useful_life_years: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub acquisition_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub book_accum_depr: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub book_nbv: Decimal,
    pub tax_area: String,
    pub tax_ledger: String,
    pub tax_depreciation_key: String,
    pub tax_useful_life_years: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_accum_depr: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_nbv: Decimal,
    /// Deferred-tax temporary basis difference (`book_nbv - tax_nbv`, e.g. `€420,000 - €318,000 = €102,000`).
    #[serde(with = "rust_decimal::serde::str")]
    pub nbv_basis_delta: Decimal,
    /// `tax_accum_depr - book_accum_depr`.
    #[serde(with = "rust_decimal::serde::str")]
    pub accum_depr_delta: Decimal,
    /// Optional deferred tax liability (`nbv_basis_delta × statutory_tax_rate`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub deferred_tax_impact: Option<Decimal>,
}

/// Company-wide dual-book Fixed Asset report (`ANLA`/`ANLC` Area `01` vs Area `30`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualBookAssetReport {
    pub company: CompanyCode,
    pub fiscal_year: i32,
    pub currency: Currency,
    pub book_area: String,
    pub tax_area: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub statutory_tax_rate: Option<Decimal>,
    pub assets: Vec<DualBookAssetRow>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_acquisition_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_book_accum_depr: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_book_nbv: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_accum_depr: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_nbv: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_basis_delta: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub total_deferred_tax_impact: Option<Decimal>,
}

impl DualBookAssetReport {
    pub fn asset(&self, anln1: &str) -> Option<&DualBookAssetRow> {
        if let Some(row) = self.assets.iter().find(|r| r.anln1 == anln1) {
            return Some(row);
        }
        let target = sap_alpha_strip(anln1);
        self.assets.iter().find(|r| r.anln1_display == target)
    }
}

fn normalize_anln2(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        "0000".to_string()
    } else {
        sap_alpha_strip(trimmed).to_string()
    }
}

fn normalize_accum_depr(knafa: Decimal, nafap: Decimal) -> Decimal {
    if knafa <= Decimal::ZERO && nafap <= Decimal::ZERO {
        -(knafa + nafap)
    } else if knafa >= Decimal::ZERO && nafap >= Decimal::ZERO {
        knafa + nafap
    } else {
        (knafa + nafap).abs()
    }
}

/// Computes `ANLA`/`ANLC` dual-book depreciation Area `01` (`0L` IFRS) vs Area `30` (`2L` Tax/HGB)
/// NBV & deferred-tax temporary basis deltas for `company` in `fiscal_year`.
pub fn build_dual_book_assets(
    company: &CompanyCode,
    fiscal_year: i32,
    book_area: &str,
    tax_area: &str,
    assets: &[SapAnlaAsset],
    values: &[SapAnlcValue],
    statutory_tax_rate: Option<Decimal>,
) -> ErpResult<DualBookAssetReport> {
    if let Some(rate) = statutory_tax_rate
        && (rate < Decimal::ZERO || rate > Decimal::ONE)
    {
        return Err(ErpError::Validation(format!(
            "statutory_tax_rate must be within 0..=1, got {rate}"
        )));
    }

    let norm_area = |s: &str| sap_alpha_strip(s).to_string();
    let book_key = norm_area(book_area);
    let tax_key = norm_area(tax_area);

    let mut val_map: BTreeMap<(String, String, String), &SapAnlcValue> = BTreeMap::new();
    for v in values {
        if &v.bukrs != company || v.gjahr != fiscal_year {
            continue;
        }
        val_map.insert(
            (
                sap_alpha_strip(&v.anln1).to_string(),
                normalize_anln2(&v.anln2),
                norm_area(&v.afabe),
            ),
            v,
        );
    }

    let mut rows = Vec::new();
    let mut currency: Option<Currency> = None;
    let mut total_acquisition_cost = Decimal::ZERO;
    let mut total_book_accum_depr = Decimal::ZERO;
    let mut total_book_nbv = Decimal::ZERO;
    let mut total_tax_accum_depr = Decimal::ZERO;
    let mut total_tax_nbv = Decimal::ZERO;
    let mut total_basis_delta = Decimal::ZERO;
    let mut total_dtl = Decimal::ZERO;

    for asset in assets {
        if &asset.bukrs != company {
            continue;
        }
        currency.get_or_insert(asset.currency);
        let a_strip = sap_alpha_strip(&asset.anln1).to_string();
        let sub_key = normalize_anln2(&asset.anln2);

        let book_val = val_map
            .get(&(a_strip.clone(), sub_key.clone(), book_key.clone()))
            .copied();
        let tax_val = val_map
            .get(&(a_strip.clone(), sub_key.clone(), tax_key.clone()))
            .copied();

        let book_apc = book_val
            .map(|v| round_ccy(v.kansw + v.answl, asset.currency))
            .unwrap_or(Decimal::ZERO);
        let tax_apc = tax_val
            .map(|v| round_ccy(v.kansw + v.answl, asset.currency))
            .unwrap_or(book_apc);
        let acquisition_cost = if !book_apc.is_zero() { book_apc } else { tax_apc };

        let book_accum_depr = book_val
            .map(|v| round_ccy(normalize_accum_depr(v.knafa, v.nafap), asset.currency))
            .unwrap_or(Decimal::ZERO);
        let tax_accum_depr = tax_val
            .map(|v| round_ccy(normalize_accum_depr(v.knafa, v.nafap), asset.currency))
            .unwrap_or(Decimal::ZERO);

        let book_nbv = round_ccy(book_apc - book_accum_depr, asset.currency);
        let tax_nbv = round_ccy(tax_apc - tax_accum_depr, asset.currency);
        let nbv_basis_delta = round_ccy(book_nbv - tax_nbv, asset.currency);
        let accum_depr_delta = round_ccy(tax_accum_depr - book_accum_depr, asset.currency);
        let deferred_tax_impact = statutory_tax_rate.map(|r| {
            let dtl = round_ccy(nbv_basis_delta * r, asset.currency);
            total_dtl += dtl;
            dtl
        });

        total_acquisition_cost += acquisition_cost;
        total_book_accum_depr += book_accum_depr;
        total_book_nbv += book_nbv;
        total_tax_accum_depr += tax_accum_depr;
        total_tax_nbv += tax_nbv;
        total_basis_delta += nbv_basis_delta;

        rows.push(DualBookAssetRow {
            bukrs: asset.bukrs.clone(),
            anln1: asset.anln1.clone(),
            anln1_display: a_strip,
            anln2: if asset.anln2.trim().is_empty() {
                "0000".to_string()
            } else {
                asset.anln2.clone()
            },
            anlkl: asset.anlkl.clone(),
            description: asset.txt50.clone(),
            capitalization_date: asset.aktiv,
            cost_center: asset.kostl.clone(),
            currency: asset.currency,
            book_area: book_area.to_string(),
            book_ledger: book_val
                .map(|v| v.ledger.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "0L".to_string()),
            book_depreciation_key: book_val
                .map(|v| v.depreciation_key.clone())
                .unwrap_or_default(),
            book_useful_life_years: book_val.map(|v| v.useful_life_years).unwrap_or(0),
            acquisition_cost,
            book_accum_depr,
            book_nbv,
            tax_area: tax_area.to_string(),
            tax_ledger: tax_val
                .map(|v| v.ledger.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "2L".to_string()),
            tax_depreciation_key: tax_val
                .map(|v| v.depreciation_key.clone())
                .unwrap_or_default(),
            tax_useful_life_years: tax_val.map(|v| v.useful_life_years).unwrap_or(0),
            tax_accum_depr,
            tax_nbv,
            nbv_basis_delta,
            accum_depr_delta,
            deferred_tax_impact,
        });
    }

    rows.sort_by(|a, b| a.anln1.cmp(&b.anln1).then_with(|| a.anln2.cmp(&b.anln2)));

    Ok(DualBookAssetReport {
        company: company.clone(),
        fiscal_year,
        currency: currency.unwrap_or(Currency::EUR),
        book_area: book_area.to_string(),
        tax_area: tax_area.to_string(),
        statutory_tax_rate,
        assets: rows,
        total_acquisition_cost,
        total_book_accum_depr,
        total_book_nbv,
        total_tax_accum_depr,
        total_tax_nbv,
        total_basis_delta,
        total_deferred_tax_impact: statutory_tax_rate.map(|_| total_dtl),
    })
}

// ============================================================================
// 6. Material Ledger Actual Costing / PUP (CKMLHD / CKMLCR / CKM3N)
// ============================================================================

/// SAP `CKMLHD` Material Ledger Cost Estimate Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapCkmlhdRecord {
    /// Cost estimate number (`KALNR`).
    pub kalnr: String,
    /// Material number (`MATNR`, e.g. `"BK-GEAR-400"`).
    pub matnr: String,
    /// Valuation area / Plant (`BWKEY`, e.g. `"2010"`).
    pub bwkey: String,
    #[serde(default)]
    pub description: String,
}

/// SAP `CKMLCR` + `CKMLPP` Material Ledger Period Prices, Variances & Quantities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapCkmlcrRecord {
    /// Cost estimate number (`KALNR`).
    pub kalnr: String,
    /// Fiscal year (`BDATJ`, e.g. `2026`).
    pub bdatj: i32,
    /// Posting period (`POPER`, e.g. `6`).
    pub poper: u8,
    /// Currency type (`CURTP`, e.g. `"10"` Company Code Currency, `"30"` Group Currency).
    #[serde(default)]
    pub curtp: String,
    /// Currency (`WAERS`).
    pub waers: Currency,
    /// Price control indicator (`VPRSV`: `"S"` = Standard, `"V"` = Moving Average).
    #[serde(default)]
    pub vprsv: String,
    /// Price unit (`PEINH`, defaults to `1`).
    #[serde(with = "rust_decimal::serde::str")]
    pub peinh: Decimal,
    /// Standard price per `PEINH` (`STPRS`, e.g. `8400.00` per `1 EA`).
    #[serde(with = "rust_decimal::serde::str")]
    pub stprs: Decimal,
    /// Single-level price difference total for the period (`PRD`).
    #[serde(with = "rust_decimal::serde::str")]
    pub prd_single_level: Decimal,
    /// Multi-level price difference rolled up from lower BOM levels (`PRY`).
    #[serde(with = "rust_decimal::serde::str")]
    pub pry_multi_level: Decimal,
    /// Exchange-rate difference (`KDM`, default `0`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub kdm_fx_diff: Decimal,
    /// Ending inventory quantity (`CKMLPP.LBKUM`).
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_inventory_qty: Decimal,
    /// Cumulative inventory quantity bearing variances (beginning + receipts); falls back to
    /// `ending_inventory_qty` when zero/omitted.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub cumulative_qty: Decimal,
    /// Optional `CKMLCR.PVPRS` reported by HANA source for tie-out verification.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub reported_pvprs: Option<Decimal>,
}

/// Computed Material Ledger Periodic Unit Price (`PUP` / `PVPRS`) row for one material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialLedgerPupRow {
    pub kalnr: String,
    pub matnr: String,
    pub bwkey: String,
    pub description: String,
    pub fiscal_year: i32,
    pub period: u8,
    pub curtp: String,
    pub currency: Currency,
    pub vprsv: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub peinh: Decimal,
    /// Standard unit price (`STPRS / PEINH`, e.g. `€8,400.00`).
    #[serde(with = "rust_decimal::serde::str")]
    pub standard_unit_price: Decimal,
    /// Single-level `PRD` variance per unit.
    #[serde(with = "rust_decimal::serde::str")]
    pub single_level_variance_per_unit: Decimal,
    /// Multi-level `PRY` variance per unit.
    #[serde(with = "rust_decimal::serde::str")]
    pub multi_level_variance_per_unit: Decimal,
    /// FX `KDM` variance per unit.
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_variance_per_unit: Decimal,
    /// Total variance per unit (`PRD + PRY + KDM` per unit, e.g. `+€542.50`).
    #[serde(with = "rust_decimal::serde::str")]
    pub total_variance_per_unit: Decimal,
    /// Computed Periodic Unit Price (`PVPRS = standard_unit_price + total_variance_per_unit`,
    /// e.g. `€8,942.50`).
    #[serde(with = "rust_decimal::serde::str")]
    pub periodic_unit_price: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub reported_pvprs: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub pup_tie_out_delta: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_inventory_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_inventory_standard_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_inventory_variance_allocated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_inventory_actual_value: Decimal,
}

/// Plant/Period Material Ledger (`CKM3N`) actual-costing report tied to ending inventory value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialLedgerPupReport {
    pub plant: String,
    pub fiscal_year: i32,
    pub period: u8,
    pub currency: Currency,
    pub materials: Vec<MaterialLedgerPupRow>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_ending_standard_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_ending_variance_allocated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_ending_actual_value: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub gl_inventory_value: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub gl_tie_out_delta: Option<Decimal>,
    pub ties_to_ending_inventory: bool,
}

impl MaterialLedgerPupReport {
    pub fn material(&self, matnr: &str) -> Option<&MaterialLedgerPupRow> {
        self.materials.iter().find(|m| m.matnr == matnr)
    }
}

/// Computes Material Ledger (`CKMLHD`/`CKMLCR`) Periodic Unit Prices (`PVPRS = STPRS + PRD + PRY`)
/// and allocates variances to ending inventory for `(plant, fiscal_year, period)`.
pub fn build_material_ledger_pup(
    plant: &str,
    fiscal_year: i32,
    period: u8,
    headers: &[SapCkmlhdRecord],
    records: &[SapCkmlcrRecord],
    gl_inventory_value: Option<Decimal>,
) -> ErpResult<MaterialLedgerPupReport> {
    let hdr_by_kalnr: BTreeMap<&str, &SapCkmlhdRecord> = headers
        .iter()
        .filter(|h| h.bwkey == plant)
        .map(|h| (h.kalnr.as_str(), h))
        .collect();

    let mut materials = Vec::new();
    let mut currency: Option<Currency> = None;
    let mut total_std = Decimal::ZERO;
    let mut total_var = Decimal::ZERO;
    let mut total_act = Decimal::ZERO;

    for rec in records {
        if rec.bdatj != fiscal_year || rec.poper != period {
            continue;
        }
        let Some(hdr) = hdr_by_kalnr.get(rec.kalnr.as_str()) else {
            continue;
        };
        if rec.peinh <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "CKMLCR price unit PEINH must be positive for material '{}', got {}",
                hdr.matnr, rec.peinh
            )));
        }
        currency.get_or_insert(rec.waers);

        let standard_unit_price = round_ccy(rec.stprs / rec.peinh, rec.waers);
        let denom_qty = if rec.cumulative_qty > Decimal::ZERO {
            rec.cumulative_qty
        } else if rec.ending_inventory_qty > Decimal::ZERO {
            rec.ending_inventory_qty
        } else {
            Decimal::ONE
        };

        let single_per_unit = round_ccy(rec.prd_single_level / denom_qty, rec.waers);
        let multi_per_unit = round_ccy(rec.pry_multi_level / denom_qty, rec.waers);
        let fx_per_unit = round_ccy(rec.kdm_fx_diff / denom_qty, rec.waers);
        let total_diff = rec.prd_single_level + rec.pry_multi_level + rec.kdm_fx_diff;
        let total_var_per_unit = round_ccy(total_diff / denom_qty, rec.waers);
        let periodic_unit_price = round_ccy(standard_unit_price + total_var_per_unit, rec.waers);

        let reported_pvprs = rec.reported_pvprs.map(|p| round_ccy(p / rec.peinh, rec.waers));
        let pup_tie_out_delta = reported_pvprs.map(|rep| round_ccy(periodic_unit_price - rep, rec.waers));

        let ending_std = round_ccy(rec.ending_inventory_qty * standard_unit_price, rec.waers);
        let ending_act = round_ccy(rec.ending_inventory_qty * periodic_unit_price, rec.waers);
        let ending_var = round_ccy(ending_act - ending_std, rec.waers);

        total_std += ending_std;
        total_var += ending_var;
        total_act += ending_act;

        materials.push(MaterialLedgerPupRow {
            kalnr: hdr.kalnr.clone(),
            matnr: hdr.matnr.clone(),
            bwkey: hdr.bwkey.clone(),
            description: hdr.description.clone(),
            fiscal_year,
            period,
            curtp: rec.curtp.clone(),
            currency: rec.waers,
            vprsv: if rec.vprsv.trim().is_empty() {
                "S".to_string()
            } else {
                rec.vprsv.clone()
            },
            peinh: rec.peinh,
            standard_unit_price,
            single_level_variance_per_unit: single_per_unit,
            multi_level_variance_per_unit: multi_per_unit,
            fx_variance_per_unit: fx_per_unit,
            total_variance_per_unit: total_var_per_unit,
            periodic_unit_price,
            reported_pvprs,
            pup_tie_out_delta,
            ending_inventory_qty: rec.ending_inventory_qty,
            cumulative_qty: denom_qty,
            ending_inventory_standard_value: ending_std,
            ending_inventory_variance_allocated: ending_var,
            ending_inventory_actual_value: ending_act,
        });
    }

    materials.sort_by(|a, b| a.matnr.cmp(&b.matnr).then_with(|| a.kalnr.cmp(&b.kalnr)));

    let gl_tie_out_delta = gl_inventory_value.map(|gl_val| total_act - gl_val);
    let ties_to_ending_inventory = (total_std + total_var == total_act)
        && gl_tie_out_delta.map(|d| d.is_zero()).unwrap_or(true);

    Ok(MaterialLedgerPupReport {
        plant: plant.to_string(),
        fiscal_year,
        period,
        currency: currency.unwrap_or(Currency::EUR),
        materials,
        total_ending_standard_value: total_std,
        total_ending_variance_allocated: total_var,
        total_ending_actual_value: total_act,
        gl_inventory_value,
        gl_tie_out_delta,
        ties_to_ending_inventory,
    })
}
