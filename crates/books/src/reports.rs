use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, Checkpoint, CostCenter, Currency, DimensionTags, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine,
    PeriodStatus, WbsId, accounts,
};
use bomcad_finance::{
    BalanceSheet, IncomeStatement, PostedJournal, TrialBalance,
    build_income_statement_from_accounts,
};
use bomcad_master::{
    BusinessProfile, CustomerRecord, ListQuery, MasterStore, VendorRecord,
    ag_farm_schedule_f_line_hint,
};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, find_existing_journal, list_accounts,
    load_accounts_catalog, require_active_account, small_biz_accounts,
};
use crate::ag_domain::list_enterprise_acres;
use crate::assets_loans::{LivestockClass, list_fixed_assets, list_vendor_tax_profiles};
use crate::banking::{
    BankStatementLineView, ReconcileStatusRequest, ReconciliationReport,
    active_paper_reconciliations_for_account, list_statement_lines, reconciliation_status,
};
use crate::builds_sales::{
    BooksBuildRecord, BooksInvoice, BooksShipment, BooksStockReport, CustomerInvoicesReport,
    list_builds, list_customer_invoices, list_shipments, list_stock,
};
use crate::checks::{CheckStatus, VoidCheckRequest, list_checks, void_check};
use crate::crm_service::list_service_customers;
use crate::purchasing::{
    BooksGoodsReceipt, BooksPurchaseOrder, VendorBillsReport, list_goods_receipts,
    list_purchase_orders, list_vendor_bills,
};
use crate::receipts::{ReceiptRecord, list_receipts};
use crate::types::{
    AccountingBasis, ActionSignOff, BOOKS_WRITER_ID, EvidenceRef, date_to_utc, de_decimal_flex,
    de_opt_decimal_flex, fmt_money_2, round_ccy,
};
use crate::vault::{BooksWorkspace, VaultSummary};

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

/// End-to-end hardware margin trace linking part, lot, work order, revision, serials, shipment & invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSaleMarginTrace {
    pub work_order_id: String,
    pub revision: String,
    pub component_part: String,
    pub component_lot: String,
    pub finished_part: String,
    pub serials: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub units_built: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub units_shipped: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_profit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_margin_pct: Option<String>,
    pub invoice_ids: Vec<String>,
    pub shipment_ids: Vec<String>,
    pub evidence: Vec<EvidenceRef>,
}

/// Isolated next-design / future quote cost comparison (NEVER mutates posted history or inventory).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FutureQuoteRequest {
    pub proposal_id: String,
    pub date: NaiveDate,
    pub baseline_work_order_id: String,
    pub proposed_revision: String,
    pub proposed_part_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub planned_units: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub proposed_unit_price: Decimal,
    /// Optional explicit fit-check status (`"verified"`, `"unverified"`, `"blocked"`).
    #[serde(default = "default_unverified")]
    pub physical_fit_status: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_unverified() -> String {
    "unverified".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FutureQuoteComparison {
    pub proposal_id: String,
    pub date: NaiveDate,
    pub baseline_work_order_id: String,
    pub baseline_revision: String,
    pub proposed_revision: String,
    pub proposed_part_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_actual_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub proposed_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_cost_for_planned_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub proposed_cost_for_planned_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub possible_savings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub historical_closed_gross_profit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub historical_closed_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_to_historical_profit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub existing_stock_value_unchanged: Decimal,
    pub physical_fit_status: String,
    pub uncertainties: Vec<String>,
    pub posted_to_ledger: bool,
}

/// Request to close an accounting month (verifies Trial Balance & reconciled statements first).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloseMonthRequest {
    pub year: i32,
    pub month: u8,
    /// Require all bank/card accounts with imported statements to be reconciled to `0.00`.
    #[serde(default = "default_true")]
    pub require_bank_reconciliation: bool,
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
    pub bank_reconciliations_verified: Vec<ReconciliationReport>,
    pub statements: BooksFinancialStatements,
}

/// Complete owner-facing dashboard covering the 5 Books areas (`Review`, `Money Out`, `Money In`,
/// `Builds & Margin`, `Close & Vault`) for both Web and native Mac clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerDashboard {
    pub as_of: NaiveDate,
    pub vault: VaultSummary,
    pub period_status: PeriodStatus,
    pub statements: BooksFinancialStatements,
    pub accounts: Vec<BooksAccount>,
    pub purchase_orders: Vec<BooksPurchaseOrder>,
    pub goods_receipts: Vec<BooksGoodsReceipt>,
    pub vendor_bills: VendorBillsReport,
    pub customer_invoices: CustomerInvoicesReport,
    pub builds: Vec<BooksBuildRecord>,
    pub shipments: Vec<BooksShipment>,
    pub stock: BooksStockReport,
    pub margin_traces: Vec<BuildSaleMarginTrace>,
    pub future_quotes: Vec<FutureQuoteComparison>,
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

/// Returns `true` when the workspace is configured for an `ag_farm` (IRS Schedule F) tenant.
pub fn is_ag_farm_workspace(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> bool {
    ws.business_profile() == Some(BusinessProfile::AgFarm)
        || catalog.values().any(|a| {
            a.tax_line_hint
                .as_deref()
                .is_some_and(|h| h.starts_with("Schedule F"))
        })
}

/// Returns `true` when an account represents an IRS Form 4797 asset or breeding livestock
/// disposition (excluded from Schedule F Gross Farm Income & Net Farm Profit / SE tax).
pub fn is_form_4797_account(
    acct: Option<&BooksAccount>,
    code: &str,
    line_hint: Option<&str>,
    is_ag_farm: bool,
) -> bool {
    if matches!(
        code,
        small_biz_accounts::FORM_4797_SEC_1231_GAIN_LOSS
            | small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE
            | "6590"
    ) {
        return true;
    }
    if let Some(a) = acct {
        if matches!(
            a.role,
            AccountRole::Form4797Sec1231 | AccountRole::Form4797Sec1245
        ) {
            return true;
        }
        if a.tax_line_hint
            .as_deref()
            .is_some_and(|h| h.trim().to_ascii_lowercase().starts_with("form 4797"))
        {
            return true;
        }
    }
    if line_hint.is_some_and(|h| h.trim().to_ascii_lowercase().starts_with("form 4797")) {
        return true;
    }
    if code == "4900" {
        if is_ag_farm {
            return true;
        }
        return match acct {
            None => true,
            Some(a) => {
                let lower = a.name.to_ascii_lowercase();
                lower.contains("breeding")
                    || lower.contains("disposal")
                    || lower.contains("4797")
            }
        };
    }
    false
}

/// Classifies an asset or contra-asset account into `"current"` or `"long_term"` by [`AccountRole`].
pub fn classify_asset_class(acct: Option<&BooksAccount>, code: &str) -> &'static str {
    if let Some(a) = acct {
        match a.role {
            AccountRole::FixedAsset | AccountRole::ContraAsset => return "long_term",
            AccountRole::Bank
            | AccountRole::UndepositedFunds
            | AccountRole::ProcessorClearing
            | AccountRole::Receivable
            | AccountRole::Inventory
            | AccountRole::SubcontractorInventory => return "current",
            _ => {
                let lower = a.name.to_ascii_lowercase();
                if lower.contains("retained equity")
                    || lower.contains("equity investment")
                    || lower.contains("farmland")
                    || lower.contains("machinery")
                    || lower.contains("accumulated depreciation")
                    || lower.contains("fixed asset")
                {
                    return "long_term";
                }
            }
        }
    }
    if code == accounts::FIXED_ASSETS
        || code == accounts::ACCUMULATED_DEPRECIATION
        || code == accounts::COOP_RETAINED_EQUITY
        || code.starts_with("15")
        || code.starts_with("16")
        || code.starts_with("17")
        || code.starts_with("18")
    {
        "long_term"
    } else {
        "current"
    }
}

/// Classifies a liability or clearing account into `"current"` or `"long_term"` by [`AccountRole`].
///
/// `AccountRole::OperatingLoc` (`2510`), `CreditCard` (`2050`), `Payable` (`2100`),
/// `TaxPayable` (`2200`/`2220`/`2230`), `PayrollLiability` (`2250`), `DeferredRevenue` (`2300`),
/// and `ReceiptClearing` (`2110`) classify as `"current"`; `AccountRole::LoanPayable`
/// (`2500`/`2520`/`2530`) classifies as `"long_term"`.
pub fn classify_liability_class(acct: Option<&BooksAccount>, code: &str) -> &'static str {
    if let Some(a) = acct {
        match a.role {
            AccountRole::OperatingLoc
            | AccountRole::CreditCard
            | AccountRole::Payable
            | AccountRole::TaxPayable
            | AccountRole::PayrollLiability
            | AccountRole::DeferredRevenue
            | AccountRole::ReceiptClearing => return "current",
            AccountRole::LoanPayable => return "long_term",
            _ => {}
        }
    }
    if code == accounts::OPERATING_LOC
        || matches!(
            code,
            accounts::CREDIT_CARD
                | accounts::ACCOUNTS_PAYABLE
                | accounts::GR_IR_CLEARING
                | accounts::TAX_PAYABLE
                | accounts::WITHHOLDING_TAX_PAYABLE
                | accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
                | accounts::CREW_TIPS_PAYABLE
                | accounts::DEFERRED_REVENUE
                | accounts::INTERCOMPANY_PAYABLE
        )
    {
        "current"
    } else if code == accounts::LOANS_PAYABLE
        || code.starts_with("25")
        || code.starts_with("26")
        || code.starts_with("27")
        || code.starts_with("28")
    {
        "long_term"
    } else {
        "current"
    }
}

/// Builds a Current vs. Long-Term classified Balance Sheet from a [`BalanceSheet`] and CoA catalog.
pub fn build_classified_balance_sheet(
    bs: &BalanceSheet,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    is_ag_farm: bool,
) -> ClassifiedBalanceSheet {
    let ccy = bs.functional_currency;
    let mut current_assets = Vec::new();
    let mut long_term_assets = Vec::new();
    let mut total_current_assets = Decimal::ZERO;
    let mut total_long_term_assets = Decimal::ZERO;

    for (code, amt) in &bs.assets {
        let acct = catalog.get(code);
        let cls = classify_asset_class(acct, code.as_str());
        let bal = norm_zero(*amt, ccy);
        let row = ClassifiedBalanceSheetLine {
            account_code: code.clone(),
            account_name: acct
                .map(|a| a.name.clone())
                .unwrap_or_else(|| code.as_str().to_string()),
            account_role: acct.map(|a| a.role).unwrap_or(AccountRole::Other),
            classification: cls.to_string(),
            balance: bal,
        };
        if cls == "long_term" {
            total_long_term_assets += bal;
            long_term_assets.push(row);
        } else {
            total_current_assets += bal;
            current_assets.push(row);
        }
    }

    let mut current_liabilities = Vec::new();
    let mut long_term_liabilities = Vec::new();
    let mut total_current_liabilities = Decimal::ZERO;
    let mut total_long_term_liabilities = Decimal::ZERO;

    for (code, amt) in &bs.liabilities {
        // Never surface zero-balance SMB Crew Tips Payable (2250) on ag_farm tenants.
        if is_ag_farm && code.as_str() == accounts::CREW_TIPS_PAYABLE && amt.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let cls = classify_liability_class(acct, code.as_str());
        let bal = norm_zero(*amt, ccy);
        let row = ClassifiedBalanceSheetLine {
            account_code: code.clone(),
            account_name: acct
                .map(|a| a.name.clone())
                .unwrap_or_else(|| code.as_str().to_string()),
            account_role: acct.map(|a| a.role).unwrap_or(AccountRole::Other),
            classification: cls.to_string(),
            balance: bal,
        };
        if cls == "long_term" {
            total_long_term_liabilities += bal;
            long_term_liabilities.push(row);
        } else {
            total_current_liabilities += bal;
            current_liabilities.push(row);
        }
    }

    let tca = norm_zero(total_current_assets, ccy);
    let tlta = norm_zero(total_long_term_assets, ccy);
    let tcl = norm_zero(total_current_liabilities, ccy);
    let tltl = norm_zero(total_long_term_liabilities, ccy);
    ClassifiedBalanceSheet {
        as_of: bs.as_of,
        current_assets,
        total_current_assets: tca,
        long_term_assets,
        total_long_term_assets: tlta,
        current_liabilities,
        total_current_liabilities: tcl,
        long_term_liabilities,
        total_long_term_liabilities: tltl,
        working_capital: norm_zero(tca - tcl, ccy),
    }
}

pub(crate) const FARM_TAX_LINE: &str = "Schedule F Line 29";

/// The farm tax expense needs an explicit mapping. An import can reuse its number for another expense.
pub(crate) fn farm_template_hint(code: &str) -> Option<&'static str> {
    ag_farm_schedule_f_line_hint(code).filter(|hint| *hint != FARM_TAX_LINE)
}

pub(crate) fn extract_schedule_f_line_key(hint: &str) -> Option<String> {
    let lower = hint.trim().to_ascii_lowercase();
    let pos = lower.find("schedule f")?;
    let after = &lower[pos + "schedule f".len()..];
    let line_pos = after.find("line ")?;
    let rest = after[line_pos + "line ".len()..].trim_start();
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn form_4797_part_label(acct: Option<&BooksAccount>, code: &str, hint: Option<&str>) -> String {
    if let Some(h) = hint {
        let lower = h.to_ascii_lowercase();
        if lower.contains("part iii") || lower.contains("1245") {
            return "Form 4797 Part III".to_string();
        }
        if lower.contains("part ii") {
            return "Form 4797 Part II".to_string();
        }
        if lower.contains("part i") || lower.contains("1231") {
            return "Form 4797 Part I".to_string();
        }
    }
    if let Some(a) = acct {
        match a.role {
            AccountRole::Form4797Sec1245 => return "Form 4797 Part III".to_string(),
            AccountRole::Form4797Sec1231 => return "Form 4797 Part I".to_string(),
            _ => {}
        }
    }
    if code == small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE {
        "Form 4797 Part III".to_string()
    } else if code == "6590" {
        "Form 4797 Part I / Part II".to_string()
    } else {
        "Form 4797 Part I".to_string()
    }
}

/// Extracts all Form 4797 disposition lines from an [`IncomeStatement`].
pub fn extract_form_4797_dispositions(
    is: &IncomeStatement,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &bomcad_finance::ChartOfAccounts,
    is_ag_farm: bool,
) -> (Vec<Form4797DispositionLine>, Decimal) {
    let ccy = is.functional_currency;
    let mut rows = Vec::new();
    let mut net_total = Decimal::ZERO;
    for (code, amt) in &is.account_balances {
        if amt.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let hint = acct
            .and_then(|a| a.tax_line_hint.as_deref())
            .or_else(|| is_ag_farm.then(|| ag_farm_schedule_f_line_hint(code.as_str())).flatten());
        if !is_form_4797_account(acct, code.as_str(), hint, is_ag_farm) {
            continue;
        }
        let acct_type = acct
            .map(|a| a.account_type)
            .unwrap_or_else(|| coa.classify(code));
        // On IncomeStatement, revenue balances are positive credits and expense balances are positive debits.
        let signed = match acct_type {
            AccountType::Revenue => *amt,
            AccountType::Expense => -*amt,
            _ => *amt,
        };
        let norm = norm_zero(signed, ccy);
        net_total += norm;
        let part = form_4797_part_label(acct, code.as_str(), hint);
        rows.push(Form4797DispositionLine {
            account_code: code.clone(),
            account_name: acct
                .map(|a| a.name.clone())
                .unwrap_or_else(|| code.as_str().to_string()),
            tax_line_hint: hint.unwrap_or(&part).to_string(),
            form_part: part,
            net_amount: norm,
        });
    }
    (rows, norm_zero(net_total, ccy))
}

/// Builds an on-screen IRS Schedule F (Form 1040) report from an already-computed [`IncomeStatement`].
pub fn build_schedule_f_report_from_is(
    is: &IncomeStatement,
    basis: AccountingBasis,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &bomcad_finance::ChartOfAccounts,
) -> ScheduleFReport {
    let ccy = is.functional_currency;
    const PART_I_SPECS: &[(&str, &str, &str)] = &[
        ("1a", "Sales of livestock and other resale items", "Schedule F Line 1a"),
        ("1b", "Cost or other basis of livestock or other items reported on line 1a", "Schedule F Line 1b"),
        ("2", "Sales of livestock, produce, grains, and other products you raised", "Schedule F Line 2"),
        ("3a", "Cooperative distributions (Form(s) 1099-PATR)", "Schedule F Line 3a"),
        ("3b", "Cooperative distributions — Taxable amount", "Schedule F Line 3b"),
        ("4a", "Agricultural program payments (USDA / ARC / PLC)", "Schedule F Line 4a"),
        ("4b", "Agricultural program payments — Taxable amount", "Schedule F Line 4b"),
        ("5a", "Commodity Credit Corporation (CCC) loans reported under election", "Schedule F Line 5a"),
        ("5b", "CCC loans forfeited", "Schedule F Line 5b"),
        ("5c", "CCC loans forfeited — Taxable amount", "Schedule F Line 5c"),
        ("6a", "Crop insurance proceeds and federal crop disaster payments — Amount received", "Schedule F Line 6a"),
        ("6b", "Crop insurance proceeds and federal crop disaster payments — Taxable amount", "Schedule F Line 6b"),
        ("6d", "Crop insurance proceeds deferred from previous year", "Schedule F Line 6d"),
        ("7", "Custom hire (machine work) income", "Schedule F Line 7"),
        ("8", "Other farm income", "Schedule F Line 8"),
    ];
    const PART_II_SPECS: &[(&str, &str, &str)] = &[
        ("10", "Car and truck expenses", "Schedule F Line 10"),
        ("11", "Chemicals", "Schedule F Line 11"),
        ("12", "Conservation expenses", "Schedule F Line 12"),
        ("13", "Custom hire (machine work)", "Schedule F Line 13"),
        ("14", "Depreciation and section 179 expense", "Schedule F Line 14"),
        ("15", "Employee benefit programs", "Schedule F Line 15"),
        ("16", "Feed", "Schedule F Line 16"),
        ("17", "Fertilizers and lime", "Schedule F Line 17"),
        ("18", "Freight and trucking", "Schedule F Line 18"),
        ("19", "Gasoline, fuel, and oil", "Schedule F Line 19"),
        ("20", "Insurance (other than health)", "Schedule F Line 20"),
        ("21a", "Interest — Mortgage (paid to banks, etc.)", "Schedule F Line 21a"),
        ("21b", "Interest — Other (operating LOC & machinery loans)", "Schedule F Line 21b"),
        ("22", "Labor hired", "Schedule F Line 22"),
        ("23", "Pension and profit-sharing plans", "Schedule F Line 23"),
        ("24a", "Rent or lease — Vehicles, machinery, and equipment", "Schedule F Line 24a"),
        ("24b", "Rent or lease — Other (land, animals, etc.)", "Schedule F Line 24b"),
        ("25", "Repairs and maintenance", "Schedule F Line 25"),
        ("26", "Seeds and plants", "Schedule F Line 26"),
        ("27", "Storage and warehousing", "Schedule F Line 27"),
        ("28", "Supplies", "Schedule F Line 28"),
        ("29", "Taxes", FARM_TAX_LINE),
        ("30", "Utilities", "Schedule F Line 30"),
        ("31", "Veterinary, breeding, and medicine", "Schedule F Line 31"),
        ("32", "Other farm expenses", "Schedule F Line 32"),
    ];

    let mut buckets: BTreeMap<String, Vec<ScheduleFAccountDetail>> = BTreeMap::new();
    let (form_4797_part_i_iii, form_4797_net_total) =
        extract_form_4797_dispositions(is, catalog, coa, true);

    for (code, amt) in &is.account_balances {
        if amt.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let ssot_hint = farm_template_hint(code.as_str());
        let live_hint = acct.and_then(|a| a.tax_line_hint.as_deref());
        let effective_hint = live_hint.or(ssot_hint);
        if is_form_4797_account(acct, code.as_str(), effective_hint, true) {
            continue;
        }
        let acct_type = acct
            .map(|a| a.account_type)
            .unwrap_or_else(|| coa.classify(code));
        let line_key = effective_hint
            .and_then(extract_schedule_f_line_key)
            .or_else(|| ssot_hint.and_then(extract_schedule_f_line_key))
            .unwrap_or_else(|| match acct.map(|a| a.role) {
                Some(AccountRole::PatronageIncome) => "3b".to_string(),
                Some(AccountRole::Cogs) => "1b".to_string(),
                Some(AccountRole::Depreciation) => "14".to_string(),
                Some(AccountRole::Fuel) => "19".to_string(),
                Some(AccountRole::MortgageInterest) => "21a".to_string(),
                Some(AccountRole::LoanInterest) => "21b".to_string(),
                Some(AccountRole::Payroll) => "22".to_string(),
                _ if acct_type == AccountType::Revenue => "8".to_string(),
                _ => "32".to_string(),
            });

        // Normalize bare numeric aliases while keeping distinct a/b/c/d sublines separate.
        let normalized_key = match line_key.as_str() {
            "1" => if acct_type == AccountType::Expense { "1b" } else { "1a" },
            "3" => "3b",
            "4" => "4b",
            "5" => "5a",
            "6" => "6b",
            "21" => "21b",
            "24" => "24b",
            other if PART_I_SPECS.iter().any(|(k, _, _)| *k == other)
                || PART_II_SPECS.iter().any(|(k, _, _)| *k == other) =>
            {
                other
            }
            _ => if acct_type == AccountType::Revenue { "8" } else { "32" },
        };

        buckets
            .entry(normalized_key.to_string())
            .or_default()
            .push(ScheduleFAccountDetail {
                account_code: code.clone(),
                account_name: acct
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| code.as_str().to_string()),
                amount: norm_zero(*amt, ccy),
            });
    }

    // Under IRS Pub. 225, qualified cooperative distributions (3a), agricultural program
    // payments (4a), CCC loans forfeited (5b), and crop insurance proceeds (6a) default to
    // taxable on 3b/4b/5c/6b when no explicit taxable sub-account is posted and the account
    // is not marked non-taxable, deferred, or already reported under IRC § 77.
    for &(gross_key, taxable_key) in &[("3a", "3b"), ("4a", "4b"), ("5b", "5c"), ("6a", "6b")] {
        let has_explicit_taxable = buckets
            .get(taxable_key)
            .is_some_and(|list| !list.is_empty());
        if !has_explicit_taxable
            && let Some(gross_accounts) = buckets.get(gross_key).cloned()
        {
            let is_non_taxable = |s: &str| {
                let lc = s.to_ascii_lowercase();
                lc.contains("non-taxable")
                    || lc.contains("nontaxable")
                    || lc.contains("deferred")
                    || lc.contains("exempt")
                    || lc.contains("personal")
                    || lc.contains("already reported")
                    || lc.contains("sec. 77")
                    || lc.contains("section 77")
                    || lc.contains("§ 77")
                    || lc.contains("§77")
            };
            let default_taxable: Vec<ScheduleFAccountDetail> = gross_accounts
                .into_iter()
                .filter(|detail| {
                    let hint = catalog
                        .get(&detail.account_code)
                        .and_then(|a| a.tax_line_hint.as_deref())
                        .unwrap_or("");
                    !is_non_taxable(&detail.account_name) && !is_non_taxable(hint)
                })
                .collect();
            if !default_taxable.is_empty() {
                buckets.insert(taxable_key.to_string(), default_taxable);
            }
        }
    }

    let mut part_i_income = Vec::new();
    let mut line_1a_amt = Decimal::ZERO;
    let mut line_1b_amt = Decimal::ZERO;
    let mut gross_income = Decimal::ZERO;

    // IRS Schedule F Part I Line 9 sums only the taxable right-column lines:
    // 1c, 2, 3b, 4b, 5a, 5c, 6b, 6d, 7, and 8.
    for &(key, label, irs_ref) in PART_I_SPECS {
        let accounts_list = buckets.remove(key).unwrap_or_default();
        let sum: Decimal = norm_zero(accounts_list.iter().map(|a| a.amount).sum(), ccy);
        if key == "1a" {
            line_1a_amt = sum;
        } else if key == "1b" {
            line_1b_amt = sum;
        } else if matches!(
            key,
            "2" | "3b" | "4b" | "5a" | "5c" | "6b" | "6d" | "7" | "8"
        ) {
            gross_income += sum;
        }
        part_i_income.push(ScheduleFLineItem {
            line: key.to_string(),
            label: label.to_string(),
            irs_reference: irs_ref.to_string(),
            amount: sum,
            accounts: accounts_list,
        });
        if key == "1b" {
            let line_1c = norm_zero(line_1a_amt - line_1b_amt, ccy);
            gross_income += line_1c;
            part_i_income.push(ScheduleFLineItem {
                line: "1c".to_string(),
                label: "Subtract line 1b from line 1a (net resale livestock)".to_string(),
                irs_reference: "Schedule F Line 1c".to_string(),
                amount: line_1c,
                accounts: Vec::new(),
            });
        }
    }
    let gross_farm_income_line_9 = norm_zero(gross_income, ccy);

    let mut part_ii_expenses = Vec::new();
    let mut total_expenses = Decimal::ZERO;
    for &(key, label, irs_ref) in PART_II_SPECS {
        let accounts_list = buckets.remove(key).unwrap_or_default();
        let sum: Decimal = norm_zero(accounts_list.iter().map(|a| a.amount).sum(), ccy);
        total_expenses += sum;
        part_ii_expenses.push(ScheduleFLineItem {
            line: key.to_string(),
            label: label.to_string(),
            irs_reference: irs_ref.to_string(),
            amount: sum,
            accounts: accounts_list,
        });
    }
    let total_farm_expenses_line_33 = norm_zero(total_expenses, ccy);
    let net_farm_profit_line_34 =
        norm_zero(gross_farm_income_line_9 - total_farm_expenses_line_33, ccy);
    let total_comprehensive_net_income =
        norm_zero(net_farm_profit_line_34 + form_4797_net_total, ccy);

    ScheduleFReport {
        company: is.company.to_string(),
        from: is.from,
        to: is.to,
        basis,
        currency: ccy,
        part_i_income,
        gross_farm_income_line_9,
        part_ii_expenses,
        total_farm_expenses_line_33,
        net_farm_profit_line_34,
        form_4797_part_i_iii,
        form_4797_net_total,
        total_comprehensive_net_income,
    }
}

/// Attaches non-reversed IRC § 77 CCC forfeiture informational credits (`4153`) to Schedule F
/// Line 5b while keeping Line 5c, Line 9, and Net Farm Profit aligned with Cash and Accrual P&L.
pub(crate) fn apply_sec77_ccc_forfeited_memo(
    ws: &BooksWorkspace,
    engine: &bomcad_finance::FinanceEngine,
    is: &IncomeStatement,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    report: &mut ScheduleFReport,
) -> ErpResult<()> {
    let memo_code = AccountCode::from(crate::ag_domain::CCC_SEC77_FORFEITED_MEMO_ACCOUNT);
    if is
        .account_balances
        .get(&memo_code)
        .is_some_and(|v| !v.is_zero())
    {
        return Ok(());
    }
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;
    let opening_ids = load_opening_journal_ids(ws)?;
    let reversed_ids: BTreeSet<&str> = entries
        .iter()
        .filter_map(|e| e.reverses_entry_id.as_deref())
        .collect();
    let mut total = Decimal::ZERO;
    for entry in &entries {
        if entry.posting_date < report.from
            || entry.posting_date > report.to
            || entry.reverses_entry_id.is_some()
            || reversed_ids.contains(entry.id.as_str())
            || is_opening_journal(entry, &opening_ids)
        {
            continue;
        }
        for line in &entry.lines {
            if line.account == memo_code {
                total += line.functional_credit - line.functional_debit;
            }
        }
    }
    let ccy = report.currency;
    let total = norm_zero(total, ccy);
    if total.is_zero() {
        return Ok(());
    }
    if let Some(line_5b) = report.part_i_income.iter_mut().find(|l| l.line == "5b") {
        let acct_name = catalog
            .get(&memo_code)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| {
                "CCC Loans Forfeited (Already Reported Under IRC § 77)".to_string()
            });
        line_5b.amount = norm_zero(line_5b.amount + total, ccy);
        line_5b.accounts.push(ScheduleFAccountDetail {
            account_code: memo_code,
            account_name: acct_name,
            amount: total,
        });
    }
    Ok(())
}

/// Computes an on-screen IRS Schedule F (Form 1040) report for `[from, to]` under `basis`.
pub fn build_schedule_f_report(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
) -> ErpResult<ScheduleFReport> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "Schedule F end date {to} precedes start date {from}"
        )));
    }
    let engine = build_finance_engine(ws)?;
    let catalog = load_accounts_catalog(ws)?;
    let is = match basis {
        AccountingBasis::Accrual => engine.income_statement(ws.store(), ws.company(), from, to)?,
        AccountingBasis::Cash => compute_cash_basis_income_statement(ws, from, to)?,
    };
    let mut report = build_schedule_f_report_from_is(&is, basis, &catalog, engine.coa());
    apply_sec77_ccc_forfeited_memo(ws, &engine, &is, &catalog, &mut report)?;
    Ok(report)
}

pub(crate) fn workspace_fiscal_year_start_month(ws: &BooksWorkspace) -> u32 {
    if let Some(db) = ws.tenant_db()
        && let Ok(Some(se)) = db.with_reader(|conn| {
            MasterStore::get::<bomcad_master::CompanyRecord>(conn, ws.company().as_str())
        })
    {
        return u32::from(se.data.fiscal_year_start_month.clamp(1, 12));
    }
    u32::from(ws.meta().fiscal_year_start_month.clamp(1, 12))
}

fn is_cash_basis_excluded_asset(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if matches!(
        bomcad_finance::sap_alpha_strip(code.as_str()),
        accounts::ACCOUNTS_RECEIVABLE | accounts::INTERCOMPANY_RECEIVABLE
    ) {
        return true;
    }
    catalog
        .get(code)
        .is_some_and(|a| a.role == AccountRole::Receivable)
}

fn is_cash_basis_deferred_revenue(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if bomcad_finance::sap_alpha_strip(code.as_str()) == accounts::DEFERRED_REVENUE {
        return true;
    }
    catalog
        .get(code)
        .is_some_and(|a| a.role == AccountRole::DeferredRevenue)
}

fn is_cash_basis_excluded_payable(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if matches!(
        bomcad_finance::sap_alpha_strip(code.as_str()),
        accounts::ACCOUNTS_PAYABLE | accounts::INTERCOMPANY_PAYABLE
    ) {
        return true;
    }
    catalog
        .get(code)
        .is_some_and(|a| a.role == AccountRole::Payable)
}

fn is_cash_basis_excluded_liability(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    is_cash_basis_excluded_payable(catalog, code) || is_cash_basis_deferred_revenue(catalog, code)
}

fn pnl_lines_net_income(lines: &[RecognizedPnlLine]) -> Decimal {
    lines.iter().fold(Decimal::ZERO, |acc, l| {
        if l.is_revenue {
            acc + l.signed_amount
        } else {
            acc - l.signed_amount
        }
    })
}

fn distribute_exact_amount(
    targets: &[(AccountCode, Decimal)],
    total_delta: Decimal,
    ccy: Currency,
) -> Vec<(AccountCode, Decimal)> {
    if targets.is_empty() || total_delta.is_zero() {
        return Vec::new();
    }
    if targets.len() == 1 {
        return vec![(targets[0].0.clone(), total_delta)];
    }
    let weight_sum: Decimal = targets.iter().map(|(_, w)| w.abs()).sum();
    if weight_sum.is_zero() {
        return vec![(targets[0].0.clone(), total_delta)];
    }
    let mut out = Vec::with_capacity(targets.len());
    let mut allocated = Decimal::ZERO;
    let mut largest_idx = 0usize;
    let mut largest_weight = Decimal::ZERO;
    for (idx, (acct, weight)) in targets.iter().enumerate() {
        let abs_w = weight.abs();
        if abs_w > largest_weight {
            largest_weight = abs_w;
            largest_idx = idx;
        }
        let share = round_ccy(total_delta * abs_w / weight_sum, ccy);
        allocated += share;
        out.push((acct.clone(), share));
    }
    let remainder = total_delta - allocated;
    if !remainder.is_zero() {
        out[largest_idx].1 += remainder;
    }
    out
}

fn find_cash_basis_ar_account(
    entry: &JournalEntry,
    fallback: Option<&JournalEntry>,
    coa: &bomcad_finance::ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> AccountCode {
    for candidate in std::iter::once(entry).chain(fallback) {
        if let Some(line) = candidate.lines.iter().find(|l| {
            matches!(
                coa.classify(&l.account),
                AccountType::Asset | AccountType::ContraAsset
            ) && is_cash_basis_excluded_asset(catalog, &l.account)
        }) {
            return line.account.clone();
        }
    }
    AccountCode::from(accounts::ACCOUNTS_RECEIVABLE)
}

fn find_cash_basis_ap_account(
    entry: &JournalEntry,
    fallback: Option<&JournalEntry>,
    coa: &bomcad_finance::ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> AccountCode {
    for candidate in std::iter::once(entry).chain(fallback) {
        if let Some(line) = candidate.lines.iter().find(|l| {
            matches!(
                coa.classify(&l.account),
                AccountType::Liability | AccountType::Clearing
            ) && is_cash_basis_excluded_payable(catalog, &l.account)
        }) {
            return line.account.clone();
        }
    }
    AccountCode::from(accounts::ACCOUNTS_PAYABLE)
}

fn find_non_pnl_asset_account(
    entry: &JournalEntry,
    coa: &bomcad_finance::ChartOfAccounts,
) -> AccountCode {
    entry
        .lines
        .iter()
        .find(|l| {
            matches!(
                coa.classify(&l.account),
                AccountType::Asset | AccountType::ContraAsset
            ) && !(l.functional_debit - l.functional_credit).is_zero()
        })
        .map(|l| l.account.clone())
        .unwrap_or_else(|| AccountCode::from("1360"))
}

#[allow(clippy::too_many_arguments)]
fn apply_branch5_bs_residual(
    entry: &JournalEntry,
    coa: &bomcad_finance::ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    residual: Decimal,
    entry_cash_ni: Decimal,
    ccy: Currency,
    assets: &mut BTreeMap<AccountCode, Decimal>,
    liabilities: &mut BTreeMap<AccountCode, Decimal>,
    equity_accounts: &mut BTreeMap<AccountCode, Decimal>,
) {
    if residual.is_zero() {
        return;
    }

    let mut excl_assets_map: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut excl_liabs_map: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for l in &entry.lines {
        match coa.classify(&l.account) {
            AccountType::Asset | AccountType::ContraAsset
                if is_cash_basis_excluded_asset(catalog, &l.account) =>
            {
                let delta = l.functional_debit - l.functional_credit;
                if !delta.is_zero() {
                    *excl_assets_map
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                }
            }
            AccountType::Liability | AccountType::Clearing
                if is_cash_basis_excluded_liability(catalog, &l.account) =>
            {
                let delta = l.functional_credit - l.functional_debit;
                if !delta.is_zero() {
                    *excl_liabs_map
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                }
            }
            _ => {}
        }
    }
    let excl_assets: Vec<(AccountCode, Decimal)> = excl_assets_map
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();
    let excl_liabs: Vec<(AccountCode, Decimal)> = excl_liabs_map
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();

    if !excl_assets.is_empty() && excl_liabs.is_empty() {
        for (acct, delta) in distribute_exact_amount(&excl_assets, residual, ccy) {
            *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
        }
        return;
    }
    if excl_assets.is_empty() && !excl_liabs.is_empty() {
        for (acct, delta) in distribute_exact_amount(&excl_liabs, residual, ccy) {
            *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
        }
        return;
    }
    if !excl_assets.is_empty() && !excl_liabs.is_empty() {
        let net_excl_assets: Decimal = excl_assets.iter().map(|(_, v)| *v).sum();
        let net_excl_liabs: Decimal = excl_liabs.iter().map(|(_, v)| *v).sum();
        if net_excl_assets - net_excl_liabs == residual {
            for (acct, v) in excl_assets {
                *assets.entry(acct).or_insert(Decimal::ZERO) -= v;
            }
            for (acct, v) in excl_liabs {
                *liabilities.entry(acct).or_insert(Decimal::ZERO) -= v;
            }
        } else if residual > Decimal::ZERO {
            for (acct, delta) in distribute_exact_amount(&excl_assets, residual, ccy) {
                *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
            }
        } else {
            for (acct, delta) in distribute_exact_amount(&excl_liabs, residual, ccy) {
                *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
            }
        }
        return;
    }

    if entry_cash_ni.is_zero() {
        for l in &entry.lines {
            match coa.classify(&l.account) {
                AccountType::Asset | AccountType::ContraAsset => {
                    *assets.entry(l.account.clone()).or_insert(Decimal::ZERO) -=
                        l.functional_debit - l.functional_credit;
                }
                AccountType::Liability | AccountType::Clearing => {
                    *liabilities
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) -= l.functional_credit - l.functional_debit;
                }
                AccountType::Equity => {
                    *equity_accounts
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) -= l.functional_credit - l.functional_debit;
                }
                AccountType::Revenue | AccountType::Expense => {}
            }
        }
        return;
    }

    let mut non_pnl_assets: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut non_pnl_liabs: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for l in &entry.lines {
        match coa.classify(&l.account) {
            AccountType::Asset | AccountType::ContraAsset => {
                *non_pnl_assets
                    .entry(l.account.clone())
                    .or_insert(Decimal::ZERO) += l.functional_debit - l.functional_credit;
            }
            AccountType::Liability | AccountType::Clearing => {
                *non_pnl_liabs
                    .entry(l.account.clone())
                    .or_insert(Decimal::ZERO) += l.functional_credit - l.functional_debit;
            }
            _ => {}
        }
    }
    let asset_targets: Vec<(AccountCode, Decimal)> = non_pnl_assets
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();
    let liab_targets: Vec<(AccountCode, Decimal)> = non_pnl_liabs
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();
    if residual > Decimal::ZERO && !asset_targets.is_empty() {
        for (acct, delta) in distribute_exact_amount(&asset_targets, residual, ccy) {
            *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
        }
    } else if !liab_targets.is_empty() {
        for (acct, delta) in distribute_exact_amount(&liab_targets, residual, ccy) {
            *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
        }
    } else if !asset_targets.is_empty() {
        for (acct, delta) in distribute_exact_amount(&asset_targets, residual, ccy) {
            *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
        }
    }
}

/// Computes a Cash-Basis Balance Sheet as of `as_of` directly from ledger journals, removing only
/// the receivable, payable, and deferred-revenue balances attributable to unrecognized accrual P&L
/// while preserving non-P&L balance-sheet payables and receivables, tying `current_period_net_income`
/// to Cash-Basis Net Income for `[fy_start, as_of]`, and computing Retained Earnings (`3100`) from
/// cumulative prior-fiscal-year Cash-Basis Net Income plus direct non-closing equity postings.
pub fn compute_cash_basis_balance_sheet(
    ws: &BooksWorkspace,
    engine: &bomcad_finance::FinanceEngine,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    as_of: NaiveDate,
    fiscal_year_start_month: u32,
) -> ErpResult<BalanceSheet> {
    let ccy = ws.currency();
    let fy_start = bomcad_finance::fiscal_year_start(as_of, fiscal_year_start_month);
    let eval = evaluate_cash_basis_ledger(ws, engine, catalog, fy_start, as_of, true)?;

    let mut assets = eval.assets;
    for bal in assets.values_mut() {
        *bal = norm_zero(*bal, ccy);
    }
    assets.retain(|_, bal| !bal.is_zero());
    let total_assets = norm_zero(assets.values().copied().sum(), ccy);

    let mut liabilities = eval.liabilities;
    for bal in liabilities.values_mut() {
        *bal = norm_zero(*bal, ccy);
    }
    liabilities.retain(|_, bal| !bal.is_zero());
    let total_liabilities = norm_zero(liabilities.values().copied().sum(), ccy);

    let mut equity_accounts = eval.equity_accounts;
    let retained_earnings_code = equity_accounts
        .keys()
        .find(|k| bomcad_finance::sap_alpha_strip(k.as_str()) == accounts::RETAINED_EARNINGS)
        .cloned()
        .or_else(|| {
            engine
                .coa()
                .all()
                .find(|d| {
                    bomcad_finance::sap_alpha_strip(d.code.as_str()) == accounts::RETAINED_EARNINGS
                })
                .map(|d| d.code.clone())
        })
        .unwrap_or_else(|| AccountCode::from(accounts::RETAINED_EARNINGS));
    if !eval.prior_cash_net_income.is_zero() {
        *equity_accounts
            .entry(retained_earnings_code)
            .or_insert(Decimal::ZERO) += eval.prior_cash_net_income;
    }
    for bal in equity_accounts.values_mut() {
        *bal = norm_zero(*bal, ccy);
    }
    equity_accounts.retain(|_, bal| !bal.is_zero());

    let current_period_net_income = norm_zero(pnl_lines_net_income(&eval.pnl_lines), ccy);
    let posted_equity = norm_zero(equity_accounts.values().copied().sum(), ccy);
    let total_equity = norm_zero(posted_equity + current_period_net_income, ccy);

    if total_assets != total_liabilities + total_equity {
        return Err(ErpError::Validation(format!(
            "cash-basis balance sheet out of balance for '{}' on {as_of}: assets ({total_assets}) != liabilities ({total_liabilities}) + equity ({total_equity})",
            ws.company()
        )));
    }

    Ok(BalanceSheet {
        company: ws.company().clone(),
        as_of,
        functional_currency: ccy,
        assets,
        total_assets,
        liabilities,
        total_liabilities,
        equity_accounts,
        current_period_net_income,
        total_equity,
        is_balanced: true,
    })
}

/// Computes complete financial statements (Trial Balance, Accrual or Cash-Basis P&L and Balance
/// Sheet, Multi-Bank Cash Flow, Cash-Basis summary, and Schedule F on `ag_farm`) live from
/// `bomcad-finance`.
pub fn financial_statements(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
) -> ErpResult<BooksFinancialStatements> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "financial statements end date {to} precedes start date {from}"
        )));
    }
    let engine = build_finance_engine(ws)?;
    let catalog = load_accounts_catalog(ws)?;
    let is_ag_farm = is_ag_farm_workspace(ws, &catalog);
    let fy_start_month = workspace_fiscal_year_start_month(ws);
    let tb = engine.trial_balance_with_fy_start(ws.store(), ws.company(), to, fy_start_month)?;
    let accrual_is = engine.income_statement(ws.store(), ws.company(), from, to)?;
    let cash_is = compute_cash_basis_income_statement(ws, from, to)?;
    let mut bs = match basis {
        AccountingBasis::Accrual => {
            engine.balance_sheet_with_fy_start(ws.store(), ws.company(), to, fy_start_month)?
        }
        AccountingBasis::Cash => {
            compute_cash_basis_balance_sheet(ws, &engine, &catalog, to, fy_start_month)?
        }
    };
    if is_ag_farm {
        let tips_code = AccountCode::from(accounts::CREW_TIPS_PAYABLE);
        if bs.liabilities.get(&tips_code).is_some_and(Decimal::is_zero) {
            bs.liabilities.remove(&tips_code);
        }
    }
    let cf = compute_multi_bank_cash_flow(ws, from, to)?;

    let cash_expenses = cash_is.total_cogs
        + cash_is.total_variances
        + cash_is.total_opex
        - cash_is.total_fx_gain_loss;
    let cash_basis_summary = CashBasisProfitAndLoss {
        from,
        to,
        cash_receipts_revenue: cash_is.total_revenue,
        cash_disbursements_expense: cash_expenses,
        net_cash_income: cash_is.net_income,
        note: "IRS Cash-Basis P&L: revenue on cash/bank/card/processor/Undeposited Funds settlement (with grain settlement gross-up), expenses on payment, credit-card, or operating LOC draw date (Rev. Rul. 78-38), non-cash depreciation preserved, and financing/investing/tax/equity transfers excluded.".to_string(),
    };

    let is = match basis {
        AccountingBasis::Accrual => accrual_is,
        AccountingBasis::Cash => cash_is,
    };

    let ccy = ws.currency();
    let ledger_imbalance = norm_zero((tb.total_debits - tb.total_credits).abs(), ccy);

    // Account numbers vary by chart. On a farm, 6200 is crop insurance and
    // 6210 is mortgage interest. Aggregate by role across all bank accounts.
    let mut processor_fees = Decimal::ZERO;
    let mut bank_fees = Decimal::ZERO;
    let mut depreciation_expense = Decimal::ZERO;
    let mut fuel_expense = Decimal::ZERO;

    for (code, amt) in &is.account_balances {
        let acct = catalog.get(code);
        let role = acct.map(|a| a.role).unwrap_or(AccountRole::Other);
        let lower_name = acct
            .map(|a| a.name.to_ascii_lowercase())
            .unwrap_or_default();

        if role == AccountRole::Depreciation || is_depreciation_expense_account(&catalog, code) {
            depreciation_expense += *amt;
        }
        if role == AccountRole::Fuel {
            fuel_expense += *amt;
        }

        let is_processor_fee_acct = lower_name.contains("processor fee")
            || lower_name.contains("processing fee")
            || lower_name.contains("merchant fee")
            || (lower_name.contains("stripe") && lower_name.contains("fee"))
            || (!is_ag_farm
                && code.as_str() == small_biz_accounts::PROCESSOR_FEES
                && !lower_name.contains("insurance"));
        if is_processor_fee_acct {
            processor_fees += *amt;
        }

        let is_bank_fee_acct = lower_name.contains("bank fee")
            || lower_name.contains("bank & wire")
            || lower_name.contains("wire fee")
            || lower_name.contains("bank service")
            || (!is_ag_farm
                && code.as_str() == small_biz_accounts::BANK_FEES
                && !lower_name.contains("interest")
                && !lower_name.contains("mortgage"));
        if is_bank_fee_acct {
            bank_fees += *amt;
        }
    }

    let sum_role_dr_minus_cr = |target: AccountRole, fallback: &str| -> Decimal {
        let matching: Vec<&AccountCode> = catalog
            .values()
            .filter(|a| a.role == target)
            .map(|a| &a.code)
            .collect();
        if matching.is_empty() {
            tb.account_debit_minus_credit(fallback)
        } else {
            matching
                .into_iter()
                .map(|c| tb.account_debit_minus_credit(c.as_str()))
                .sum()
        }
    };

    let checking_balance = norm_zero(
        sum_role_dr_minus_cr(AccountRole::Bank, small_biz_accounts::CHECKING),
        ccy,
    );
    let card_balance = norm_zero(
        -sum_role_dr_minus_cr(AccountRole::CreditCard, small_biz_accounts::CREDIT_CARD),
        ccy,
    );
    let operating_loc_balance = norm_zero(
        -sum_role_dr_minus_cr(AccountRole::OperatingLoc, accounts::OPERATING_LOC),
        ccy,
    );
    let processor_balance = norm_zero(
        sum_role_dr_minus_cr(
            AccountRole::ProcessorClearing,
            small_biz_accounts::PROCESSOR_CLEARING,
        ),
        ccy,
    );
    let receipt_clearing_balance = norm_zero(
        -sum_role_dr_minus_cr(AccountRole::ReceiptClearing, accounts::GR_IR_CLEARING),
        ccy,
    );
    let tax_payable_balance = norm_zero(-tb.account_debit_minus_credit(accounts::TAX_PAYABLE), ccy);
    let opening_equity_balance = norm_zero(
        -tb.account_debit_minus_credit(small_biz_accounts::OPENING_EQUITY),
        ccy,
    );

    let (form_4797_dispositions, form_4797_net_total) =
        extract_form_4797_dispositions(&is, &catalog, engine.coa(), is_ag_farm);
    let schedule_f = if is_ag_farm {
        let mut sf = build_schedule_f_report_from_is(&is, basis, &catalog, engine.coa());
        apply_sec77_ccc_forfeited_memo(ws, &engine, &is, &catalog, &mut sf)?;
        Some(sf)
    } else {
        None
    };
    let balance_sheet_classification =
        Some(build_classified_balance_sheet(&bs, &catalog, is_ag_farm));

    Ok(BooksFinancialStatements {
        from,
        to,
        basis,
        balance_sheet_basis: basis,
        trial_balance: tb,
        income_statement: is,
        balance_sheet: bs,
        cash_flow: cf,
        cash_basis_summary,
        ledger_imbalance,
        processor_fees: norm_zero(processor_fees, ccy),
        bank_fees: norm_zero(bank_fees, ccy),
        checking_balance,
        card_balance,
        processor_balance,
        receipt_clearing_balance,
        tax_payable_balance,
        opening_equity_balance,
        operating_loc_balance,
        depreciation_expense: norm_zero(depreciation_expense, ccy),
        fuel_expense: norm_zero(fuel_expense, ccy),
        form_4797_dispositions,
        form_4797_net_total,
        schedule_f,
        balance_sheet_classification,
    })
}

fn load_opening_journal_ids(ws: &BooksWorkspace) -> ErpResult<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        event_type: Some("books.opening_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in events {
        if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
            ids.insert(je_id.to_string());
        }
    }
    Ok(ids)
}

fn is_opening_journal(entry: &JournalEntry, opening_ids: &BTreeSet<String>) -> bool {
    opening_ids.contains(&entry.id)
        || entry.id.starts_with("OPEN-")
        || entry.id.starts_with("JE-OPEN-")
        || entry.reference.starts_with("OPEN:")
        || entry.reference.starts_with("OPEN-")
}

fn journal_entry_source_and_adjusting(entry: &JournalEntry) -> (Option<String>, bool) {
    let explicit_source = entry.lines.iter().find_map(|l| {
        l.dimensions.as_ref().and_then(|d| {
            d.custom
                .get("source")
                .or_else(|| d.custom.get("journal_source"))
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
    });
    let explicit_adjusting = entry.lines.iter().any(|l| {
        l.dimensions.as_ref().is_some_and(|d| {
            d.custom
                .get("is_adjusting_entry")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
        })
    });
    let ref_upper = entry.reference.trim().to_ascii_uppercase();
    let prefix_adjusting = entry.id.starts_with("CPA-ADJ-")
        || entry.id.starts_with("AJE-")
        || ref_upper.starts_with("CPA-ADJ")
        || ref_upper.starts_with("AJE");
    let is_adjusting = entry.period.period == 13
        || explicit_adjusting
        || prefix_adjusting
        || explicit_source
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("cpa_adjustment"));
    let source = explicit_source.or_else(|| {
        if prefix_adjusting || entry.period.period == 13 {
            Some("cpa_adjustment".to_string())
        } else {
            None
        }
    });
    (source, is_adjusting)
}

fn is_manual_or_adjusting_journal(entry: &JournalEntry) -> bool {
    let (source, is_adjusting) = journal_entry_source_and_adjusting(entry);
    is_adjusting
        || source.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case("cpa_adjustment") || s.eq_ignore_ascii_case("manual")
        })
        || entry.id.starts_with("JE-")
}

fn is_fixed_asset_account(catalog: &BTreeMap<AccountCode, BooksAccount>, code: &AccountCode) -> bool {
    let s = code.as_str();
    s == accounts::FIXED_ASSETS
        || s == accounts::ACCUMULATED_DEPRECIATION
        || s.starts_with("15")
        || catalog.get(code).is_some_and(|a| {
            matches!(a.role, AccountRole::FixedAsset | AccountRole::ContraAsset)
        })
}

fn is_financing_liability_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    let s = code.as_str();
    s == accounts::OPERATING_LOC
        || s == accounts::LOANS_PAYABLE
        || s.starts_with("25")
        || catalog.get(code).is_some_and(|a| {
            matches!(a.role, AccountRole::OperatingLoc | AccountRole::LoanPayable)
        })
}

fn is_depreciation_expense_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    let s = code.as_str();
    s == accounts::DEPRECIATION_EXPENSE
        || s == "6800"
        || catalog
            .get(code)
            .is_some_and(|a| a.role == AccountRole::Depreciation)
}

fn compute_multi_bank_cash_flow(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<MultiBankCashFlow> {
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let opening_ids = load_opening_journal_ids(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;

    let fy_start_month = workspace_fiscal_year_start_month(ws);
    let end_bs = engine.balance_sheet_with_fy_start(ws.store(), ws.company(), to, fy_start_month)?;
    let mut beg_bs = match from.pred_opt() {
        Some(prev) => {
            engine.balance_sheet_with_fy_start(ws.store(), ws.company(), prev, fy_start_month)?
        }
        None => {
            engine.balance_sheet_with_fy_start(ws.store(), ws.company(), from, fy_start_month)?
        }
    };
    let is = engine.income_statement(ws.store(), ws.company(), from, to)?;

    // Fold any opening balance migration journals (`books.opening_recorded` / `OPEN-*`) posted
    // within `[from, to]` into the effective opening Balance Sheet so opening balances establish
    // `beginning_bank_cash` instead of polluting period operating/investing/financing cash flows!
    for e in &entries {
        if e.posting_date < from || e.posting_date > to || !is_opening_journal(e, &opening_ids) {
            continue;
        }
        for l in &e.lines {
            match engine.coa().classify(&l.account) {
                AccountType::Asset | AccountType::ContraAsset => {
                    let delta = l.functional_debit - l.functional_credit;
                    *beg_bs.assets.entry(l.account.clone()).or_insert(Decimal::ZERO) += delta;
                    beg_bs.total_assets += delta;
                }
                AccountType::Liability | AccountType::Clearing => {
                    let delta = l.functional_credit - l.functional_debit;
                    *beg_bs
                        .liabilities
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                    beg_bs.total_liabilities += delta;
                }
                AccountType::Equity => {
                    let delta = l.functional_credit - l.functional_debit;
                    *beg_bs
                        .equity_accounts
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                    beg_bs.total_equity += delta;
                }
                _ => {}
            }
        }
    }

    let bank_codes: Vec<AccountCode> = catalog
        .values()
        .filter(|a| a.role.is_cash_like())
        .map(|a| a.code.clone())
        .collect();
    let is_bank = |c: &AccountCode| bank_codes.iter().any(|b| b == c);

    let sum_banks = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| is_bank(k))
            .map(|(_, v)| *v)
            .sum()
    };

    let beginning_bank_cash = sum_banks(&beg_bs);
    let gl_total_bank_cash = sum_banks(&end_bs);

    let mut bank_account_balances = BTreeMap::new();
    for code in &bank_codes {
        let bal = end_bs.asset(code.as_str());
        if !bal.is_zero() || code.as_str() == small_biz_accounts::CHECKING {
            bank_account_balances.insert(code.as_str().to_string(), fmt_money_2(bal));
        }
    }

    // Separate non-cash depreciation on contra-asset (operating add-back) from fixed-asset purchases/disposals (investing).
    let mut period_depreciation_addback = Decimal::ZERO;
    for e in &entries {
        if e.posting_date < from || e.posting_date > to || is_opening_journal(e, &opening_ids) {
            continue;
        }
        let has_depr_exp = e
            .lines
            .iter()
            .any(|l| is_depreciation_expense_account(&catalog, &l.account));
        let touches_fixed_asset_cost = e.lines.iter().any(|l| {
            l.account.as_str() == accounts::FIXED_ASSETS
                || catalog
                    .get(&l.account)
                    .is_some_and(|a| a.role == AccountRole::FixedAsset)
        });
        if has_depr_exp && !touches_fixed_asset_cost {
            for l in &e.lines {
                let is_contra = l.account.as_str() == accounts::ACCUMULATED_DEPRECIATION
                    || catalog
                        .get(&l.account)
                        .is_some_and(|a| a.role == AccountRole::ContraAsset);
                if is_contra {
                    period_depreciation_addback += l.functional_credit - l.functional_debit;
                }
            }
        }
    }

    let operating_non_bank_assets = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| !is_bank(k) && !is_fixed_asset_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let fixed_assets_net = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| is_fixed_asset_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let operating_liabs = |bs: &BalanceSheet| -> Decimal {
        bs.liabilities
            .iter()
            .filter(|(k, _)| !is_financing_liability_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let financing_liabs = |bs: &BalanceSheet| -> Decimal {
        bs.liabilities
            .iter()
            .filter(|(k, _)| is_financing_liability_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let delta_operating_assets =
        -(operating_non_bank_assets(&end_bs) - operating_non_bank_assets(&beg_bs));
    let delta_operating_liabs = operating_liabs(&end_bs) - operating_liabs(&beg_bs);
    let operating_adjustments =
        period_depreciation_addback + delta_operating_assets + delta_operating_liabs;
    let operating_cash_flow = is.net_income + operating_adjustments;

    // Investing: Fixed Asset (1500/1590) purchases & disposals net of non-cash depreciation add-back.
    let delta_fixed_assets = fixed_assets_net(&end_bs) - fixed_assets_net(&beg_bs);
    let investing_cash_flow = -(delta_fixed_assets + period_depreciation_addback);

    // Financing: Operating LOC (2310), Loans Payable (2500), and Equity / Owner's Draws (3000/3300).
    let delta_financing_liabs = financing_liabs(&end_bs) - financing_liabs(&beg_bs);
    let delta_equity = (end_bs.total_equity - beg_bs.total_equity) - is.net_income;
    let financing_cash_flow = delta_financing_liabs + delta_equity;

    let net_change_in_cash = operating_cash_flow + investing_cash_flow + financing_cash_flow;
    let ending_bank_cash = beginning_bank_cash + net_change_in_cash;

    Ok(MultiBankCashFlow {
        from,
        to,
        net_income: is.net_income,
        operating_adjustments,
        operating_cash_flow,
        investing_cash_flow,
        financing_cash_flow,
        beginning_bank_cash,
        net_change_in_cash,
        ending_bank_cash,
        gl_total_bank_cash,
        bank_account_balances,
        reconciles_to_gl: ending_bank_cash == gl_total_bank_cash,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct RecognizedPnlLine {
    entry_id: String,
    source_id: Option<String>,
    pub(crate) account: AccountCode,
    /// Revenue: `Cr - Dr`; Expense: `Dr - Cr`.
    pub(crate) signed_amount: Decimal,
    pub(crate) dimensions: Option<DimensionTags>,
    pub(crate) cost_center: Option<CostCenter>,
    pub(crate) wbs: Option<WbsId>,
    pub(crate) is_revenue: bool,
    pub(crate) quantity: Option<Decimal>,
    pub(crate) unit: Option<String>,
}

fn extract_line_physical_qty(
    dims: Option<&DimensionTags>,
    is_revenue: bool,
) -> (Option<Decimal>, Option<String>) {
    let Some(custom) = dims.map(|d| &d.custom) else {
        return (None, None);
    };
    let explicit_unit = custom
        .get("unit")
        .or_else(|| custom.get("physical_unit"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let is_grain_dockage = !is_revenue && custom.contains_key("grain_ticket_id");
    if !is_grain_dockage
        && let Some(raw_q) = custom.get("quantity").or_else(|| custom.get("physical_qty"))
        && let Ok(q) = raw_q.trim().parse::<Decimal>()
        && !q.is_zero()
    {
        return (Some(q), explicit_unit);
    }

    if is_revenue
        && let Some(raw_bu) = custom.get("net_bushels")
        && let Ok(bu) = raw_bu.trim().parse::<Decimal>()
        && !bu.is_zero()
    {
        return (Some(bu), explicit_unit.or_else(|| Some("bu".to_string())));
    }

    if is_revenue
        && let Some(raw_hd) = custom
            .get("head_count")
            .or_else(|| custom.get("culled_head_count"))
            .or_else(|| custom.get("head"))
        && let Ok(hd) = raw_hd.trim().parse::<Decimal>()
        && !hd.is_zero()
    {
        return (Some(hd), explicit_unit.or_else(|| Some("head".to_string())));
    }

    (None, None)
}

struct CashBasisLedgerEval {
    pnl_lines: Vec<RecognizedPnlLine>,
    prior_cash_net_income: Decimal,
    assets: BTreeMap<AccountCode, Decimal>,
    liabilities: BTreeMap<AccountCode, Decimal>,
    equity_accounts: BTreeMap<AccountCode, Decimal>,
}

fn evaluate_cash_basis_ledger(
    ws: &BooksWorkspace,
    engine: &bomcad_finance::FinanceEngine,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    pnl_from: NaiveDate,
    as_of: NaiveDate,
    compute_bs: bool,
) -> ErpResult<CashBasisLedgerEval> {
    let entries = engine.load_journal_entries_for_ledger(ws.store(), ws.company(), "0L")?;
    let opening_ids = load_opening_journal_ids(ws)?;
    let ccy = ws.currency();

    let entries_by_id: BTreeMap<String, &JournalEntry> =
        entries.iter().map(|e| (e.id.clone(), e)).collect();

    // Index AR and AP subledger invoices and settlements across all dates so prior-period items
    // settled inside `[pnl_from, as_of]` trace back to their originating revenue and expense lines.
    let mut ar_inv_meta: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    let mut ar_inv_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut ar_receipt_by_je: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    let mut ar_refund_by_je: BTreeMap<String, (String, Decimal)> = BTreeMap::new();

    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ar".to_string()),
        ..Default::default()
    })? {
        match ev.event_type.as_str() {
            "ar.invoice_posted" => {
                if let (Some(inv_id), Some(je_id), Some(gt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("functional_grand_total")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ar_inv_meta.insert(inv_id.to_string(), (je_id.to_string(), gt));
                    ar_inv_je_ids.insert(je_id.to_string());
                }
            }
            "ar.receipt_posted" => {
                if let (Some(inv_id), Some(je_id), Some(amt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("booked_functional_amount")
                        .or_else(|| ev.payload.get("amount"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ar_receipt_by_je.insert(je_id.to_string(), (inv_id.to_string(), amt));
                }
            }
            "ar.credit_note_refunded" => {
                if let (Some(cn_id), Some(je_id), Some(amt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("booked_functional_amount")
                        .or_else(|| ev.payload.get("amount"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ar_refund_by_je.insert(je_id.to_string(), (cn_id.to_string(), amt));
                }
            }
            _ => {}
        }
    }

    let reversed_entry_ids: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.posting_date <= as_of)
        .filter_map(|e| e.reverses_entry_id.as_deref())
        .collect();
    let mut deferred_grain_basis_by_inv: BTreeMap<String, Vec<&JournalEntry>> = BTreeMap::new();
    let mut deferred_grain_basis_je_ids: BTreeSet<String> = BTreeSet::new();
    for entry in &entries {
        if entry.reverses_entry_id.is_some()
            || reversed_entry_ids.contains(entry.id.as_str())
            || (!entry.id.starts_with("GRAIN-BASIS-")
                && !entry.reference.starts_with("GRAIN-BASIS:"))
        {
            continue;
        }
        let linked_inv = entry
            .reference
            .split_once(":INV:")
            .map(|(_, inv)| inv.trim().to_string())
            .filter(|inv| !inv.is_empty())
            .or_else(|| {
                entry
                    .id
                    .strip_prefix("GRAIN-BASIS-")
                    .map(|tid| format!("GRAIN-DEF-{tid}"))
            });
        if let Some(inv_id) = linked_inv
            && ar_inv_meta.contains_key(&inv_id)
        {
            deferred_grain_basis_by_inv
                .entry(inv_id)
                .or_default()
                .push(entry);
            deferred_grain_basis_je_ids.insert(entry.id.clone());
        }
    }

    let mut ap_inv_meta: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    let mut ap_inv_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut ap_payment_by_je: BTreeMap<String, Vec<(String, Decimal)>> = BTreeMap::new();

    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        ..Default::default()
    })? {
        match ev.event_type.as_str() {
            "ap.invoice_posted" => {
                if let (Some(inv_id), Some(je_id), Some(gt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("functional_grand_total")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ap_inv_meta.insert(inv_id.to_string(), (je_id.to_string(), gt));
                    ap_inv_je_ids.insert(je_id.to_string());
                }
            }
            "ap.payment_posted" => {
                if let (Some(inv_id), Some(je_id), Some(amt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("booked_functional_amount")
                        .or_else(|| ev.payload.get("amount"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ap_payment_by_je
                        .entry(je_id.to_string())
                        .or_default()
                        .push((inv_id.to_string(), amt));
                }
            }
            _ => {}
        }
    }

    let deposit_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_customer_deposit".to_string()),
        ..Default::default()
    })?;
    let mut deposit_target_rev_by_id: BTreeMap<String, AccountCode> = BTreeMap::new();
    let mut deposit_target_rev_by_je: BTreeMap<String, AccountCode> = BTreeMap::new();
    for ev in &deposit_events {
        if ev.event_type == "books.customer_deposit_recorded"
            && let (Some(dep_id), Some(je_id)) = (
                ev.payload.get("deposit_id").and_then(|v| v.as_str()),
                ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
            )
            && let Some(target) = ev
                .payload
                .get("target_revenue_account")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let code = AccountCode::from(target);
            deposit_target_rev_by_id.insert(dep_id.to_string(), code.clone());
            deposit_target_rev_by_je.insert(je_id.to_string(), code);
        }
    }
    for ev in &deposit_events {
        if ev.event_type == "books.customer_deposit_recognized"
            && let (Some(dep_id), Some(je_id)) = (
                ev.payload.get("deposit_id").and_then(|v| v.as_str()),
                ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
            )
            && let Some(code) = deposit_target_rev_by_id.get(dep_id)
        {
            deposit_target_rev_by_je.insert(je_id.to_string(), code.clone());
        }
    }
    let default_prepayment_revenue_acct = if engine
        .coa()
        .classify(&AccountCode::from(accounts::PRODUCT_REVENUE))
        == AccountType::Revenue
    {
        AccountCode::from(accounts::PRODUCT_REVENUE)
    } else {
        catalog
            .values()
            .find(|a| a.active && a.account_type == AccountType::Revenue)
            .map(|a| a.code.clone())
            .unwrap_or_else(|| AccountCode::from(accounts::PRODUCT_REVENUE))
    };
    let resolve_prepayment_rev_acct = |entry: &JournalEntry| -> AccountCode {
        deposit_target_rev_by_je
            .get(&entry.id)
            .or_else(|| {
                entry
                    .reverses_entry_id
                    .as_ref()
                    .and_then(|orig| deposit_target_rev_by_je.get(orig))
            })
            .cloned()
            .unwrap_or_else(|| default_prepayment_revenue_acct.clone())
    };

    // Constructive-receipt / constructive-payment settlement accounts (Bank, Undeposited Funds
    // 1120, Processor Clearing 1150, Credit Cards 2050, Operating LOC 2510 per IRS Rev. Rul. 78-38).
    let is_settlement_acct = |code: &AccountCode| -> bool {
        matches!(
            code.as_str(),
            accounts::CASH
                | accounts::UNDEPOSITED_FUNDS
                | accounts::PROCESSOR_CLEARING
                | accounts::CREDIT_CARD
                | accounts::OPERATING_LOC
        ) || catalog.get(code).is_some_and(|a| a.role.is_settlement_like())
    };

    let is_non_cash_tax_deduction = |code: &AccountCode| -> bool {
        is_depreciation_expense_account(catalog, code)
    };

    let is_inventory_cogs_line = |code: &AccountCode| -> bool {
        matches!(
            code.as_str(),
            accounts::COGS
                | accounts::SUBCONTRACT_COGS
                | accounts::PURCHASE_PRICE_VARIANCE
                | accounts::MFG_USAGE_VARIANCE
                | accounts::SCRAP_CYCLE_VARIANCE
                | accounts::DIRECT_LABOR_APPLIED
                | accounts::MACHINE_OVERHEAD_APPLIED
        ) || catalog.get(code).is_some_and(|a| {
            matches!(
                a.role,
                AccountRole::Cogs
                    | AccountRole::WarrantyRma
                    | AccountRole::Variance
                    | AccountRole::CostAbsorption
            )
        })
    };

    let trace_originating = |out: &mut Vec<RecognizedPnlLine>,
                             settlement: &JournalEntry,
                             orig_je: &JournalEntry,
                             settled_amt: Decimal,
                             orig_grand: Decimal,
                             sign: Decimal| {
        if orig_grand <= Decimal::ZERO || settled_amt <= Decimal::ZERO {
            return;
        }
        let exact_full = settled_amt == orig_grand;
        for l in &orig_je.lines {
            let acct_type = engine.coa().classify(&l.account);
            let base = match acct_type {
                AccountType::Revenue => l.functional_credit - l.functional_debit,
                AccountType::Expense => l.functional_debit - l.functional_credit,
                _ => continue,
            };
            if base.is_zero() {
                continue;
            }
            let scaled = if exact_full {
                base
            } else {
                round_ccy(base * settled_amt / orig_grand, ccy)
            };
            if !scaled.is_zero() {
                let is_rev = acct_type == AccountType::Revenue;
                let (raw_qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                let scaled_qty = raw_qty.map(|q| {
                    let directed = if is_rev && base < Decimal::ZERO {
                        -q.abs()
                    } else {
                        q
                    };
                    if exact_full {
                        sign * directed
                    } else {
                        (sign * directed * settled_amt / orig_grand).round_dp(3)
                    }
                });
                out.push(RecognizedPnlLine {
                    entry_id: settlement.id.clone(),
                    source_id: Some(orig_je.id.clone()),
                    account: l.account.clone(),
                    signed_amount: sign * scaled,
                    dimensions: l.dimensions.clone(),
                    cost_center: l.cost_center.clone(),
                    wbs: l.wbs.clone(),
                    is_revenue: is_rev,
                    quantity: scaled_qty,
                    unit,
                });
            }
        }
    };

    let push_direct_pnl_lines = |out: &mut Vec<RecognizedPnlLine>, entry: &JournalEntry| {
        for l in &entry.lines {
            let acct_type = engine.coa().classify(&l.account);
            if matches!(acct_type, AccountType::Revenue | AccountType::Expense) {
                let signed = match acct_type {
                    AccountType::Revenue => l.functional_credit - l.functional_debit,
                    AccountType::Expense => l.functional_debit - l.functional_credit,
                    _ => Decimal::ZERO,
                };
                if !signed.is_zero() {
                    let is_rev = acct_type == AccountType::Revenue;
                    let (qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                    out.push(RecognizedPnlLine {
                        entry_id: entry.id.clone(),
                        source_id: None,
                        account: l.account.clone(),
                        signed_amount: signed,
                        dimensions: l.dimensions.clone(),
                        cost_center: l.cost_center.clone(),
                        wbs: l.wbs.clone(),
                        is_revenue: is_rev,
                        quantity: qty.map(|q| {
                            if is_rev && signed < Decimal::ZERO {
                                -q.abs()
                            } else {
                                q
                            }
                        }),
                        unit,
                    });
                }
            }
        }
    };

    let mut pnl_lines: Vec<RecognizedPnlLine> = Vec::new();
    let mut prior_cash_net_income = Decimal::ZERO;
    let mut assets: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut liabilities: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut equity_accounts: BTreeMap<AccountCode, Decimal> = BTreeMap::new();

    for entry in &entries {
        if entry.posting_date > as_of
            || bomcad_finance::is_year_end_closing_entry(entry, engine.coa())
        {
            continue;
        }
        if is_opening_journal(entry, &opening_ids) {
            if compute_bs {
                for l in &entry.lines {
                    match engine.coa().classify(&l.account) {
                        AccountType::Asset | AccountType::ContraAsset => {
                            *assets.entry(l.account.clone()).or_insert(Decimal::ZERO) +=
                                l.functional_debit - l.functional_credit;
                        }
                        AccountType::Liability | AccountType::Clearing => {
                            *liabilities
                                .entry(l.account.clone())
                                .or_insert(Decimal::ZERO) +=
                                l.functional_credit - l.functional_debit;
                        }
                        AccountType::Equity => {
                            *equity_accounts
                                .entry(l.account.clone())
                                .or_insert(Decimal::ZERO) +=
                                l.functional_credit - l.functional_debit;
                        }
                        AccountType::Revenue => {
                            prior_cash_net_income += l.functional_credit - l.functional_debit;
                        }
                        AccountType::Expense => {
                            prior_cash_net_income -= l.functional_debit - l.functional_credit;
                        }
                    }
                }
            }
            continue;
        }
        if !compute_bs && entry.posting_date < pnl_from {
            continue;
        }
        let in_window = entry.posting_date >= pnl_from;

        let mut entry_accrual_ni = Decimal::ZERO;
        if compute_bs {
            for l in &entry.lines {
                match engine.coa().classify(&l.account) {
                    AccountType::Asset | AccountType::ContraAsset => {
                        *assets.entry(l.account.clone()).or_insert(Decimal::ZERO) +=
                            l.functional_debit - l.functional_credit;
                    }
                    AccountType::Liability | AccountType::Clearing => {
                        *liabilities
                            .entry(l.account.clone())
                            .or_insert(Decimal::ZERO) += l.functional_credit - l.functional_debit;
                    }
                    AccountType::Equity => {
                        *equity_accounts
                            .entry(l.account.clone())
                            .or_insert(Decimal::ZERO) += l.functional_credit - l.functional_debit;
                    }
                    AccountType::Revenue => {
                        entry_accrual_ni += l.functional_credit - l.functional_debit;
                    }
                    AccountType::Expense => {
                        entry_accrual_ni -= l.functional_debit - l.functional_credit;
                    }
                }
            }
        }

        let mut entry_cash_lines: Vec<RecognizedPnlLine> = Vec::new();

        // 1. AR collection (or reversal) traces originating invoice revenue and deduction lines.
        if let Some((inv_id, settled_amt, sign)) = ar_receipt_by_je
            .get(&entry.id)
            .map(|(id, amt)| (id, *amt, Decimal::ONE))
            .or_else(|| {
                entry.reverses_entry_id.as_ref().and_then(|orig_id| {
                    ar_receipt_by_je
                        .get(orig_id)
                        .map(|(id, amt)| (id, *amt, -Decimal::ONE))
                })
            })
        {
            if let Some((orig_je_id, orig_grand)) = ar_inv_meta.get(inv_id)
                && let Some(&orig_je) = entries_by_id.get(orig_je_id)
            {
                let mut inv_lines = Vec::new();
                trace_originating(&mut inv_lines, entry, orig_je, settled_amt, *orig_grand, sign);
                if compute_bs {
                    let traced_inv_ni = pnl_lines_net_income(&inv_lines);
                    if !traced_inv_ni.is_zero() {
                        let ar_acct =
                            find_cash_basis_ar_account(entry, Some(orig_je), engine.coa(), catalog);
                        *assets.entry(ar_acct).or_insert(Decimal::ZERO) += traced_inv_ni;
                    }
                }
                entry_cash_lines.extend(inv_lines);
                if let Some(basis_entries) = deferred_grain_basis_by_inv.get(inv_id) {
                    for &basis_je in basis_entries {
                        let mut basis_lines = Vec::new();
                        trace_originating(
                            &mut basis_lines,
                            entry,
                            basis_je,
                            settled_amt,
                            *orig_grand,
                            sign,
                        );
                        if compute_bs {
                            let traced_basis_ni = pnl_lines_net_income(&basis_lines);
                            if !traced_basis_ni.is_zero() {
                                let basis_acct =
                                    find_non_pnl_asset_account(basis_je, engine.coa());
                                *assets.entry(basis_acct).or_insert(Decimal::ZERO) +=
                                    traced_basis_ni;
                            }
                        }
                        entry_cash_lines.extend(basis_lines);
                    }
                }
            }
            // Deposit application against AR (Dr 2400 / Cr 1200) reverses the prepayment revenue
            // already recognized when cash arrived so invoice revenue is counted once.
            for l in &entry.lines {
                if is_cash_basis_deferred_revenue(catalog, &l.account) {
                    let def_net = l.functional_credit - l.functional_debit;
                    if !def_net.is_zero() {
                        entry_cash_lines.push(RecognizedPnlLine {
                            entry_id: entry.id.clone(),
                            source_id: None,
                            account: resolve_prepayment_rev_acct(entry),
                            signed_amount: def_net,
                            dimensions: l.dimensions.clone(),
                            cost_center: l.cost_center.clone(),
                            wbs: l.wbs.clone(),
                            is_revenue: true,
                            quantity: None,
                            unit: None,
                        });
                        if compute_bs {
                            *liabilities
                                .entry(l.account.clone())
                                .or_insert(Decimal::ZERO) -= def_net;
                        }
                    }
                }
            }
            push_direct_pnl_lines(&mut entry_cash_lines, entry);
        } else if let Some((cn_id, refunded_amt, sign)) = ar_refund_by_je
            .get(&entry.id)
            .map(|(id, amt)| (id, *amt, Decimal::ONE))
            .or_else(|| {
                entry.reverses_entry_id.as_ref().and_then(|orig_id| {
                    ar_refund_by_je
                        .get(orig_id)
                        .map(|(id, amt)| (id, *amt, -Decimal::ONE))
                })
            })
        {
            // 2. AR credit-note cash refund (or reversal) traces credit-note revenue lines.
            if let Some((cn_je_id, cn_grand)) = ar_inv_meta.get(cn_id)
                && let Some(&cn_je) = entries_by_id.get(cn_je_id)
            {
                let mut cn_lines = Vec::new();
                trace_originating(&mut cn_lines, entry, cn_je, refunded_amt, *cn_grand, sign);
                if compute_bs {
                    let traced_cn_ni = pnl_lines_net_income(&cn_lines);
                    if !traced_cn_ni.is_zero() {
                        let ar_acct =
                            find_cash_basis_ar_account(entry, Some(cn_je), engine.coa(), catalog);
                        *assets.entry(ar_acct).or_insert(Decimal::ZERO) += traced_cn_ni;
                    }
                }
                entry_cash_lines.extend(cn_lines);
            }
            push_direct_pnl_lines(&mut entry_cash_lines, entry);
        } else if let Some((paid_bills, sign)) = ap_payment_by_je
            .get(&entry.id)
            .map(|list| (list, Decimal::ONE))
            .or_else(|| {
                entry.reverses_entry_id.as_ref().and_then(|orig_id| {
                    ap_payment_by_je
                        .get(orig_id)
                        .map(|list| (list, -Decimal::ONE))
                })
            })
        {
            // 3. AP bill payments trace originating bill expense lines while leaving fixed-asset,
            // inventory, and prepaid AP bills out of P&L.
            for (bill_id, paid_amt) in paid_bills {
                if let Some((orig_je_id, orig_grand)) = ap_inv_meta.get(bill_id)
                    && let Some(&orig_je) = entries_by_id.get(orig_je_id)
                {
                    let mut bill_lines = Vec::new();
                    trace_originating(&mut bill_lines, entry, orig_je, *paid_amt, *orig_grand, sign);
                    if compute_bs {
                        let traced_bill_ni = pnl_lines_net_income(&bill_lines);
                        if !traced_bill_ni.is_zero() {
                            let ap_acct = find_cash_basis_ap_account(
                                orig_je,
                                Some(entry),
                                engine.coa(),
                                catalog,
                            );
                            *liabilities.entry(ap_acct).or_insert(Decimal::ZERO) -= traced_bill_ni;
                        }
                    }
                    entry_cash_lines.extend(bill_lines);
                }
            }
            push_direct_pnl_lines(&mut entry_cash_lines, entry);
        } else {
            let is_ar_inv = ar_inv_je_ids.contains(&entry.id)
                || entry
                    .reverses_entry_id
                    .as_ref()
                    .is_some_and(|orig| ar_inv_je_ids.contains(orig));
            let is_ap_inv = ap_inv_je_ids.contains(&entry.id)
                || entry
                    .reverses_entry_id
                    .as_ref()
                    .is_some_and(|orig| ap_inv_je_ids.contains(orig));
            let is_grain_basis = deferred_grain_basis_je_ids.contains(&entry.id)
                || entry
                    .reverses_entry_id
                    .as_ref()
                    .is_some_and(|orig| deferred_grain_basis_je_ids.contains(orig));

            // 4. Accrual AR invoices, AP bills, and deferred grain basis entries wait for cash
            // settlement. Strip only the accrual P&L portion from AR/AP/basis on Cash BS.
            if is_ar_inv || is_ap_inv || is_grain_basis {
                if compute_bs && !entry_accrual_ni.is_zero() {
                    if is_ar_inv {
                        let ar_acct = find_cash_basis_ar_account(entry, None, engine.coa(), catalog);
                        *assets.entry(ar_acct).or_insert(Decimal::ZERO) -= entry_accrual_ni;
                    } else if is_ap_inv {
                        let ap_acct = find_cash_basis_ap_account(entry, None, engine.coa(), catalog);
                        *liabilities.entry(ap_acct).or_insert(Decimal::ZERO) += entry_accrual_ni;
                    } else {
                        let basis_acct = find_non_pnl_asset_account(entry, engine.coa());
                        *assets.entry(basis_acct).or_insert(Decimal::ZERO) -= entry_accrual_ni;
                    }
                }
            } else {
                // 5. All other journals: cash customer prepayments plus per-line P&L evaluation.
                let touches_settlement = entry.lines.iter().any(|l| is_settlement_acct(&l.account));
                let touches_ar_or_ap = entry.lines.iter().any(|l| {
                    is_cash_basis_excluded_asset(catalog, &l.account)
                        || is_cash_basis_excluded_payable(catalog, &l.account)
                });
                let touches_deferred_rev = entry
                    .lines
                    .iter()
                    .any(|l| is_cash_basis_deferred_revenue(catalog, &l.account));
                let has_pnl_lines = entry.lines.iter().any(|l| {
                    matches!(
                        engine.coa().classify(&l.account),
                        AccountType::Revenue | AccountType::Expense
                    )
                });

                if touches_settlement && touches_deferred_rev && !has_pnl_lines && !touches_ar_or_ap {
                    for l in &entry.lines {
                        if is_cash_basis_deferred_revenue(catalog, &l.account) {
                            let def_net = l.functional_credit - l.functional_debit;
                            if !def_net.is_zero() {
                                entry_cash_lines.push(RecognizedPnlLine {
                                    entry_id: entry.id.clone(),
                                    source_id: None,
                                    account: resolve_prepayment_rev_acct(entry),
                                    signed_amount: def_net,
                                    dimensions: l.dimensions.clone(),
                                    cost_center: l.cost_center.clone(),
                                    wbs: l.wbs.clone(),
                                    is_revenue: true,
                                    quantity: None,
                                    unit: None,
                                });
                                if compute_bs {
                                    *liabilities
                                        .entry(l.account.clone())
                                        .or_insert(Decimal::ZERO) -= def_net;
                                }
                            }
                        }
                    }
                } else {
                    let touches_accrual_subledger = touches_ar_or_ap || touches_deferred_rev;
                    let is_owner_capital_acct = |code: &AccountCode| -> bool {
                        if matches!(code.as_str(), accounts::COMMON_STOCK | "3100") {
                            return true;
                        }
                        catalog.get(code).is_some_and(|a| {
                            a.role == AccountRole::Equity
                                && !matches!(a.code.as_str(), accounts::RETAINED_EARNINGS | "3900")
                                && {
                                    let lc = a.name.to_ascii_lowercase();
                                    lc.contains("owner")
                                        && (lc.contains("capital")
                                            || lc.contains("paid")
                                            || lc.contains("contribution"))
                                }
                        })
                    };
                    let touches_excluded_equity = entry.lines.iter().any(|l| {
                        matches!(l.account.as_str(), accounts::RETAINED_EARNINGS | "3900")
                            || (l.account.as_str() != accounts::COMMON_STOCK
                                && catalog.get(&l.account).is_some_and(|a| {
                                    a.name
                                        .to_ascii_lowercase()
                                        .contains("opening balance equity")
                                }))
                    });
                    let touches_opening_equity = entry.lines.iter().any(|l| {
                        matches!(
                            l.account.as_str(),
                            accounts::COMMON_STOCK | accounts::RETAINED_EARNINGS | "3900"
                        ) || catalog.get(&l.account).is_some_and(|a| {
                            a.name
                                .to_ascii_lowercase()
                                .contains("opening balance equity")
                        })
                    });
                    let is_owner_paid_entry_shape = |e: &JournalEntry| -> bool {
                        let credits_owner_capital = e.lines.iter().any(|l| {
                            is_owner_capital_acct(&l.account) && l.functional_credit > Decimal::ZERO
                        });
                        if !credits_owner_capital {
                            return false;
                        }
                        let is_receipt_je = e.id.starts_with("RCPT-JE-")
                            || e.reference.starts_with("RCPT:")
                            || e.reference.starts_with("RCPT-");
                        if is_receipt_je {
                            return true;
                        }
                        is_manual_or_adjusting_journal(e)
                            && e.lines
                                .iter()
                                .any(|l| engine.coa().classify(&l.account) == AccountType::Expense)
                    };
                    let is_owner_paid_expense_entry = !touches_accrual_subledger
                        && !touches_excluded_equity
                        && (is_owner_paid_entry_shape(entry)
                            || entry.reverses_entry_id.as_deref().is_some_and(|orig| {
                                entries_by_id
                                    .get(orig)
                                    .is_some_and(|o| is_owner_paid_entry_shape(o))
                                    || (orig.starts_with("RCPT-JE-")
                                        && entry
                                            .lines
                                            .iter()
                                            .any(|l| is_owner_capital_acct(&l.account)))
                            }));
                    let is_fixed_asset_disposal_entry = entry.id.starts_with("FA-DISP-")
                        || entry.reference.starts_with("FA-DISP:")
                        || entry.reverses_entry_id.as_deref().is_some_and(|orig| {
                            orig.starts_with("FA-DISP-")
                                || entries_by_id.get(orig).is_some_and(|o| {
                                    o.id.starts_with("FA-DISP-")
                                        || o.reference.starts_with("FA-DISP:")
                                })
                        });
                    let is_pnl_reclass_entry = !entry.lines.is_empty()
                        && entry.lines.iter().all(|l| {
                            matches!(
                                engine.coa().classify(&l.account),
                                AccountType::Revenue | AccountType::Expense
                            )
                        });
                    let is_manual_or_cpa_adjustment = !touches_accrual_subledger
                        && !touches_opening_equity
                        && (is_manual_or_adjusting_journal(entry)
                            || entry.reverses_entry_id.as_deref().is_some_and(|orig| {
                                orig.starts_with("CPA-ADJ-")
                                    || orig.starts_with("AJE-")
                                    || entries_by_id
                                        .get(orig)
                                        .is_some_and(|o| is_manual_or_adjusting_journal(o))
                            }));
                    let is_qualified_patronage_entry = !touches_accrual_subledger
                        && entry.lines.iter().any(|l| {
                            l.account.as_str() == small_biz_accounts::COOP_PATRONAGE_DIVIDENDS
                                || catalog
                                    .get(&l.account)
                                    .is_some_and(|a| a.role == AccountRole::PatronageIncome)
                        })
                        && (entry.lines.iter().any(|l| {
                            l.account.as_str() == small_biz_accounts::COOP_RETAINED_EQUITY
                        }) || entry.id.starts_with("PATR-")
                            || entry.reference.starts_with("PATR:")
                            || entry
                                .reverses_entry_id
                                .as_deref()
                                .is_some_and(|orig| orig.starts_with("PATR-")));
                    let touches_liability = entry
                        .lines
                        .iter()
                        .any(|l| engine.coa().classify(&l.account) == AccountType::Liability);
                    let is_ccc_forfeiture_entry = !touches_accrual_subledger
                        && touches_liability
                        && entry.lines.iter().any(|l| {
                            if matches!(
                                l.account.as_str(),
                                small_biz_accounts::CCC_COMMODITY_LOANS | "4151" | "4152"
                            ) {
                                return true;
                            }
                            let hint_matches = |s: &str| {
                                let lc = s.to_ascii_lowercase();
                                lc.contains("ccc")
                                    && (lc.contains("forfeit")
                                        || lc.contains("5b")
                                        || lc.contains("5c"))
                            };
                            catalog
                                .get(&l.account)
                                .and_then(|a| a.tax_line_hint.as_deref())
                                .is_some_and(hint_matches)
                                || l.dimensions
                                    .as_ref()
                                    .and_then(|d| d.tax_line_hint.as_deref())
                                    .is_some_and(hint_matches)
                        });
                    for l in &entry.lines {
                        let acct_type = engine.coa().classify(&l.account);
                        if !matches!(acct_type, AccountType::Revenue | AccountType::Expense) {
                            continue;
                        }
                        let is_disposal_pnl_line = is_fixed_asset_disposal_entry;
                        let include = touches_settlement
                            || is_pnl_reclass_entry
                            || is_manual_or_cpa_adjustment
                            || is_owner_paid_expense_entry
                            || is_qualified_patronage_entry
                            || is_ccc_forfeiture_entry
                            || is_disposal_pnl_line
                            || is_non_cash_tax_deduction(&l.account)
                            || is_inventory_cogs_line(&l.account);
                        if !include {
                            continue;
                        }
                        let signed = match acct_type {
                            AccountType::Revenue => l.functional_credit - l.functional_debit,
                            AccountType::Expense => l.functional_debit - l.functional_credit,
                            _ => Decimal::ZERO,
                        };
                        if !signed.is_zero() {
                            let is_rev = acct_type == AccountType::Revenue;
                            let (qty, unit) =
                                extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                            entry_cash_lines.push(RecognizedPnlLine {
                                entry_id: entry.id.clone(),
                                source_id: None,
                                account: l.account.clone(),
                                signed_amount: signed,
                                dimensions: l.dimensions.clone(),
                                cost_center: l.cost_center.clone(),
                                wbs: l.wbs.clone(),
                                is_revenue: is_rev,
                                quantity: qty.map(|q| {
                                    if is_rev && signed < Decimal::ZERO {
                                        -q.abs()
                                    } else {
                                        q
                                    }
                                }),
                                unit,
                            });
                        }
                    }

                    if compute_bs {
                        let entry_cash_ni = pnl_lines_net_income(&entry_cash_lines);
                        let residual = entry_accrual_ni - entry_cash_ni;
                        apply_branch5_bs_residual(
                            entry,
                            engine.coa(),
                            catalog,
                            residual,
                            entry_cash_ni,
                            ccy,
                            &mut assets,
                            &mut liabilities,
                            &mut equity_accounts,
                        );
                    }
                }
            }
        }

        if in_window {
            pnl_lines.extend(entry_cash_lines);
        } else if compute_bs {
            prior_cash_net_income += pnl_lines_net_income(&entry_cash_lines);
        }
    }

    Ok(CashBasisLedgerEval {
        pnl_lines,
        prior_cash_net_income,
        assets,
        liabilities,
        equity_accounts,
    })
}

pub(crate) fn collect_cash_basis_pnl_lines(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Vec<RecognizedPnlLine>> {
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    Ok(evaluate_cash_basis_ledger(ws, &engine, &catalog, from, to, false)?.pnl_lines)
}

/// Canonical Cash-Basis Income Statement shared by live Books reports and the CPA Accountant ZIP.
pub fn compute_cash_basis_income_statement(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<IncomeStatement> {
    let engine = build_finance_engine(ws)?;
    let lines = collect_cash_basis_pnl_lines(ws, from, to)?;
    let mut account_balances: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for l in lines {
        *account_balances.entry(l.account).or_insert(Decimal::ZERO) += l.signed_amount;
    }
    account_balances.retain(|_, v| !v.is_zero());
    Ok(build_income_statement_from_accounts(
        ws.company().clone(),
        from,
        to,
        ws.currency(),
        engine.coa(),
        account_balances,
    ))
}

fn collect_accrual_pnl_lines(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Vec<RecognizedPnlLine>> {
    let engine = build_finance_engine(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;
    let mut out = Vec::new();
    for entry in entries {
        if entry.posting_date < from
            || entry.posting_date > to
            || bomcad_finance::is_year_end_closing_entry(&entry, engine.coa())
        {
            continue;
        }
        for l in entry.lines {
            let acct_type = engine.coa().classify(&l.account);
            let signed = match acct_type {
                AccountType::Revenue => l.functional_credit - l.functional_debit,
                AccountType::Expense => l.functional_debit - l.functional_credit,
                _ => continue,
            };
            if !signed.is_zero() {
                let is_rev = acct_type == AccountType::Revenue;
                let (qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                out.push(RecognizedPnlLine {
                    entry_id: entry.id.clone(),
                    source_id: None,
                    account: l.account,
                    signed_amount: signed,
                    dimensions: l.dimensions,
                    cost_center: l.cost_center,
                    wbs: l.wbs,
                    is_revenue: is_rev,
                    quantity: qty.map(|q| if is_rev && signed < Decimal::ZERO { -q.abs() } else { q }),
                    unit,
                });
            }
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
pub(crate) struct AccountActivityRequest {
    account: AccountCode,
    basis: AccountingBasis,
    from: NaiveDate,
    to: NaiveDate,
}

#[derive(Serialize)]
pub(crate) struct AccountPosting {
    entry: JournalEntryView,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    sources: Vec<SettledSource>,
}

#[derive(Serialize)]
struct SettledSource {
    entry: JournalEntryView,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
}

/// The recognition date belongs to the payment. Its source bill or invoice may predate the report.
pub(crate) fn account_activity(
    ws: &BooksWorkspace,
    req: AccountActivityRequest,
) -> ErpResult<Vec<AccountPosting>> {
    if req.to < req.from {
        return Err(ErpError::Validation("Choose an end date on or after the start date.".into()));
    }
    let lines = match req.basis {
        AccountingBasis::Cash => collect_cash_basis_pnl_lines(ws, req.from, req.to)?,
        AccountingBasis::Accrual => collect_accrual_pnl_lines(ws, req.from, req.to)?,
    };
    let mut amounts: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut sources: BTreeMap<String, BTreeMap<String, Decimal>> = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for line in lines.into_iter().filter(|l| l.account == req.account) {
        ids.insert(line.entry_id.clone());
        *amounts.entry(line.entry_id.clone()).or_default() += line.signed_amount;
        if let Some(id) = line.source_id {
            ids.insert(id.clone());
            *sources.entry(line.entry_id).or_default().entry(id).or_default() += line.signed_amount;
        }
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let entries = journal_rows(ws, &JournalListRequest::default(), Some(&ids))?.entries;
    let by_id: BTreeMap<_, _> = entries.iter().map(|e| (&e.id, e)).collect();
    let mut postings = Vec::new();
    for entry in &entries {
        let Some(amount) = amounts.remove(&entry.id) else { continue };
        let mut settled = Vec::new();
        for (id, amount) in sources.remove(&entry.id).unwrap_or_default() {
            let source = by_id.get(&id).ok_or_else(|| ErpError::NotFound(id.clone()))?;
            settled.push(SettledSource { entry: (*source).clone(), amount });
        }
        postings.push(AccountPosting { entry: entry.clone(), amount, sources: settled });
    }
    Ok(postings)
}

fn extract_dimension_value(line: &RecognizedPnlLine, key: &str) -> String {
    let k = key.trim().to_ascii_lowercase();
    let val = match k.as_str() {
        "enterprise" => line.dimensions.as_ref().and_then(|d| d.enterprise.as_deref()),
        "class" => line.dimensions.as_ref().and_then(|d| d.class.as_deref()),
        "field_tract" | "field" | "tract" => {
            line.dimensions.as_ref().and_then(|d| d.field_tract.as_deref())
        }
        "job_id" | "job" => line.dimensions.as_ref().and_then(|d| d.job_id.as_deref()),
        "property_id" | "property" => {
            line.dimensions.as_ref().and_then(|d| d.property_id.as_deref())
        }
        "crew_id" | "crew" => line.dimensions.as_ref().and_then(|d| d.crew_id.as_deref()),
        "tax_line_hint" => {
            line.dimensions.as_ref().and_then(|d| d.tax_line_hint.as_deref())
        }
        "cost_center" => line.cost_center.as_ref().map(|c| c.as_str()),
        "wbs" => line.wbs.as_ref().map(|w| w.as_str()),
        _ => line
            .dimensions
            .as_ref()
            .and_then(|d| d.custom.get(key.trim()).map(String::as_str)),
    };
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unassigned")
        .to_string()
}

/// Computes Profit & Loss grouped by an analytical dimension (`enterprise`, `class`, `field_tract`,
/// `job_id`, `property_id`, `crew_id`, `cost_center`, `wbs`, or custom tag) under either Accrual
/// or true IRS Cash basis, reconciling column sums to the total Income Statement.
pub fn dimension_profit_and_loss(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
    dimension_key: &str,
) -> ErpResult<DimensionProfitAndLossReport> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "dimension P&L end date {to} precedes start date {from}"
        )));
    }
    let clean_key = dimension_key.trim();
    if clean_key.is_empty() {
        return Err(ErpError::Validation(
            "dimension_key must not be empty".into(),
        ));
    }

    let engine = build_finance_engine(ws)?;
    let lines = match basis {
        AccountingBasis::Accrual => collect_accrual_pnl_lines(ws, from, to)?,
        AccountingBasis::Cash => collect_cash_basis_pnl_lines(ws, from, to)?,
    };

    #[derive(Default)]
    struct DimPhysAcc {
        rev_qty: Decimal,
        rev_unit: Option<String>,
        exp_qty: Decimal,
        exp_unit: Option<String>,
    }

    let mut by_dim: BTreeMap<String, BTreeMap<AccountCode, Decimal>> = BTreeMap::new();
    let mut phys_by_dim: BTreeMap<String, DimPhysAcc> = BTreeMap::new();
    let mut total_balances: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for line in &lines {
        let dim_val = extract_dimension_value(line, clean_key);
        *by_dim
            .entry(dim_val.clone())
            .or_default()
            .entry(line.account.clone())
            .or_insert(Decimal::ZERO) += line.signed_amount;
        if let Some(q) = line.quantity {
            let acc = phys_by_dim.entry(dim_val).or_default();
            if line.is_revenue {
                acc.rev_qty += q;
                if acc.rev_unit.is_none() {
                    acc.rev_unit = line.unit.clone();
                }
            } else {
                acc.exp_qty += q;
                if acc.exp_unit.is_none() {
                    acc.exp_unit = line.unit.clone();
                }
            }
        }
        *total_balances
            .entry(line.account.clone())
            .or_insert(Decimal::ZERO) += line.signed_amount;
    }

    // Harvest livestock head counts (disposed/culled head or active herd head) by enterprise tag.
    let mut livestock_sold_by_dim: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut livestock_herd_by_dim: BTreeMap<String, Decimal> = BTreeMap::new();
    if clean_key.eq_ignore_ascii_case("enterprise")
        && let Ok(assets) = list_fixed_assets(ws)
    {
        let dim_keys_lower: BTreeMap<String, String> = by_dim
            .keys()
            .map(|k| (k.to_ascii_lowercase(), k.clone()))
            .collect();
        for asset in assets {
            if asset.livestock_class == LivestockClass::None && asset.head_count.is_none() {
                continue;
            }
            let Some(raw_ent) = asset
                .enterprise_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let target_key = dim_keys_lower
                .get(&raw_ent.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| raw_ent.to_string());
            if !by_dim.contains_key(&target_key) {
                continue;
            }
            let mut sold_head = 0u64;
            for d in &asset.partial_disposals {
                if d.disposal_date >= from
                    && d.disposal_date <= to
                    && let Some(hc) = d.culled_head_count
                {
                    sold_head += u64::from(hc);
                }
            }
            if let Some(ref d) = asset.disposal
                && d.disposal_date >= from
                && d.disposal_date <= to
                && let Some(hc) = d.culled_head_count.or(asset.head_count)
            {
                sold_head += u64::from(hc);
            }
            if sold_head > 0 {
                *livestock_sold_by_dim
                    .entry(target_key)
                    .or_insert(Decimal::ZERO) += Decimal::from(sold_head);
            } else if asset.in_service_date <= to
                && let Some(hc) = asset.remaining_head_count.or(asset.head_count)
                && hc > 0
            {
                *livestock_herd_by_dim
                    .entry(target_key)
                    .or_insert(Decimal::ZERO) += Decimal::from(hc);
            }
        }
    }

    let enterprise_acres_map: BTreeMap<String, Decimal> = if clean_key
        .eq_ignore_ascii_case("enterprise")
        || clean_key.eq_ignore_ascii_case("field_tract")
    {
        list_enterprise_acres(ws)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|rec| {
                let parsed = rec.acres.trim().parse::<Decimal>().ok()?;
                if parsed > Decimal::ZERO {
                    Some((rec.enterprise.trim().to_ascii_lowercase(), parsed))
                } else {
                    None
                }
            })
            .collect()
    } else {
        BTreeMap::new()
    };

    let mut columns = Vec::with_capacity(by_dim.len());
    for (dim_val, mut accts) in by_dim {
        accts.retain(|_, v| !v.is_zero());
        let stmt = build_income_statement_from_accounts(
            ws.company().clone(),
            from,
            to,
            ws.currency(),
            engine.coa(),
            accts.clone(),
        );
        let phys = phys_by_dim.get(&dim_val);
        let sold_head = livestock_sold_by_dim
            .get(&dim_val)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let herd_head = livestock_herd_by_dim
            .get(&dim_val)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (physical_qty, physical_unit) = if let Some(p) = phys
            && p.rev_qty > Decimal::ZERO
        {
            (Some(p.rev_qty.normalize()), p.rev_unit.clone())
        } else if sold_head > Decimal::ZERO {
            (Some(sold_head.normalize()), Some("head".to_string()))
        } else if let Some(p) = phys
            && p.exp_qty > Decimal::ZERO
        {
            (Some(p.exp_qty.normalize()), p.exp_unit.clone())
        } else if herd_head > Decimal::ZERO {
            (Some(herd_head.normalize()), Some("head".to_string()))
        } else {
            (None, None)
        };
        let avg_price_per_unit = match physical_qty {
            Some(q) if q > Decimal::ZERO && stmt.total_revenue > Decimal::ZERO => {
                let raw = (stmt.total_revenue / q)
                    .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven);
                let clean = if (raw * Decimal::from(100)).fract().is_zero() {
                    raw.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
                } else {
                    raw
                };
                Some(clean)
            }
            _ => None,
        };
        let (acres, revenue_per_acre, expense_per_acre, net_per_acre) = match enterprise_acres_map
            .get(&dim_val.trim().to_ascii_lowercase())
            .copied()
        {
            Some(ac) if ac > Decimal::ZERO => {
                let ccy = ws.currency();
                let total_exp = stmt.total_cogs + stmt.total_opex + stmt.total_variances;
                (
                    Some(ac.normalize().to_string()),
                    Some(format!("{:.2}", round_ccy(stmt.total_revenue / ac, ccy))),
                    Some(format!("{:.2}", round_ccy(total_exp / ac, ccy))),
                    Some(format!("{:.2}", round_ccy(stmt.net_income / ac, ccy))),
                )
            }
            _ => (None, None, None, None),
        };
        columns.push(DimensionPnlColumn {
            dimension_value: dim_val,
            total_revenue: stmt.total_revenue,
            total_cogs: stmt.total_cogs,
            gross_margin: stmt.gross_margin,
            total_operating_expenses: stmt.total_opex + stmt.total_variances,
            net_income: stmt.net_income,
            physical_qty,
            physical_unit,
            avg_price_per_unit,
            acres,
            revenue_per_acre,
            expense_per_acre,
            net_per_acre,
            account_balances: accts,
            income_statement: stmt,
        });
    }

    total_balances.retain(|_, v| !v.is_zero());
    let total = build_income_statement_from_accounts(
        ws.company().clone(),
        from,
        to,
        ws.currency(),
        engine.coa(),
        total_balances,
    );

    Ok(DimensionProfitAndLossReport {
        company: ws.company().to_string(),
        from,
        to,
        basis,
        dimension_key: clean_key.to_string(),
        currency: ws.currency(),
        columns,
        total,
    })
}

/// Posts a multi-debit / multi-credit balanced manual General Journal entry (`books.journal.post`)
/// with optional per-line [`DimensionTags`] and optional physical `quantity`/`unit` metadata.
/// Rejects direct postings to inventory control accounts (`1300..1390`) and respects fiscal period
/// locks. Idempotent by `entry_id`.
pub fn post_manual_journal(
    ws: &BooksWorkspace,
    req: impl Into<PostManualJournalV2Request>,
) -> ErpResult<PostedJournal> {
    post_manual_journal_v2(ws, req.into())
}

/// Concrete v2 entry point for JSON/FFI dispatchers supporting per-line `quantity` & `unit`.
pub fn post_manual_journal_v2(
    ws: &BooksWorkspace,
    req: PostManualJournalV2Request,
) -> ErpResult<PostedJournal> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.journal.post")?;
    let entry_id = req.entry_id.trim();
    if entry_id.is_empty() {
        return Err(ErpError::Validation("entry_id must not be empty".into()));
    }
    if req.lines.len() < 2 {
        return Err(ErpError::Validation(
            "manual journal entry requires at least two balanced lines".into(),
        ));
    }

    if let Some(existing) = find_existing_journal(ws, entry_id)? {
        if existing.entry.posting_date == req.date
            && existing.entry.lines.len() == req.lines.len()
        {
            return Ok(existing);
        }
        return Err(ErpError::Validation(format!(
            "journal entry '{entry_id}' already exists with different date or lines"
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let ccy = ws.currency();
    let default_memo = req.memo.trim().to_string();
    let mut journal_lines = Vec::with_capacity(req.lines.len());

    let std_coa = bomcad_finance::ChartOfAccounts::standard();
    for (idx, l) in req.lines.iter().enumerate() {
        let trimmed_acct = l.account.trim();
        let acct_code = if catalog.contains_key(&AccountCode::from(trimmed_acct)) {
            require_active_account(&catalog, trimmed_acct)?.code
        } else if matches!(
            trimmed_acct,
            accounts::INTERCOMPANY_RECEIVABLE | accounts::INTERCOMPANY_PAYABLE
        ) {
            let code = AccountCode::from(trimmed_acct);
            std_coa
                .get(&code)
                .ok_or_else(|| ErpError::NotFound(format!("unknown account '{trimmed_acct}'")))?
                .code
                .clone()
        } else {
            require_active_account(&catalog, trimmed_acct)?.code
        };
        let dr = round_ccy(l.debit.unwrap_or(Decimal::ZERO), ccy);
        let cr = round_ccy(l.credit.unwrap_or(Decimal::ZERO), ccy);
        if dr < Decimal::ZERO || cr < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "journal '{entry_id}' line {} debit/credit cannot be negative",
                idx + 1
            )));
        }
        if (dr > Decimal::ZERO) == (cr > Decimal::ZERO) {
            return Err(ErpError::Validation(format!(
                "journal '{entry_id}' line {} must have strictly positive debit OR credit (not both or neither)",
                idx + 1
            )));
        }
        let line_memo = if l.memo.trim().is_empty() {
            default_memo.clone()
        } else {
            l.memo.trim().to_string()
        };
        let mut jl = if dr > Decimal::ZERO {
            JournalLine::debit(acct_code, dr, ccy, line_memo)
        } else {
            JournalLine::credit(acct_code, cr, ccy, line_memo)
        };
        let mut eff_dims = l.dimensions.clone().unwrap_or_default();
        if let Some(qty) = l.quantity {
            if qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "journal '{entry_id}' line {} quantity must be positive",
                    idx + 1
                )));
            }
            eff_dims
                .custom
                .insert("quantity".to_string(), qty.normalize().to_string());
        }
        if let Some(ref u) = l.unit
            && !u.trim().is_empty()
        {
            eff_dims
                .custom
                .insert("unit".to_string(), u.trim().to_string());
        }
        if !eff_dims.custom.contains_key("source") && !eff_dims.custom.contains_key("journal_source")
        {
            let default_source = if req.period_13_adjustment {
                "cpa_adjustment"
            } else {
                "manual"
            };
            eff_dims
                .custom
                .insert("source".to_string(), default_source.to_string());
        }
        let line_is_cpa_adj = req.period_13_adjustment
            || eff_dims
                .custom
                .get("source")
                .or_else(|| eff_dims.custom.get("journal_source"))
                .is_some_and(|s| s.eq_ignore_ascii_case("cpa_adjustment"));
        if line_is_cpa_adj {
            eff_dims
                .custom
                .entry("is_adjusting_entry".to_string())
                .or_insert_with(|| "true".to_string());
        }
        if !eff_dims.is_empty() {
            jl = jl.with_dimensions(eff_dims);
        }
        if let Some(ref cc) = l.cost_center
            && !cc.trim().is_empty()
        {
            jl.cost_center = Some(CostCenter::new(cc.trim()));
        }
        if let Some(ref w) = l.wbs
            && !w.trim().is_empty()
        {
            jl = jl.with_wbs(Some(WbsId::new(w.trim())));
        }
        journal_lines.push(jl);
    }

    let period = if req.period_13_adjustment && req.date.month() == 12 {
        FiscalPeriod::new(req.date.year(), 13)?
    } else {
        FiscalPeriod::from_date(req.date)
    };
    let entry = JournalEntry {
        id: entry_id.to_string(),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period,
        reference: if req.reference.trim().is_empty() {
            entry_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
        source_event_id: None,
        reverses_entry_id: None,
        lines: journal_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    engine.post_manual_journal(ws.store(), &actor, entry)
}

/// Posts an immutable append-only balanced reversal (`books.journal.reverse`) referencing the
/// original posted journal entry via `reverses: Some(orig_event_id)` and `reverses_entry_id`.
pub fn reverse_journal(
    ws: &BooksWorkspace,
    req: ReverseJournalRequest,
) -> ErpResult<PostedJournal> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.journal.reverse")?;
    let entry_id = req.entry_id.trim();
    if entry_id.is_empty() {
        return Err(ErpError::Validation("entry_id must not be empty".into()));
    }
    let matched_journals = crate::banking::active_matched_journals_map(ws)?;
    if let Some(cleared_ref) = matched_journals.get(entry_id) {
        if let Some(recon_id) = cleared_ref.strip_prefix("paper_reconciliation:") {
            return Err(ErpError::Validation(format!(
                "cannot reverse journal entry '{entry_id}' because it is locked in completed paper reconciliation '{recon_id}'; reopen that reconciliation first"
            )));
        }
        return Err(ErpError::Validation(format!(
            "cannot reverse journal entry '{entry_id}' because it is matched to bank statement line '{cleared_ref}'; unmatch that statement line first"
        )));
    }
    let linked_check = list_checks(ws)?
        .into_iter()
        .find(|c| c.journal_entry_id == entry_id && c.status != CheckStatus::Voided);
    if let Some(ref chk) = linked_check
        && req.date < chk.date
    {
        return Err(ErpError::Validation(format!(
            "cannot reverse check '{}' (#{}) on {} before issue date {}",
            chk.check_id, chk.check_number, req.date, chk.date
        )));
    }
    let reason = if req.reason.trim().is_empty() {
        None
    } else {
        Some(req.reason.trim())
    };
    let engine = build_finance_engine(ws)?;
    let reversed = engine.reverse_journal_for_company_with_reason(
        ws.store(),
        &actor,
        ws.company(),
        entry_id,
        req.date,
        reason,
    )?;
    if let Some(chk) = linked_check {
        let void_reason = reason
            .unwrap_or("Reversed via journal register")
            .to_string();
        void_check(
            ws,
            VoidCheckRequest {
                check_id: chk.check_id,
                void_date: req.date,
                reason: void_reason,
                sign_off: req.sign_off,
            },
        )?;
    }
    let _ = crate::assets_loans::resync_loan_by_journal_entry(ws, entry_id);
    Ok(reversed)
}

fn derive_journal_description(entry: &JournalEntry) -> String {
    if let Some(memo) = entry
        .lines
        .iter()
        .map(|l| l.memo.trim())
        .find(|m| !m.is_empty())
    {
        memo.to_string()
    } else if !entry.reference.trim().is_empty() {
        entry.reference.trim().to_string()
    } else {
        entry.id.clone()
    }
}

#[derive(Default)]
pub(crate) struct JournalHumanizer {
    vendor_names: BTreeMap<String, String>,
    customer_names: BTreeMap<String, String>,
    bill_info: BTreeMap<String, (String, String, String)>,
    invoice_info: BTreeMap<String, String>,
    payee_by_je: BTreeMap<String, String>,
}

impl JournalHumanizer {
    pub(crate) fn load(ws: &BooksWorkspace) -> Self {
        let mut h = Self::default();

        if let Some(db) = ws.tenant_db() {
            let query = ListQuery {
                company: Some(ws.company().as_str().to_string()),
                include_archived: true,
                limit: Some(2_000),
                ..Default::default()
            };
            let _ = db.with_reader(|conn| {
                if let Ok(vendors) = MasterStore::list::<VendorRecord>(conn, &query) {
                    for v in vendors.items {
                        let name = v.data.name.trim().to_string();
                        if !name.is_empty() {
                            h.vendor_names
                                .insert(v.data.id.as_str().trim().to_string(), name.clone());
                            if !v.data.code.trim().is_empty() {
                                h.vendor_names
                                    .entry(v.data.code.trim().to_string())
                                    .or_insert(name);
                            }
                        }
                    }
                }
                if let Ok(customers) = MasterStore::list::<CustomerRecord>(conn, &query) {
                    for c in customers.items {
                        let name = c.data.name.trim().to_string();
                        if !name.is_empty() {
                            h.customer_names
                                .insert(c.data.id.as_str().trim().to_string(), name.clone());
                            if !c.data.code.trim().is_empty() {
                                h.customer_names
                                    .entry(c.data.code.trim().to_string())
                                    .or_insert(name);
                            }
                        }
                    }
                }
                Ok(())
            });
        }

        if let Ok(profiles) = list_vendor_tax_profiles(ws) {
            for p in profiles {
                if !p.legal_name.trim().is_empty() {
                    h.vendor_names
                        .entry(p.vendor_id.trim().to_string())
                        .or_insert_with(|| p.legal_name.trim().to_string());
                }
            }
        }
        if let Ok(scusts) = list_service_customers(ws) {
            for c in scusts {
                if !c.name.trim().is_empty() {
                    h.customer_names
                        .entry(c.customer_id.trim().to_string())
                        .or_insert_with(|| c.name.trim().to_string());
                }
            }
        }

        if let Ok(bills) = list_vendor_bills(ws, NaiveDate::MAX) {
            for b in bills.bills {
                let vid = b.vendor_id.trim().to_string();
                let vname = h
                    .vendor_names
                    .get(&vid)
                    .cloned()
                    .or_else(|| {
                        let bn = b.vendor_name.trim();
                        if !bn.is_empty() {
                            Some(bn.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| vid.clone());
                if !vname.is_empty() {
                    h.vendor_names.entry(vid).or_insert_with(|| vname.clone());
                    h.payee_by_je
                        .entry(b.journal_entry_id.clone())
                        .or_insert_with(|| vname.clone());
                }
                let info = (vname, b.bill_id.clone(), b.description.trim().to_string());
                h.bill_info.insert(b.internal_bill_id.clone(), info.clone());
                h.bill_info.entry(b.bill_id.clone()).or_insert(info);
            }
        }

        if let Ok(invs) = list_customer_invoices(ws, NaiveDate::MAX) {
            for inv in invs.invoices {
                let cid = inv.customer_id.trim().to_string();
                let cname = h
                    .customer_names
                    .get(&cid)
                    .cloned()
                    .or_else(|| {
                        let cn = inv.customer_name.trim();
                        if !cn.is_empty() {
                            Some(cn.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| cid.clone());
                if !cname.is_empty() {
                    h.customer_names.entry(cid).or_insert_with(|| cname.clone());
                    h.invoice_info.insert(inv.invoice_id.clone(), cname.clone());
                    h.payee_by_je
                        .entry(inv.journal_entry_id.clone())
                        .or_insert(cname);
                }
            }
        }

        if let Ok(checks) = list_checks(ws) {
            for chk in checks {
                let p = chk.payee_name.trim().to_string();
                if !p.is_empty() {
                    h.payee_by_je.insert(chk.journal_entry_id, p.clone());
                    if let Some(void_je) = chk.void_journal_entry_id {
                        h.payee_by_je.insert(void_je, p);
                    }
                }
            }
        }

        if let Ok(ap_evs) = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ap".to_string()),
            ..Default::default()
        }) {
            for ev in ap_evs {
                if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                    let bill_ref = ev
                        .payload
                        .get("invoice_id")
                        .or_else(|| ev.payload.get("bill_id"))
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(br) = bill_ref {
                        let resolved = h
                            .bill_info
                            .get(br)
                            .map(|(vn, _, _)| vn.clone())
                            .or_else(|| {
                                br.split_once("::")
                                    .and_then(|(vid, _)| h.vendor_names.get(vid).cloned())
                            });
                        if let Some(vname) = resolved {
                            h.payee_by_je.entry(je_id.to_string()).or_insert(vname);
                        }
                    }
                }
            }
        }

        if let Ok(ar_evs) = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ar".to_string()),
            ..Default::default()
        }) {
            for ev in ar_evs {
                if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                    let inv_ref = ev
                        .payload
                        .get("invoice_id")
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(ir) = inv_ref
                        && let Some(cname) = h.invoice_info.get(ir).cloned()
                    {
                        h.payee_by_je.entry(je_id.to_string()).or_insert(cname);
                    }
                }
            }
        }

        h
    }

    fn resolve_vendor(&self, raw_ref: &str) -> Option<String> {
        let trimmed = raw_ref.trim();
        if let Some((vn, _, _)) = self.bill_info.get(trimmed)
            && !vn.is_empty()
        {
            return Some(vn.clone());
        }
        if let Some((vid, bid)) = trimmed.split_once("::") {
            if let Some((vn, _, _)) = self.bill_info.get(bid)
                && !vn.is_empty()
            {
                return Some(vn.clone());
            }
            if let Some(vn) = self.vendor_names.get(vid.trim()) {
                return Some(vn.clone());
            }
        }
        self.vendor_names.get(trimmed).cloned()
    }

    pub(crate) fn humanize(&self, entry: &JournalEntry) -> (String, String, Option<String>) {
        let raw = derive_journal_description(entry);
        let mut payee = entry
            .lines
            .iter()
            .find_map(|l| {
                l.dimensions
                    .as_ref()
                    .and_then(|d| d.custom.get("payee"))
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .or_else(|| self.payee_by_je.get(&entry.id).cloned());

        if let Some((kind, id)) = entry.reference.split_once(':') {
            let description = match kind {
                "LOAN-PAY" => entry.lines.last().map(|payment| {
                    let payment_id = id.rsplit(':').next().unwrap_or(id);
                    payment.memo.replacen(
                        &format!("Loan payment {payment_id} — "),
                        "Loan payment — ",
                        1,
                    )
                }),
                "FUEL" => raw
                    .strip_prefix(&format!("Fuel purchase {id} ("))
                    .and_then(|rest| rest.split_once(", "))
                    .map(|(fuel, details)| {
                        let label = fuel.replace("off_road", "off-road").replace('_', " ");
                        format!("Fuel purchase ({label}, {details}")
                    }),
                "GRAIN-TKT" => raw
                    .strip_prefix(&format!("Net elevator settlement {id} "))
                    .map(|details| format!("Net elevator settlement {details}")),
                "PATR" => raw.strip_suffix(&format!(" ({id})")).map(str::to_owned),
                _ => None,
            };
            if let Some(clean) = description {
                return (raw, clean, payee);
            }
        }

        // Pattern 1: "AP Payment PAY-... settling V-COOP::BILL-..."
        if let Some(rest) = raw.strip_prefix("AP Payment ")
            && let Some((_pay_id, target)) = rest.split_once(" settling ")
        {
            let target = target.trim();
            let clean_bill = target
                .split_once("::")
                .map(|(_, b)| b.trim())
                .unwrap_or(target);
            let vname = self.resolve_vendor(target).or_else(|| payee.clone());
            let clean = match vname {
                Some(ref vn) if !vn.is_empty() => {
                    payee = Some(vn.clone());
                    format!("Payment to {vn} — Bill {clean_bill}")
                }
                _ => format!("Bill Payment — {clean_bill}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 2: "AP Invoice V-COOP::BILL-... from V-COOP"
        if let Some(rest) = raw.strip_prefix("AP Invoice ")
            && let Some((bill_ref, vendor_ref)) = rest.split_once(" from ")
        {
            let bill_ref = bill_ref.trim();
            let vendor_ref = vendor_ref.trim();
            let clean_bill = bill_ref
                .split_once("::")
                .map(|(_, b)| b.trim())
                .unwrap_or(bill_ref);
            let meta = self
                .bill_info
                .get(bill_ref)
                .or_else(|| self.bill_info.get(clean_bill));
            let vname = meta
                .map(|(vn, _, _)| vn.clone())
                .or_else(|| self.resolve_vendor(bill_ref))
                .or_else(|| self.resolve_vendor(vendor_ref))
                .or_else(|| payee.clone())
                .unwrap_or_else(|| vendor_ref.to_string());
            if !vname.is_empty() {
                payee = Some(vname.clone());
            }
            let desc_opt = meta
                .map(|(_, _, d)| d.as_str())
                .filter(|d| !d.is_empty() && !d.starts_with("AP Invoice "));
            let clean = match desc_opt {
                Some(d) => format!("{vname} — {d} (Bill {clean_bill})"),
                None => format!("Vendor Bill {clean_bill} — {vname}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 3: "Cash receipt PAY-... for INV-..." or "AR Receipt ... settling INV-..."
        let ar_target = raw
            .strip_prefix("Cash receipt ")
            .and_then(|r| r.split_once(" for ").map(|(_, inv)| inv.trim()))
            .or_else(|| {
                raw.strip_prefix("AR Receipt ")
                    .and_then(|r| r.split_once(" settling ").map(|(_, inv)| inv.trim()))
            });
        if let Some(inv_id) = ar_target {
            let cname = self
                .invoice_info
                .get(inv_id)
                .cloned()
                .or_else(|| payee.clone());
            let clean = match cname {
                Some(ref cn) if !cn.is_empty() => {
                    payee = Some(cn.clone());
                    format!("Payment from {cn} — Invoice {inv_id}")
                }
                _ => format!("Customer Payment — Invoice {inv_id}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 4: "AR Credit Refund ... settling CN-..."
        if let Some(rest) = raw.strip_prefix("AR Credit Refund ")
            && let Some((_ref_id, cn_id)) = rest.split_once(" settling ")
        {
            let cn_id = cn_id.trim();
            let cname = self
                .invoice_info
                .get(cn_id)
                .cloned()
                .or_else(|| payee.clone());
            let clean = match cname {
                Some(ref cn) if !cn.is_empty() => {
                    payee = Some(cn.clone());
                    format!("Credit Refund to {cn} — {cn_id}")
                }
                _ => format!("Customer Credit Refund — {cn_id}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 5: Any remaining scoped vendor key `V-XXX::BILL-YYY` in a description.
        if raw.contains("::") {
            let mut cleaned = raw.clone();
            for (vid, vname) in &self.vendor_names {
                let prefix = format!("{vid}::");
                if cleaned.contains(&prefix) {
                    cleaned = cleaned.replace(&prefix, &format!("{vname} — "));
                    if payee.is_none() {
                        payee = Some(vname.clone());
                    }
                }
            }
            return (raw, cleaned, payee);
        }

        (raw.clone(), raw, payee)
    }
}

fn account_code_matches_filter(code: &AccountCode, filter_lower: &str) -> bool {
    let code_lower = code.as_str().trim().to_ascii_lowercase();
    code_lower == filter_lower || code_lower.starts_with(filter_lower)
}

fn is_opening_balance_entry(entry: &JournalEntry) -> bool {
    entry.id.starts_with("OPEN-")
        || entry.id.starts_with("JE-OPEN-")
        || entry.reference.starts_with("OPEN:")
        || entry.reference.starts_with("OPEN-")
}

/// Lists General Ledger journal entries (`books.journal.list`) with optional account register
/// running balances, date range filtering, full-text search, reversal tracking, ordering, and pagination.
pub fn list_journal_entries(
    ws: &BooksWorkspace,
    req: JournalListRequest,
) -> ErpResult<JournalListResponse> {
    let mut result = journal_rows(ws, &req, None)?;
    result.entries = result.entries.into_iter()
        .skip(req.offset.unwrap_or(0))
        .take(req.limit.unwrap_or(200).min(2000))
        .collect();
    Ok(result)
}

fn journal_rows(
    ws: &BooksWorkspace,
    req: &JournalListRequest,
    ids: Option<&BTreeSet<String>>,
) -> ErpResult<JournalListResponse> {
    if let (Some(from), Some(to)) = (req.from, req.to)
        && to < from
    {
        return Err(ErpError::Validation(format!(
            "journal list end date {to} precedes start date {from}"
        )));
    }

    let engine = build_finance_engine(ws)?;
    let humanizer = JournalHumanizer::load(ws);
    let ccy = ws.currency();
    let zero_ccy = Decimal::new(0, ccy.minor_units());
    let mut all_entries = engine.load_journal_entries(ws.store(), ws.company())?;
    all_entries.sort_by(|a, b| a.posting_date.cmp(&b.posting_date).then(a.id.cmp(&b.id)));

    let mut reversed_by: BTreeMap<String, String> = BTreeMap::new();
    for entry in &all_entries {
        if let Some(ref orig_id) = entry.reverses_entry_id {
            reversed_by
                .entry(orig_id.clone())
                .or_insert_with(|| entry.id.clone());
        }
    }

    let account_filter = req
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let account_filter_lower = account_filter.as_deref().map(str::to_ascii_lowercase);
    let clearances = account_filter
        .as_deref()
        .map(|code| crate::banking::account_clearances(ws, &AccountCode::from(code)))
        .transpose()?
        .unwrap_or_default();
    let debit_normal = account_filter.as_deref().map(|acct| {
        matches!(
            engine.coa().classify(&AccountCode::from(acct)),
            AccountType::Asset | AccountType::Expense
        )
    });

    let q_lower = req
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let include_reversed = req.include_reversed.unwrap_or(true);

    let mut opening_balance = zero_ccy;
    let mut in_range_opening_balance = zero_ccy;
    let mut running_balance = zero_ccy;
    let mut matched_views: Vec<JournalEntryView> = Vec::new();

    for entry in &all_entries {
        if ids.is_some_and(|wanted| !wanted.contains(&entry.id)) {
            continue;
        }
        let reversed_by_id = reversed_by.get(&entry.id).cloned();
        let is_reversed = reversed_by_id.is_some();
        if !include_reversed && (is_reversed || entry.reverses_entry_id.is_some()) {
            continue;
        }

        let entry_account_delta: Option<Decimal> = if let Some(ref acct_low) = account_filter_lower
        {
            let mut touches = false;
            let mut delta = zero_ccy;
            let is_dr_norm = debit_normal.unwrap_or(true);
            for l in &entry.lines {
                if account_code_matches_filter(&l.account, acct_low) {
                    touches = true;
                    let line_delta = if is_dr_norm {
                        l.functional_debit - l.functional_credit
                    } else {
                        l.functional_credit - l.functional_debit
                    };
                    delta += line_delta;
                }
            }
            if !touches {
                continue;
            }
            Some(round_ccy(delta, ccy))
        } else {
            None
        };

        if let Some(from) = req.from
            && entry.posting_date < from
        {
            if let Some(delta) = entry_account_delta {
                opening_balance = round_ccy(opening_balance + delta, ccy);
                running_balance = opening_balance;
            }
            continue;
        }
        if let Some(to) = req.to
            && entry.posting_date > to
        {
            continue;
        }

        let row_running = entry_account_delta.map(|delta| {
            if is_opening_balance_entry(entry) {
                in_range_opening_balance = round_ccy(in_range_opening_balance + delta, ccy);
            }
            running_balance = round_ccy(running_balance + delta, ccy);
            running_balance
        });

        let (raw_description, description, payee_name) = humanizer.humanize(entry);
        let mut total_debit = zero_ccy;
        let mut total_credit = zero_ccy;
        let mut line_views = Vec::with_capacity(entry.lines.len());
        for l in &entry.lines {
            let dr = round_ccy(l.functional_debit, ccy);
            let cr = round_ccy(l.functional_credit, ccy);
            total_debit = round_ccy(total_debit + dr, ccy);
            total_credit = round_ccy(total_credit + cr, ccy);
            line_views.push(JournalEntryLineView {
                account: l.account.as_str().to_string(),
                account_name: engine.coa().name_or_code(&l.account),
                debit: dr,
                credit: cr,
                memo: l.memo.clone(),
            });
        }

        if let Some(ref needle) = q_lower {
            let matches_header = entry.id.to_ascii_lowercase().contains(needle)
                || entry.reference.to_ascii_lowercase().contains(needle)
                || description.to_ascii_lowercase().contains(needle)
                || raw_description.to_ascii_lowercase().contains(needle)
                || payee_name
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(needle));
            let matches_line = line_views.iter().any(|l| {
                l.account.to_ascii_lowercase().contains(needle)
                    || l.account_name.to_ascii_lowercase().contains(needle)
                    || l.memo.to_ascii_lowercase().contains(needle)
            });
            if !matches_header && !matches_line {
                continue;
            }
        }

        let (entry_source, entry_is_adjusting) = journal_entry_source_and_adjusting(entry);
        matched_views.push(JournalEntryView {
            cleared_on: clearances.get(&entry.id).copied(),
            id: entry.id.clone(),
            date: entry.posting_date,
            display_description: Some(description.clone()),
            description,
            payee_name,
            reference: entry.reference.clone(),
            source_event_id: entry.source_event_id.map(|id| id.to_string()),
            period: Some(entry.period.period),
            is_adjusting_entry: entry_is_adjusting,
            source: entry_source,
            is_reversed,
            reversed_by_id,
            reverses_entry_id: entry.reverses_entry_id.clone(),
            total_debit,
            total_credit,
            account_delta: entry_account_delta,
            running_balance: row_running,
            lines: line_views,
        });
    }

    let ascending = req
        .order
        .as_deref()
        .map(str::trim)
        .is_some_and(|o| o.eq_ignore_ascii_case("asc"));
    if !ascending {
        matched_views.reverse();
    }

    let total = matched_views.len();
    let (opening_out, closing_out) = if account_filter.is_some() {
        let eff_opening = round_ccy(opening_balance + in_range_opening_balance, ccy);
        (Some(eff_opening), Some(running_balance))
    } else {
        (None, None)
    };

    Ok(JournalListResponse {
        entries: matched_views,
        total,
        account: account_filter,
        opening_balance: opening_out,
        closing_balance: closing_out,
    })
}

/// Reopens a previously closed or soft-closed accounting month (`books.period.reopen`) with an
/// audit `reason`, restricted to `Admin` and `Accountant` roles (`Permission::ClosePeriod`).
pub fn reopen_month(
    ws: &BooksWorkspace,
    req: ReopenMonthRequest,
) -> ErpResult<PeriodReopenReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.period.reopen")?;
    let period = FiscalPeriod::new(req.year, req.month)?;
    let engine = build_finance_engine(ws)?;
    let res = engine.reopen_period(ws.store(), &actor, ws.company(), period, &req.reason)?;
    Ok(PeriodReopenReport {
        period: res.period.key(),
        previous_status: res.previous_status,
        status: res.status,
        reason: res.reason,
        reopened_by: res.reopened_by,
        event_id: res.event_id,
    })
}

/// Evaluates an isolated future revision quote against an actual historical work order without
/// modifying posted inventory, journals, or closed-period profit.
pub fn evaluate_future_quote(
    ws: &BooksWorkspace,
    req: FutureQuoteRequest,
) -> ErpResult<FutureQuoteComparison> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.quote.compare")?;
    let prop_id = req.proposal_id.trim();
    if prop_id.is_empty() {
        return Err(ErpError::Validation("proposal_id must not be empty".into()));
    }
    if req.planned_units <= Decimal::ZERO || req.proposed_unit_price <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "planned_units and proposed_unit_price must be positive".into(),
        ));
    }

    let build = list_builds(ws)?
        .into_iter()
        .find(|b| b.work_order_id == req.baseline_work_order_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "baseline work order '{}' not found",
                req.baseline_work_order_id
            ))
        })?;

    // Capture historical financials BEFORE & AFTER to prove zero mutation!
    let hist_period = FiscalPeriod::from_date(build.date);
    let hist_start = NaiveDate::from_ymd_opt(hist_period.year, hist_period.period as u32, 1)
        .unwrap_or(build.date);
    let hist_end = bomcad_finance::period_end_date(hist_period)?;
    let before_stmts = financial_statements(ws, hist_start, hist_end, AccountingBasis::Accrual)?;
    let before_stock = list_stock(ws, hist_end)?;

    let ccy = ws.currency();
    let prop_unit = round_ccy(req.proposed_unit_price, ccy);
    let baseline_cost = round_ccy(build.actual_unit_cost * req.planned_units, ccy);
    let proposed_cost = round_ccy(prop_unit * req.planned_units, ccy);
    let possible_savings = baseline_cost - proposed_cost;

    let mut uncertainties = vec![
        format!(
            "Physical fit status is '{}': verify clearance and mounting compatibility in Bomcad Fit before ordering.",
            req.physical_fit_status
        ),
        "Assumes comparable reliability, flow/performance specs, warranty rate, and zero added tooling, assembly labor, or scrap.".to_string(),
        format!(
            "Applies ONLY to the next {} planned units ({}); existing on-hand stock ({}) and historical {} profit ({}) remain untouched.",
            req.planned_units,
            req.proposed_revision,
            fmt_money_2(before_stock.total_stock_value),
            hist_period.key(),
            fmt_money_2(before_stmts.income_statement.net_income)
        ),
    ];
    if !req.notes.trim().is_empty() {
        uncertainties.push(format!("Owner note: {}", req.notes.trim()));
    }

    let comparison = FutureQuoteComparison {
        proposal_id: prop_id.to_string(),
        date: req.date,
        baseline_work_order_id: build.work_order_id.clone(),
        baseline_revision: build.revision.clone(),
        proposed_revision: req.proposed_revision.trim().to_string(),
        proposed_part_id: req.proposed_part_id.trim().to_string(),
        planned_units: req.planned_units,
        baseline_actual_unit_cost: build.actual_unit_cost,
        proposed_unit_price: prop_unit,
        baseline_cost_for_planned_units: baseline_cost,
        proposed_cost_for_planned_units: proposed_cost,
        possible_savings,
        historical_closed_gross_profit: before_stmts.income_statement.gross_margin,
        historical_closed_net_income: before_stmts.income_statement.net_income,
        change_to_historical_profit: Decimal::ZERO,
        existing_stock_value_unchanged: before_stock.total_stock_value,
        physical_fit_status: req.physical_fit_status.clone(),
        uncertainties,
        posted_to_ledger: false,
    };

    // Persist proposal as an isolated non-GL event (`books_quote_proposal`) so it never touches GL or stock!
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_quote_proposal",
        prop_id,
        "books.future_quote_recorded",
        serde_json::to_value(&comparison)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;

    Ok(comparison)
}

pub fn list_future_quotes(ws: &BooksWorkspace) -> ErpResult<Vec<FutureQuoteComparison>> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_quote_proposal".to_string()),
        event_type: Some("books.future_quote_recorded".to_string()),
        ..Default::default()
    })?;
    let mut map: BTreeMap<String, FutureQuoteComparison> = BTreeMap::new();
    for ev in events {
        if let Ok(q) = serde_json::from_value::<FutureQuoteComparison>(ev.payload) {
            map.insert(q.proposal_id.clone(), q);
        }
    }
    Ok(map.into_values().collect())
}

/// Closes an accounting month after verifying balanced Trial Balance and zero bank reconciliation differences.
pub fn close_month(ws: &BooksWorkspace, req: CloseMonthRequest) -> ErpResult<MonthCloseReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.period.close")?;
    let period = FiscalPeriod::new(req.year, req.month)?;
    let from = NaiveDate::from_ymd_opt(req.year, req.month as u32, 1)
        .ok_or_else(|| ErpError::Validation("invalid period year/month".into()))?;
    let to = bomcad_finance::period_end_date(period)?;

    let accounts = list_accounts(ws, to)?;
    let mut verified_recs = Vec::new();
    for acct in accounts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let rec = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: to,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        let rec = if !rec.is_reconciled
            && rec.closed_reconciliation_id.is_none()
            && let Some(paper) = active_paper_reconciliations_for_account(ws, &acct.code)?
                .into_iter()
                .find(|p| (from..=to).contains(&p.statement_date))
        {
            reconciliation_status(
                ws,
                ReconcileStatusRequest {
                    account_code: acct.code.as_str().to_string(),
                    cutoff_date: paper.statement_date,
                    statement_opening: None,
                    statement_closing: None,
                },
            )?
        } else {
            rec
        };
        let has_activity = !acct.balance.is_zero()
            || lines.iter().any(|l| (from..=to).contains(&l.date) && !l.removed)
            || !rec.outstanding_book_items.is_empty();
        if !has_activity && rec.status == "missing_statement" {
            continue;
        }
        if req.require_bank_reconciliation && rec.status == "missing_statement" {
            return Err(ErpError::Validation(format!(
                "cannot close period {} without a statement for {} ({})",
                period.key(), acct.name, acct.code.as_str()
            )));
        }
        if req.require_bank_reconciliation && !rec.is_reconciled {
            return Err(ErpError::Validation(format!(
                "cannot close period {}: account '{}' ({}) has unreconciled bank difference {} ({} unmatched lines)",
                period.key(),
                acct.code.as_str(),
                acct.name,
                rec.reconciliation_difference,
                rec.unmatched_statement_lines.len()
            )));
        }
        verified_recs.push(rec);
    }

    let engine = build_finance_engine(ws)?;
    let checkpoint = engine.close_period(ws.store(), &actor, ws.company(), period)?;
    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual)?;

    Ok(MonthCloseReport {
        period: period.key(),
        status: PeriodStatus::Closed,
        checkpoint,
        ledger_balanced: stmts.ledger_imbalance.is_zero(),
        bank_reconciliations_verified: verified_recs,
        statements: stmts,
    })
}

/// Lists all currently closed fiscal period keys (e.g. `["2025-01", ..., "2025-12"]`) for the
/// workspace company, ordered chronologically (`books.periods.list_closed`).
pub fn list_closed_periods(ws: &BooksWorkspace) -> ErpResult<Vec<String>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("period".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut status_by_period: BTreeMap<String, PeriodStatus> = BTreeMap::new();
    for ev in events {
        let key = ev.aggregate_id.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let current = status_by_period
            .get(&key)
            .copied()
            .unwrap_or(PeriodStatus::Open);
        let parsed_status = ev
            .payload
            .get("status")
            .and_then(|v| serde_json::from_value::<PeriodStatus>(v.clone()).ok());
        let next = match ev.event_type.as_str() {
            "period.reopened" => parsed_status.unwrap_or(PeriodStatus::Open),
            "period.opened" if current != PeriodStatus::Closed => PeriodStatus::Open,
            "period.soft_closed" if current != PeriodStatus::Closed => PeriodStatus::SoftClosed,
            "period.closed" => PeriodStatus::Closed,
            _ if current != PeriodStatus::Closed => parsed_status.unwrap_or(current),
            _ => current,
        };
        status_by_period.insert(key, next);
    }

    Ok(status_by_period
        .into_iter()
        .filter(|(_, st)| *st == PeriodStatus::Closed)
        .map(|(k, _)| k)
        .collect())
}

/// Locks all 12 calendar months of `req.year` (`books.periods.lock_year`), skipping any months
/// already closed, and returns the newly locked periods plus the full list of closed periods.
pub fn lock_tax_year(
    ws: &BooksWorkspace,
    req: LockTaxYearRequest,
) -> ErpResult<LockTaxYearReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.periods.lock_year")?;
    if !(1900..=2200).contains(&req.year) {
        return Err(ErpError::Validation(format!(
            "invalid tax year {}: expected 1900..=2200",
            req.year
        )));
    }

    let engine = build_finance_engine(ws)?;
    let mut locked_periods = Vec::new();
    let mut already_closed_periods = Vec::new();

    for month in 1u8..=12 {
        let period = FiscalPeriod::new(req.year, month)?;
        let current = engine.period_status(ws.store(), ws.company(), period)?;
        if current == PeriodStatus::Closed {
            already_closed_periods.push(period.key());
            continue;
        }
        engine.close_period(ws.store(), &actor, ws.company(), period)?;
        locked_periods.push(period.key());
    }

    let closed_periods = list_closed_periods(ws)?;
    Ok(LockTaxYearReport {
        year: req.year,
        locked_periods,
        already_closed_periods,
        closed_periods,
    })
}

/// Computes the complete owner-facing dashboard snapshot (Review, Money Out, Money In, Builds & Margin, Close & Vault).
pub fn owner_dashboard(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<OwnerDashboard> {
    let period = FiscalPeriod::from_date(as_of);
    let month_start = NaiveDate::from_ymd_opt(period.year, period.period as u32, 1).unwrap_or(as_of);

    let vault = ws.summary()?;
    let engine = build_finance_engine(ws)?;
    let period_status = engine.period_status(ws.store(), ws.company(), period)?;
    let statements = financial_statements(ws, month_start, as_of, AccountingBasis::Accrual)?;
    let accounts = list_accounts(ws, as_of)?;
    let purchase_orders = list_purchase_orders(ws)?;
    let goods_receipts = list_goods_receipts(ws)?;
    let vendor_bills = list_vendor_bills(ws, as_of)?;
    let customer_invoices = list_customer_invoices(ws, as_of)?;
    let mut builds = list_builds(ws)?;
    builds.retain(|build| build.date <= as_of);
    let mut shipments = list_shipments(ws)?;
    shipments.retain(|shipment| shipment.date <= as_of);
    let stock = list_stock(ws, as_of)?;
    let future_quotes = list_future_quotes(ws)?;
    let receipts_inbox = list_receipts(ws)?;

    // Build end-to-end hardware margin traces (`Build -> Shipment -> Invoice -> Gross Margin`).
    let mut margin_traces = Vec::new();
    for b in &builds {
        let rel_ships: Vec<&BooksShipment> = shipments
            .iter()
            .filter(|s| s.work_order_id == b.work_order_id)
            .collect();
        let ship_ids: Vec<String> = rel_ships.iter().map(|s| s.shipment_id.clone()).collect();
        let units_shipped: Decimal = rel_ships.iter().map(|s| s.units_shipped).sum();
        let actual_cogs: Decimal = rel_ships.iter().map(|s| s.total_cogs).sum();

        let rel_invs: Vec<&BooksInvoice> = customer_invoices
            .invoices
            .iter()
            .filter(|inv| {
                inv.shipment_id
                    .as_ref()
                    .is_some_and(|sid| ship_ids.contains(sid))
            })
            .collect();
        let inv_ids: Vec<String> = rel_invs.iter().map(|i| i.invoice_id.clone()).collect();
        let invoiced_revenue: Decimal = rel_invs.iter().map(|i| i.subtotal).sum();
        let gross_profit = invoiced_revenue - actual_cogs;
        let gross_margin_pct = if invoiced_revenue.is_zero() {
            None
        } else {
            let pct = (gross_profit / invoiced_revenue * Decimal::from(100))
                .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
            Some(format!("{pct:.2}%"))
        };

        let mut evidence = vec![EvidenceRef {
            kind: "build".to_string(),
            id: b.work_order_id.clone(),
            label: format!(
                "Build {} · {} rev {} · lot {} @ ${}",
                b.work_order_id,
                b.component_part.as_str(),
                b.revision,
                b.component_lot.as_str(),
                fmt_money_2(b.actual_unit_cost)
            ),
            attachment_id: None,
            journal_entry_id: Some(b.issue_journal_id.clone()),
            part_id: Some(b.component_part.as_str().to_string()),
            lot_id: Some(b.component_lot.as_str().to_string()),
            serial_no: b.serials.first().cloned(),
            date: Some(b.date),
        }];
        for inv in &rel_invs {
            evidence.push(EvidenceRef {
                kind: "invoice".to_string(),
                id: inv.invoice_id.clone(),
                label: format!("Invoice {} ({})", inv.invoice_id, inv.customer_name),
                attachment_id: None,
                journal_entry_id: Some(inv.journal_entry_id.clone()),
                part_id: Some(b.finished_part.as_str().to_string()),
                lot_id: Some(b.component_lot.as_str().to_string()),
                serial_no: None,
                date: Some(inv.date),
            });
        }

        margin_traces.push(BuildSaleMarginTrace {
            work_order_id: b.work_order_id.clone(),
            revision: b.revision.clone(),
            component_part: b.component_part.as_str().to_string(),
            component_lot: b.component_lot.as_str().to_string(),
            finished_part: b.finished_part.as_str().to_string(),
            serials: b.serials.clone(),
            units_built: b.units_built,
            actual_unit_cost: b.actual_unit_cost,
            units_shipped,
            actual_cogs,
            invoiced_revenue,
            gross_profit,
            gross_margin_pct,
            invoice_ids: inv_ids,
            shipment_ids: ship_ids,
            evidence,
        });
    }

    // Reconciliations and unmatched statement lines across all Bank/Credit Card accounts.
    let mut reconciliations = Vec::new();
    let mut unmatched_statement_lines = Vec::new();
    let mut review_alerts = Vec::new();

    for acct in accounts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let has_activity = !lines.is_empty() || !acct.balance.is_zero();
        if !has_activity && acct.code.as_str() != small_biz_accounts::CHECKING {
            continue;
        }
        let rec = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: as_of,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        for u in &rec.unmatched_statement_lines {
            unmatched_statement_lines.push(u.clone());
        }
        if !rec.reconciliation_difference.is_zero() || !rec.books_minus_statement.is_zero() {
            review_alerts.push(format!(
                "{} ({}) has bank difference {} (books {} vs statement {})",
                acct.name,
                acct.code.as_str(),
                fmt_money_2(rec.books_minus_statement),
                fmt_money_2(rec.books_balance),
                fmt_money_2(rec.statement_closing)
            ));
        }
        for w in &rec.modified_cleared_warnings {
            review_alerts.push(w.clone());
        }
        reconciliations.push(rec);
    }

    let pending_rcpts = receipts_inbox
        .iter()
        .filter(|r| r.status != "approved")
        .count();
    if pending_rcpts > 0 {
        review_alerts.push(format!(
            "{pending_rcpts} receipt{} waiting for owner review",
            if pending_rcpts == 1 { "" } else { "s" }
        ));
    }
    if !statements.receipt_clearing_balance.is_zero() {
        review_alerts.push(format!(
            "Receipt clearing (2110) has {} awaiting supplier bill match",
            fmt_money_2(statements.receipt_clearing_balance)
        ));
    }
    if vendor_bills.total_overdue_bills > Decimal::ZERO {
        review_alerts.push(format!(
            "Overdue vendor bills: {}",
            fmt_money_2(vendor_bills.total_overdue_bills)
        ));
    }
    if customer_invoices.total_overdue_invoices > Decimal::ZERO {
        review_alerts.push(format!(
            "Overdue customer invoices: {}",
            fmt_money_2(customer_invoices.total_overdue_invoices)
        ));
    }

    Ok(OwnerDashboard {
        as_of,
        vault,
        period_status,
        statements,
        accounts,
        purchase_orders,
        goods_receipts,
        vendor_bills,
        customer_invoices,
        builds,
        shipments,
        stock,
        margin_traces,
        future_quotes,
        reconciliations,
        unmatched_statement_lines,
        receipts_inbox,
        review_alerts,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::accounts::{
        CreateAccountRequest, CreateAccountV2Request, DeactivateAccountRequest, OpeningBalanceLine,
        OpeningBalanceRequest, TransferRequest, create_account, list_accounts,
        record_opening_balances, record_transfer, set_account_active,
    };
    use crate::builds_sales::{
        BuildComponentInput, CreateEstimateV2Request, CreateInvoiceV2Request, EstimateMode,
        InvoiceLineV2, ProcessorPayoutRequest, ProcessorSettlementItem, RecordBuildV2Request,
        RecordCustomerCreditV2Request, RecordCustomerPaymentV2Request, RmaRestockInput,
        ShipGoodsRequest, create_customer_invoice, create_estimate, list_estimates,
        record_build, record_customer_credit, record_customer_payment, record_processor_payout,
        ship_goods,
    };
    use crate::dispatch::dispatch_json;
    use crate::purchasing::{
        BillLineInput, CreatePoV2Request, LandedCostChargeInput, PayBillRequest, PoLineInput,
        ReceivePoLineInput, ReceivePoV2Request, RecordBillV2Request, create_purchase_order,
        pay_vendor_bill, receive_purchase_order, record_vendor_bill,
    };
    use crate::vault::CreateCompanyRequest;
    use bomcad_erp_core::Unit;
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

    fn new_vault(dir: &Path, code: &str, name: &str) -> BooksWorkspace {
        BooksWorkspace::create_blank(
            dir.join(code),
            CreateCompanyRequest {
                company_code: code.into(),
                legal_name: name.into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: "US".into(),
            },
        )
        .unwrap()
    }

    #[test]
    fn grain_settlement_draws_and_cash_flow_reconcile_on_both_bases() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = new_vault(tmp.path(), "VOSS", "Voss Family Farms LLC");

        // 1. Opening migration (Cash $50k, Tractor $100k, Loan $40k, Opening Equity $110k)
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "VOSS-OPEN".into(),
                date: d(2026, 1, 1),
                memo: "Opening farm balances".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("50000.00"), side: None },
                    OpeningBalanceLine { account: "1500".into(), amount: dec("100000.00"), side: None },
                    OpeningBalanceLine { account: "2500".into(), amount: dec("40000.00"), side: None },
                    OpeningBalanceLine { account: "3000".into(), amount: dec("110000.00"), side: None },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Operating LOC draw ($25k) & paydown ($10k) -> must NOT hit Cash P&L, must hit Financing CF!
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-LOC-DRAW".into(),
                date: d(2026, 2, 1),
                reference: "LOC-1".into(),
                memo: "Draw operating line".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: Some(dec("25000.00")),
                        credit: None,
                        memo: "Cash from LOC".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "2310".into(),
                        debit: None,
                        credit: Some(dec("25000.00")),
                        memo: "Operating LOC".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. Split check: $520 farm electric (6350) + $130 personal Owner's Draw (3300) = $650 check!
        //    Old broken `if has_equity { continue; }` erased the $520 electric!
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-SPLIT-ELEC".into(),
                date: d(2026, 3, 10),
                reference: "CHK-1042".into(),
                memo: "Rural electric split".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6350".into(),
                        debit: Some(dec("520.00")),
                        credit: None,
                        memo: "Farm shop & bin electric".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "3300".into(),
                        debit: Some(dec("130.00")),
                        credit: None,
                        memo: "Farmhouse personal electric".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("650.00")),
                        memo: "Check 1042".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. Credit card charge ($200 SaaS on Mar 15) + card payment from Checking on Apr 5 (Rev. Rul. 78-38!)
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-CC-CHARGE".into(),
                date: d(2026, 3, 15),
                reference: "CC-01".into(),
                memo: "Ag software".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6310".into(),
                        debit: Some(dec("200.00")),
                        credit: None,
                        memo: "Precision ag software".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("soybeans")),
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "2050".into(),
                        debit: None,
                        credit: Some(dec("200.00")),
                        memo: "Farm Visa".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        record_transfer(
            &ws,
            TransferRequest {
                transfer_id: "CC-PAY-APR".into(),
                date: d(2026, 4, 5),
                from_account: "1100".into(),
                to_account: "2050".into(),
                amount: dec("200.00"),
                memo: "Pay Farm Visa".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 5. Multi-line vendor bill (Nutrien: $10k Corn seed + $6k Soybean seed) billed Mar 20, UNPAID in Q1!
        record_vendor_bill(
            &ws,
            RecordBillV2Request {
                bill_id: "NUT-2026-1".into(),
                date: d(2026, 3, 20),
                due_date: Some(d(2026, 4, 20)),
                vendor_id: "V-NUT".into(),
                vendor_name: "Nutrien Ag".into(),
                printed_reference: "NUT-2026-1".into(),
                receipt_id: None,
                offset_account: None,
                description: "Spring seed".into(),
                amount: None,
                lines: vec![
                    BillLineInput {
                        account_code: "6320".into(),
                        amount: dec("10000.00"),
                        memo: "Hybrid seed corn".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                    },
                    BillLineInput {
                        account_code: "6320".into(),
                        amount: dec("6000.00"),
                        memo: "Soybean seed".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("soybeans")),
                    },
                ],
                dimensions: None,
                final_receipt_match: false,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // 6. Cargill grain settlement on Mar 28 ($81,000 gross corn - $7,020 drying/checkoff = $73,980 AR)
        //    Check settles on Apr 2!
        let grain = create_customer_invoice(
            &ws,
            CreateInvoiceV2Request {
                invoice_id: "CARGILL-2026-01".into(),
                date: d(2026, 3, 28),
                due_date: Some(d(2026, 4, 7)),
                customer_id: "C-CARGILL".into(),
                customer_name: "Cargill Grain".into(),
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: Some("TICKET-8841".into()),
                revenue_account: None,
                lines: vec![
                    InvoiceLineV2 {
                        part_id: "CORN-2".into(),
                        description: "18,000 bu #2 Yellow Corn @ $4.50".into(),
                        quantity: dec("18000"),
                        unit_price: dec("4.50"),
                        is_service: false,
                        revenue_account: Some("4000".into()),
                        deduction_expense_account: None,
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        option_label: None,
                    },
                    InvoiceLineV2 {
                        part_id: "".into(),
                        description: "Grain drying & storage".into(),
                        quantity: dec("1"),
                        unit_price: dec("-4500.00"),
                        is_service: true,
                        revenue_account: None,
                        deduction_expense_account: Some("6330".into()),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        option_label: None,
                    },
                    InvoiceLineV2 {
                        part_id: "".into(),
                        description: "Checkoff & elevator hauling".into(),
                        quantity: dec("1"),
                        unit_price: dec("-2520.00"),
                        is_service: true,
                        revenue_account: None,
                        deduction_expense_account: Some("6330".into()),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        option_label: None,
                    },
                ],
                dimensions: None,
                tax_amount: None,
                tax_note: "Exempt ag commodity".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(grain.gross_revenue, dec("81000.00"));
        assert_eq!(grain.total_deductions, dec("7020.00"));
        assert_eq!(grain.grand_total, dec("73980.00"));

        // 7. Non-cash MACRS Depreciation on Mar 31 ($12,000) -> MUST appear on Cash P&L too!
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-DEPR-Q1".into(),
                date: d(2026, 3, 31),
                reference: "DEPR-Q1".into(),
                memo: "Tractor depreciation".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6520".into(),
                        debit: Some(dec("12000.00")),
                        credit: None,
                        memo: "Q1 tractor depreciation".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1590".into(),
                        debit: None,
                        credit: Some(dec("12000.00")),
                        memo: "Accum depr".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 8. Equipment purchase ($15k cash + $35k loan = $50k Fixed Asset) + Loan P+I payment ($2k prin + $500 int)
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-PLANTER".into(),
                date: d(2026, 3, 31),
                reference: "DEERE-1".into(),
                memo: "Buy planter".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "1500".into(),
                        debit: Some(dec("50000.00")),
                        credit: None,
                        memo: "16-row planter".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("15000.00")),
                        memo: "Down payment".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "2500".into(),
                        debit: None,
                        credit: Some(dec("35000.00")),
                        memo: "Deere Financial note".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-LOAN-PI".into(),
                date: d(2026, 3, 31),
                reference: "LOAN-PMT-1".into(),
                memo: "Loan payment".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "2500".into(),
                        debit: Some(dec("2000.00")),
                        credit: None,
                        memo: "Principal".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "6550".into(),
                        debit: Some(dec("500.00")),
                        credit: None,
                        memo: "Loan interest".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("2500.00")),
                        memo: "ACH payment".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // === Verify Q1 (Jan 1 - Mar 31): Accrual vs Cash MUST DIFFER! ===
        let q1_accrual = financial_statements(&ws, d(2026, 1, 1), d(2026, 3, 31), AccountingBasis::Accrual).unwrap();
        let q1_cash = financial_statements(&ws, d(2026, 1, 1), d(2026, 3, 31), AccountingBasis::Cash).unwrap();

        // Accrual Q1: Revenue = $81,000; Expenses = 520 + 200 + 16,000 + 7,020 + 12,000 + 500 = $36,240; NI = $44,760
        assert_eq!(q1_accrual.income_statement.total_revenue, dec("81000.00"));
        assert_eq!(q1_accrual.income_statement.total_opex, dec("36240.00"));
        assert_eq!(q1_accrual.income_statement.net_income, dec("44760.00"));

        // Cash Q1: Revenue = $0 (Cargill unpaid!); Expenses = $520 electric (NOT erased!) + $200 CC charge (Rev Rul 78-38!) + $12,000 depreciation + $500 interest = $13,220!
        //          LOC draw ($25k), Planter ($50k), Loan principal ($2k), Personal draw ($130), Unpaid seed bill ($16k) ALL EXCLUDED!
        assert_eq!(q1_cash.income_statement.total_revenue, dec("0.00"));
        assert_eq!(q1_cash.income_statement.total_opex, dec("13220.00"));
        assert_eq!(q1_cash.income_statement.net_income, dec("-13220.00"));
        assert_eq!(q1_cash.cash_basis_summary.cash_disbursements_expense, dec("13220.00"));
        assert_eq!(q1_cash.cash_basis_summary.net_cash_income, dec("-13220.00"));

        // Verify Multi-Bank Cash Flow in Q1:
        // Opening cash = $50,000 (excluded from period operating CF!)
        // Investing CF = -$50,000 (planter purchase; $12k depreciation added back in operating!)
        // Financing CF = +$25,000 (LOC) + $35,000 (Deere loan) - $2,000 (loan prin) - $130 (draw) = +$57,870
        // Operating CF = -$520 (elec) - $500 (int) = -$1,020
        // Ending cash = 50,000 - 1,020 - 50,000 + 57,870 = $56,850 == GL 1100!
        assert!(q1_accrual.cash_flow.reconciles_to_gl);
        assert_eq!(q1_accrual.cash_flow.beginning_bank_cash, dec("50000.00"));
        assert_eq!(q1_accrual.cash_flow.operating_cash_flow, dec("-1020.00"));
        assert_eq!(q1_accrual.cash_flow.investing_cash_flow, dec("-50000.00"));
        assert_eq!(q1_accrual.cash_flow.financing_cash_flow, dec("57870.00"));
        assert_eq!(q1_accrual.cash_flow.ending_bank_cash, dec("56850.00"));

        // === April: Cargill $73,980 check clears + Nutrien $16,000 seed bill paid ===
        record_customer_payment(
            &ws,
            RecordCustomerPaymentV2Request {
                payment_id: "CARGILL-CHK-1".into(),
                invoice_id: "CARGILL-2026-01".into(),
                date: d(2026, 4, 2),
                amount: dec("73980.00"),
                deposit_account: "1100".into(),
                tip_amount: None,
                tip_account: None,
                reference: "Cargill check".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-NUT-1".into(),
                bill_id: "NUT-2026-1".into(),
                vendor_id: Some("V-NUT".into()),
                date: d(2026, 4, 10),
                amount: dec("16000.00"),
                pay_from_account: "1100".into(),
                reference: "ACH Nutrien".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // April Cash-Basis P&L:
        // - Cargill check grosses up to $81,000 revenue + $7,020 drying/checkoff expense!
        // - Nutrien bill traces to $16,000 seed expense!
        // - April $200 CC payment (transfer 1100 -> 2050) is NOT double-counted!
        let apr_cash = financial_statements(&ws, d(2026, 4, 1), d(2026, 4, 30), AccountingBasis::Cash).unwrap();
        assert_eq!(apr_cash.income_statement.total_revenue, dec("81000.00"));
        assert_eq!(apr_cash.income_statement.total_opex, dec("23020.00")); // 7,020 + 16,000
        assert_eq!(apr_cash.income_statement.net_income, dec("57980.00"));

        let seeds = |basis, day| account_activity(&ws, AccountActivityRequest {
            account: AccountCode::from("6320"), from: day, to: day, basis,
        }).unwrap();
        let paid = d(2026, 4, 10);
        let billed = d(2026, 3, 20);
        let cash = seeds(AccountingBasis::Cash, paid);
        assert_eq!(cash.len(), 1);
        assert_eq!(cash[0].amount, dec("16000.00"));
        assert_eq!(cash[0].entry.date, paid);
        assert_eq!(cash[0].sources.len(), 1);
        assert_eq!(cash[0].sources[0].entry.date, billed);
        assert_eq!(cash[0].sources[0].amount, cash[0].amount);
        assert!(seeds(AccountingBasis::Cash, billed).is_empty());
        assert!(seeds(AccountingBasis::Accrual, paid).is_empty());
        let invoice = seeds(AccountingBasis::Accrual, billed);
        assert_eq!(invoice.len(), 1);
        assert_eq!(invoice[0].entry.id, cash[0].sources[0].entry.id);

        // Dimension P&L by `enterprise` under Cash Basis (April):
        // - corn: $81,000 rev - ($7,020 drying + $10,000 corn seed) = $63,980
        // - soybeans: $0 rev - $6,000 bean seed = -$6,000
        let dim_cash =
            dimension_profit_and_loss(&ws, d(2026, 4, 1), d(2026, 4, 30), AccountingBasis::Cash, "enterprise")
                .unwrap();
        let corn = dim_cash.columns.iter().find(|c| c.dimension_value == "corn").unwrap();
        let soy = dim_cash.columns.iter().find(|c| c.dimension_value == "soybeans").unwrap();
        assert_eq!(corn.total_revenue, dec("81000.00"));
        assert_eq!(corn.total_operating_expenses, dec("17020.00"));
        assert_eq!(corn.net_income, dec("63980.00"));
        assert_eq!(soy.total_operating_expenses, dec("6000.00"));
        assert_eq!(soy.net_income, dec("-6000.00"));
        assert_eq!(corn.net_income + soy.net_income, dim_cash.total.net_income);
    }

    #[test]
    fn landed_cost_and_margin_survive_quantity_breaks_returns_and_reopening() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = new_vault(tmp.path(), "SHOP2", "Precision Shop & Service LLC");

        // 1. Deactivate unused zero-balance SAP account (1250) + create child account with parent_code!
        let deact = set_account_active(
            &ws,
            DeactivateAccountRequest {
                code: "1250".into(),
                active: false,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(!deact.active);

        let sub_acct = create_account(
            &ws,
            CreateAccountV2Request {
                code: "6351".into(),
                name: "CNC Shop Electric".into(),
                account_type: AccountType::Expense,
                role: AccountRole::Expense,
                parent_code: Some("6350".into()),
                tax_line_hint: Some("Schedule C Line 25".into()),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(sub_acct.parent_code, Some(AccountCode::from("6350")));
        let all_accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(
            all_accts
                .iter()
                .find(|a| a.code.as_str() == "6351")
                .unwrap()
                .parent_code,
            Some(AccountCode::from("6350"))
        );

        // 2. Multi-line 6-dp PO ($1.333333/in bar stock + PCB) + Landed Cost capitalization -> 2110 == 0.00!
        create_purchase_order(
            &ws,
            CreatePoV2Request {
                po_id: "PO-MULTI-1".into(),
                date: d(2026, 5, 1),
                vendor_id: "V-METAL".into(),
                vendor_name: "OnlineMetals & JLCPCB".into(),
                part_id: String::new(),
                description: "Bar stock & PCBs".into(),
                quantity: None,
                unit_price: None,
                unit: None,
                lines: vec![
                    PoLineInput {
                        part_id: "AL-6061-BAR".into(),
                        description: "12-ft 6061 bar stock (144 in)".into(),
                        quantity: dec("144"),
                        unit_cost: dec("1.333333"),
                        unit: Unit::In,
                        line_no: Some(1),
                    },
                    PoLineInput {
                        part_id: "PCB-REV2".into(),
                        description: "Main controller PCB".into(),
                        quantity: dec("10"),
                        unit_cost: dec("10.80"),
                        unit: Unit::Ea,
                        line_no: Some(2),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        // Goods total = 192.00 + 108.00 = 300.00; Landed cost (DHL + tariff) = 60.00 -> Total 360.00!
        let rec = receive_purchase_order(
            &ws,
            ReceivePoV2Request {
                receipt_id: "REC-MULTI-1".into(),
                po_id: "PO-MULTI-1".into(),
                date: d(2026, 5, 3),
                lot_id: String::new(),
                quantity: None,
                unit_cost: None,
                unit: None,
                lines: vec![
                    ReceivePoLineInput {
                        part_id: "AL-6061-BAR".into(),
                        lot_id: "HEAT-A1".into(),
                        quantity: dec("144"),
                        unit_cost: None,
                        unit: None,
                    },
                    ReceivePoLineInput {
                        part_id: "PCB-REV2".into(),
                        lot_id: "JLC-L1".into(),
                        quantity: dec("10"),
                        unit_cost: None,
                        unit: None,
                    },
                ],
                landed_cost_charges: vec![
                    LandedCostChargeInput {
                        description: "DHL Air Freight".into(),
                        amount: dec("25.00"),
                        clearing_account: None,
                        allocation_method: None,
                    },
                    LandedCostChargeInput {
                        description: "US Customs Tariff".into(),
                        amount: dec("35.00"),
                        clearing_account: None,
                        allocation_method: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(rec.goods_cost, dec("300.00"));
        assert_eq!(rec.landed_cost_total, dec("60.00"));
        assert_eq!(rec.total_cost, dec("360.00"));

        // Match goods bill ($300) + DHL/tariff bill ($60.05 with $0.05 variance -> swept to 5100 PPV!)
        record_vendor_bill(
            &ws,
            RecordBillV2Request {
                bill_id: "BILL-GOODS".into(),
                date: d(2026, 5, 4),
                due_date: None,
                vendor_id: "V-METAL".into(),
                vendor_name: "OnlineMetals & JLCPCB".into(),
                printed_reference: "INV-300".into(),
                receipt_id: Some("REC-MULTI-1".into()),
                offset_account: None,
                description: "Goods".into(),
                amount: Some(dec("300.00")),
                lines: vec![],
                dimensions: None,
                final_receipt_match: false,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_bill(
            &ws,
            RecordBillV2Request {
                bill_id: "BILL-DHL".into(),
                date: d(2026, 5, 4),
                due_date: None,
                vendor_id: "V-DHL".into(),
                vendor_name: "DHL Express".into(),
                printed_reference: "DHL-60".into(),
                receipt_id: Some("REC-MULTI-1".into()),
                offset_account: None,
                description: "Freight & Tariff".into(),
                amount: Some(dec("60.05")),
                lines: vec![],
                dimensions: None,
                final_receipt_match: true,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let stmts_po = financial_statements(&ws, d(2026, 5, 1), d(2026, 5, 31), AccountingBasis::Accrual).unwrap();
        assert_eq!(stmts_po.receipt_clearing_balance, dec("0.00"), "2110 GR/IR must reconcile to 0.00!");
        assert_eq!(stmts_po.income_statement.purchase_price_variance, dec("0.05"));

        // 3. Multi-component BOM build (bar stock in inches + PCB) + labor + overhead + outside process + scrap!
        //    Build 4 good units + 1 scrap unit = 5 started (uses 5*6=30 in bar + 5 PCBs).
        let build = record_build(
            &ws,
            RecordBuildV2Request {
                work_order_id: "WO-BRACKET-1".into(),
                date: d(2026, 5, 6),
                component_part: String::new(),
                component_lot: String::new(),
                components: vec![
                    BuildComponentInput {
                        part_id: "AL-6061-BAR".into(),
                        lot_id: Some("HEAT-A1".into()),
                        qty_per_unit: dec("6"),
                        unit: Some(Unit::In),
                    },
                    BuildComponentInput {
                        part_id: "PCB-REV2".into(),
                        lot_id: Some("JLC-L1".into()),
                        qty_per_unit: dec("1"),
                        unit: Some(Unit::Ea),
                    },
                ],
                finished_part: "GIZMO-PRO".into(),
                revision: "R2".into(),
                units: dec("4"),
                component_qty_per_unit: dec("1"),
                serials: vec!["G01".into(), "G02".into(), "G03".into(), "G04".into()],
                labor_cost: Some(dec("120.00")),
                overhead_cost: Some(dec("40.00")),
                outside_process_cost: Some(dec("60.00")),
                scrap_qty: Some(dec("1")),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(build.components.len(), 2);
        assert!(build.scrap_cost > Decimal::ZERO);
        assert!(build.total_build_cost > build.total_material_cost);
        let stock_after_build = list_stock(&ws, d(2026, 5, 31)).unwrap();
        assert!(stock_after_build.reconciles_to_gl);
        assert_eq!(stock_after_build.total_wip_value, dec("0.00"));

        // Ship 2 units
        let ship = ship_goods(
            &ws,
            ShipGoodsRequest {
                shipment_id: "SH-G1".into(),
                work_order_id: "WO-BRACKET-1".into(),
                date: d(2026, 5, 8),
                units: dec("2"),
                serials: vec!["G01".into(), "G02".into()],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. `qty_breaks` estimate (Qty 1 / 5 / 10 NEVER summed!) + auto-copy + multi-convert + mixed product+NRE!
        let q_est = create_estimate(
            &ws,
            CreateEstimateV2Request {
                estimate_id: "EST-QTY-1".into(),
                date: d(2026, 5, 5),
                valid_until: None,
                customer_id: "C-AERO".into(),
                customer_name: "Aero Robotics".into(),
                mode: EstimateMode::QtyBreaks,
                lines: vec![
                    InvoiceLineV2 {
                        part_id: "GIZMO-PRO".into(),
                        description: "Qty 1 tier".into(),
                        quantity: dec("1"),
                        unit_price: dec("500.00"),
                        is_service: false,
                        revenue_account: Some("4000".into()),
                        deduction_expense_account: None,
                        dimensions: None,
                        option_label: Some("Qty 1".into()),
                    },
                    InvoiceLineV2 {
                        part_id: "GIZMO-PRO".into(),
                        description: "Qty 10 tier".into(),
                        quantity: dec("10"),
                        unit_price: dec("350.00"),
                        is_service: false,
                        revenue_account: Some("4000".into()),
                        deduction_expense_account: None,
                        dimensions: None,
                        option_label: Some("Qty 10".into()),
                    },
                ],
                estimated_tax: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(q_est.subtotal, dec("0.00"), "qty_breaks must NOT sum mutually exclusive tiers!");
        assert_eq!(q_est.total, dec("0.00"));
        assert_eq!(q_est.option_totals.len(), 2);
        assert_eq!(q_est.option_totals[1].extended_total, dec("3500.00"));

        // Auto-copy option 0 from EST-QTY-1 -> INV-AERO-1, plus second partial invoice INV-AERO-2 (mixed product + NRE!)
        let inv1 = create_customer_invoice(
            &ws,
            CreateInvoiceV2Request {
                invoice_id: "INV-AERO-1".into(),
                date: d(2026, 5, 8),
                due_date: None,
                customer_id: "CUST-001".into(),
                customer_name: "Customer".into(),
                shipment_id: None,
                estimate_id: Some("EST-QTY-1".into()),
                selected_option_index: Some(0),
                customer_po: Some("PO-AERO-77".into()),
                revenue_account: None,
                lines: vec![], // auto-copied!
                dimensions: None,
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(inv1.customer_name, "Aero Robotics");
        assert_eq!(inv1.customer_po.as_deref(), Some("PO-AERO-77"));
        assert_eq!(inv1.grand_total, dec("500.00"));

        let inv2 = create_customer_invoice(
            &ws,
            CreateInvoiceV2Request {
                invoice_id: "INV-AERO-2".into(),
                date: d(2026, 5, 9),
                due_date: None,
                customer_id: "C-AERO".into(),
                customer_name: "Aero Robotics".into(),
                shipment_id: Some(ship.shipment_id.clone()),
                estimate_id: Some("EST-QTY-1".into()),
                selected_option_index: None,
                customer_po: Some("PO-AERO-77".into()),
                revenue_account: None,
                lines: vec![
                    InvoiceLineV2 {
                        part_id: "GIZMO-PRO".into(),
                        description: "2x Gizmo Pro".into(),
                        quantity: dec("2"),
                        unit_price: dec("400.00"),
                        is_service: false,
                        revenue_account: Some("4000".into()),
                        deduction_expense_account: None,
                        dimensions: None,
                        option_label: None,
                    },
                    InvoiceLineV2 {
                        part_id: "".into(),
                        description: "CNC Fixture NRE".into(),
                        quantity: dec("1"),
                        unit_price: dec("300.00"),
                        is_service: true,
                        revenue_account: Some("4300".into()),
                        deduction_expense_account: None,
                        dimensions: None,
                        option_label: None,
                    },
                ],
                dimensions: None,
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(inv2.grand_total, dec("1100.00"));

        // Verify estimate tracks BOTH converted invoices without overwriting!
        let est_after = list_estimates(&ws)
            .unwrap()
            .into_iter()
            .find(|e| e.estimate_id == "EST-QTY-1")
            .unwrap();
        assert_eq!(
            est_after.converted_invoice_ids,
            vec!["INV-AERO-1".to_string(), "INV-AERO-2".to_string()]
        );

        // 5. Customer payment with tip -> 2250 Crew Tips Payable + 1120 Undeposited Funds!
        record_customer_payment(
            &ws,
            RecordCustomerPaymentV2Request {
                payment_id: "PAY-TIP-1".into(),
                invoice_id: "INV-AERO-1".into(),
                date: d(2026, 5, 10),
                amount: dec("500.00"),
                deposit_account: "1120".into(),
                tip_amount: Some(dec("45.00")),
                tip_account: Some("2250".into()),
                reference: "Check + crew tip".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Service credit to 4300, quarantine restock to 1340 and a cash refund.
        let crn = record_customer_credit(
            &ws,
            RecordCustomerCreditV2Request {
                credit_id: "CRN-RMA-1".into(),
                date: d(2026, 5, 12),
                customer_id: "C-AERO".into(),
                customer_name: "Aero Robotics".into(),
                amount: dec("100.00"),
                tax_amount: None,
                description: "NRE adjustment + 1 unit RMA quarantine".into(),
                apply_to_invoice_id: None,
                revenue_account: Some("4300".into()),
                rma_restock: Some(RmaRestockInput {
                    part_id: "GIZMO-PRO".into(),
                    quantity: dec("1"),
                    destination: "quarantine".into(),
                    lot_id: Some("HEAT-A1".into()),
                    serial_no: Some("G01".into()),
                    shipment_id: Some(ship.shipment_id.clone()),
                    unit_cost: None,
                }),
                refund_from_account: Some("1100".into()),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(crn.revenue_account.as_str(), "4300");
        assert_eq!(crn.open_amount, dec("0.00"));
        let stock_after_rma = list_stock(&ws, d(2026, 5, 31)).unwrap();
        assert!(stock_after_rma.reconciles_to_gl, "RMA quarantine restock must reconcile to GL 1340!");

        // 7. Negative processor payout (refunds > charges -> credits bank & debits 1150 cleanly, NO 422 crash!)
        let neg_pout = record_processor_payout(
            &ws,
            ProcessorPayoutRequest {
                payout_id: "NEG-POUT-1".into(),
                date: d(2026, 5, 15),
                bank_account: "1100".into(),
                processor_account: "1150".into(),
                fee_account: "6200".into(),
                gross_collected: None,
                items: vec![
                    ProcessorSettlementItem {
                        item_id: "ch_neg_1".into(),
                        kind: "charge".into(),
                        amount: dec("25.00"),
                        invoice_id: None,
                        description: "Small order".into(),
                    },
                    ProcessorSettlementItem {
                        item_id: "re_neg_1".into(),
                        kind: "refund".into(),
                        amount: dec("100.00"),
                        invoice_id: None,
                        description: "Customer return".into(),
                    },
                ],
                direct_revenue_account: Some("4000".into()),
                fee_amount: dec("2.00"),
                net_deposit: dec("-77.00"),
                reference: "Negative Stripe payout".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(neg_pout.net_deposit, dec("-77.00"));
        assert_eq!(neg_pout.remaining_processor_balance, dec("0.00"));

        // Verify balances across 1120, 2250, 4300, 1200 AR reconciliation!
        let may = financial_statements(&ws, d(2026, 5, 1), d(2026, 5, 31), AccountingBasis::Accrual).unwrap();
        assert_eq!(may.balance_sheet.asset("1120"), dec("545.00")); // 500 + 45 tip
        assert_eq!(may.balance_sheet.liability("2250"), dec("45.00"));
        assert_eq!(
            may.income_statement.account_balances.get(&AccountCode::from("4300")),
            Some(&dec("200.00")) // 300 NRE - 100 credit memo (NOT debited against 4000!)
        );
        assert!(list_customer_invoices(&ws, d(2026, 5, 31)).unwrap().reconciles_to_gl);

        // 8. Dispatch ops smoke: books.journal.post -> books.journal.reverse -> close -> books.period.reopen -> adjust!
        let vpath = ws.root().to_string_lossy().to_string();
        let posted = dispatch_json(
            "books.journal.post",
            json!({
                "vault_path": vpath,
                "confirmed": true,
                "entry_id": "JE-DISP-1",
                "date": "2026-05-20",
                "memo": "Deferred rev recognition",
                "lines": [
                    { "account": "2400", "debit": "100.00", "memo": "Release deferred rev" },
                    { "account": "4000", "credit": "100.00", "memo": "Recognize Kickstarter rev" }
                ]
            }),
        )
        .unwrap();
        assert_eq!(posted["entry"]["id"], "JE-DISP-1");

        let rev = dispatch_json(
            "books.journal.reverse",
            json!({
                "vault_path": vpath,
                "confirmed": true,
                "entry_id": "JE-DISP-1",
                "date": "2026-05-21",
                "reason": "Correcting cutoff"
            }),
        )
        .unwrap();
        assert_eq!(rev["entry"]["reverses_entry_id"], "JE-DISP-1");

        close_month(
            &ws,
            CloseMonthRequest {
                year: 2026,
                month: 5,
                require_bank_reconciliation: false,
                sign_off: owner(),
            },
        )
        .unwrap();
        let reopened = dispatch_json(
            "books.period.reopen",
            json!({
                "vault_path": vpath,
                "confirmed": true,
                "role": "accountant",
                "year": 2026,
                "month": 5,
                "reason": "CPA year-end adjustment"
            }),
        )
        .unwrap();
        assert_eq!(reopened["status"], "open");
        assert_eq!(reopened["previous_status"], "closed");
    }

    #[test]
    fn list_journal_entries_register_running_balance_search_and_reversals() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = new_vault(tmp.path(), "REG1", "Register Test Farm LLC");

        // Prior-period opening balance on 2026-01-15: $10,000 in 1100 Checking.
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "JE-OPEN".into(),
                date: d(2026, 1, 15),
                memo: "Opening checking balance".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("10000.00"),
                        side: None,
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("10000.00"),
                        side: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // In-period deposit on 2026-02-05: +$3,500.00 to 1100 (running = $13,500.00).
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-DEP-1".into(),
                date: d(2026, 2, 5),
                reference: "CARGILL-CHK-44".into(),
                memo: "Grain delivery check".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: Some(dec("3500.00")),
                        credit: None,
                        memo: "Cargill corn deposit".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "4000".into(),
                        debit: None,
                        credit: Some(dec("3500.00")),
                        memo: "Corn revenue".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // In-period expense on 2026-02-10: -$1,200.00 from 1100 (running = $12,300.00), later reversed!
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-FUEL-1".into(),
                date: d(2026, 2, 10),
                reference: "COOP-FUEL-09".into(),
                memo: "Off-road diesel purchase".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6400".into(),
                        debit: Some(dec("1200.00")),
                        credit: None,
                        memo: "Red diesel delivery".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("1200.00")),
                        memo: "Check 201 to Co-op".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Reverse JE-FUEL-1 on 2026-02-12: +$1,200.00 back to 1100 (running = $13,500.00).
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: "JE-FUEL-1".into(),
                date: d(2026, 2, 12),
                reason: "Duplicate fuel ticket".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Unrelated non-cash entry on 2026-02-15 (must not appear in 1100 checkbook register).
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-DEPR-1".into(),
                date: d(2026, 2, 15),
                reference: "DEPR-FEB".into(),
                memo: "Monthly depreciation".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6520".into(),
                        debit: Some(dec("500.00")),
                        credit: None,
                        memo: "Depreciation".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1590".into(),
                        debit: None,
                        credit: Some(dec("500.00")),
                        memo: "Accum depr".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Post-range entry on 2026-03-05 (must be excluded when `to = 2026-02-28`).
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-MAR-1".into(),
                date: d(2026, 3, 5),
                reference: "RENT-MAR".into(),
                memo: "March cash rent".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6300".into(),
                        debit: Some(dec("2000.00")),
                        credit: None,
                        memo: "Land rent".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("2000.00")),
                        memo: "Check 202".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 1. Checkbook Register on account "1100" for Feb 2026 in chronological order ("asc").
        let reg = list_journal_entries(
            &ws,
            JournalListRequest {
                account: Some("1100".into()),
                from: Some(d(2026, 2, 1)),
                to: Some(d(2026, 2, 28)),
                order: Some("asc".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(reg.account.as_deref(), Some("1100"));
        assert_eq!(reg.opening_balance, Some(dec("10000.00")));
        assert_eq!(reg.closing_balance, Some(dec("13500.00")));
        assert_eq!(reg.total, 3);
        assert_eq!(reg.entries[0].id, "JE-DEP-1");
        assert_eq!(reg.entries[0].account_delta, Some(dec("3500.00")));
        assert_eq!(reg.entries[0].running_balance, Some(dec("13500.00")));
        assert!(!reg.entries[0].is_reversed);

        assert_eq!(reg.entries[1].id, "JE-FUEL-1");
        assert_eq!(reg.entries[1].account_delta, Some(dec("-1200.00")));
        assert_eq!(reg.entries[1].running_balance, Some(dec("12300.00")));
        assert!(reg.entries[1].is_reversed);
        assert_eq!(
            reg.entries[1].reversed_by_id.as_deref(),
            Some("REV-JE-FUEL-1")
        );

        assert_eq!(reg.entries[2].id, "REV-JE-FUEL-1");
        assert_eq!(reg.entries[2].account_delta, Some(dec("1200.00")));
        assert_eq!(reg.entries[2].running_balance, Some(dec("13500.00")));
        assert!(!reg.entries[2].is_reversed);
        assert_eq!(
            reg.entries[2].reverses_entry_id.as_deref(),
            Some("JE-FUEL-1")
        );

        // 2. Default newest-first ("desc") preserves exact chronological running balance on each row!
        let desc_reg = list_journal_entries(
            &ws,
            JournalListRequest {
                account: Some("1100".into()),
                from: Some(d(2026, 2, 1)),
                to: Some(d(2026, 2, 28)),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(desc_reg.entries[0].id, "REV-JE-FUEL-1");
        assert_eq!(desc_reg.entries[0].running_balance, Some(dec("13500.00")));
        assert_eq!(desc_reg.entries[1].id, "JE-FUEL-1");
        assert_eq!(desc_reg.entries[1].running_balance, Some(dec("12300.00")));

        // 3. Search `q` matches case-insensitively across reference/memo while keeping true running balance!
        let search = list_journal_entries(
            &ws,
            JournalListRequest {
                account: Some("1100".into()),
                from: Some(d(2026, 2, 1)),
                to: Some(d(2026, 2, 28)),
                q: Some("cargill".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(search.total, 1);
        assert_eq!(search.entries[0].id, "JE-DEP-1");
        assert_eq!(search.entries[0].running_balance, Some(dec("13500.00")));

        // 4. `include_reversed: Some(false)` omits both reversed original and its reversal entry!
        let active_only = list_journal_entries(
            &ws,
            JournalListRequest {
                account: Some("1100".into()),
                from: Some(d(2026, 2, 1)),
                to: Some(d(2026, 2, 28)),
                include_reversed: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(active_only.total, 1);
        assert_eq!(active_only.entries[0].id, "JE-DEP-1");
        assert_eq!(active_only.closing_balance, Some(dec("13500.00")));
    }

    #[test]
    fn checkbook_opening_balance_paper_reconcile_close_month_and_lock_tax_year() {
        let dir = tempfile::tempdir().unwrap();
        let ws = new_vault(dir.path(), "FARM2", "Cedar Ridge Farm LLC");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "CRO-OPEN-01".into(),
                date: d(2026, 6, 1),
                memo: "Opening farm checking".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("42800.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("42800.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-FUEL-JUNE".into(),
                date: d(2026, 6, 12),
                reference: "CHK-1001".into(),
                memo: "Off-road diesel purchase".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6400".into(),
                        debit: Some(dec("800.00")),
                        credit: None,
                        memo: "Diesel".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("800.00")),
                        memo: "Checking outflow".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Checkbook register with no `from` filter MUST still report opening_balance = 42800.00!
        let reg = list_journal_entries(
            &ws,
            JournalListRequest {
                account: Some("1100".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(reg.opening_balance, Some(dec("42800.00")));
        assert_eq!(reg.closing_balance, Some(dec("42000.00")));

        // Complete a Paper-Statement Reconcile for June 2026 (no CSV/OFX import!), then close_month!
        crate::banking::paper_reconcile_toggle(
            &ws,
            crate::banking::PaperReconcileToggleRequest {
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                journal_entry_id: "JE-FUEL-JUNE".into(),
                cleared: Some(true),
                ending_balance: Some(dec("42000.00")),
                sign_off: owner(),
            },
        )
        .unwrap();
        let completed = crate::banking::paper_reconcile_complete(
            &ws,
            crate::banking::PaperReconcileCompleteRequest {
                utc_offset_minutes: Some(-360),
                reconciliation_id: Some("PAPER-1100-20260630".into()),
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                ending_balance: dec("42000.00"),
                opening_balance: None,
                cleared_entry_ids: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(completed.is_completed);
        let desc = completed.all_entries[0].display_description.as_deref().unwrap_or("");
        assert!(!desc.is_empty() && !desc.contains("::"), "expected humanized description, got '{desc}'");

        let history = crate::banking::paper_reconcile_history(
            &ws,
            crate::banking::PaperReconcileHistoryRequest {
                account_code: Some("1100".into()),
            },
        )
        .unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].status, "completed");
        let signed = (history[0].completed_at - chrono::Duration::hours(6)).date_naive();
        assert_eq!(history[0].completed_on, signed);
        let statement = crate::banking::bank_statement_document(
            &ws,
            crate::banking::PaperReconcileStatusRequest {
                account_code: "1100".into(),
                statement_date: history[0].statement_date,
                ending_balance: None,
                opening_balance: None,
            },
        )
        .unwrap();
        assert_eq!(statement.reconciled_date, Some(signed));

        let closed_jun = close_month(
            &ws,
            CloseMonthRequest {
                year: 2026,
                month: 6,
                require_bank_reconciliation: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(closed_jun.period, "2026-06");
        assert_eq!(closed_jun.bank_reconciliations_verified.len(), 1);
        assert_eq!(closed_jun.bank_reconciliations_verified[0].status, "paper_reconciled_locked");

        // Reopen paper reconciliation cleanly
        let reopened = crate::banking::paper_reconcile_reopen(
            &ws,
            crate::banking::PaperReconcileReopenRequest {
                reconciliation_id: "PAPER-1100-20260630".into(),
                reason: "Adjust uncleared check".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(reopened.status, "reopened");

        // Lock prior tax year 2025 -> locks all 12 months; second run skips all 12!
        let lock_res = lock_tax_year(
            &ws,
            LockTaxYearRequest {
                year: 2025,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(lock_res.locked_periods.len(), 12);
        assert!(lock_res.already_closed_periods.is_empty());

        let closed_list = list_closed_periods(&ws).unwrap();
        assert!(closed_list.contains(&"2025-01".to_string()));
        assert!(closed_list.contains(&"2025-12".to_string()));
        assert!(closed_list.contains(&"2026-06".to_string()));

        let lock_again = lock_tax_year(
            &ws,
            LockTaxYearRequest {
                year: 2025,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(lock_again.locked_periods.is_empty());
        assert_eq!(lock_again.already_closed_periods.len(), 12);
    }

    #[test]
    fn ag_farm_schedule_f_separates_form_4797_classifies_loc_current_and_uses_role_aggregation() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FARM-RPT");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner().require_confirmed(&company, "test").unwrap();
        let ccy = ws.currency();
        let d26 = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();

        // 1. Opening checking ($50k) + Farm Savings ($15k) + Machinery Term Loan ($40k) + Farmland Mortgage ($200k)
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "OPEN-FARM-RPT".into(),
                    company: company.clone(),
                    posting_date: d26(1, 1),
                    document_date: d26(1, 1),
                    period: FiscalPeriod::from_date(d26(1, 1)),
                    reference: "OPEN:FARM".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("50000.00"), ccy, "Opening checking"),
                        JournalLine::debit("1110", dec("15000.00"), ccy, "Opening farm savings"),
                        JournalLine::debit("1500", dec("240000.00"), ccy, "Machinery & land"),
                        JournalLine::credit("2520", dec("40000.00"), ccy, "Machinery term loan"),
                        JournalLine::credit("2530", dec("200000.00"), ccy, "Farmland mortgage"),
                        JournalLine::credit("3000", dec("65000.00"), ccy, "Owner capital"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // 2. Grain sale ($80k -> Schedule F Line 2) + Breeding livestock sale ($12k -> Form 4797 Part I, NOT SE-taxable)
        //    + Sec 1245 equipment recapture ($3k -> Form 4797 Part III)
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "FARM-REV-1".into(),
                    company: company.clone(),
                    posting_date: d26(3, 15),
                    document_date: d26(3, 15),
                    period: FiscalPeriod::from_date(d26(3, 15)),
                    reference: "GRAIN-SALE".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("95000.00"), ccy, "Deposits"),
                        JournalLine::credit("4120", dec("80000.00"), ccy, "Corn harvest"),
                        JournalLine::credit("4900", dec("12000.00"), ccy, "Culled breeding cows"),
                        JournalLine::credit("4920", dec("3000.00"), ccy, "Sec 1245 recapture"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // 3. Farm & Crop Insurance (6200 = $4,500 -> Line 20) + Mortgage Interest (6210 = $6,200 -> Line 21a)
        //    + Fuel (6190 = $3,100 -> Line 19) paid from checking
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "FARM-EXP-1".into(),
                    company: company.clone(),
                    posting_date: d26(4, 10),
                    document_date: d26(4, 10),
                    period: FiscalPeriod::from_date(d26(4, 10)),
                    reference: "FARM-EXP".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6200", dec("4500.00"), ccy, "Crop insurance"),
                        JournalLine::debit("6210", dec("6200.00"), ccy, "Mortgage interest"),
                        JournalLine::debit("6190", dec("3100.00"), ccy, "Off-road diesel"),
                        JournalLine::credit("1100", dec("13800.00"), ccy, "Farm checking"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // 4. Seeds purchased directly on Farm Credit Operating LOC (2510 = $10,000 -> MUST count on Cash P&L & Current Liability!)
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "FARM-LOC-SEED".into(),
                    company: company.clone(),
                    posting_date: d26(5, 1),
                    document_date: d26(5, 1),
                    period: FiscalPeriod::from_date(d26(5, 1)),
                    reference: "LOC-SEED".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6260", dec("10000.00"), ccy, "Hybrid seed corn"),
                        JournalLine::credit("2510", dec("10000.00"), ccy, "Operating LOC draw"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        let stmts = financial_statements(&ws, d26(1, 1), d26(12, 31), AccountingBasis::Cash).unwrap();

        // Role-based aggregation: 6200 Insurance & 6210 Mortgage Interest MUST NOT bleed into processor_fees/bank_fees!
        assert_eq!(stmts.processor_fees, dec("0.00"));
        assert_eq!(stmts.bank_fees, dec("0.00"));
        assert_eq!(stmts.fuel_expense, dec("3100.00"));
        assert_eq!(stmts.operating_loc_balance, dec("10000.00"));
        // Bank balance sums BOTH 1100 ($50k + $95k - $13.8k = $131.2k) AND 1110 Farm Savings ($15k) = $146.2k!
        assert_eq!(stmts.checking_balance, dec("146200.00"));

        // Schedule F report separates Form 4797 from SE-taxable farm profit & ties to comprehensive net income!
        let sf = stmts.schedule_f.as_ref().expect("ag_farm populates schedule_f");
        assert_eq!(sf.gross_farm_income_line_9, dec("80000.00"));
        // Expenses = 4,500 (Line 20) + 6,200 (Line 21a) + 3,100 (Line 19) + 10,000 (Line 26 via Operating LOC!) = 23,800
        assert_eq!(sf.total_farm_expenses_line_33, dec("23800.00"));
        assert_eq!(sf.net_farm_profit_line_34, dec("56200.00"));
        assert_eq!(sf.form_4797_net_total, dec("15000.00"));
        assert_eq!(sf.total_comprehensive_net_income, dec("71200.00"));
        assert_eq!(sf.total_comprehensive_net_income, stmts.income_statement.net_income);
        assert_eq!(
            sf.part_ii_expenses.iter().find(|l| l.line == "20").unwrap().amount,
            dec("4500.00")
        );
        assert_eq!(
            sf.part_ii_expenses.iter().find(|l| l.line == "21a").unwrap().amount,
            dec("6200.00")
        );
        assert_eq!(
            sf.part_ii_expenses.iter().find(|l| l.line == "26").unwrap().amount,
            dec("10000.00")
        );

        // Balance Sheet Current vs Long-Term classification: 2510 LOC = current; 2520/2530 = long_term; NO 2250!
        let bs_cls = stmts.balance_sheet_classification.as_ref().unwrap();
        assert!(bs_cls.current_liabilities.iter().any(|l| l.account_code.as_str() == "2510" && l.classification == "current"));
        assert!(bs_cls.long_term_liabilities.iter().any(|l| l.account_code.as_str() == "2520" && l.classification == "long_term"));
        assert!(bs_cls.long_term_liabilities.iter().any(|l| l.account_code.as_str() == "2530" && l.classification == "long_term"));
        assert!(!bs_cls.current_liabilities.iter().any(|l| l.account_code.as_str() == "2250"));
        assert_eq!(bs_cls.total_current_liabilities, dec("10000.00"));
        assert_eq!(bs_cls.total_long_term_liabilities, dec("240000.00"));
    }

    #[test]
    fn schedule_f_part_i_keeps_taxable_and_gross_sublines_distinct_in_line_9() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;
        use crate::accounts::{CreateAccountRequest, create_account};

        let dir = tempfile::TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FARM-SF1");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        for (code, name, hint) in [
            ("4131", "Taxable Cooperative Distributions", "Schedule F Line 3b"),
            ("4141", "Taxable Agricultural Program Payments", "Schedule F Line 4b"),
            ("4151", "CCC Loans Forfeited (Gross)", "Schedule F Line 5b"),
            ("4152", "CCC Loans Forfeited (Taxable)", "Schedule F Line 5c"),
            ("4161", "Crop Insurance Proceeds (Taxable)", "Schedule F Line 6b"),
            ("4162", "Crop Insurance Deferred From Prior Year", "Schedule F Line 6d"),
        ] {
            create_account(
                &ws,
                CreateAccountRequest {
                    code: code.into(),
                    name: name.into(),
                    account_type: AccountType::Revenue,
                    role: AccountRole::Revenue,
                    tax_line_hint: Some(hint.into()),
                    sign_off: owner(),
                },
            )
            .unwrap();
        }

        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner().require_confirmed(&company, "test.sf1").unwrap();
        let ccy = ws.currency();
        let dt = NaiveDate::from_ymd_opt(2025, 11, 15).unwrap();

        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-SF1-LINES".into(),
                    company: company.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "SF1-INCOME".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("130500.00"), ccy, "Farm deposits"),
                        JournalLine::debit("5000", dec("4000.00"), ccy, "Cost of resale steers"),
                        JournalLine::credit("4110", dec("10000.00"), ccy, "Resale steers (1a)"),
                        JournalLine::credit("4120", dec("50000.00"), ccy, "Raised corn (2)"),
                        JournalLine::credit("4130", dec("5000.00"), ccy, "Patronage total (3a)"),
                        JournalLine::credit("4131", dec("3800.00"), ccy, "Patronage taxable (3b)"),
                        JournalLine::credit("4140", dec("9000.00"), ccy, "USDA total (4a)"),
                        JournalLine::credit("4141", dec("7500.00"), ccy, "USDA taxable (4b)"),
                        JournalLine::credit("4150", dec("8000.00"), ccy, "CCC election (5a)"),
                        JournalLine::credit("4151", dec("12000.00"), ccy, "CCC forfeited gross (5b)"),
                        JournalLine::credit("4152", dec("1500.00"), ccy, "CCC forfeited taxable (5c)"),
                        JournalLine::credit("4160", dec("15000.00"), ccy, "Crop ins received (6a)"),
                        JournalLine::credit("4161", dec("6000.00"), ccy, "Crop ins taxable (6b)"),
                        JournalLine::credit("4162", dec("4000.00"), ccy, "Crop ins deferred prior (6d)"),
                        JournalLine::credit("4170", dec("2000.00"), ccy, "Custom combining (7)"),
                        JournalLine::credit("4180", dec("700.00"), ccy, "Fuel credit refund (8)"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        let sf = build_schedule_f_report(
            &ws,
            NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            AccountingBasis::Accrual,
        )
        .unwrap();

        let line_amt = |code: &str| {
            sf.part_i_income
                .iter()
                .find(|l| l.line == code)
                .unwrap_or_else(|| panic!("missing Schedule F line {code}"))
                .amount
        };

        assert_eq!(line_amt("1a"), dec("10000.00"));
        assert_eq!(line_amt("1b"), dec("4000.00"));
        assert_eq!(line_amt("1c"), dec("6000.00"));
        assert_eq!(line_amt("2"), dec("50000.00"));
        assert_eq!(line_amt("3a"), dec("5000.00"));
        assert_eq!(line_amt("3b"), dec("3800.00"));
        assert_eq!(line_amt("4a"), dec("9000.00"));
        assert_eq!(line_amt("4b"), dec("7500.00"));
        assert_eq!(line_amt("5a"), dec("8000.00"));
        assert_eq!(line_amt("5b"), dec("12000.00"));
        assert_eq!(line_amt("5c"), dec("1500.00"));
        assert_eq!(line_amt("6a"), dec("15000.00"));
        assert_eq!(line_amt("6b"), dec("6000.00"));
        assert_eq!(line_amt("6d"), dec("4000.00"));
        assert_eq!(line_amt("7"), dec("2000.00"));
        assert_eq!(line_amt("8"), dec("700.00"));

        // Line 9 = 1c(6000) + 2(50000) + 3b(3800) + 4b(7500) + 5a(8000) + 5c(1500) + 6b(6000) + 6d(4000) + 7(2000) + 8(700)
        //        = 89,500.00 (excludes informational 3a, 4a, 5b, and 6a).
        assert_eq!(sf.gross_farm_income_line_9, dec("89500.00"));
    }

    #[test]
    fn schedule_f_defaults_qualified_coop_distributions_3a_into_3b_and_line_9() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("SF3B");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner().require_confirmed(&company, "test.sf3b").unwrap();
        let ccy = ws.currency();
        let dt = NaiveDate::from_ymd_opt(2025, 11, 20).unwrap();

        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-PATR-DEFAULT".into(),
                    company: company.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "PATR-2025".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("2400.00"), ccy, "Co-op patronage check"),
                        JournalLine::credit("4130", dec("2400.00"), ccy, "1099-PATR patronage"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        let sf = build_schedule_f_report(
            &ws,
            NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            AccountingBasis::Cash,
        )
        .unwrap();
        let line_amt = |code: &str| {
            sf.part_i_income
                .iter()
                .find(|l| l.line == code)
                .map(|l| l.amount)
                .unwrap_or(Decimal::ZERO)
        };
        assert_eq!(line_amt("3a"), dec("2400.00"));
        assert_eq!(line_amt("3b"), dec("2400.00"));
        assert_eq!(sf.gross_farm_income_line_9, dec("2400.00"));
    }

    #[test]
    fn cash_basis_schedule_f_includes_reclass_retained_patronage_and_ccc_forfeiture() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;
        use crate::ag_domain::{
            CccLoanTaxElection, CccSettlementKind, RecordCccLoanRequest,
            RecordPatronageDividendRequest, SettleCccLoanRequest, record_ccc_loan,
            record_patronage_dividend, settle_ccc_loan,
        };

        let dir = tempfile::TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("SFCASH");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        create_account(
            &ws,
            CreateAccountRequest {
                code: "2420".into(),
                name: "CCC Commodity Loan Payable".into(),
                account_type: AccountType::Liability,
                role: AccountRole::LoanPayable,
                tax_line_hint: Some("USDA CCC Loan Liability".into()),
                sign_off: owner(),
            },
        )
        .unwrap();

        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner().require_confirmed(&company, "test.sfcash").unwrap();
        let ccy = ws.currency();
        let dt = d(2026, 11, 15);

        // 1. Pure P&L reclassification (Dr 6310 Vet / Cr 6280 Supplies) and CPA adjusting entry.
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-RECLASS-1".into(),
                    company: company.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "RECLASS-VET".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6310", dec("400.00"), ccy, "Reclass to veterinary"),
                        JournalLine::credit("6280", dec("400.00"), ccy, "Reclass out of supplies"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "CPA-ADJ-SEED-1".into(),
                    company: company.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "CPA-ADJ:SEED-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6260", dec("300.00"), ccy, "Apply prepaid seed"),
                        JournalLine::credit("1370", dec("300.00"), ccy, "Prepaid supplies used"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // 2. 100% qualified retained-equity 1099-PATR patronage dividend (Dr 1820 / Cr 4130).
        record_patronage_dividend(
            &ws,
            RecordPatronageDividendRequest {
                dividend_id: "PATR-RETAINED-ONLY".into(),
                date: dt,
                tax_year: 2026,
                coop_name: "Heartland Farmers Co-op".into(),
                coop_tin: Some("47-1234567".into()),
                cash_amount: Decimal::ZERO,
                qualified_retained_equity: dec("1800.00"),
                nonqualified_retained_equity: Decimal::ZERO,
                section_199a_g_dpad: Decimal::ZERO,
                deposit_account: "1100".into(),
                enterprise_tag: Some("CORN-2026".into()),
                notes: "Qualified written notice of allocation".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3. CCC loan origination (LoanLiability -> 2420) followed by commodity forfeiture (Dr 2420 / Cr 4151).
        record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-FORF-01".into(),
                date: d(2026, 10, 1),
                maturity_date: d(2027, 7, 1),
                commodity: "corn".into(),
                crop_year: 2026,
                pledged_bushels: dec("4000"),
                loan_rate_per_bushel: dec("2.25"),
                principal_amount: None,
                apr_percent: dec("5.00"),
                tax_election: CccLoanTaxElection::LoanLiability,
                deposit_account: "1100".into(),
                liability_account: Some("2420".into()),
                enterprise_tag: Some("CORN-2026".into()),
                notes: "USDA CCC loan".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-FORF-SET-01".into(),
                loan_id: "CCC-FORF-01".into(),
                date: dt,
                settlement_kind: CccSettlementKind::CommodityForfeiture,
                principal_retired: dec("9000.00"),
                cash_paid_or_received: Decimal::ZERO,
                interest_paid: Decimal::ZERO,
                bank_account: "1100".into(),
                notes: "Commodity forfeited to CCC".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 4. Unpaid AR invoice and unpaid AP bill remain excluded on cash basis.
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-UNPAID-AR".into(),
                    company: company.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "INV-UNPAID".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1200", dec("5000.00"), ccy, "Unpaid grain receivable"),
                        JournalLine::credit("4120", dec("5000.00"), ccy, "Accrual grain sale"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-UNPAID-AP".into(),
                    company: company.clone(),
                    posting_date: dt,
                    document_date: dt,
                    period: FiscalPeriod::from_date(dt),
                    reference: "BILL-UNPAID".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6170", dec("2000.00"), ccy, "Unpaid fertilizer bill"),
                        JournalLine::credit("2100", dec("2000.00"), ccy, "Accounts payable"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        let sf_cash =
            build_schedule_f_report(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        let line_amt = |sf: &ScheduleFReport, code: &str| {
            sf.part_i_income
                .iter()
                .chain(sf.part_ii_expenses.iter())
                .find(|l| l.line == code)
                .map(|l| l.amount)
                .unwrap_or(Decimal::ZERO)
        };

        assert_eq!(line_amt(&sf_cash, "3a"), dec("1800.00"));
        assert_eq!(line_amt(&sf_cash, "3b"), dec("1800.00"));
        assert_eq!(line_amt(&sf_cash, "5b"), dec("9000.00"));
        assert_eq!(line_amt(&sf_cash, "5c"), dec("9000.00"));
        assert_eq!(line_amt(&sf_cash, "2"), Decimal::ZERO);
        assert_eq!(sf_cash.gross_farm_income_line_9, dec("10800.00"));
        assert_eq!(line_amt(&sf_cash, "31"), dec("400.00"));
        assert_eq!(line_amt(&sf_cash, "28"), dec("-400.00"));
        assert_eq!(line_amt(&sf_cash, "26"), dec("300.00"));
        assert_eq!(line_amt(&sf_cash, "17"), Decimal::ZERO);

        let sf_accrual = build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Accrual,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_accrual, "5b"), dec("9000.00"));
        assert_eq!(line_amt(&sf_accrual, "5c"), dec("9000.00"));
        assert_eq!(sf_accrual.gross_farm_income_line_9, dec("15800.00"));
    }

    #[test]
    fn cash_basis_schedule_f_includes_manual_bs_to_pnl_adjusting_entries_without_secret_prefix() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::TempDir::new().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("SFADJ");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        let post = |entry_id: &str,
                    date: NaiveDate,
                    reference: &str,
                    p13: bool,
                    dr_acct: &str,
                    cr_acct: &str,
                    amt: &str| {
            post_manual_journal(
                &ws,
                PostManualJournalRequest {
                    entry_id: entry_id.into(),
                    date,
                    reference: reference.into(),
                    memo: reference.into(),
                    period_13_adjustment: p13,
                    lines: vec![
                        ManualJournalLineInput {
                            account: dr_acct.into(),
                            debit: Some(dec(amt)),
                            credit: None,
                            memo: format!("Dr {dr_acct}"),
                            dimensions: None,
                            cost_center: None,
                            wbs: None,
                        },
                        ManualJournalLineInput {
                            account: cr_acct.into(),
                            debit: None,
                            credit: Some(dec(amt)),
                            memo: format!("Cr {cr_acct}"),
                            dimensions: None,
                            cost_center: None,
                            wbs: None,
                        },
                    ],
                    sign_off: owner(),
                },
            )
            .unwrap()
        };

        // Cash expenses paid from farm checking during 2026.
        post("CASH-REPAIR", d(2026, 6, 15), "CHK-101", false, "6250", "1100", "8000.00");
        post("CASH-SUPPLIES", d(2026, 7, 10), "CHK-102", false, "6280", "1100", "1500.00");
        post("CASH-INTEREST", d(2026, 8, 12), "CHK-103", false, "6215", "1100", "900.00");

        // Manual BS-to-P&L adjustments with ordinary references (no CPA-ADJ/AJE prefix).
        let p13 = post("YE-2026-01", d(2026, 12, 31), "YE-2026-01", true, "1500", "6250", "5000.00");
        assert_eq!(p13.entry.period.period, 13);
        post("RECLASS-1", d(2026, 11, 20), "RECLASS-1", false, "3300", "6280", "450.00");
        post("LOAN-RECLASS-1", d(2026, 12, 15), "LOAN-ADJ", false, "2520", "6215", "300.00");

        // Accrual-only AR/AP/Deferred Revenue entries remain excluded on cash basis.
        post("UNPAID-AR-1", d(2026, 12, 20), "INV-900", false, "1200", "4120", "4000.00");
        post("UNPAID-AP-1", d(2026, 12, 20), "BILL-900", false, "6170", "2100", "1800.00");
        post("DEF-REV-1", d(2026, 12, 20), "DEF-900", false, "2400", "4180", "750.00");

        let sf = build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Cash,
        )
        .unwrap();
        let line_amt = |report: &ScheduleFReport, code: &str| {
            report
                .part_i_income
                .iter()
                .chain(report.part_ii_expenses.iter())
                .find(|l| l.line == code)
                .map(|l| l.amount)
                .unwrap_or(Decimal::ZERO)
        };
        assert_eq!(line_amt(&sf, "25"), dec("3000.00"));
        assert_eq!(line_amt(&sf, "28"), dec("1050.00"));
        assert_eq!(line_amt(&sf, "21b"), dec("600.00"));
        assert_eq!(line_amt(&sf, "2"), Decimal::ZERO);
        assert_eq!(line_amt(&sf, "17"), Decimal::ZERO);
        assert_eq!(line_amt(&sf, "8"), Decimal::ZERO);

        // Reversing a manual BS-to-P&L adjustment restores the cash-basis balance.
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: "RECLASS-1".into(),
                date: d(2026, 12, 31),
                reason: "Remove personal-use reclass".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let sf_after = build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Cash,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_after, "28"), dec("1500.00"));
    }

    #[test]
    fn reverse_journal_enforces_statement_match_and_paper_reconciliation_locks() {
        use crate::banking::{
            ImportStatementRequest, MatchLineRequest, PaperReconcileCompleteRequest,
            PaperReconcileReopenRequest, PaperReconcileToggleRequest, RawStatementLine,
            StatementFormat, import_statement, list_statement_lines, match_statement_line,
            paper_reconcile_complete, paper_reconcile_reopen, paper_reconcile_toggle,
            unmatch_statement_line, UnmatchLineRequest,
        };

        let tmp = tempfile::tempdir().unwrap();
        let ws = new_vault(tmp.path(), "REVLOCK", "Reconcile Lock Farms LLC");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-LOCK".into(),
                date: d(2026, 6, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("10000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("10000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        let post_cash_expense = |entry_id: &str, date: NaiveDate, amt: &str| {
            post_manual_journal(
                &ws,
                PostManualJournalRequest {
                    entry_id: entry_id.into(),
                    date,
                    reference: entry_id.into(),
                    memo: "Farm supplies".into(),
                    period_13_adjustment: false,
                    lines: vec![
                        ManualJournalLineInput {
                            account: "6400".into(),
                            debit: Some(dec(amt)),
                            credit: None,
                            memo: "Supplies".into(),
                            dimensions: None,
                            cost_center: None,
                            wbs: None,
                        },
                        ManualJournalLineInput {
                            account: "1100".into(),
                            debit: None,
                            credit: Some(dec(amt)),
                            memo: "Checking".into(),
                            dimensions: None,
                            cost_center: None,
                            wbs: None,
                        },
                    ],
                    sign_off: owner(),
                },
            )
            .unwrap()
        };

        post_cash_expense("JE-LOCK-STMT", d(2026, 6, 5), "250.00");
        post_cash_expense("JE-LOCK-PAPER", d(2026, 6, 10), "400.00");

        // 1. Bank statement line match blocks reversal until unmatched.
        import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::JsonLines,
                source_label: "june-bank.json".into(),
                sign_convention: None,
                statement_id: Some("STMT-JUN-2026".into()),
                period_start: Some(d(2026, 6, 1)),
                period_end: Some(d(2026, 6, 30)),
                opening_balance: Some(dec("10000.00")),
                closing_balance: Some(dec("9750.00")),
                raw_content: None,
                lines: vec![RawStatementLine {
                    date: d(2026, 6, 5),
                    external_id: Some("BANK-250".into()),
                    description: "Farm supplies debit".into(),
                    amount: dec("-250.00"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                }],
                sign_off: owner(),
            },
        )
        .unwrap();
        let stmt_line_id = list_statement_lines(&ws, "1100").unwrap()[0].line_id.clone();
        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: stmt_line_id.clone(),
                journal_entry_id: "JE-LOCK-STMT".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let stmt_err = reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: "JE-LOCK-STMT".into(),
                date: d(2026, 6, 12),
                reason: "Attempt reverse while matched".into(),
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            matches!(stmt_err, ErpError::Validation(_))
                && stmt_err.to_string().contains(&stmt_line_id)
                && stmt_err.to_string().contains("unmatch"),
            "unexpected statement lock error: {stmt_err}"
        );

        unmatch_statement_line(
            &ws,
            UnmatchLineRequest {
                line_id: stmt_line_id,
                reason: "Reversing entry".into(),
                reverse_created_journal: false,
                reversal_date: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: "JE-LOCK-STMT".into(),
                date: d(2026, 6, 12),
                reason: "Reversed after unmatch".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 2. Completed paper reconciliation blocks reversal until reopened.
        paper_reconcile_toggle(
            &ws,
            PaperReconcileToggleRequest {
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                journal_entry_id: "JE-LOCK-PAPER".into(),
                cleared: Some(true),
                ending_balance: Some(dec("9600.00")),
                sign_off: owner(),
            },
        )
        .unwrap();
        paper_reconcile_complete(
            &ws,
            PaperReconcileCompleteRequest {
                utc_offset_minutes: None,
                reconciliation_id: Some("PAPER-LOCK-2026".into()),
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                ending_balance: dec("9600.00"),
                opening_balance: None,
                cleared_entry_ids: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let paper_err = reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: "JE-LOCK-PAPER".into(),
                date: d(2026, 6, 30),
                reason: "Attempt reverse while paper reconciled".into(),
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            matches!(paper_err, ErpError::Validation(_))
                && paper_err.to_string().contains("PAPER-LOCK-2026")
                && paper_err.to_string().contains("reopen"),
            "unexpected paper reconciliation lock error: {paper_err}"
        );

        paper_reconcile_reopen(
            &ws,
            PaperReconcileReopenRequest {
                reconciliation_id: "PAPER-LOCK-2026".into(),
                reason: "Correcting reconciled June entry".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: "JE-LOCK-PAPER".into(),
                date: d(2026, 6, 30),
                reason: "Reversed after reopening reconciliation".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
    }

    #[test]
    fn cash_basis_includes_owner_paid_receipts_manual_jes_and_zero_proceeds_asset_writeoffs() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        use crate::assets_loans::{
            DepreciationMethod, DisposeFixedAssetRequest, RegisterFixedAssetRequest,
            dispose_fixed_asset, register_fixed_asset,
        };
        use crate::receipts::{
            ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
            ingest_receipt,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FARMOWN");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-FARMOWN".into(),
                date: d(2026, 1, 1),
                memo: "Opening farm cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Owner-paid shoebox receipt crediting 3000 appears on cash-basis P&L and Schedule F.
        let rcpt = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "owner-parts.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "John Deere Parts\nDate: 2026-04-12\nHydraulic Hose\nTOTAL $485.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let approved = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: rcpt.receipt_id,
                date: d(2026, 4, 12),
                vendor: "John Deere Parts".into(),
                paid_from_account: "3000".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6250".into(),
                    amount: dec("485.00"),
                    job_or_wbs: None,
                    memo: "Hydraulic hose paid personally".into(),
                }],
                sign_off: owner(),
            },
        )
        .unwrap();
        let rcpt_je_id = approved.journal_entry_id.unwrap();

        // Manual journal crediting 3000 for an owner-paid expense appears on cash-basis P&L and Schedule F.
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-OWNER-FUEL".into(),
                date: d(2026, 5, 10),
                reference: "OWNER-FUEL-1".into(),
                memo: "Owner paid diesel personally".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6190".into(),
                        debit: Some(dec("315.00")),
                        credit: None,
                        memo: "Off-road diesel".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "3000".into(),
                        debit: None,
                        credit: Some(dec("315.00")),
                        memo: "Owner capital contribution".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Zero-proceeds fixed asset disposal posts 6590 Form 4797 loss with no settlement line.
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "AUGER-2024".into(),
                name: "Grain Auger".into(),
                category: "machinery".into(),
                in_service_date: d(2024, 3, 1),
                cost_basis: dec("10000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: None,
                serial_or_vin: None,
                notes: "Scrapped auger".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "SCRAP-AUGER-26".into(),
                asset_id: "AUGER-2024".into(),
                disposal_date: d(2026, 6, 15),
                sale_proceeds: Decimal::ZERO,
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: false,
                notes: "Zero-proceeds write-off".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let disp_je_id = disp.journal_entry_id.unwrap();

        let cash_stmts =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        let accrual_stmts = financial_statements(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Accrual,
        )
        .unwrap();

        assert_eq!(
            cash_stmts
                .income_statement
                .account_balances
                .get(&AccountCode::from("6250"))
                .copied(),
            Some(dec("485.00"))
        );
        assert_eq!(
            cash_stmts
                .income_statement
                .account_balances
                .get(&AccountCode::from("6190"))
                .copied(),
            Some(dec("315.00"))
        );
        assert_eq!(
            cash_stmts
                .income_statement
                .account_balances
                .get(&AccountCode::from("6590"))
                .copied(),
            Some(dec("10000.00"))
        );
        assert_eq!(
            cash_stmts.income_statement.total_opex,
            accrual_stmts.income_statement.total_opex
        );
        assert_eq!(
            cash_stmts.income_statement.net_income,
            accrual_stmts.income_statement.net_income
        );
        assert_eq!(cash_stmts.form_4797_net_total, dec("-10000.00"));
        assert_eq!(
            cash_stmts.form_4797_net_total,
            accrual_stmts.form_4797_net_total
        );

        let sf = cash_stmts.schedule_f.as_ref().expect("Schedule F");
        let sf_line = |code: &str| {
            sf.part_ii_expenses
                .iter()
                .find(|l| l.line == code)
                .map(|l| l.amount)
                .unwrap_or(Decimal::ZERO)
        };
        assert_eq!(sf_line("25"), dec("485.00"));
        assert_eq!(sf_line("19"), dec("315.00"));
        assert_eq!(sf.total_farm_expenses_line_33, dec("800.00"));
        assert_eq!(sf.form_4797_net_total, dec("-10000.00"));

        // Reversing all three entries zeroes cash-basis P&L cleanly.
        for je_id in [rcpt_je_id, "JE-OWNER-FUEL".to_string(), disp_je_id] {
            reverse_journal(
                &ws,
                ReverseJournalRequest {
                    entry_id: je_id,
                    date: d(2026, 6, 30),
                    reason: "Reverse test entry".into(),
                    sign_off: owner(),
                },
            )
            .unwrap();
        }
        let cash_after = compute_cash_basis_income_statement(&ws, d(2026, 1, 1), d(2026, 12, 31))
            .unwrap();
        assert_eq!(cash_after.total_opex, Decimal::ZERO);
        assert_eq!(cash_after.net_income, Decimal::ZERO);
    }

    #[test]
    fn reverse_journal_on_check_voids_check_reopens_ap_bills_and_clears_1099() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        use crate::assets_loans::{
            Form1099Type, UpsertVendorTaxProfileRequest, VendorEntityType, compute_1099_summary,
            upsert_vendor_tax_profile,
        };
        use crate::checks::{WriteCheckV2Request, write_check};

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("CHKREV");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-CHKREV".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-FENCE".into(),
                legal_name: "Prairie Fencing LLC".into(),
                tin_or_ein: "47-1234567".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: None,
                w9_on_file: true,
                sign_off: owner(),
            },
        )
        .unwrap();

        record_vendor_bill(
            &ws,
            RecordBillV2Request {
                bill_id: "BILL-FENCE-1".into(),
                date: d(2026, 4, 1),
                due_date: Some(d(2026, 5, 1)),
                vendor_id: "V-FENCE".into(),
                vendor_name: "Prairie Fencing LLC".into(),
                printed_reference: "INV-F-1".into(),
                receipt_id: None,
                offset_account: None,
                description: "Pasture fence repair".into(),
                amount: Some(dec("2500.00")),
                lines: vec![BillLineInput {
                    account_code: "6250".into(),
                    amount: dec("2500.00"),
                    memo: "Fence posts and labor".into(),
                    dimensions: None,
                }],
                dimensions: None,
                final_receipt_match: false,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let chk = write_check(
            &ws,
            WriteCheckV2Request {
                check_id: Some("CHK-1100-1001".into()),
                check_number: Some("1001".into()),
                bank_account_code: "1100".into(),
                date: d(2026, 4, 10),
                payee_vendor_id: Some("V-FENCE".into()),
                payee_name: "Prairie Fencing LLC".into(),
                memo: "Pay fence bill".into(),
                lines: vec![],
                apply_to_bills: vec![],
                apply_to_bill_ids: vec!["BILL-FENCE-1".into()],
                payee_address_lines: vec![],
                bank_name: None,
                micr: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(chk.status, CheckStatus::Issued);
        assert_eq!(
            compute_1099_summary(&ws, 2026).unwrap().total_1099_nec,
            dec("2500.00")
        );
        let bills_before = list_vendor_bills(&ws, d(2026, 4, 30)).unwrap();
        assert_eq!(bills_before.total_open_bills, Decimal::ZERO);

        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: chk.journal_entry_id.clone(),
                date: d(2026, 4, 12),
                reason: "Reversed duplicate check".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let checks_after = list_checks(&ws).unwrap();
        let voided = checks_after
            .iter()
            .find(|c| c.check_id == chk.check_id)
            .expect("check record");
        assert_eq!(voided.status, CheckStatus::Voided);
        assert_eq!(voided.void_date, Some(d(2026, 4, 12)));
        assert_eq!(
            voided.void_journal_entry_id.as_deref(),
            Some(format!("REV-{}", chk.journal_entry_id).as_str())
        );

        let bills_after = list_vendor_bills(&ws, d(2026, 4, 30)).unwrap();
        assert!(bills_after.reconciles_to_gl);
        assert_eq!(bills_after.total_open_bills, dec("2500.00"));
        let reopened = bills_after
            .bills
            .iter()
            .find(|b| b.bill_id == "BILL-FENCE-1")
            .expect("reopened bill");
        assert_eq!(reopened.open_amount, dec("2500.00"));

        let s1099_after = compute_1099_summary(&ws, 2026).unwrap();
        assert_eq!(s1099_after.total_1099_nec, Decimal::ZERO);

        let cash_pl =
            compute_cash_basis_income_statement(&ws, d(2026, 1, 1), d(2026, 12, 31)).unwrap();
        assert_eq!(cash_pl.total_opex, Decimal::ZERO);
        assert_eq!(cash_pl.net_income, Decimal::ZERO);
    }

    #[test]
    fn multi_year_accrual_and_cash_balance_sheets_roll_retained_earnings_and_strip_accrual_subledgers()
    {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("MYFARM");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        // 2025 opening capital $50,000, cash grain sale $40,000, cash seed $12,000.
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-MYFARM".into(),
                date: d(2025, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-2025-SALE".into(),
                date: d(2025, 6, 15),
                reference: "CASH-SALE-25".into(),
                memo: "Cash grain sale".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: Some(dec("40000.00")),
                        credit: None,
                        memo: "Deposit".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "4120".into(),
                        debit: None,
                        credit: Some(dec("40000.00")),
                        memo: "Grain sales".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-2025-SEED".into(),
                date: d(2025, 8, 1),
                reference: "CASH-SEED-25".into(),
                memo: "Cash seed purchase".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6260".into(),
                        debit: Some(dec("12000.00")),
                        credit: None,
                        memo: "Seed".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("12000.00")),
                        memo: "Checking".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Unpaid 2025 AR invoice ($18,000) and unpaid 2025 AP bill ($6,000).
        create_customer_invoice(
            &ws,
            CreateInvoiceV2Request {
                invoice_id: "INV-2025-DEF".into(),
                date: d(2025, 12, 20),
                due_date: Some(d(2026, 1, 20)),
                customer_id: "C-ELEV".into(),
                customer_name: "Heartland Elevator".into(),
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: None,
                revenue_account: None,
                lines: vec![InvoiceLineV2 {
                    part_id: "CORN".into(),
                    description: "Deferred grain contract".into(),
                    quantity: dec("4000"),
                    unit_price: dec("4.50"),
                    is_service: false,
                    revenue_account: Some("4120".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                }],
                dimensions: None,
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_bill(
            &ws,
            RecordBillV2Request {
                bill_id: "BILL-2025-FERT".into(),
                date: d(2025, 12, 22),
                due_date: Some(d(2026, 1, 22)),
                vendor_id: "V-COOP".into(),
                vendor_name: "Valley Co-op".into(),
                printed_reference: "FERT-25".into(),
                receipt_id: None,
                offset_account: None,
                description: "Fall fertilizer".into(),
                amount: Some(dec("6000.00")),
                lines: vec![BillLineInput {
                    account_code: "6170".into(),
                    amount: dec("6000.00"),
                    memo: "Fertilizer".into(),
                    dimensions: None,
                }],
                dimensions: None,
                final_receipt_match: false,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let st25_accr =
            financial_statements(&ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Accrual)
                .unwrap();
        let st25_cash =
            financial_statements(&ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Cash)
                .unwrap();
        assert_eq!(st25_accr.balance_sheet_basis, AccountingBasis::Accrual);
        assert_eq!(st25_cash.balance_sheet_basis, AccountingBasis::Cash);
        assert_eq!(st25_accr.balance_sheet.asset("1200"), dec("18000.00"));
        assert_eq!(st25_accr.balance_sheet.liability("2100"), dec("6000.00"));
        assert_eq!(st25_accr.balance_sheet.current_period_net_income, dec("40000.00"));
        assert_eq!(st25_cash.balance_sheet.asset("1200"), Decimal::ZERO);
        assert_eq!(st25_cash.balance_sheet.liability("2100"), Decimal::ZERO);
        assert_eq!(st25_cash.balance_sheet.equity(accounts::RETAINED_EARNINGS), Decimal::ZERO);
        assert_eq!(st25_cash.balance_sheet.current_period_net_income, dec("28000.00"));
        assert_eq!(st25_cash.balance_sheet.total_assets, dec("78000.00"));
        assert_eq!(
            st25_cash.balance_sheet.total_assets,
            st25_cash.balance_sheet.total_liabilities + st25_cash.balance_sheet.total_equity
        );

        // 2026: Collect 2025 AR, pay 2025 AP, record 2026 cash activity plus open 2026 AR/AP.
        record_customer_payment(
            &ws,
            RecordCustomerPaymentV2Request {
                payment_id: "PMT-2026-AR25".into(),
                invoice_id: "INV-2025-DEF".into(),
                date: d(2026, 1, 15),
                amount: dec("18000.00"),
                deposit_account: "1100".into(),
                tip_amount: None,
                tip_account: None,
                reference: "2025 deferred payment".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-2026-AP25".into(),
                bill_id: "BILL-2025-FERT".into(),
                vendor_id: Some("V-COOP".into()),
                date: d(2026, 1, 20),
                amount: dec("6000.00"),
                pay_from_account: "1100".into(),
                reference: "Pay 2025 fertilizer".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-2026-SALE".into(),
                date: d(2026, 6, 10),
                reference: "CASH-SALE-26".into(),
                memo: "2026 cash grain".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: Some(dec("30000.00")),
                        credit: None,
                        memo: "Deposit".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "4120".into(),
                        debit: None,
                        credit: Some(dec("30000.00")),
                        memo: "Grain sales".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-2026-FERT".into(),
                date: d(2026, 10, 1),
                reference: "CASH-FERT-26".into(),
                memo: "2026 cash fertilizer".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6170".into(),
                        debit: Some(dec("5000.00")),
                        credit: None,
                        memo: "Fertilizer".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("5000.00")),
                        memo: "Checking".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        create_customer_invoice(
            &ws,
            CreateInvoiceV2Request {
                invoice_id: "INV-2026-OPEN".into(),
                date: d(2026, 7, 5),
                due_date: Some(d(2026, 8, 5)),
                customer_id: "C-ELEV".into(),
                customer_name: "Heartland Elevator".into(),
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: None,
                revenue_account: None,
                lines: vec![InvoiceLineV2 {
                    part_id: "CORN".into(),
                    description: "Open 2026 grain invoice".into(),
                    quantity: dec("2000"),
                    unit_price: dec("4.50"),
                    is_service: false,
                    revenue_account: Some("4120".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                }],
                dimensions: None,
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_vendor_bill(
            &ws,
            RecordBillV2Request {
                bill_id: "BILL-2026-OPEN".into(),
                date: d(2026, 9, 12),
                due_date: Some(d(2026, 10, 12)),
                vendor_id: "V-COOP".into(),
                vendor_name: "Valley Co-op".into(),
                printed_reference: "FERT-26".into(),
                receipt_id: None,
                offset_account: None,
                description: "Open 2026 fertilizer bill".into(),
                amount: Some(dec("4000.00")),
                lines: vec![BillLineInput {
                    account_code: "6170".into(),
                    amount: dec("4000.00"),
                    memo: "Fertilizer".into(),
                    dimensions: None,
                }],
                dimensions: None,
                final_receipt_match: false,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let st26_accr =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Accrual)
                .unwrap();
        let st26_cash =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();

        // 2026 Accrual TB rolls 2025 earnings into 3100 and isolates 4120/6170 to 2026.
        assert!(st26_accr.trial_balance.is_balanced);
        assert_eq!(
            -st26_accr.trial_balance.account_debit_minus_credit(accounts::RETAINED_EARNINGS),
            dec("40000.00")
        );
        assert_eq!(
            -st26_accr.trial_balance.account_debit_minus_credit("4120"),
            dec("39000.00")
        );
        assert_eq!(
            st26_accr.trial_balance.account_debit_minus_credit("6170"),
            dec("9000.00")
        );

        // 2026 Accrual BS separates 2025 Retained Earnings ($40k) from 2026 Net Income ($30k).
        assert_eq!(st26_accr.balance_sheet_basis, AccountingBasis::Accrual);
        assert_eq!(st26_accr.balance_sheet.equity(accounts::RETAINED_EARNINGS), dec("40000.00"));
        assert_eq!(st26_accr.balance_sheet.current_period_net_income, dec("30000.00"));
        assert_eq!(
            st26_accr.balance_sheet.current_period_net_income,
            st26_accr.income_statement.net_income
        );
        assert_eq!(st26_accr.balance_sheet.total_assets, dec("124000.00"));
        assert!(st26_accr.cash_flow.reconciles_to_gl);
        assert_eq!(st26_accr.cash_flow.beginning_bank_cash, dec("78000.00"));
        assert_eq!(st26_accr.cash_flow.ending_bank_cash, dec("115000.00"));

        // 2026 Cash BS excludes open AR/AP, rolls 2025 Cash NI ($28k) into 3100, and ties NI ($37k) to Cash P&L.
        assert_eq!(st26_cash.balance_sheet_basis, AccountingBasis::Cash);
        assert!(st26_cash.balance_sheet.is_balanced);
        assert_eq!(st26_cash.balance_sheet.asset("1200"), Decimal::ZERO);
        assert_eq!(st26_cash.balance_sheet.liability("2100"), Decimal::ZERO);
        assert_eq!(st26_cash.balance_sheet.equity(accounts::RETAINED_EARNINGS), dec("28000.00"));
        assert_eq!(st26_cash.balance_sheet.current_period_net_income, dec("37000.00"));
        assert_eq!(
            st26_cash.balance_sheet.current_period_net_income,
            st26_cash.income_statement.net_income
        );
        assert_eq!(
            st26_cash.balance_sheet.current_period_net_income,
            st26_cash.schedule_f.as_ref().unwrap().net_farm_profit_line_34
        );
        assert_eq!(st26_cash.balance_sheet.total_assets, dec("115000.00"));
        assert_eq!(
            st26_cash.balance_sheet.total_assets,
            st26_cash.balance_sheet.total_liabilities + st26_cash.balance_sheet.total_equity
        );

        // Deferred revenue (2400) is excluded from Cash BS liabilities while staying balanced.
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "JE-2026-DEFER".into(),
                date: d(2026, 11, 1),
                reference: "DEF-26".into(),
                memo: "Customer prepayment".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: Some(dec("1500.00")),
                        credit: None,
                        memo: "Prepayment cash".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: accounts::DEFERRED_REVENUE.into(),
                        debit: None,
                        credit: Some(dec("1500.00")),
                        memo: "Deferred revenue".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        let st26_cash_def =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        assert_eq!(
            st26_cash_def
                .balance_sheet
                .liability(accounts::DEFERRED_REVENUE),
            Decimal::ZERO
        );
        assert_eq!(
            st26_cash_def.balance_sheet.total_assets,
            st26_cash_def.balance_sheet.total_liabilities
                + st26_cash_def.balance_sheet.total_equity
        );
    }

    #[test]
    fn cash_basis_equipment_trade_in_ties_form_4797_pnl_and_balance_sheet() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        use crate::assets_loans::{
            DepreciationMethod, DisposeFixedAssetRequest, PostDepreciationRunRequest,
            RegisterFixedAssetRequest, dispose_fixed_asset, post_depreciation_run,
            register_fixed_asset,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FARMTRD");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-FARMTRD".into(),
                date: d(2024, 1, 1),
                memo: "Opening farm cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("200000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("200000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "TRAC-2024".into(),
                name: "Row-Crop Tractor".into(),
                category: "machinery".into(),
                in_service_date: d(2024, 3, 1),
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CORN".into()),
                serial_or_vin: None,
                notes: "Tractor held over 12 months".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Recovery year 3 of 7-year MACRS HY is 17.49% ($17,490.00).
        let dep26 = post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
                run_id: "DEP-TRAC-2026".into(),
                tax_year: 2026,
                posting_date: d(2026, 6, 30),
                asset_ids: vec!["TRAC-2024".into()],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(dep26.total_depreciation, dec("17490.00"));

        // Trade in tractor for $110,000 toward replacement equipment on 1500.
        // Adjusted basis = $82,510 -> $17,490 Sec 1245 recapture (4920) + $10,000 Sec 1231 gain (4910).
        let trac_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "TRADE-TRAC-26".into(),
                asset_id: "TRAC-2024".into(),
                disposal_date: d(2026, 8, 15),
                sale_proceeds: dec("110000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1500".into(),
                post_to_ledger: true,
                is_cattle_or_horse: false,
                notes: "Equipment trade-in credit".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(trac_disp.section_1245_recapture, dec("17490.00"));
        assert_eq!(trac_disp.section_1231_gain_loss, dec("10000.00"));

        // Short-term equipment trade-in posts ordinary Form 4797 gain to 4900.
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "SPRAY-2026".into(),
                name: "Boom Sprayer".into(),
                category: "machinery".into(),
                in_service_date: d(2026, 2, 1),
                cost_basis: dec("20000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CORN".into()),
                serial_or_vin: None,
                notes: "Short-term sprayer traded in same year".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let spray_disp = dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: "TRADE-SPRAY-26".into(),
                asset_id: "SPRAY-2026".into(),
                disposal_date: d(2026, 9, 15),
                sale_proceeds: dec("23000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1500".into(),
                post_to_ledger: true,
                is_cattle_or_horse: false,
                notes: "Short-term equipment trade-in".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(spray_disp.total_gain_loss, dec("3000.00"));
        let spray_je_id = spray_disp.journal_entry_id.unwrap();

        let cash =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        let accrual = financial_statements(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            AccountingBasis::Accrual,
        )
        .unwrap();

        assert_eq!(
            cash.income_statement
                .account_balances
                .get(&AccountCode::from("4920"))
                .copied(),
            Some(dec("17490.00"))
        );
        assert_eq!(
            cash.income_statement
                .account_balances
                .get(&AccountCode::from("4910"))
                .copied(),
            Some(dec("10000.00"))
        );
        assert_eq!(
            cash.income_statement
                .account_balances
                .get(&AccountCode::from("4900"))
                .copied(),
            Some(dec("3000.00"))
        );
        assert_eq!(cash.income_statement.total_revenue, dec("30490.00"));
        assert_eq!(cash.income_statement.total_opex, dec("17490.00"));
        assert_eq!(cash.income_statement.net_income, dec("13000.00"));
        assert_eq!(
            cash.income_statement.net_income,
            accrual.income_statement.net_income
        );
        assert_eq!(cash.form_4797_net_total, dec("30490.00"));

        let sf = cash.schedule_f.as_ref().expect("Schedule F");
        let sf_direct =
            build_schedule_f_report(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        assert_eq!(sf.form_4797_net_total, dec("30490.00"));
        assert_eq!(sf_direct.form_4797_net_total, dec("30490.00"));
        assert_eq!(sf.net_farm_profit_line_34, dec("-17490.00"));
        assert_eq!(sf.total_comprehensive_net_income, dec("13000.00"));
        assert_eq!(
            sf.total_comprehensive_net_income,
            cash.income_statement.net_income
        );

        let bs = &cash.balance_sheet;
        assert!(bs.is_balanced);
        assert_eq!(bs.total_assets, dec("213000.00"));
        assert_eq!(bs.total_liabilities, Decimal::ZERO);
        assert_eq!(bs.current_period_net_income, cash.income_statement.net_income);
        assert_eq!(bs.equity(accounts::RETAINED_EARNINGS), Decimal::ZERO);
        assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);

        // Reversing the short-term trade-in journal removes the 4900 gain and keeps 3100 at zero.
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: spray_je_id,
                date: d(2026, 9, 30),
                reason: "Reverse short-term trade-in".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let cash_after =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        assert!(
            !cash_after
                .income_statement
                .account_balances
                .contains_key(&AccountCode::from("4900"))
        );
        assert_eq!(cash_after.form_4797_net_total, dec("27490.00"));
        assert_eq!(cash_after.income_statement.net_income, dec("10000.00"));
        assert_eq!(
            cash_after.balance_sheet.current_period_net_income,
            cash_after.income_statement.net_income
        );
        assert_eq!(
            cash_after.balance_sheet.equity(accounts::RETAINED_EARNINGS),
            Decimal::ZERO
        );
        assert_eq!(
            cash_after.balance_sheet.total_assets,
            cash_after.balance_sheet.total_liabilities + cash_after.balance_sheet.total_equity
        );
    }

    #[test]
    fn cash_basis_balance_sheet_preserves_unpaid_equipment_ap_without_retained_earnings_plug() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_platform_db::TenantDb;

        use crate::builds_sales::{
            CreateInvoiceRequest, InvoiceLineInput, RecordCustomerPaymentRequest,
        };
        use crate::purchasing::RecordBillRequest;

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("EQAPBS");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-EQAP".into(),
                date: d(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Unpaid equipment AP bill: Dr 1500 $25,000 / Cr 2100 $25,000.
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "BILL-EQ-25K".into(),
                date: d(2026, 3, 1),
                due_date: Some(d(2026, 4, 1)),
                vendor_id: "V-DEERE".into(),
                vendor_name: "Heartland Implement".into(),
                printed_reference: "INV-EQ-25K".into(),
                receipt_id: None,
                offset_account: Some("1500".into()),
                description: "Grain cart equipment".into(),
                amount: dec("25000.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Unpaid inventory AP bill: Dr 1350 $4,000 / Cr 2100 $4,000.
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "BILL-INV-4K".into(),
                date: d(2026, 3, 5),
                due_date: Some(d(2026, 4, 5)),
                vendor_id: "V-GRAIN".into(),
                vendor_name: "Prairie Seed & Grain".into(),
                printed_reference: "INV-GR-4K".into(),
                receipt_id: None,
                offset_account: Some("1350".into()),
                description: "Grain inventory lot".into(),
                amount: dec("4000.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Unpaid expense AP bill: Dr 6200 $1,200 / Cr 2100 $1,200.
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "BILL-EXP-1200".into(),
                date: d(2026, 3, 10),
                due_date: Some(d(2026, 4, 10)),
                vendor_id: "V-INS".into(),
                vendor_name: "Midwest Crop Insurance".into(),
                printed_reference: "INV-INS-1200".into(),
                receipt_id: None,
                offset_account: Some("6200".into()),
                description: "Crop insurance premium".into(),
                amount: dec("1200.00"),
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Unpaid taxed AR invoice: Dr 1200 $5,400 / Cr 4120 $5,000 / Cr 2200 $400.
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
                invoice_id: "INV-TAX-5400".into(),
                date: d(2026, 3, 15),
                due_date: Some(d(2026, 4, 15)),
                customer_id: "C-MARKET".into(),
                customer_name: "Lakeside Market".into(),
                shipment_id: None,
                estimate_id: None,
                revenue_account: Some("4120".into()),
                lines: vec![InvoiceLineInput {
                    part_id: "CORN".into(),
                    description: "Specialty grain lot".into(),
                    quantity: dec("1000"),
                    unit_price: dec("5.00"),
                    is_service: false,
                }],
                tax_amount: Some(dec("400.00")),
                tax_note: "State sales tax".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let unpaid =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        let bs = &unpaid.balance_sheet;
        assert!(bs.is_balanced);
        assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);
        assert_eq!(bs.equity(accounts::RETAINED_EARNINGS), Decimal::ZERO);
        assert_eq!(bs.current_period_net_income, Decimal::ZERO);
        assert_eq!(unpaid.income_statement.net_income, Decimal::ZERO);
        assert_eq!(bs.asset("1100"), dec("50000.00"));
        assert_eq!(bs.asset("1500"), dec("25000.00"));
        assert_eq!(bs.asset("1350"), dec("4000.00"));
        assert_eq!(bs.asset("1200"), dec("400.00"));
        assert_eq!(bs.liability("2100"), dec("29000.00"));
        assert_eq!(bs.liability("2200"), dec("400.00"));
        assert_eq!(bs.total_assets, dec("79400.00"));
        assert_eq!(bs.total_liabilities, dec("29400.00"));
        assert_eq!(bs.total_equity, dec("50000.00"));

        // Collect 50% of taxed AR invoice ($2,700 -> $2,500 cash sales + $200 tax) and pay
        // equipment ($25,000) and expense ($1,200) bills.
        record_customer_payment(
            &ws,
            RecordCustomerPaymentRequest {
                payment_id: "PMT-TAX-HALF".into(),
                invoice_id: "INV-TAX-5400".into(),
                date: d(2026, 5, 1),
                amount: dec("2700.00"),
                deposit_account: "1100".into(),
                reference: "ACH-HALF".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-EQ-25K".into(),
                bill_id: "BILL-EQ-25K".into(),
                vendor_id: Some("V-DEERE".into()),
                date: d(2026, 5, 10),
                amount: dec("25000.00"),
                pay_from_account: "1100".into(),
                reference: "CHK-EQ".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-EXP-1200".into(),
                bill_id: "BILL-EXP-1200".into(),
                vendor_id: Some("V-INS".into()),
                date: d(2026, 5, 12),
                amount: dec("1200.00"),
                pay_from_account: "1100".into(),
                reference: "CHK-INS".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let settled =
            financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        assert!(settled.balance_sheet.is_balanced);
        assert_eq!(
            settled.balance_sheet.equity(accounts::RETAINED_EARNINGS),
            Decimal::ZERO
        );
        assert_eq!(settled.income_statement.net_income, dec("1300.00"));
        assert_eq!(settled.balance_sheet.current_period_net_income, dec("1300.00"));
        assert_eq!(settled.balance_sheet.asset("1100"), dec("26500.00"));
        assert_eq!(settled.balance_sheet.asset("1200"), dec("200.00"));
        assert_eq!(settled.balance_sheet.liability("2100"), dec("4000.00"));
        assert_eq!(settled.balance_sheet.liability("2200"), dec("400.00"));
        assert_eq!(
            settled.balance_sheet.total_assets,
            settled.balance_sheet.total_liabilities + settled.balance_sheet.total_equity
        );

        // Year-end accrual closing entry into 3100 is excluded from Cash BS retained earnings,
        // while a direct non-closing equity distribution out of 3100 reduces 2027 retained earnings.
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "CLOSE-2026".into(),
                date: d(2026, 12, 31),
                reference: "CLOSE:2026".into(),
                memo: "Accrual year-end closing entry".into(),
                period_13_adjustment: true,
                lines: vec![
                    ManualJournalLineInput {
                        account: "4120".into(),
                        debit: Some(dec("5000.00")),
                        credit: None,
                        memo: "Close grain sales".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "6200".into(),
                        debit: None,
                        credit: Some(dec("1200.00")),
                        memo: "Close insurance".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: accounts::RETAINED_EARNINGS.into(),
                        debit: None,
                        credit: Some(dec("3800.00")),
                        memo: "Close accrual net income".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: "DIST-2027-01".into(),
                date: d(2027, 1, 10),
                reference: "DIST-2027".into(),
                memo: "Owner distribution from retained earnings".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: accounts::RETAINED_EARNINGS.into(),
                        debit: Some(dec("500.00")),
                        credit: None,
                        memo: "Retained earnings distribution".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec("500.00")),
                        memo: "Checking disbursement".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        let fy27 =
            financial_statements(&ws, d(2027, 1, 1), d(2027, 3, 31), AccountingBasis::Cash)
                .unwrap();
        assert!(fy27.balance_sheet.is_balanced);
        assert_eq!(
            fy27.balance_sheet.equity(accounts::RETAINED_EARNINGS),
            dec("800.00")
        );
        assert_eq!(fy27.balance_sheet.current_period_net_income, Decimal::ZERO);
        assert_eq!(fy27.balance_sheet.asset("1100"), dec("26000.00"));
        assert_eq!(fy27.balance_sheet.total_assets, dec("55200.00"));
        assert_eq!(fy27.balance_sheet.total_liabilities, dec("4400.00"));
        assert_eq!(fy27.balance_sheet.total_equity, dec("50800.00"));
        assert_eq!(
            fy27.balance_sheet.total_assets,
            fy27.balance_sheet.total_liabilities + fy27.balance_sheet.total_equity
        );
    }
}
