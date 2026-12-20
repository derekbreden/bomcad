mod cash_basis_gl;
mod journals_periods;
mod schedule_f;
mod statements;
pub use journals_periods::*;
pub use schedule_f::*;
pub use statements::*;
use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, Checkpoint, CostCenter, Currency, DimensionTags, ErpError, ErpResult,
    EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine,
    PeriodStatus, WbsId, accounts,
};
use bomcad_finance::{
    BalanceSheet, ChartOfAccounts, IncomeStatement, PostedJournal, TrialBalance,
    build_income_statement_from_accounts,
};
use bomcad_master::{
    BusinessProfile, CustomerRecord, ListQuery, MasterStore, VendorRecord,
    ag_farm_schedule_f_line_hint,
};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, find_existing_journal, list_accounts,
    load_accounts_catalog, register_delta, register_entries, require_active_account, small_biz_accounts,
};
use crate::ag_domain::list_enterprise_acres;
use crate::assets_loans::{LivestockClass, list_fixed_assets, list_vendor_tax_profiles};
use crate::banking::{
    BankStatementLineView, ReconcileStatusRequest, ReconciliationReport,
    active_paper_reconciliations_for_account, list_statement_lines, reconciliation_status,
};
use crate::builds_sales::{
    BooksStockReport, CustomerInvoicesReport, list_customer_invoices, list_stock,
};
use crate::checks::{list_checks, prepare_void};
#[cfg(test)]
use crate::checks::CheckStatus;
use crate::crm_service::list_service_customers;
use crate::purchasing::{VendorBillsReport, list_vendor_bills};
use crate::receipts::{ReceiptRecord, list_receipts};
use crate::types::{AccountingBasis, ActionSignOff, de_opt_decimal_flex, fmt_money_2, round_ccy};
use crate::workspace::BooksWorkspace;

/// Multi-bank indirect cash flow reconciling across ALL `AccountRole::Bank` accounts (not just `1100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiBankCashFlow {
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operating_adjustments: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operating_cash_flow: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub investing_cash_flow: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub financing_cash_flow: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_bank_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_change_in_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_bank_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_total_bank_cash: Decimal,
    pub bank_account_balances: BTreeMap<String, String>,
    pub reconciles_to_gl: bool,
}

/// Net bank activity. DTO field names remain stable for existing clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashBasisProfitAndLoss {
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_receipts_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_disbursements_expense: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_cash_income: Decimal,
    pub note: String,
}

/// Single IRS Form 4797 disposition line excluded from Schedule F SE-taxable farm profit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form4797DispositionLine {
    pub account_code: AccountCode,
    pub account_name: String,
    pub form_part: String,
    pub tax_line_hint: String,
    /// Signed net impact on comprehensive income (`+gain` / `-loss`).
    #[serde(with = "rust_decimal::serde::str")]
    pub net_amount: Decimal,
}

/// Account-level detail contributing to an IRS Schedule F line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleFAccountDetail {
    pub account_code: AccountCode,
    pub account_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

/// Single IRS Schedule F (Form 1040) line item (Part I Lines 1a–9 or Part II Lines 10–34).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleFLineItem {
    pub line: String,
    pub label: String,
    pub irs_reference: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<ScheduleFAccountDetail>,
}

/// On-screen IRS Schedule F (Form 1040) Profit or Loss From Farming report.
///
/// Groups farm income into Part I (Lines 1a–9) and farm expenses into Part II (Lines 10–34),
/// strictly excluding Form 4797 asset & breeding livestock dispositions from Self-Employment
/// taxable Net Farm Profit (Line 34) while displaying them below the line so Total Comprehensive
/// Net Income ties penny-for-penny to the Balance Sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleFReport {
    pub company: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub basis: AccountingBasis,
    pub currency: Currency,
    pub part_i_income: Vec<ScheduleFLineItem>,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_farm_income_line_9: Decimal,
    pub part_ii_expenses: Vec<ScheduleFLineItem>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_farm_expenses_line_33: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_farm_profit_line_34: Decimal,
    pub form_4797_part_i_iii: Vec<Form4797DispositionLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub form_4797_net_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_comprehensive_net_income: Decimal,
}

/// Balance sheet line annotated with Current vs. Long-Term classification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedBalanceSheetLine {
    pub account_code: AccountCode,
    pub account_name: String,
    pub account_role: AccountRole,
    /// `"current"` or `"long_term"`.
    pub classification: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub balance: Decimal,
}

/// Balance sheet grouped into Current vs. Long-Term Assets and Liabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedBalanceSheet {
    pub as_of: NaiveDate,
    pub current_assets: Vec<ClassifiedBalanceSheetLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_current_assets: Decimal,
    pub long_term_assets: Vec<ClassifiedBalanceSheetLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_long_term_assets: Decimal,
    pub current_liabilities: Vec<ClassifiedBalanceSheetLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_current_liabilities: Decimal,
    pub long_term_liabilities: Vec<ClassifiedBalanceSheetLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_long_term_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub working_capital: Decimal,
}

/// Complete financial statement bundle derived live from `bomcad-finance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksFinancialStatements {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub basis: AccountingBasis,
    #[serde(default)]
    pub balance_sheet_basis: AccountingBasis,
    /// Names for code-keyed balances, including accounts outside this fiscal year's trial balance.
    pub account_names: BTreeMap<AccountCode, String>,
    pub trial_balance: TrialBalance,
    pub income_statement: IncomeStatement,
    pub balance_sheet: BalanceSheet,
    pub cash_flow: MultiBankCashFlow,
    pub cash_basis_summary: CashBasisProfitAndLoss,
    #[serde(with = "rust_decimal::serde::str")]
    pub ledger_imbalance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub processor_fees: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bank_fees: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub checking_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub card_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub processor_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub receipt_clearing_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_payable_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_equity_balance: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub operating_loc_balance: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub depreciation_expense: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub fuel_expense: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub form_4797_dispositions: Vec<Form4797DispositionLine>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub form_4797_net_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_f: Option<ScheduleFReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_sheet_classification: Option<ClassifiedBalanceSheet>,
}

/// Request to close an accounting month (verifies Trial Balance & reconciled statements first).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloseMonthRequest {
    pub year: i32,
    pub month: u8,
    /// Require all bank/card accounts with imported statements to be reconciled to `0.00`.
    #[serde(default = "default_true")]
    pub require_bank_reconciliation: bool,
    /// Optional audit justification when closing with `require_bank_reconciliation: false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_reconciliation_waiver_reason: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonthCloseReport {
    pub period: String,
    pub status: PeriodStatus,
    pub checkpoint: Checkpoint,
    pub ledger_balanced: bool,
    #[serde(default)]
    pub bank_reconciliation_waived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_reconciliation_waiver_reason: Option<String>,
    pub bank_reconciliations_verified: Vec<ReconciliationReport>,
    pub statements: BooksFinancialStatements,
}

/// The owner's snapshot of the books: statements, bills, invoices, stock, bank reconciliations
/// and what waits for review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerDashboard {
    pub as_of: NaiveDate,
    pub period_status: PeriodStatus,
    pub statements: BooksFinancialStatements,
    pub accounts: Vec<BooksAccount>,
    pub vendor_bills: VendorBillsReport,
    pub customer_invoices: CustomerInvoicesReport,
    pub stock: BooksStockReport,
    pub reconciliations: Vec<ReconciliationReport>,
    pub unmatched_statement_lines: Vec<BankStatementLineView>,
    pub receipts_inbox: Vec<ReceiptRecord>,
    pub review_alerts: Vec<String>,
}

/// Single line in a manual General Journal entry (`books.journal.post`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualJournalLineInput {
    #[serde(alias = "account_code")]
    pub account: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub debit: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub credit: Option<Decimal>,
    #[serde(default)]
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
}

/// Request to post a multi-debit / multi-credit balanced manual General Journal entry with
/// optional per-line [`DimensionTags`] (depreciation, P+I loan splits, co-op patronage dividends,
/// equipment trade-ins, Kickstarter `2400` Deferred Revenue recognition, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostManualJournalRequest {
    #[serde(alias = "journal_id")]
    pub entry_id: String,
    #[serde(alias = "posting_date")]
    pub date: NaiveDate,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub memo: String,
    /// When true on a December date, posts into Year-End Adjustment Period 13 (`YYYY-13`).
    #[serde(default)]
    pub period_13_adjustment: bool,
    pub lines: Vec<ManualJournalLineInput>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended manual journal line supporting optional physical `quantity` and `unit` metadata
/// (e.g., bushels `"bu"` or livestock `"head"`) for Enterprise / Dimension P&L unit economics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualJournalLineV2Input {
    #[serde(alias = "account_code")]
    pub account: String,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub debit: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub credit: Option<Decimal>,
    #[serde(default)]
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub quantity: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

impl From<ManualJournalLineInput> for ManualJournalLineV2Input {
    fn from(l: ManualJournalLineInput) -> Self {
        Self {
            account: l.account,
            debit: l.debit,
            credit: l.credit,
            memo: l.memo,
            dimensions: l.dimensions,
            cost_center: l.cost_center,
            wbs: l.wbs,
            quantity: None,
            unit: None,
        }
    }
}

/// Extended v2 manual journal request accepting optional physical `quantity` & `unit` per line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostManualJournalV2Request {
    #[serde(alias = "journal_id")]
    pub entry_id: String,
    #[serde(alias = "posting_date")]
    pub date: NaiveDate,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub period_13_adjustment: bool,
    pub lines: Vec<ManualJournalLineV2Input>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<PostManualJournalRequest> for PostManualJournalV2Request {
    fn from(r: PostManualJournalRequest) -> Self {
        Self {
            entry_id: r.entry_id,
            date: r.date,
            reference: r.reference,
            memo: r.memo,
            period_13_adjustment: r.period_13_adjustment,
            lines: r.lines.into_iter().map(Into::into).collect(),
            sign_off: r.sign_off,
        }
    }
}

/// Request to post an immutable append-only balanced reversal (`reverses: Some(orig_id)`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReverseJournalRequest {
    #[serde(alias = "journal_entry_id")]
    pub entry_id: String,
    #[serde(alias = "reversal_date")]
    pub date: NaiveDate,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request for audited period reopen (`books.period.reopen`) requiring a non-empty `reason`
/// and `Admin` or `Accountant` role.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReopenMonthRequest {
    pub year: i32,
    pub month: u8,
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to lock all 12 calendar months of a tax year (`books.periods.lock_year`), skipping
/// any months that are already closed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockTaxYearRequest {
    #[serde(alias = "tax_year")]
    pub year: i32,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Report returned after locking all 12 months of a tax year (`books.periods.lock_year`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockTaxYearReport {
    pub year: i32,
    pub locked_periods: Vec<String>,
    pub already_closed_periods: Vec<String>,
    pub closed_periods: Vec<String>,
}

fn de_opt_date_flex<'de, D>(deserializer: D) -> Result<Option<NaiveDate>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
    }
}

/// Filter & pagination request for the General Ledger and Checkbook Register (`books.journal.list`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JournalListRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_date_flex"
    )]
    pub from: Option<NaiveDate>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_date_flex"
    )]
    pub to: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_reversed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
}

/// Single line inside a [`JournalEntryView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntryLineView {
    pub account: String,
    pub account_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit: Decimal,
    pub memo: String,
}

/// General Ledger / Checkbook Register journal entry view with reversal status and optional
/// per-account delta and running balance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntryView {
    /// Account-specific bank date or date of the paper statement that cleared this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_on: Option<NaiveDate>,
    pub id: String,
    pub date: NaiveDate,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_name: Option<String>,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u8>,
    #[serde(default)]
    pub is_adjusting_entry: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub is_reversed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversed_by_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses_entry_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub account_delta: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub running_balance: Option<Decimal>,
    pub lines: Vec<JournalEntryLineView>,
}

/// Paginated General Ledger & Checkbook Register response (`books.journal.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalListResponse {
    pub entries: Vec<JournalEntryView>,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub opening_balance: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub closing_balance: Option<Decimal>,
}

/// Audit report returned when reopening a closed or soft-closed fiscal period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodReopenReport {
    pub period: String,
    pub previous_status: PeriodStatus,
    pub status: PeriodStatus,
    pub reason: String,
    pub reopened_by: String,
    pub event_id: EventId,
}

/// Single dimension column inside a [`DimensionProfitAndLossReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionPnlColumn {
    pub dimension_value: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_margin: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_operating_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub physical_qty: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_unit: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub avg_price_per_unit: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acres: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_per_acre: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expense_per_acre: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_per_acre: Option<String>,
    pub account_balances: BTreeMap<AccountCode, Decimal>,
    pub income_statement: IncomeStatement,
}

/// Profit & Loss grouped by an analytical dimension (`enterprise`, `class`, `field_tract`,
/// `job_id`, `property_id`, `crew_id`, `cost_center`, `wbs`, or any custom tag key) under either
/// Accrual or true IRS Cash basis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionProfitAndLossReport {
    pub company: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub basis: AccountingBasis,
    pub dimension_key: String,
    pub currency: Currency,
    pub columns: Vec<DimensionPnlColumn>,
    pub total: IncomeStatement,
}

#[inline]
fn norm_zero(amount: Decimal, currency: Currency) -> Decimal {
    let rounded = round_ccy(amount, currency);
    if rounded.is_zero() {
        Decimal::new(0, currency.minor_units())
    } else {
        rounded
    }
}


#[cfg(test)]
mod tests {
    mod periods_tests;
    mod statements_tests;
    use std::path::Path;

    use super::*;
    use crate::accounts::{
        CreateAccountRequest, CreateAccountV2Request, DeactivateAccountRequest, OpeningBalanceLine,
        OpeningBalanceRequest, TransferRequest, create_account, list_accounts,
        record_opening_balances, record_transfer, set_account_active,
    };
    use crate::builds_sales::{
        CreateInvoiceV2Request, InvoiceLineV2, ProcessorPayoutRequest, ProcessorSettlementItem,
        RecordCustomerCreditRequest, RecordCustomerPaymentV2Request, RmaRestockInput,
        create_customer_invoice, record_customer_credit, record_customer_payment,
        record_processor_payout,
    };
    use crate::dispatch::dispatch_json;
    use crate::purchasing::{
        BillLineInput, PayBillRequest, RecordBillV2Request, pay_vendor_bill, record_vendor_bill,
    };
    use crate::workspace::testing;
    use serde_json::json;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("owner")
    }

    fn books(dir: &Path, code: &str, name: &str) -> BooksWorkspace {
        testing::books(dir.join(code), testing::company(code, name)).unwrap()
    }

}
