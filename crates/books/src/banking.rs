mod statement;
pub use statement::bank_statement_document;
pub(crate) use statement::statement_dates;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use regex::RegexBuilder;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, accounts, calendar::business_date,
};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, find_existing_journal, load_accounts_catalog,
    require_active_account,
};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, fmt_money_2,
    round_ccy,
};
use crate::vault::BooksWorkspace;

/// Supported statement / feed input formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementFormat {
    Csv,
    Ofx,
    JsonLines,
    PlaidSandboxFixture,
}

/// Sign convention for statement amounts:
/// - `BankChecking`: deposits positive (`+630`), withdrawals/fees negative (`-300`, `-5`).
/// - `CreditCard`: purchases/charges positive (`+300`), payments/credits negative (`-300`),
///   matching `pump-shop.json` card statements and natural liability direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementSignConvention {
    BankChecking,
    CreditCard,
}

/// Single parsed transaction line from a bank/card statement or sandbox feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawStatementLine {
    pub date: NaiveDate,
    /// Optional bank/provider line ID (e.g. `"B1"`, `"C1"`, FITID, or Plaid `transaction_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub pending: bool,
    /// Optional ID of an earlier pending transaction that this posted line replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_pending_id: Option<String>,
    /// True if a previously pending item disappeared from the provider feed.
    #[serde(default)]
    pub removed: bool,
    /// Optional check number parsed from OFX `<CHECKNUM>` or bank CSV `Check #` / `Check Number` column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
}

/// Optional explicit CSV column header (or 0-based index) mapping override for unusual bank exports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvColumnMap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debit_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_column: Option<String>,
    /// Optional explicit `chrono::NaiveDate::parse_from_str` format (e.g. `"%d/%m/%Y"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_format: Option<String>,
}

/// Request to import a bank or credit-card statement (CSV, OFX/QFX/QBO, JSON, or Plaid sandbox fixture).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportStatementRequest {
    pub account_code: String,
    pub format: StatementFormat,
    #[serde(default, alias = "filename")]
    pub source_label: String,
    /// Optional explicit sign convention (auto-inferred from account role / OFX envelope).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_convention: Option<StatementSignConvention>,
    /// Independent statement period metadata (for reconciliation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<NaiveDate>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub opening_balance: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub closing_balance: Option<Decimal>,
    /// Raw file text for CSV / OFX / JSON / PlaidSandboxFixture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_content: Option<String>,
    /// Structured lines alternative (for JSON callers / `pump-shop.json` statements).
    #[serde(default)]
    pub lines: Vec<RawStatementLine>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl ImportStatementRequest {
    /// Upgrades a base [`ImportStatementRequest`] with explicit sign-inversion and CSV mapping options.
    pub fn with_options(
        self,
        invert_signs: Option<bool>,
        csv_column_map: Option<CsvColumnMap>,
    ) -> ImportStatementOptionsRequest {
        ImportStatementOptionsRequest {
            account_code: self.account_code,
            format: self.format,
            source_label: self.source_label,
            sign_convention: self.sign_convention,
            statement_id: self.statement_id,
            period_start: self.period_start,
            period_end: self.period_end,
            opening_balance: self.opening_balance,
            closing_balance: self.closing_balance,
            raw_content: self.raw_content,
            lines: self.lines,
            invert_signs,
            csv_column_map,
            sign_off: self.sign_off,
        }
    }
}

/// Extended statement import request supporting explicit `invert_signs` and `csv_column_map` overrides.
/// Drop-in JSON superset of [`ImportStatementRequest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportStatementOptionsRequest {
    pub account_code: String,
    pub format: StatementFormat,
    #[serde(default, alias = "filename")]
    pub source_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_convention: Option<StatementSignConvention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<NaiveDate>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub opening_balance: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub closing_balance: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_content: Option<String>,
    #[serde(default)]
    pub lines: Vec<RawStatementLine>,
    /// Explicit sign-inversion override (`Some(true)` negates parsed amounts & OFX ledger balance;
    /// `Some(false)` disables automatic CreditCard/LOC OFX/CSV sign normalization).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert_signs: Option<bool>,
    /// Explicit CSV column mapping override for non-standard bank CSV exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csv_column_map: Option<CsvColumnMap>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<ImportStatementRequest> for ImportStatementOptionsRequest {
    fn from(r: ImportStatementRequest) -> Self {
        r.with_options(None, None)
    }
}

/// Full OFX / QFX / QBO parsed payload including envelope metadata & `<LEDGERBAL>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedOfxStatement {
    pub lines: Vec<RawStatementLine>,
    /// True when `<CREDITCARDMSGSRSV1>`, `<CCSTMTTRNRS>`, `<CCSTMTRS>`, or `<CCACCTFROM>` is detected.
    pub is_credit_card: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub ledger_balance: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_as_of: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementImportResult {
    pub import_id: String,
    pub account_code: AccountCode,
    pub attachment_id: String,
    pub mode: String,
    pub imported_count: usize,
    pub duplicate_skipped_count: usize,
    pub updated_pending_count: usize,
    pub removed_pending_count: usize,
    pub line_ids: Vec<String>,
    /// Statement ending balance (from explicit `closing_balance` or OFX `<LEDGERBAL><BALAMT>`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub statement_balance: Option<Decimal>,
    /// Balance as-of date (from OFX `<LEDGERBAL><DTASOF>` or `period_end`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_as_of: Option<NaiveDate>,
    /// Statement start date (from request or OFX `<DTSTART>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<NaiveDate>,
    /// Statement end date (from request or OFX `<DTEND>` / `<DTASOF>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<NaiveDate>,
    /// True if OFX credit card envelope tags were detected.
    #[serde(default)]
    pub detected_credit_card_ofx: bool,
    /// True if parsed transaction signs were inverted during normalization.
    #[serde(default)]
    pub signs_inverted: bool,
}

/// Suggested match between an unmatched bank/card statement line and an existing GL entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchCandidate {
    pub journal_entry_id: String,
    pub posting_date: NaiveDate,
    pub reference: String,
    pub memo: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub signed_account_impact: Decimal,
    pub confidence: String,
    pub reason: String,
}

/// Live view of a statement evidence line, its matching state, and candidate matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankStatementLineView {
    pub line_id: String,
    pub account_code: AccountCode,
    pub date: NaiveDate,
    pub external_id: Option<String>,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub sign_convention: StatementSignConvention,
    pub pending: bool,
    pub removed: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_attachment_id: Option<String>,
    pub suggested_matches: Vec<MatchCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
}

/// Request to link an imported statement line to an existing posted journal entry (no duplicate posting!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchLineRequest {
    pub line_id: String,
    pub journal_entry_id: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to cleanly unmatch a mistakenly matched statement line, optionally reversing an auto-created journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnmatchLineRequest {
    pub line_id: String,
    #[serde(default)]
    pub reason: String,
    /// When `true`, posts an append-only journal reversal for the journal entry auto-created from this line.
    #[serde(default)]
    pub reverse_created_journal: bool,
    /// Optional reversal posting date (defaults to the matched journal's posting date).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversal_date: Option<NaiveDate>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmatchLineResult {
    pub line_id: String,
    pub account_code: AccountCode,
    pub unmatched_journal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversed_journal_id: Option<String>,
    pub status: String,
}

/// Request to post a missing entry (e.g., `$5.00` bank fee) directly from an unmatched statement line
/// and immediately mark the statement line matched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFromLineRequest {
    pub line_id: String,
    /// Counterpart GL category (e.g., `6210` Bank Service Fees, `6400` Fuel & Oil, `4000` Revenue).
    pub category_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Single split allocation line for [`CreateSplitFromLineRequest`].
/// Supports ANY active GL account type: Asset (`1500`), Liability (`2310`/`2500`), Equity (`3300`),
/// Revenue (`4000..4999`), or Expense (`5000..6999`), plus analytical [`DimensionTags`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankSplitLineInput {
    pub account_code: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
}

/// Request to post a multi-line split journal across ANY account types directly from an unmatched
/// bank, credit card, LOC, or loan statement line and immediately mark the line matched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSplitFromLineRequest {
    pub line_id: String,
    pub splits: Vec<BankSplitLineInput>,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Unmatched receipt sitting in `1120 Undeposited Funds` available for batch deposit matching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndepositedReceiptView {
    pub journal_entry_id: String,
    pub posting_date: NaiveDate,
    pub reference: String,
    pub memo: String,
    pub undeposited_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

/// Request to match ONE bank deposit statement line against N `1120 Undeposited Funds` receipts,
/// posting `Dr Bank / Cr 1120 Undeposited Funds` and marking both the statement line and receipts cleared.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchUndepositedBatchRequest {
    pub line_id: String,
    /// Journal entry IDs (or AR payment IDs like `"PAY-1"` matching `"AR-REC-PAY-1"`) sitting in `1120`.
    pub receipt_journal_ids: Vec<String>,
    /// Optional override for Undeposited Funds account code (defaults to `"1120"`).
    #[serde(default = "default_undeposited_funds_account")]
    pub undeposited_funds_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_undeposited_funds_account() -> String {
    accounts::UNDEPOSITED_FUNDS.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndepositedBatchMatchResult {
    pub batch_id: String,
    pub line_id: String,
    pub bank_account_code: AccountCode,
    pub undeposited_funds_account: AccountCode,
    pub deposit_journal_id: String,
    pub matched_receipt_journal_ids: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_amount: Decimal,
    pub duplicate_posting_prevented: bool,
}

/// Matching mode for deterministic payee auto-categorization rules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayeeMatchKind {
    #[default]
    Contains,
    Regex,
}

fn default_true() -> bool {
    true
}

/// Persisted deterministic payee rule mapping statement payee text to a GL account and dimension tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksPayeeRule {
    pub rule_id: String,
    pub pattern: String,
    #[serde(default)]
    pub match_kind: PayeeMatchKind,
    pub target_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_code_filter: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    /// Higher priority rules match first; ties break deterministically by `rule_id` ascending.
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertPayeeRuleRequest {
    pub rule_id: String,
    pub pattern: String,
    #[serde(default)]
    pub match_kind: PayeeMatchKind,
    pub target_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_code_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Deterministic categorization proposal produced by [`suggest_statement_categorizations`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementCategorizationSuggestion {
    pub line_id: String,
    pub account_code: AccountCode,
    pub date: NaiveDate,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub rule_id: String,
    pub suggested_account: AccountCode,
    pub suggested_account_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_memo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_dimensions: Option<DimensionTags>,
    pub matched_pattern: String,
    pub match_kind: PayeeMatchKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankMatchRecord {
    pub line_id: String,
    pub account_code: AccountCode,
    pub journal_entry_id: String,
    pub created_new_journal: bool,
    pub duplicate_posting_prevented: bool,
    pub matched_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconcileStatusRequest {
    pub account_code: String,
    pub cutoff_date: NaiveDate,
    /// Optional explicit statement opening balance (defaults to latest imported statement header/balance).
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub statement_opening: Option<Decimal>,
    /// Optional explicit statement closing balance (defaults to latest imported statement header/balance).
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub statement_closing: Option<Decimal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteReconciliationRequest {
    #[serde(default)]
    pub utc_offset_minutes: Option<i16>,
    pub reconciliation_id: String,
    pub account_code: String,
    pub cutoff_date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub statement_opening: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub statement_closing: Decimal,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReopenReconciliationRequest {
    pub reconciliation_id: String,
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Book-side entry that has NOT yet cleared the bank statement as of the cutoff date (e.g. outstanding check).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutstandingBookItem {
    pub journal_entry_id: String,
    pub posting_date: NaiveDate,
    pub reference: String,
    pub memo: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub signed_impact: Decimal,
}

/// Account-level reconciliation report comparing independent bank statement balances against Books GL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconciliationReport {
    pub account_code: AccountCode,
    pub account_name: String,
    pub cutoff_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_opening: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_closing: Decimal,
    /// Natural books balance on this account as of `cutoff_date`.
    #[serde(with = "rust_decimal::serde::str")]
    pub books_balance: Decimal,
    /// Statement opening + sum of matched/cleared book entries through `cutoff_date`.
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    /// `books_balance - statement_closing` (e.g., `+$5.00` before recording the `$5.00` bank fee).
    #[serde(with = "rust_decimal::serde::str")]
    pub books_minus_statement: Decimal,
    /// `cleared_balance - statement_closing` (must be `0.00` to lock reconciliation).
    #[serde(with = "rust_decimal::serde::str")]
    pub reconciliation_difference: Decimal,
    pub unmatched_statement_lines: Vec<BankStatementLineView>,
    pub outstanding_book_items: Vec<OutstandingBookItem>,
    pub modified_cleared_warnings: Vec<String>,
    pub is_reconciled: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_reconciliation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementHeaderPayload {
    statement_id: String,
    account_code: AccountCode,
    period_start: Option<NaiveDate>,
    period_end: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    balance_as_of: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    opening_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    closing_balance: Decimal,
    #[serde(default)]
    opening_balance_inferred: bool,
    attachment_id: String,
    source_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementBalanceImportedPayload {
    statement_id: String,
    account_code: AccountCode,
    period_start: Option<NaiveDate>,
    period_end: Option<NaiveDate>,
    balance_as_of: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    inferred_opening_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    closing_balance: Decimal,
    attachment_id: String,
    source_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementLinePayload {
    line_id: String,
    dedup_key: String,
    account_code: AccountCode,
    date: NaiveDate,
    external_id: Option<String>,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    sign_convention: StatementSignConvention,
    pending: bool,
    removed: bool,
    replaces_pending_id: Option<String>,
    attachment_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check_number: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementMatchPayload {
    line_id: String,
    account_code: AccountCode,
    journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    matched_signed_impact: Decimal,
    created_new_journal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementUnmatchPayload {
    line_id: String,
    account_code: AccountCode,
    unmatched_journal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reversed_journal_id: Option<String>,
    reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndepositedBatchPayload {
    batch_id: String,
    line_id: String,
    bank_account_code: AccountCode,
    undeposited_funds_account: AccountCode,
    deposit_journal_id: String,
    receipt_journal_ids: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    total_amount: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReconciliationCompletedPayload {
    #[serde(default)]
    utc_offset_minutes: Option<i16>,
    #[serde(default)]
    prepared_by: Option<String>,
    #[serde(skip)]
    completed_on: Option<NaiveDate>,
    reconciliation_id: String,
    account_code: AccountCode,
    cutoff_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    statement_opening: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    statement_closing: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    cleared_balance: Decimal,
    cleared_journal_ids: Vec<String>,
}

/// Returns `true` if `acct` is a reconcilable bank, savings, credit card, operating LOC (`2310`),
/// or loan (`2500`) account.
pub fn is_account_reconcilable(acct: &BooksAccount) -> bool {
    if acct.role.is_reconcilable() {
        return true;
    }
    let code = acct.code.as_str();
    if matches!(
        code,
        accounts::CASH | accounts::CREDIT_CARD | accounts::OPERATING_LOC | accounts::LOANS_PAYABLE
    ) {
        return true;
    }
    if acct.account_type == AccountType::Asset {
        let low = acct.name.to_ascii_lowercase();
        if low.contains("checking") || low.contains("savings") || low.contains("bank") {
            return true;
        }
    }
    if acct.account_type == AccountType::Liability {
        let low = acct.name.to_ascii_lowercase();
        if low.contains("credit card")
            || low.contains("line of credit")
            || low.contains(" loc")
            || low.ends_with("loc")
            || low.contains("loan")
            || low.contains("note payable")
            || low.contains("mortgage")
            || low.contains("financing")
        {
            return true;
        }
    }
    false
}

/// Returns `true` when `acct` represents a liability financing account (Credit Card, Operating LOC, Loan)
/// whose natural GL balance is credit-positive.
fn is_liability_statement_account(acct: &BooksAccount) -> bool {
    matches!(
        acct.role,
        AccountRole::CreditCard | AccountRole::OperatingLoc | AccountRole::LoanPayable
    ) || acct.account_type == AccountType::Liability
        || matches!(
            acct.code.as_str(),
            accounts::CREDIT_CARD | accounts::OPERATING_LOC | accounts::LOANS_PAYABLE
        )
}

fn normalize_zero(d: Decimal) -> Decimal {
    if d.is_zero() { Decimal::ZERO } else { d }
}

/// Imports a bank, credit-card, LOC, or loan statement (CSV, OFX/QFX/QBO, JSON, or Plaid sandbox fixture).
/// Stores original evidence separately from GL postings, skips exact duplicates cleanly,
/// preserves two distinct identical-value charges on separate statement lines, handles pending-to-posted
/// updates & disappeared pending lines, normalizes Credit Card/LOC OFX signs automatically, and persists
/// OFX `<LEDGERBAL><BALAMT>` so reconciliation never falsely reports `missing_statement`.
pub fn import_statement(
    ws: &BooksWorkspace,
    req: ImportStatementRequest,
) -> ErpResult<StatementImportResult> {
    import_statement_with_options(ws, req.into())
}

/// Imports a statement with optional explicit `invert_signs` and `csv_column_map` overrides.
pub fn import_statement_with_options(
    ws: &BooksWorkspace,
    req: ImportStatementOptionsRequest,
) -> ErpResult<StatementImportResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.import")?;
    let catalog = load_accounts_catalog(ws)?;
    let acct = require_active_account(&catalog, &req.account_code)?;
    let is_liab_acct = is_liability_statement_account(&acct);

    let mode = match req.format {
        StatementFormat::PlaidSandboxFixture => {
            "sandbox_fixture (Plaid-shaped test feed)".to_string()
        }
        StatementFormat::Ofx => "live_local (OFX/QFX/QBO statement file)".to_string(),
        StatementFormat::Csv => "live_local (CSV statement file)".to_string(),
        StatementFormat::JsonLines => "live_local (JSON statement file)".to_string(),
    };

    let mut ofx_meta: Option<ParsedOfxStatement> = None;
    let mut csv_auto_invert_for_card = false;

    let (mut parsed_lines, raw_bytes, file_ext, mime) = if !req.lines.is_empty() {
        let json_bytes = serde_json::to_vec_pretty(&req.lines)?;
        (req.lines.clone(), json_bytes, "json", "application/json")
    } else if let Some(ref raw) = req.raw_content {
        let lines = match req.format {
            StatementFormat::Csv => {
                let parsed = parse_csv_statement_internal(raw, req.csv_column_map.as_ref())?;
                csv_auto_invert_for_card =
                    parsed.has_debit_credit_columns || parsed.detected_chase_cc_negative_sales;
                parsed.lines
            }
            StatementFormat::Ofx => {
                let parsed = parse_ofx_statement_full(raw)?;
                let lines = parsed.lines.clone();
                ofx_meta = Some(parsed);
                lines
            }
            StatementFormat::JsonLines => parse_json_statement(raw)?,
            StatementFormat::PlaidSandboxFixture => parse_plaid_sandbox_feed(raw)?,
        };
        let (ext, m) = match req.format {
            StatementFormat::Csv => ("csv", "text/csv"),
            StatementFormat::Ofx => ("ofx", "application/x-ofx"),
            StatementFormat::JsonLines | StatementFormat::PlaidSandboxFixture => {
                ("json", "application/json")
            }
        };
        (lines, raw.as_bytes().to_vec(), ext, m)
    } else {
        return Err(ErpError::Validation(
            "statement import requires either `raw_content` or non-empty `lines`".into(),
        ));
    };

    let detected_credit_card_ofx = ofx_meta.as_ref().is_some_and(|m| m.is_credit_card);

    let sign_conv = req.sign_convention.unwrap_or_else(|| {
        if is_liab_acct || detected_credit_card_ofx {
            StatementSignConvention::CreditCard
        } else {
            StatementSignConvention::BankChecking
        }
    });

    // Determine whether parsed transaction signs must be inverted into `sign_conv`:
    // - Explicit `req.invert_signs` always wins.
    // - Standard OFX/QFX/QBO Credit Card / Operating LOC / Loan files report charges/draws as
    //   NEGATIVE (`-74.20`) and payments/credits as POSITIVE (`+333.25`). When storing under
    //   `StatementSignConvention::CreditCard` (+charge increases liability, -payment decreases it),
    //   invert so `-74.20` becomes `+74.20` (posting Dr Expense +74.20 / Cr Credit Card +74.20).
    // - Same for Chase Ink CC CSV (`Type=Sale` with negative amount) and Capital One 2-column
    //   `Debit`/`Credit` CC CSV (`Credit - Debit` yields negative for purchases).
    let should_invert = match req.invert_signs {
        Some(explicit) => explicit,
        None => {
            if sign_conv == StatementSignConvention::CreditCard {
                match req.format {
                    StatementFormat::Ofx => detected_credit_card_ofx || is_liab_acct,
                    StatementFormat::Csv => is_liab_acct && csv_auto_invert_for_card,
                    _ => false,
                }
            } else {
                false
            }
        }
    };

    if should_invert {
        for line in &mut parsed_lines {
            line.amount = normalize_zero(-line.amount);
        }
    }

    let ccy = ws.currency();
    let ofx_ledger_balance = ofx_meta.as_ref().and_then(|m| m.ledger_balance).map(|bal| {
        let adjusted = if should_invert
            || (req.invert_signs.is_none()
                && req.format == StatementFormat::Ofx
                && (detected_credit_card_ofx || is_liab_acct))
        {
            -bal
        } else {
            bal
        };
        normalize_zero(round_ccy(adjusted, ccy))
    });
    let ofx_balance_as_of = ofx_meta.as_ref().and_then(|m| m.balance_as_of);
    let effective_period_start = req
        .period_start
        .or_else(|| ofx_meta.as_ref().and_then(|m| m.period_start));
    let effective_period_end = req
        .period_end
        .or_else(|| ofx_meta.as_ref().and_then(|m| m.period_end))
        .or(ofx_balance_as_of);
    let effective_closing = req
        .closing_balance
        .map(|v| round_ccy(v, ccy))
        .or(ofx_ledger_balance);

    let label = if req.source_label.trim().is_empty() {
        format!("{}-statement.{file_ext}", acct.code.as_str())
    } else {
        req.source_label.trim().to_string()
    };
    let attachment = ws.store_attachment(&label, mime, &raw_bytes)?;

    // Replay existing imported statement lines for this account to deduplicate & handle pending updates.
    let existing = load_statement_state(ws, &acct.code)?;
    let mut existing_by_dedup: BTreeMap<String, StatementLinePayload> = BTreeMap::new();
    let mut existing_by_ext: BTreeMap<String, StatementLinePayload> = BTreeMap::new();
    for line in existing.lines.values() {
        existing_by_dedup.insert(line.dedup_key.clone(), line.clone());
        if let Some(ref ext) = line.external_id {
            existing_by_ext.insert(ext.clone(), line.clone());
        }
    }

    let import_id = format!("IMP-{}", &uuid::Uuid::now_v7().to_string()[..12]);
    let mut batch = Vec::new();
    let stmt_id = req
        .statement_id
        .clone()
        .unwrap_or_else(|| format!("STMT-{}-{}", acct.code.as_str(), &attachment.sha256[..8]));

    // Persist explicit statement header metadata when BOTH opening and closing balances are provided.
    if let (Some(open), Some(close)) = (req.opening_balance, req.closing_balance) {
        let hdr = StatementHeaderPayload {
            statement_id: stmt_id.clone(),
            account_code: acct.code.clone(),
            period_start: effective_period_start,
            period_end: effective_period_end,
            balance_as_of: ofx_balance_as_of.or(effective_period_end),
            opening_balance: round_ccy(open, ccy),
            closing_balance: round_ccy(close, ccy),
            opening_balance_inferred: false,
            attachment_id: attachment.attachment_id.clone(),
            source_label: label.clone(),
        };
        if let Some(old) = existing
            .headers
            .iter()
            .find(|h| h.statement_id == stmt_id && !h.opening_balance_inferred)
        {
            if old.period_start != hdr.period_start
                || old.period_end != hdr.period_end
                || old.opening_balance != hdr.opening_balance
                || old.closing_balance != hdr.closing_balance
                || old.attachment_id != hdr.attachment_id
            {
                return Err(ErpError::Validation(format!(
                    "Statement '{stmt_id}' already exists with different content or balances"
                )));
            }
        } else {
            batch.push(EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_header",
                &stmt_id,
                "books.statement_header_recorded",
                serde_json::to_value(&hdr)?,
            ));
        }
    }

    // Persist OFX `<LEDGERBAL><BALAMT>` (and `<DTASOF>`/`<DTSTART>`/`<DTEND>`) in a dedicated
    // `books.statement_balance_imported` event so `reconciliation_status` automatically knows the
    // independent statement ending balance without falsely reporting `missing_statement`.
    if let Some(ofx_bal) = ofx_ledger_balance {
        let net_posted_impact: Decimal = parsed_lines
            .iter()
            .filter(|l| !l.pending && !l.removed)
            .map(|l| {
                expected_gl_impact(round_ccy(l.amount, ccy), sign_conv, acct.account_type)
            })
            .sum();
        let inferred_opening = req
            .opening_balance
            .map(|v| round_ccy(v, ccy))
            .unwrap_or_else(|| normalize_zero(round_ccy(ofx_bal - net_posted_impact, ccy)));
        let bal_payload = StatementBalanceImportedPayload {
            statement_id: stmt_id.clone(),
            account_code: acct.code.clone(),
            period_start: effective_period_start,
            period_end: effective_period_end,
            balance_as_of: ofx_balance_as_of.or(effective_period_end),
            inferred_opening_balance: inferred_opening,
            closing_balance: ofx_bal,
            attachment_id: attachment.attachment_id.clone(),
            source_label: label.clone(),
        };
        let already_recorded = existing.imported_balances.iter().any(|b| {
            b.statement_id == bal_payload.statement_id
                && b.closing_balance == bal_payload.closing_balance
                && b.period_start == bal_payload.period_start
                && b.period_end == bal_payload.period_end
                && b.balance_as_of == bal_payload.balance_as_of
                && b.attachment_id == bal_payload.attachment_id
        });
        if !already_recorded {
            batch.push(EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_balance",
                &stmt_id,
                "books.statement_balance_imported",
                serde_json::to_value(&bal_payload)?,
            ));
        }
    }

    // Track per-file occurrence index for identical (date, desc, amount) lines WITHOUT external IDs
    // so TWO genuine identical charges in one statement both import cleanly, while re-importing
    // the exact same file (or overlapping file with those same 2 charges) skips both cleanly!
    let mut per_file_occ: BTreeMap<(NaiveDate, String, String), usize> = BTreeMap::new();
    let mut imported_count = 0usize;
    let mut duplicate_skipped_count = 0usize;
    let mut updated_pending_count = 0usize;
    let mut removed_pending_count = 0usize;
    let mut line_ids = Vec::new();

    for raw_line in parsed_lines {
        let amt = normalize_zero(round_ccy(raw_line.amount, ccy));
        let norm_desc = raw_line.description.trim().to_string();
        let ext_opt = raw_line
            .external_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let chk_opt = raw_line
            .check_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        // Case 1: Disappeared pending item removal notice.
        if raw_line.removed {
            if let Some(ref ext) = ext_opt
                && let Some(prev) = existing_by_ext.get(ext)
                && prev.pending
                && !prev.removed
            {
                let mut updated = prev.clone();
                updated.removed = true;
                batch.push(EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_statement_line",
                    &updated.line_id,
                    "books.statement_line_updated",
                    serde_json::to_value(&updated)?,
                ));
                removed_pending_count += 1;
                line_ids.push(updated.line_id);
            }
            continue;
        }

        // Case 2: Posted line replacing a prior pending authorization (e.g. restaurant tip or final capture).
        if let Some(ref pend_ext) = raw_line.replaces_pending_id
            && let Some(prev) = existing_by_ext.get(pend_ext.trim())
        {
            let mut updated = prev.clone();
            updated.date = raw_line.date;
            updated.amount = amt;
            updated.description = norm_desc.clone();
            updated.pending = raw_line.pending;
            if let Some(new_ext) = ext_opt.clone() {
                updated.external_id = Some(new_ext);
            }
            if chk_opt.is_some() {
                updated.check_number = chk_opt.clone();
            }
            updated.attachment_id = attachment.attachment_id.clone();
            batch.push(EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_line",
                &updated.line_id,
                "books.statement_line_updated",
                serde_json::to_value(&updated)?,
            ));
            updated_pending_count += 1;
            line_ids.push(updated.line_id);
            continue;
        }

        // Compute deterministic dedup key:
        // - If external_id is present, key strictly on (account, external_id)
        // - Otherwise, key on (account, date, description, amount, per-file occurrence #k)
        //   so 2 identical charges on the same day in one statement get occ #1 and occ #2 (BOTH kept!),
        //   and importing the same statement again computes the exact same #1 and #2 (BOTH skipped!).
        let dedup_key = if let Some(ref ext) = ext_opt {
            format!("ext|{}|{}", acct.code.as_str(), ext)
        } else {
            let occ_key = (raw_line.date, norm_desc.to_ascii_lowercase(), fmt_money_2(amt));
            let occ = per_file_occ.entry(occ_key).or_insert(0);
            *occ += 1;
            format!(
                "row|{}|{}|{}|{}|{}",
                acct.code.as_str(),
                raw_line.date,
                norm_desc.to_ascii_lowercase(),
                fmt_money_2(amt),
                *occ
            )
        };

        if let Some(prev) = existing_by_dedup.get(&dedup_key) {
            // Check if a pending transaction with the same external_id settled/changed amount or date.
            if prev.pending && (!raw_line.pending || prev.amount != amt || prev.date != raw_line.date) {
                let mut updated = prev.clone();
                updated.date = raw_line.date;
                updated.amount = amt;
                updated.description = norm_desc;
                updated.pending = raw_line.pending;
                if chk_opt.is_some() {
                    updated.check_number = chk_opt;
                }
                updated.attachment_id = attachment.attachment_id.clone();
                batch.push(EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_statement_line",
                    &updated.line_id,
                    "books.statement_line_updated",
                    serde_json::to_value(&updated)?,
                ));
                updated_pending_count += 1;
                line_ids.push(updated.line_id);
            } else {
                duplicate_skipped_count += 1;
                line_ids.push(prev.line_id.clone());
            }
            continue;
        }

        let line_id = format!(
            "STL-{}-{}",
            acct.code.as_str(),
            &crate::vault::sha256_hex(dedup_key.as_bytes())[..12]
        );
        let payload = StatementLinePayload {
            line_id: line_id.clone(),
            dedup_key: dedup_key.clone(),
            account_code: acct.code.clone(),
            date: raw_line.date,
            external_id: ext_opt.clone(),
            description: norm_desc,
            amount: amt,
            sign_convention: sign_conv,
            pending: raw_line.pending,
            removed: false,
            replaces_pending_id: raw_line.replaces_pending_id,
            attachment_id: attachment.attachment_id.clone(),
            check_number: chk_opt,
        };
        existing_by_dedup.insert(dedup_key, payload.clone());
        if let Some(ext) = ext_opt {
            existing_by_ext.insert(ext, payload.clone());
        }
        batch.push(
            EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_line",
                &line_id,
                "books.statement_line_imported",
                serde_json::to_value(&payload)?,
            )
            .with_occurred_at(date_to_utc(raw_line.date)),
        );
        imported_count += 1;
        line_ids.push(line_id);
    }

    if !batch.is_empty() {
        ws.store().append(&batch)?;
    }

    Ok(StatementImportResult {
        import_id,
        account_code: acct.code,
        attachment_id: attachment.attachment_id,
        mode,
        imported_count,
        duplicate_skipped_count,
        updated_pending_count,
        removed_pending_count,
        line_ids,
        statement_balance: effective_closing,
        balance_as_of: ofx_balance_as_of.or(effective_period_end),
        period_start: effective_period_start,
        period_end: effective_period_end,
        detected_credit_card_ofx,
        signs_inverted: should_invert,
    })
}

/// Lists all statement lines for an account with live match status and suggested GL match candidates.
pub fn list_statement_lines(
    ws: &BooksWorkspace,
    account_code: &str,
) -> ErpResult<Vec<BankStatementLineView>> {
    let code = AccountCode::from(account_code.trim());
    let state = load_statement_state(ws, &code)?;
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{account_code}' not found")))?;

    let gl_entries = load_account_gl_entries(ws, &code, acct.account_type)?;
    let reversed_ids = find_reversed_journal_ids(ws, NaiveDate::MAX)?;
    let matched_je_set: BTreeSet<_> = state
        .matches
        .values()
        .map(|m| m.journal_entry_id.clone())
        .chain(
            load_paper_reconcile_state(ws, &code, NaiveDate::MAX)?
                .completed
                .into_iter()
                .flat_map(|p| p.cleared_entry_ids),
        )
        .collect();

    let mut out = Vec::new();
    for line in state.lines.values() {
        let matched = state.matches.get(&line.line_id);
        let status = if line.removed {
            "removed".to_string()
        } else if matched.is_some() {
            "matched".to_string()
        } else if line.pending {
            "pending".to_string()
        } else {
            "unmatched".to_string()
        };

        let mut candidates = Vec::new();
        if matched.is_none() && !line.removed && !line.pending {
            let expected_impact =
                expected_gl_impact(line.amount, line.sign_convention, acct.account_type);
            for g in &gl_entries {
                if matched_je_set.contains(&g.journal_entry_id)
                    || is_opening_gl_movement(g)
                    || reversed_ids.contains(&g.journal_entry_id)
                    || g.reverses_entry_id.is_some()
                {
                    continue;
                }
                if g.signed_impact == expected_impact {
                    let day_diff = (line.date - g.posting_date).num_days().abs();
                    let check_num_match = line.check_number.as_deref().is_some_and(|chk| {
                        let c = chk.trim().trim_start_matches('0');
                        !c.is_empty()
                            && (g.reference.eq_ignore_ascii_case(chk.trim())
                                || g.reference.eq_ignore_ascii_case(&format!("CHK-{}", chk.trim()))
                                || g.reference.eq_ignore_ascii_case(&format!("CHK-{c}"))
                                || g.memo.contains(chk.trim()))
                    });
                    let confidence = if check_num_match || day_diff == 0 {
                        "exact"
                    } else if day_diff <= 7 {
                        "high"
                    } else {
                        "low"
                    };
                    let reason = if check_num_match {
                        "Same check number and amount".into()
                    } else if day_diff == 0 {
                        "Same day and amount".into()
                    } else {
                        format!(
                            "Same amount, {day_diff} day{} apart",
                            if day_diff == 1 { "" } else { "s" }
                        )
                    };
                    candidates.push(MatchCandidate {
                        journal_entry_id: g.journal_entry_id.clone(),
                        posting_date: g.posting_date,
                        reference: g.reference.clone(),
                        memo: g.memo.clone(),
                        signed_account_impact: g.signed_impact,
                        confidence: confidence.into(),
                        reason,
                    });
                }
            }
            candidates.sort_by_key(|c| {
                (
                    c.confidence != "exact",
                    (line.date - c.posting_date).num_days().abs(),
                )
            });
        }

        out.push(BankStatementLineView {
            line_id: line.line_id.clone(),
            account_code: line.account_code.clone(),
            date: line.date,
            external_id: line.external_id.clone(),
            description: line.description.clone(),
            amount: line.amount,
            sign_convention: line.sign_convention,
            pending: line.pending,
            removed: line.removed,
            status,
            matched_journal_id: matched.map(|m| m.journal_entry_id.clone()),
            source_attachment_id: Some(line.attachment_id.clone()),
            suggested_matches: candidates,
            check_number: line.check_number.clone(),
        });
    }
    out.sort_by(|a, b| a.date.cmp(&b.date).then(a.line_id.cmp(&b.line_id)));
    Ok(out)
}

/// Links a statement line to an existing posted journal entry without creating any duplicate posting.
pub fn match_statement_line(
    ws: &BooksWorkspace,
    req: MatchLineRequest,
) -> ErpResult<BankMatchRecord> {
    let line_id = req.line_id.trim().to_string();
    let expected_ver = current_aggregate_version(ws, "books_statement_match", &line_id)?;
    let (record, event) = prepare_statement_match(ws, req, None)?;
    if let Some(event) = event {
        ws.store().append_expected(
            "books_statement_match",
            &record.line_id,
            expected_ver,
            &[event],
        )?;
    }
    Ok(record)
}

pub(crate) fn prepare_statement_match(
    ws: &BooksWorkspace,
    req: MatchLineRequest,
    pending: Option<JournalEntry>,
) -> ErpResult<(BankMatchRecord, Option<EventEnvelope>)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.match")?;
    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed {
        return Err(ErpError::Validation(format!(
            "cannot match removed pending line '{}'",
            line.line_id
        )));
    }
    if line.pending {
        return Err(ErpError::Validation(format!(
            "cannot match pending authorization '{}'; wait for posted settlement",
            line.line_id
        )));
    }

    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        if prev.journal_entry_id == req.journal_entry_id.trim() {
            return Ok((
                BankMatchRecord {
                    line_id: line.line_id,
                    account_code: line.account_code,
                    journal_entry_id: prev.journal_entry_id.clone(),
                    created_new_journal: prev.created_new_journal,
                    duplicate_posting_prevented: true,
                    matched_at: chrono::Utc::now(),
                },
                None,
            ));
        }
        return Err(ErpError::Validation(format!(
            "statement line '{}' is already matched to journal '{}'",
            line.line_id, prev.journal_entry_id
        )));
    }

    // Prevent matching two distinct statement lines to the exact same journal entry on this account.
    if let Some((other_line, _)) = state
        .matches
        .iter()
        .find(|(_, m)| m.journal_entry_id == req.journal_entry_id.trim())
    {
        return Err(ErpError::Validation(format!(
            "journal '{}' is already matched to statement line '{}' on account '{}'",
            req.journal_entry_id,
            other_line,
            line.account_code.as_str()
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog.get(&line.account_code).ok_or_else(|| {
        ErpError::NotFound(format!("account '{}' not found", line.account_code.as_str()))
    })?;
    let creating = pending.is_some();
    let je = match pending {
        Some(entry) => account_movement(entry, &line.account_code, acct.account_type),
        None => load_account_gl_entries(ws, &line.account_code, acct.account_type)?
            .into_iter()
            .find(|g| g.journal_entry_id == req.journal_entry_id.trim()),
    }
    .ok_or_else(|| {
        ErpError::NotFound(format!(
            "journal entry '{}' touching account '{}' not found",
            req.journal_entry_id,
            line.account_code.as_str()
        ))
    })?;

    let expected = expected_gl_impact(line.amount, line.sign_convention, acct.account_type);
    if je.signed_impact != expected {
        return Err(ErpError::Validation(format!(
            "The bank shows {}. Choose an entry for that amount instead of {}.",
            fmt_money_2(expected),
            fmt_money_2(je.signed_impact)
        )));
    }
    if !creating
        && (is_opening_gl_movement(&je)
            || je.reverses_entry_id.is_some()
            || find_reversed_journal_ids(ws, NaiveDate::MAX)?.contains(&je.journal_entry_id))
    {
        return Err(ErpError::Validation(
            "Choose a posted payment or deposit.".into(),
        ));
    }
    if !creating {
        require_open_item(ws, &line.account_code, &je.journal_entry_id)?;
    }

    let payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: je.journal_entry_id.clone(),
        matched_signed_impact: je.signed_impact,
        created_new_journal: creating,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_matched",
        serde_json::to_value(&payload)?,
    );
    let now = ev.recorded_at;

    Ok((
        BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: je.journal_entry_id,
            created_new_journal: creating,
            duplicate_posting_prevented: !creating,
            matched_at: now,
        },
        Some(ev),
    ))
}

/// Cleanly unmatches a previously matched statement line so categorization or match typos can be
/// corrected without mutating historical events. Optionally posts a balanced append-only reversal
/// for journals auto-created from that statement line.
pub fn unmatch_statement_line(
    ws: &BooksWorkspace,
    req: UnmatchLineRequest,
) -> ErpResult<UnmatchLineResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.unmatch")?;
    let line_id = req.line_id.trim();
    let line = find_statement_line_any_account(ws, line_id)?;
    let state = load_statement_state(ws, &line.account_code)?;

    let prev_match = state.matches.get(&line.line_id).ok_or_else(|| {
        ErpError::Validation(format!(
            "statement line '{}' is not currently matched",
            line.line_id
        ))
    })?;

    require_open_item(ws, &line.account_code, &prev_match.journal_entry_id)?;
    if let Some(rec) = state
        .active_reconciliations
        .values()
        .filter(|r| r.cleared_journal_ids.contains(&prev_match.journal_entry_id))
        .min_by_key(|r| r.cutoff_date)
    {
        return Err(ErpError::Validation(format!(
            "Reopen the statement ending {} before unmatching {}.",
            rec.cutoff_date, line.description
        )));
    }

    let reason = if req.reason.trim().is_empty() {
        format!("Unmatched statement line {}", line.line_id)
    } else {
        req.reason.trim().to_string()
    };

    let mut reversed_journal_id = None;
    if req.reverse_created_journal {
        if !prev_match.created_new_journal {
            return Err(ErpError::Validation(format!(
                "journal '{}' was not auto-created from statement line '{}'; unmatch without reversal or reverse it in its owning workflow",
                prev_match.journal_entry_id, line.line_id
            )));
        }
        let already_reversed = find_reversed_journal_ids(ws, NaiveDate::MAX)?;
        if !already_reversed.contains(&prev_match.journal_entry_id) {
            let orig = find_existing_journal(ws, &prev_match.journal_entry_id)?.ok_or_else(|| {
                ErpError::NotFound(format!(
                    "journal '{}' not found for reversal",
                    prev_match.journal_entry_id
                ))
            })?;
            let rev_date = req.reversal_date.unwrap_or(orig.entry.posting_date);
            let engine = build_finance_engine(ws)?;
            let rev = engine.reverse_journal_for_company_with_reason(
                ws.store(),
                &actor,
                ws.company(),
                &prev_match.journal_entry_id,
                rev_date,
                Some(&reason),
            )?;
            reversed_journal_id = Some(rev.entry.id);
        } else {
            reversed_journal_id = Some(format!("REV-{}", prev_match.journal_entry_id));
        }
    }

    let expected_ver = current_aggregate_version(ws, "books_statement_match", &line.line_id)?;
    let unmatch_payload = StatementUnmatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        unmatched_journal_id: prev_match.journal_entry_id.clone(),
        reversed_journal_id: reversed_journal_id.clone(),
        reason: reason.clone(),
    };
    let mut events = vec![EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_unmatched",
        serde_json::to_value(&unmatch_payload)?,
    )];

    // If this statement line was matched via an Undeposited Funds batch, also release those receipts.
    if let Some(batch) = load_active_undeposited_batches(ws)?
        .into_values()
        .find(|b| b.line_id == line.line_id)
    {
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_undeposited_batch",
            &batch.batch_id,
            "books.undeposited_batch_unmatched",
            serde_json::json!({
                "batch_id": batch.batch_id,
                "line_id": line.line_id,
                "reason": reason,
            }),
        ));
    }

    ws.store().append_expected(
        "books_statement_match",
        &line.line_id,
        expected_ver,
        &events,
    )?;

    Ok(UnmatchLineResult {
        line_id: line.line_id,
        account_code: line.account_code,
        unmatched_journal_id: prev_match.journal_entry_id.clone(),
        reversed_journal_id,
        status: "unmatched".to_string(),
    })
}

/// Posts a new GL entry from an unmatched bank/card/LOC line (e.g., `$5.00` Bank Service Fee ->
/// `Dr 6210 / Cr 1100`, or Chase Ink `$74.20` diesel purchase -> `Dr 6400 / Cr 2050`)
/// and immediately links the statement line as matched evidence. Idempotent by `line_id`.
pub fn create_and_match_from_statement(
    ws: &BooksWorkspace,
    req: CreateFromLineRequest,
) -> ErpResult<BankMatchRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.create_and_match")?;
    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed || line.pending {
        return Err(ErpError::Validation(format!(
            "cannot post from pending or removed statement line '{}'",
            line.line_id
        )));
    }
    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        return Ok(BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: prev.journal_entry_id.clone(),
            created_new_journal: prev.created_new_journal,
            duplicate_posting_prevented: true,
            matched_at: chrono::Utc::now(),
        });
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, line.account_code.as_str())?;
    let cat_acct = require_active_account(&catalog, &req.category_account)?;
    let ccy = ws.currency();
    let abs_amt = line.amount.abs();
    if abs_amt <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "statement line amount must be non-zero".into(),
        ));
    }

    let gl_impact = expected_gl_impact(line.amount, line.sign_convention, bank_acct.account_type);
    // For Asset (Bank): positive impact = Debit bank / Credit category; negative = Credit bank / Debit category.
    // For Liability (Card/LOC/Loan): positive impact (purchase/draw increases liability) = Credit liability / Debit category;
    // negative impact (payment/refund decreases liability) = Debit liability / Credit category.
    let bank_is_debit = match bank_acct.account_type {
        AccountType::Asset => gl_impact > Decimal::ZERO,
        AccountType::Liability => gl_impact < Decimal::ZERO,
        _ => gl_impact > Decimal::ZERO,
    };
    let memo = if req.memo.trim().is_empty() {
        format!(
            "{} (from statement {})",
            line.description,
            line.external_id.as_deref().unwrap_or(&line.line_id)
        )
    } else {
        req.memo.trim().to_string()
    };

    let je_id = next_available_statement_je_id(ws, &format!("STMT-POST-{}", line.line_id))?;
    let je_lines = if bank_is_debit {
        vec![
            JournalLine::debit(bank_acct.code.clone(), abs_amt, ccy, memo.clone()),
            JournalLine::credit(cat_acct.code.clone(), abs_amt, ccy, memo),
        ]
    } else {
        vec![
            JournalLine::debit(cat_acct.code.clone(), abs_amt, ccy, memo.clone()),
            JournalLine::credit(bank_acct.code.clone(), abs_amt, ccy, memo),
        ]
    };

    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: line.date,
        document_date: line.date,
        period: FiscalPeriod::from_date(line.date),
        reference: line
            .external_id
            .clone()
            .unwrap_or_else(|| line.line_id.clone()),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let match_payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: posted.entry.id.clone(),
        matched_signed_impact: gl_impact,
        created_new_journal: true,
    };
    let match_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_matched",
        serde_json::to_value(&match_payload)?,
    );
    let now = match_ev.recorded_at;
    let match_ver = current_aggregate_version(ws, "books_statement_match", &line.line_id)?;
    ws.store().append_expected_all(
        &[
            ("journal", &je_id, 0),
            ("books_statement_match", &line.line_id, match_ver),
        ],
        &[je_ev, match_ev],
    )?;

    Ok(BankMatchRecord {
        line_id: line.line_id,
        account_code: line.account_code,
        journal_entry_id: posted.entry.id,
        created_new_journal: true,
        duplicate_posting_prevented: false,
        matched_at: now,
    })
}

/// Posts a multi-line split GL entry across ANY account types (Assets `1500`, Liabilities `2310`/`2500`,
/// Equity `3300`, Revenue `4xxx`, Expense `5xxx`/`6xxx`) directly from an unmatched statement line,
/// attaching analytical [`DimensionTags`] per split line, and marks the statement line matched atomically.
pub fn create_split_and_match_from_statement(
    ws: &BooksWorkspace,
    req: CreateSplitFromLineRequest,
) -> ErpResult<BankMatchRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.create_split_and_match")?;
    if req.splits.is_empty() {
        return Err(ErpError::Validation(
            "split categorization requires at least one split line".into(),
        ));
    }
    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed || line.pending {
        return Err(ErpError::Validation(format!(
            "cannot post split from pending or removed statement line '{}'",
            line.line_id
        )));
    }
    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        return Ok(BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: prev.journal_entry_id.clone(),
            created_new_journal: prev.created_new_journal,
            duplicate_posting_prevented: true,
            matched_at: chrono::Utc::now(),
        });
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, line.account_code.as_str())?;
    let ccy = ws.currency();
    let abs_amt = line.amount.abs();
    if abs_amt <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "statement line amount must be non-zero".into(),
        ));
    }

    let gl_impact = expected_gl_impact(line.amount, line.sign_convention, bank_acct.account_type);
    let bank_is_debit = match bank_acct.account_type {
        AccountType::Asset => gl_impact > Decimal::ZERO,
        AccountType::Liability => gl_impact < Decimal::ZERO,
        _ => gl_impact > Decimal::ZERO,
    };

    let base_memo = if req.memo.trim().is_empty() {
        format!(
            "{} (split from statement {})",
            line.description,
            line.external_id.as_deref().unwrap_or(&line.line_id)
        )
    } else {
        req.memo.trim().to_string()
    };

    let mut split_sum = Decimal::ZERO;
    let mut je_lines = Vec::with_capacity(req.splits.len() + 1);

    // Bank / card / LOC leg
    je_lines.push(if bank_is_debit {
        JournalLine::debit(bank_acct.code.clone(), abs_amt, ccy, base_memo.clone())
    } else {
        JournalLine::credit(bank_acct.code.clone(), abs_amt, ccy, base_memo.clone())
    });

    for (idx, sp) in req.splits.iter().enumerate() {
        let acct = require_active_account(&catalog, &sp.account_code)?;
        if acct.code == bank_acct.code {
            return Err(ErpError::Validation(format!(
                "split line {} cannot reference the same bank/card account '{}'",
                idx + 1,
                bank_acct.code.as_str()
            )));
        }
        let amt = round_ccy(sp.amount, ccy);
        if amt.is_zero() {
            return Err(ErpError::Validation(format!(
                "split line {} amount must be non-zero",
                idx + 1
            )));
        }
        split_sum += amt;
        let line_memo = if sp.memo.trim().is_empty() {
            format!("{base_memo} — {}", acct.name)
        } else {
            sp.memo.trim().to_string()
        };
        // Normal positive split opposes the bank leg; negative contra-split (e.g. drying/fee deduction
        // inside a net deposit) sits on the same side as the bank leg so debits == credits exactly.
        let split_is_debit = if bank_is_debit {
            amt < Decimal::ZERO
        } else {
            amt > Decimal::ZERO
        };
        let mut jl = if split_is_debit {
            JournalLine::debit(acct.code, amt.abs(), ccy, line_memo)
        } else {
            JournalLine::credit(acct.code, amt.abs(), ccy, line_memo)
        };
        if let Some(ref dims) = sp.dimensions
            && !dims.is_empty()
        {
            jl = jl.with_dimensions(dims.clone());
        }
        je_lines.push(jl);
    }

    if split_sum != abs_amt {
        return Err(ErpError::Validation(format!(
            "split lines sum to {} which does not match statement line amount {}",
            fmt_money_2(split_sum),
            fmt_money_2(abs_amt)
        )));
    }

    let je_id = next_available_statement_je_id(ws, &format!("STMT-SPLIT-{}", line.line_id))?;
    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: line.date,
        document_date: line.date,
        period: FiscalPeriod::from_date(line.date),
        reference: line
            .external_id
            .clone()
            .unwrap_or_else(|| line.line_id.clone()),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let match_payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: posted.entry.id.clone(),
        matched_signed_impact: gl_impact,
        created_new_journal: true,
    };
    let match_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_matched",
        serde_json::to_value(&match_payload)?,
    );
    let now = match_ev.recorded_at;
    let match_ver = current_aggregate_version(ws, "books_statement_match", &line.line_id)?;
    ws.store().append_expected_all(
        &[
            ("journal", &je_id, 0),
            ("books_statement_match", &line.line_id, match_ver),
        ],
        &[je_ev, match_ev],
    )?;

    Ok(BankMatchRecord {
        line_id: line.line_id,
        account_code: line.account_code,
        journal_entry_id: posted.entry.id,
        created_new_journal: true,
        duplicate_posting_prevented: false,
        matched_at: now,
    })
}

/// Lists all open (undeposited, unreversed) receipts currently sitting in `1120 Undeposited Funds`
/// (or a custom undeposited funds account).
pub fn list_undeposited_receipts(
    ws: &BooksWorkspace,
    undeposited_account: Option<&str>,
) -> ErpResult<Vec<UndepositedReceiptView>> {
    let uf_code = AccountCode::from(
        undeposited_account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(accounts::UNDEPOSITED_FUNDS),
    );
    let gl_entries = load_account_gl_entries(ws, &uf_code, AccountType::Asset)?;
    let reversed = find_reversed_journal_ids(ws, NaiveDate::MAX)?;
    let active_batches = load_active_undeposited_batches(ws)?;
    let cleared_receipt_ids: BTreeSet<String> = active_batches
        .values()
        .flat_map(|b| b.receipt_journal_ids.iter().cloned())
        .collect();

    let mut out = Vec::new();
    for g in gl_entries {
        if g.signed_impact <= Decimal::ZERO {
            continue;
        }
        if reversed.contains(&g.journal_entry_id) || g.reverses_entry_id.is_some() {
            continue;
        }
        if cleared_receipt_ids.contains(&g.journal_entry_id) {
            continue;
        }
        out.push(UndepositedReceiptView {
            journal_entry_id: g.journal_entry_id,
            posting_date: g.posting_date,
            reference: g.reference,
            memo: g.memo,
            undeposited_account: uf_code.clone(),
            amount: g.signed_impact,
        });
    }
    out.sort_by(|a, b| {
        a.posting_date
            .cmp(&b.posting_date)
            .then(a.journal_entry_id.cmp(&b.journal_entry_id))
    });
    Ok(out)
}

/// Matches ONE bank deposit statement line (e.g. `$195.00` mobile check deposit) against N receipts
/// sitting in `1120 Undeposited Funds` (e.g. 3 × `$65.00` checks), posting `Dr Bank / Cr 1120`
/// and marking the statement line & receipts cleared in one atomic commit.
pub fn match_undeposited_batch(
    ws: &BooksWorkspace,
    req: MatchUndepositedBatchRequest,
) -> ErpResult<UndepositedBatchMatchResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.match_undeposited_batch")?;
    if req.receipt_journal_ids.is_empty() {
        return Err(ErpError::Validation(
            "match_undeposited_batch requires at least one receipt_journal_id".into(),
        ));
    }

    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed || line.pending {
        return Err(ErpError::Validation(format!(
            "cannot batch-match pending or removed statement line '{}'",
            line.line_id
        )));
    }

    let active_batches = load_active_undeposited_batches(ws)?;
    if let Some(prev_batch) = active_batches.values().find(|b| b.line_id == line.line_id) {
        return Ok(UndepositedBatchMatchResult {
            batch_id: prev_batch.batch_id.clone(),
            line_id: prev_batch.line_id.clone(),
            bank_account_code: prev_batch.bank_account_code.clone(),
            undeposited_funds_account: prev_batch.undeposited_funds_account.clone(),
            deposit_journal_id: prev_batch.deposit_journal_id.clone(),
            matched_receipt_journal_ids: prev_batch.receipt_journal_ids.clone(),
            total_amount: prev_batch.total_amount,
            duplicate_posting_prevented: true,
        });
    }

    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        return Err(ErpError::Validation(format!(
            "statement line '{}' is already matched to journal '{}'",
            line.line_id, prev.journal_entry_id
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, line.account_code.as_str())?;
    if bank_acct.account_type != AccountType::Asset {
        return Err(ErpError::Validation(format!(
            "undeposited funds batch deposit requires an Asset bank account, got '{}' ({:?})",
            bank_acct.code.as_str(),
            bank_acct.account_type
        )));
    }
    let uf_acct = require_active_account(&catalog, &req.undeposited_funds_account)?;
    if uf_acct.code == bank_acct.code {
        return Err(ErpError::Validation(
            "bank account and undeposited funds account must differ".into(),
        ));
    }

    let expected_deposit = expected_gl_impact(line.amount, line.sign_convention, bank_acct.account_type);
    if expected_deposit <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "statement line '{}' must be a positive bank deposit to match undeposited receipts (got {})",
            line.line_id, expected_deposit
        )));
    }

    let open_receipts = list_undeposited_receipts(ws, Some(uf_acct.code.as_str()))?;
    let mut resolved_ids = Vec::with_capacity(req.receipt_journal_ids.len());
    let mut seen_resolved = BTreeSet::new();
    let mut receipt_total = Decimal::ZERO;

    for raw_id in &req.receipt_journal_ids {
        let needle = raw_id.trim();
        if needle.is_empty() {
            return Err(ErpError::Validation(
                "receipt_journal_ids cannot contain empty entries".into(),
            ));
        }
        let ar_alias = format!("AR-REC-{needle}");
        let found = open_receipts
            .iter()
            .find(|r| {
                r.journal_entry_id == needle
                    || r.journal_entry_id == ar_alias
                    || r.reference == needle
            })
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open undeposited receipt '{}' not found in account '{}'",
                    needle,
                    uf_acct.code.as_str()
                ))
            })?;
        if !seen_resolved.insert(found.journal_entry_id.clone()) {
            return Err(ErpError::Validation(format!(
                "duplicate receipt '{}' in undeposited batch match",
                found.journal_entry_id
            )));
        }
        receipt_total += found.amount;
        resolved_ids.push(found.journal_entry_id.clone());
    }

    let ccy = ws.currency();
    let receipt_total = round_ccy(receipt_total, ccy);
    if receipt_total != expected_deposit {
        return Err(ErpError::Validation(format!(
            "selected {} undeposited receipts total {} which does not equal bank deposit {}",
            resolved_ids.len(),
            fmt_money_2(receipt_total),
            fmt_money_2(expected_deposit)
        )));
    }

    let batch_id = format!(
        "UFB-{}-{}",
        line.line_id,
        &crate::vault::sha256_hex(resolved_ids.join("|").as_bytes())[..8]
    );
    let je_id = next_available_statement_je_id(ws, &format!("DEP-BATCH-{}", line.line_id))?;
    let memo = if req.memo.trim().is_empty() {
        format!(
            "Batch deposit of {} receipts ({}) — {}",
            resolved_ids.len(),
            resolved_ids.join(", "),
            line.description
        )
    } else {
        req.memo.trim().to_string()
    };

    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: line.date,
        document_date: line.date,
        period: FiscalPeriod::from_date(line.date),
        reference: line
            .external_id
            .clone()
            .unwrap_or_else(|| batch_id.clone()),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(bank_acct.code.clone(), expected_deposit, ccy, memo.clone()),
            JournalLine::credit(uf_acct.code.clone(), expected_deposit, ccy, memo),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let match_payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: posted.entry.id.clone(),
        matched_signed_impact: expected_deposit,
        created_new_journal: true,
    };
    let match_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_matched",
        serde_json::to_value(&match_payload)?,
    );

    let batch_payload = UndepositedBatchPayload {
        batch_id: batch_id.clone(),
        line_id: line.line_id.clone(),
        bank_account_code: bank_acct.code.clone(),
        undeposited_funds_account: uf_acct.code.clone(),
        deposit_journal_id: posted.entry.id.clone(),
        receipt_journal_ids: resolved_ids.clone(),
        total_amount: expected_deposit,
    };
    let batch_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_undeposited_batch",
        &batch_id,
        "books.undeposited_batch_matched",
        serde_json::to_value(&batch_payload)?,
    )
    .with_occurred_at(date_to_utc(line.date));

    let match_ver = current_aggregate_version(ws, "books_statement_match", &line.line_id)?;
    let batch_ver = current_aggregate_version(ws, "books_undeposited_batch", &batch_id)?;
    ws.store().append_expected_all(
        &[
            ("journal", &je_id, 0),
            ("books_statement_match", &line.line_id, match_ver),
            ("books_undeposited_batch", &batch_id, batch_ver),
        ],
        &[je_ev, match_ev, batch_ev],
    )?;

    Ok(UndepositedBatchMatchResult {
        batch_id,
        line_id: line.line_id,
        bank_account_code: bank_acct.code,
        undeposited_funds_account: uf_acct.code,
        deposit_journal_id: posted.entry.id,
        matched_receipt_journal_ids: resolved_ids,
        total_amount: expected_deposit,
        duplicate_posting_prevented: false,
    })
}

/// Creates or updates a deterministic payee auto-categorization rule (substring or regex) mapping
/// statement payee descriptions to a GL account and optional [`DimensionTags`].
pub fn upsert_payee_rule(
    ws: &BooksWorkspace,
    req: UpsertPayeeRuleRequest,
) -> ErpResult<BooksPayeeRule> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payee_rules.upsert")?;
    let rule_id = req.rule_id.trim();
    let pattern = req.pattern.trim();
    if rule_id.is_empty() || pattern.is_empty() {
        return Err(ErpError::Validation(
            "rule_id and pattern must not be empty".into(),
        ));
    }
    let catalog = load_accounts_catalog(ws)?;
    let target_acct = require_active_account(&catalog, &req.target_account)?;
    let account_filter = match req
        .account_code_filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => Some(require_active_account(&catalog, c)?.code),
        None => None,
    };

    if req.match_kind == PayeeMatchKind::Regex {
        RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map_err(|e| ErpError::Validation(format!("invalid payee rule regex '{pattern}': {e}")))?;
    }

    let dims = req.dimensions.filter(|d| !d.is_empty());
    let rule = BooksPayeeRule {
        rule_id: rule_id.to_string(),
        pattern: pattern.to_string(),
        match_kind: req.match_kind,
        target_account: target_acct.code,
        account_code_filter: account_filter,
        memo_template: req
            .memo_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        dimensions: dims,
        priority: req.priority,
        active: req.active,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_payee_rule",
        rule_id,
        "books.payee_rule_upserted",
        serde_json::to_value(&rule)?,
    );
    ws.store().append(&[ev])?;
    Ok(rule)
}

/// Lists all persisted payee auto-categorization rules ordered deterministically by
/// `(priority DESC, rule_id ASC)`.
pub fn list_payee_rules(ws: &BooksWorkspace) -> ErpResult<Vec<BooksPayeeRule>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payee_rule".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest: BTreeMap<String, BooksPayeeRule> = BTreeMap::new();
    for ev in events {
        if let Ok(rule) = serde_json::from_value::<BooksPayeeRule>(ev.payload) {
            latest.insert(rule.rule_id.clone(), rule);
        }
    }
    let mut out: Vec<BooksPayeeRule> = latest.into_values().collect();
    out.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.rule_id.cmp(&b.rule_id)));
    Ok(out)
}

/// Evaluates active payee auto-categorization rules against all unmatched posted statement lines
/// on `account_code` and returns deterministic account + dimension suggestions.
pub fn suggest_statement_categorizations(
    ws: &BooksWorkspace,
    account_code: &str,
) -> ErpResult<Vec<StatementCategorizationSuggestion>> {
    let code = AccountCode::from(account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let lines = list_statement_lines(ws, code.as_str())?;
    let rules = list_payee_rules(ws)?;

    struct CompiledRule {
        rule: BooksPayeeRule,
        needle_lower: String,
        regex: Option<regex::Regex>,
    }

    let mut compiled = Vec::new();
    for rule in rules {
        if !rule.active {
            continue;
        }
        if let Some(ref f) = rule.account_code_filter
            && f != &code
        {
            continue;
        }
        let regex = if rule.match_kind == PayeeMatchKind::Regex {
            RegexBuilder::new(&rule.pattern)
                .case_insensitive(true)
                .build()
                .ok()
        } else {
            None
        };
        let needle_lower = rule.pattern.to_ascii_lowercase();
        compiled.push(CompiledRule {
            rule,
            needle_lower,
            regex,
        });
    }

    let mut suggestions = Vec::new();
    for line in lines {
        if line.status != "unmatched" || line.pending || line.removed {
            continue;
        }
        let desc_lower = line.description.to_ascii_lowercase();
        for cr in &compiled {
            let matched = match cr.rule.match_kind {
                PayeeMatchKind::Contains => desc_lower.contains(&cr.needle_lower),
                PayeeMatchKind::Regex => cr
                    .regex
                    .as_ref()
                    .is_some_and(|re| re.is_match(&line.description)),
            };
            if matched {
                let acct_name = catalog
                    .get(&cr.rule.target_account)
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| cr.rule.target_account.as_str().to_string());
                suggestions.push(StatementCategorizationSuggestion {
                    line_id: line.line_id.clone(),
                    account_code: line.account_code.clone(),
                    date: line.date,
                    description: line.description.clone(),
                    amount: line.amount,
                    rule_id: cr.rule.rule_id.clone(),
                    suggested_account: cr.rule.target_account.clone(),
                    suggested_account_name: acct_name,
                    suggested_memo: cr.rule.memo_template.clone(),
                    suggested_dimensions: cr.rule.dimensions.clone(),
                    matched_pattern: cr.rule.pattern.clone(),
                    match_kind: cr.rule.match_kind,
                });
                break;
            }
        }
    }
    Ok(suggestions)
}

pub struct ClearedStatementItem {
    pub date: NaiveDate,
    pub journal_entry_id: String,
    pub description: String,
    pub amount: Decimal,
    pub check_number: Option<String>,
}

pub struct StatementReconciliation {
    pub report: ReconciliationReport,
    pub period_start: Option<NaiveDate>,
    pub cleared: Vec<ClearedStatementItem>,
}

impl ReconciliationReport {
    pub fn review_notes(&self) -> Vec<String> {
        let mut notes = self.modified_cleared_warnings.clone();
        match self.unmatched_statement_lines.len() {
            0 => {}
            1 => notes.push("1 bank transaction still needs a match.".into()),
            n => notes.push(format!("{n} bank transactions still need a match.")),
        }
        notes
    }
}

pub fn reconciliation_status(
    ws: &BooksWorkspace,
    req: ReconcileStatusRequest,
) -> ErpResult<ReconciliationReport> {
    Ok(reconcile_statement(ws, req)?.report)
}

pub fn reconcile_statement(
    ws: &BooksWorkspace,
    req: ReconcileStatusRequest,
) -> ErpResult<StatementReconciliation> {
    let code = AccountCode::from(req.account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{}' not found", req.account_code)))?;
    if !is_account_reconcilable(acct) {
        return Err(ErpError::Validation(format!(
            "account '{}' ({}) is not a reconcilable Bank, Credit Card, Operating LOC, or Loan account",
            acct.code.as_str(),
            acct.name
        )));
    }
    let state = load_statement_state(ws, &code)?;

    // A statement's opening already includes all preceding periods. Select by cutoff,
    // even if the user imported statements out of order or is reviewing a prior close.
    let saved = state
        .active_reconciliations
        .values()
        .find(|r| r.cutoff_date == req.cutoff_date);
    let paper = load_paper_reconcile_state(ws, &code, req.cutoff_date)?;
    let signed = paper
        .completed
        .iter()
        .find(|p| p.statement_date == req.cutoff_date);
    let previous = state
        .active_reconciliations
        .values()
        .filter(|r| r.cutoff_date < req.cutoff_date)
        .max_by_key(|r| r.cutoff_date);
    let previous = previous
        .map(|r| (r.cutoff_date, r.statement_closing))
        .into_iter()
        .chain(
            paper
                .completed
                .iter()
                .filter(|p| p.statement_date < req.cutoff_date)
                .map(|p| (p.statement_date, p.ending_balance)),
        )
        .max_by_key(|(date, _)| *date);
    let statement = state
        .header(req.cutoff_date, previous.map(|p| p.0), saved.is_some())
        .filter(|_| signed.is_none());
    let period_start = signed
        .and_then(|p| p.period_start)
        .or_else(|| statement.and_then(|h| h.period_start))
        .or_else(|| previous.and_then(|(date, _)| date.succ_opt()));
    let start = period_start.unwrap_or(NaiveDate::MIN);
    let supplied = req.statement_opening.is_some() && req.statement_closing.is_some();
    let has_balances = supplied || statement.is_some() || saved.is_some() || signed.is_some();
    let stmt_opening = signed
        .map(|p| p.opening_cleared_balance)
        .or(req.statement_opening)
        .map(|v| round_ccy(v, ws.currency()))
        .or_else(|| saved.map(|r| r.statement_opening))
        .or_else(|| statement.map(|h| h.opening_balance))
        .unwrap_or(Decimal::ZERO);
    let stmt_closing = signed
        .map(|p| p.ending_balance)
        .or(req.statement_closing)
        .map(|v| round_ccy(v, ws.currency()))
        .or_else(|| saved.map(|r| r.statement_closing))
        .or_else(|| statement.map(|h| h.closing_balance))
        .unwrap_or(Decimal::ZERO);

    let engine = build_finance_engine(ws)?;
    let tb = engine.trial_balance(ws.store(), ws.company(), req.cutoff_date)?;
    let books_balance = match acct.account_type {
        AccountType::Asset => tb.account_debit_minus_credit(code.as_str()),
        AccountType::Liability => -tb.account_debit_minus_credit(code.as_str()),
        _ => tb.account_debit_minus_credit(code.as_str()),
    };

    let gl_entries = load_account_gl_entries(ws, &code, acct.account_type)?;
    let gl_by_id: BTreeMap<String, _> = gl_entries
        .iter()
        .map(|g| (g.journal_entry_id.clone(), g))
        .collect();

    // Detect if any previously matched/cleared GL item was reversed or modified!
    let (reversed_ids, reversal_entry_ids) =
        find_reversed_and_reversal_journal_ids(ws, req.cutoff_date)?;
    let mut modified_warnings = Vec::new();
    let header_mismatch = statement.is_some_and(|h| {
        if h.opening_balance_inferred {
            h.closing_balance != stmt_closing
        } else {
            h.opening_balance != stmt_opening || h.closing_balance != stmt_closing
        }
    });
    if header_mismatch
        || saved.is_some_and(|r| {
            r.statement_opening != stmt_opening || r.statement_closing != stmt_closing
        })
    {
        modified_warnings
            .push("Balances disagree with the recorded statement or reconciliation".into());
    }
    if has_balances
        && previous.is_some_and(|r| r.0.succ_opt() == Some(start) && r.1 != stmt_opening)
    {
        modified_warnings
            .push("Opening balance differs from the preceding reconciliation".into());
    }
    let mut cleared = Vec::new();
    let mut matched_je_ids: BTreeSet<_> = paper
        .completed
        .iter()
        .filter(|p| p.statement_date < req.cutoff_date)
        .flat_map(|p| p.cleared_entry_ids.iter().cloned())
        .chain(
            state
                .active_reconciliations
                .values()
                .filter(|r| r.cutoff_date < req.cutoff_date)
                .flat_map(|r| r.cleared_journal_ids.iter().cloned()),
        )
        .collect();

    if let Some(done) = signed {
        for id in &done.cleared_entry_ids {
            let Some(entry) = gl_by_id.get(id).filter(|_| !reversed_ids.contains(id)) else {
                modified_warnings.push("A cleared entry is no longer in the register.".into());
                continue;
            };
            matched_je_ids.insert(id.clone());
            cleared.push(ClearedStatementItem {
                date: entry.posting_date,
                journal_entry_id: id.clone(),
                description: entry.memo.clone(),
                amount: entry.signed_impact,
                check_number: crate::checks::check_number_from_reference(&entry.reference),
            });
        }
    } else {
        for line in state.lines.values() {
            if line.date > req.cutoff_date || line.removed {
                continue;
            }
            if let Some(m) = state.matches.get(&line.line_id) {
                matched_je_ids.insert(m.journal_entry_id.clone());
                if reversed_ids.contains(&m.journal_entry_id) {
                    modified_warnings.push(format!(
                        "Cleared journal '{}' (matched to statement line '{}') was reversed after clearing",
                        m.journal_entry_id, line.line_id
                    ));
                } else if let Some(g) = gl_by_id.get(&m.journal_entry_id) {
                    if g.signed_impact != m.matched_signed_impact {
                        modified_warnings.push(format!(
                            "Cleared journal '{}' impact changed from {} to {}",
                            m.journal_entry_id, m.matched_signed_impact, g.signed_impact
                        ));
                    }
                    let expected_line_impact =
                        expected_gl_impact(line.amount, line.sign_convention, acct.account_type);
                    if g.posting_date > req.cutoff_date
                        || expected_line_impact != m.matched_signed_impact
                    {
                        modified_warnings.push(format!(
                            "Match for '{}' has a different amount or was posted after cutoff",
                            line.line_id
                        ));
                    } else if line.date >= start {
                        cleared.push(ClearedStatementItem {
                            date: line.date,
                            journal_entry_id: g.journal_entry_id.clone(),
                            description: line.description.clone(),
                            amount: g.signed_impact,
                            check_number: line.check_number.clone().or_else(|| {
                                crate::checks::check_number_from_reference(&g.reference)
                            }),
                        });
                    }
                } else {
                    modified_warnings.push(format!(
                        "Missing journal for matched line '{}'",
                        line.line_id
                    ));
                }
            }
        }
    }

    cleared.sort_by_key(|item| item.date);
    let cleared_balance = stmt_opening + cleared.iter().map(|item| item.amount).sum::<Decimal>();
    let books_minus_statement = books_balance - stmt_closing;
    let reconciliation_difference = cleared_balance - stmt_closing;

    let all_lines = list_statement_lines(ws, code.as_str())?;
    let unmatched_statement_lines: Vec<_> = all_lines
        .into_iter()
        .filter(|l| l.date <= req.cutoff_date && !l.removed && l.status != "matched")
        .collect();

    // Outstanding book items: non-opening, non-reversed/non-reversal GL entries on or before cutoff
    // that are not matched to any statement line.
    let mut outstanding_book_items = Vec::new();
    for g in &gl_entries {
        if g.posting_date > req.cutoff_date {
            continue;
        }
        if is_opening_gl_movement(g) {
            continue;
        }
        if reversed_ids.contains(&g.journal_entry_id)
            || reversal_entry_ids.contains(&g.journal_entry_id)
        {
            continue;
        }
        if !matched_je_ids.contains(&g.journal_entry_id) {
            outstanding_book_items.push(OutstandingBookItem {
                journal_entry_id: g.journal_entry_id.clone(),
                posting_date: g.posting_date,
                reference: g.reference.clone(),
                memo: g.memo.clone(),
                signed_impact: g.signed_impact,
            });
        }
    }

    let closed_rec = signed
        .map(|p| p.reconciliation_id.clone())
        .or_else(|| saved.map(|r| r.reconciliation_id.clone()));
    let outstanding: Decimal = outstanding_book_items.iter().map(|i| i.signed_impact).sum();
    let explained = books_minus_statement == outstanding;
    let is_reconciled = has_balances
        && explained
        && reconciliation_difference.is_zero()
        && (signed.is_some() || unmatched_statement_lines.is_empty())
        && modified_warnings.is_empty();

    let status = if signed.is_some() {
        "paper_reconciled_locked".to_string()
    } else if !has_balances {
        "missing_statement".to_string()
    } else if !modified_warnings.is_empty() {
        "modified_cleared_item".to_string()
    } else if closed_rec.is_some() && is_reconciled {
        "reconciled_locked".to_string()
    } else if is_reconciled {
        "ready_to_lock".to_string()
    } else {
        "unreconciled".to_string()
    };

    let report = ReconciliationReport {
        account_code: code,
        account_name: acct.name.clone(),
        cutoff_date: req.cutoff_date,
        statement_opening: stmt_opening,
        statement_closing: stmt_closing,
        books_balance,
        cleared_balance,
        books_minus_statement,
        reconciliation_difference,
        unmatched_statement_lines,
        outstanding_book_items,
        modified_cleared_warnings: modified_warnings,
        is_reconciled,
        status,
        closed_reconciliation_id: closed_rec,
    };
    Ok(StatementReconciliation { report, period_start, cleared })
}

/// Lock only a statement whose cleared items and outstanding entries explain the books.
pub fn complete_reconciliation(
    ws: &BooksWorkspace,
    req: CompleteReconciliationRequest,
) -> ErpResult<ReconciliationReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.complete")?;
    let StatementReconciliation {
        report, cleared, ..
    } = reconcile_statement(
        ws,
        ReconcileStatusRequest {
            account_code: req.account_code.clone(),
            cutoff_date: req.cutoff_date,
            statement_opening: Some(req.statement_opening),
            statement_closing: Some(req.statement_closing),
        },
    )?;
    if !report.is_reconciled {
        let count = report.unmatched_statement_lines.len();
        let reason = if let Some(warning) = report.modified_cleared_warnings.first() {
            warning.clone()
        } else if count > 0 {
            let items = if count == 1 {
                "transaction"
            } else {
                "transactions"
            };
            format!("Match the remaining {count} bank {items} before finishing.")
        } else if !report.reconciliation_difference.is_zero() {
            format!(
                "The cleared balance differs from the statement by {} {}.",
                fmt_money_2(report.reconciliation_difference.abs()),
                ws.currency()
            )
        } else {
            "The outstanding entries do not explain the difference between the books and the statement.".into()
        };
        return Err(ErpError::Validation(format!(
            "Account {} is still open through {}. {reason}",
            report.account_code.as_str(),
            req.cutoff_date,
        )));
    }
    if req.reconciliation_id.trim().is_empty() {
        return Err(ErpError::Validation("reconciliation_id is required".into()));
    }
    if let Some(id) = &report.closed_reconciliation_id {
        if id == req.reconciliation_id.trim() {
            return Ok(report);
        }
        return Err(ErpError::Validation(format!(
            "Reconciliation '{id}' is already locked"
        )));
    }
    let payload = ReconciliationCompletedPayload {
        prepared_by: Some(actor.display_name),
        utc_offset_minutes: req.utc_offset_minutes,
        completed_on: None,
        reconciliation_id: req.reconciliation_id.trim().to_string(),
        account_code: report.account_code.clone(),
        cutoff_date: req.cutoff_date,
        statement_opening: report.statement_opening,
        statement_closing: report.statement_closing,
        cleared_balance: report.cleared_balance,
        cleared_journal_ids: cleared
            .into_iter()
            .map(|item| item.journal_entry_id)
            .collect(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_reconciliation",
        &payload.reconciliation_id,
        "books.reconciliation_completed",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.cutoff_date));
    ws.store().append(&[ev])?;

    reconciliation_status(
        ws,
        ReconcileStatusRequest {
            account_code: req.account_code,
            cutoff_date: req.cutoff_date,
            statement_opening: Some(req.statement_opening),
            statement_closing: Some(req.statement_closing),
        },
    )
}

/// Reopens a previously completed reconciliation with a permanent audit event.
pub fn reopen_reconciliation(
    ws: &BooksWorkspace,
    req: ReopenReconciliationRequest,
) -> ErpResult<serde_json::Value> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.reopen")?;
    let rid = req.reconciliation_id.trim();
    if rid.is_empty() || req.reason.trim().is_empty() {
        return Err(ErpError::Validation(
            "reconciliation_id and audit reason are required".into(),
        ));
    }
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_reconciliation",
        rid,
        "books.reconciliation_reopened",
        serde_json::json!({
            "reconciliation_id": rid,
            "reason": req.reason.trim(),
            "reopened_by": actor.id,
        }),
    );
    ws.store().append(&[ev])?;
    Ok(serde_json::json!({
        "reconciliation_id": rid,
        "status": "reopened",
        "reason": req.reason.trim(),
    }))
}

// ============================================================================
// Classic Paper-Statement Reconciliation (Check-Off Without CSV/OFX Upload)
// ============================================================================

/// Read-only request for classic paper-statement reconciliation (`books.reconcile.paper_status`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileStatusRequest {
    pub account_code: String,
    #[serde(alias = "cutoff_date")]
    pub statement_date: NaiveDate,
    #[serde(default, alias = "statement_closing", deserialize_with = "de_opt_decimal_flex")]
    pub ending_balance: Option<Decimal>,
    #[serde(
        default,
        alias = "statement_opening",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub opening_balance: Option<Decimal>,
}

/// Single GL entry touching a reconcilable account on or before the paper statement date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileEntry {
    pub journal_entry_id: String,
    pub date: NaiveDate,
    pub reference: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub cleared: bool,
    #[serde(default)]
    pub bank_match: bool,
}

/// Live status report for classic paper-statement reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileStatusReport {
    pub period_start: Option<NaiveDate>,
    pub account_code: AccountCode,
    pub account_name: String,
    pub statement_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub ending_balance: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_entries_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    /// `cleared_balance - ending_balance` (must be `0.00` to complete reconciliation).
    #[serde(with = "rust_decimal::serde::str_option")]
    pub difference: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub books_balance: Decimal,
    pub cleared_entry_ids: Vec<String>,
    pub uncleared_entries: Vec<PaperReconcileEntry>,
    pub all_entries: Vec<PaperReconcileEntry>,
    pub is_balanced: bool,
    pub is_completed: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation_id: Option<String>,
}

/// Request to check or uncheck a GL entry in the active paper-statement reconciliation session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileToggleRequest {
    pub account_code: String,
    #[serde(alias = "cutoff_date")]
    pub statement_date: NaiveDate,
    #[serde(alias = "entry_id")]
    pub journal_entry_id: String,
    /// Explicit target state (`true` = cleared, `false` = uncleared). Toggles when omitted.
    #[serde(default)]
    pub cleared: Option<bool>,
    #[serde(
        default,
        alias = "statement_closing",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub ending_balance: Option<Decimal>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Result returned after toggling a GL entry's cleared checkbox in paper reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileToggleResult {
    pub account_code: AccountCode,
    pub statement_date: NaiveDate,
    pub journal_entry_id: String,
    pub cleared: bool,
    pub cleared_entry_ids: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub difference: Option<Decimal>,
}

/// Request to finalize and lock a classic paper-statement reconciliation (`books.reconcile.paper_complete`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileCompleteRequest {
    #[serde(default)]
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub reconciliation_id: Option<String>,
    pub account_code: String,
    #[serde(alias = "cutoff_date")]
    pub statement_date: NaiveDate,
    #[serde(alias = "statement_closing", deserialize_with = "de_decimal_flex")]
    pub ending_balance: Decimal,
    #[serde(
        default,
        alias = "statement_opening",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub opening_balance: Option<Decimal>,
    /// Optional explicit set of cleared GL entry IDs (when provided, overrides draft toggles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_entry_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Account filter for completed and reopened statements.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PaperReconcileHistoryRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationSource {
    Paper,
    BankFeed,
}

/// A completed or reopened statement and the entries cleared in that period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileHistoryItem {
    pub source: ReconciliationSource,
    pub reconciliation_id: String,
    pub account_code: AccountCode,
    pub account_name: String,
    pub statement_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    pub cleared_count: usize,
    pub cleared_entry_ids: Vec<String>,
    /// `"completed"` or `"reopened"`.
    pub status: String,
    pub completed_by: String,
    pub completed_at: chrono::DateTime<chrono::Utc>,
    pub completed_on: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_reason: Option<String>,
}

/// Request to reopen a completed classic paper-statement reconciliation (`books.reconcile.paper_reopen`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileReopenRequest {
    pub reconciliation_id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PaperReconcileTogglePayload {
    account_code: AccountCode,
    statement_date: NaiveDate,
    journal_entry_id: String,
    cleared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PaperReconciliationCompletedPayload {
    #[serde(default)]
    utc_offset_minutes: Option<i16>,
    #[serde(default)]
    prepared_by: Option<String>,
    #[serde(default)]
    period_start: Option<NaiveDate>,
    reconciliation_id: String,
    account_code: AccountCode,
    #[serde(alias = "cutoff_date")]
    statement_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str", alias = "statement_opening")]
    opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str", alias = "statement_closing")]
    ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    cleared_balance: Decimal,
    #[serde(alias = "cleared_journal_ids")]
    cleared_entry_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PaperReconciliationReopenedPayload {
    reconciliation_id: String,
    account_code: AccountCode,
    statement_date: NaiveDate,
    reason: String,
}

#[derive(Default)]
struct PaperReconcileState {
    session_cleared: BTreeSet<String>,
    completed: Vec<PaperReconciliationCompletedPayload>,
}

fn require_open_item(ws: &BooksWorkspace, code: &AccountCode, journal_id: &str) -> ErpResult<()> {
    for done in load_paper_reconcile_state(ws, code, NaiveDate::MAX)?.completed {
        if done.cleared_entry_ids.iter().any(|id| id == journal_id) {
            return Err(ErpError::Validation(format!(
                "Reopen the statement ending {} before changing this match.",
                done.statement_date
            )));
        }
    }
    Ok(())
}

fn is_opening_gl_movement(g: &GlAccountMovement) -> bool {
    g.journal_entry_id.starts_with("OPEN-")
        || g.journal_entry_id.starts_with("JE-OPEN-")
        || g.reference.starts_with("OPEN:")
        || g.reference.starts_with("OPEN-")
}

fn load_paper_reconcile_state(
    ws: &BooksWorkspace,
    account: &AccountCode,
    statement_date: NaiveDate,
) -> ErpResult<PaperReconcileState> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_paper_reconciliation".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut state = PaperReconcileState::default();
    let mut completed_by_id: BTreeMap<String, PaperReconciliationCompletedPayload> =
        BTreeMap::new();
    let mut completion_order: Vec<String> = Vec::new();

    for ev in events {
        match ev.event_type.as_str() {
            "books.paper_reconcile_toggled" => {
                if let Ok(t) = serde_json::from_value::<PaperReconcileTogglePayload>(ev.payload)
                    && &t.account_code == account
                    && t.statement_date == statement_date
                {
                    if t.cleared {
                        state.session_cleared.insert(t.journal_entry_id);
                    } else {
                        state.session_cleared.remove(&t.journal_entry_id);
                    }
                }
            }
            "books.paper_reconciliation_completed" => {
                if let Ok(c) =
                    serde_json::from_value::<PaperReconciliationCompletedPayload>(ev.payload)
                    && &c.account_code == account
                {
                    let rid = c.reconciliation_id.clone();
                    completion_order.retain(|id| id != &rid);
                    completion_order.push(rid.clone());
                    completed_by_id.insert(rid, c);
                }
            }
            "books.paper_reconciliation_reopened" => {
                if let Ok(r) =
                    serde_json::from_value::<PaperReconciliationReopenedPayload>(ev.payload)
                    && &r.account_code == account
                {
                    if let Some(prev) = completed_by_id.remove(&r.reconciliation_id)
                        && prev.statement_date == statement_date
                    {
                        // Preserve previously checked items when reopening so the user only adjusts the mistake.
                        state.session_cleared.extend(prev.cleared_entry_ids);
                    }
                    completion_order.retain(|id| id != &r.reconciliation_id);
                }
            }
            _ => {}
        }
    }
    for rid in completion_order {
        if let Some(c) = completed_by_id.remove(&rid) {
            state.completed.push(c);
        }
    }
    Ok(state)
}

/// The visible entries, draft toggles and final sign-off share this calculation.
pub fn paper_reconcile_status(
    ws: &BooksWorkspace,
    req: PaperReconcileStatusRequest,
) -> ErpResult<PaperReconcileStatusReport> {
    let code = AccountCode::from(req.account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{}' not found", req.account_code)))?;
    if !is_account_reconcilable(acct) {
        return Err(ErpError::Validation(format!(
            "account '{}' ({}) is not a reconcilable Bank, Credit Card, Operating LOC, or Loan account",
            acct.code.as_str(),
            acct.name
        )));
    }

    let ccy = ws.currency();
    let engine = build_finance_engine(ws)?;
    let tb = engine.trial_balance(ws.store(), ws.company(), req.statement_date)?;
    let books_balance = match acct.account_type {
        AccountType::Asset => round_ccy(tb.account_debit_minus_credit(code.as_str()), ccy),
        AccountType::Liability => round_ccy(-tb.account_debit_minus_credit(code.as_str()), ccy),
        _ => round_ccy(tb.account_debit_minus_credit(code.as_str()), ccy),
    };

    let raw_entries = engine.load_journal_entries(ws.store(), ws.company())?;
    let humanizer = crate::reports::JournalHumanizer::load(ws);
    let mut je_by_id: BTreeMap<String, JournalEntry> = BTreeMap::new();
    let mut gl_entries = Vec::new();
    for entry in raw_entries {
        if let Some(mv) = account_movement(entry.clone(), &code, acct.account_type) {
            je_by_id.insert(entry.id.clone(), entry);
            gl_entries.push(mv);
        }
    }

    let paper_state = load_paper_reconcile_state(ws, &code, req.statement_date)?;
    let bank = load_statement_state(ws, &code)?;
    let current = paper_state
        .completed
        .iter()
        .find(|c| c.statement_date == req.statement_date);
    let saved = bank
        .active_reconciliations
        .values()
        .find(|c| c.cutoff_date == req.statement_date);
    let mut prior_locked_ids = BTreeSet::new();
    let previous = paper_state
        .completed
        .iter()
        .map(|p| (p.statement_date, p.ending_balance, &p.cleared_entry_ids))
        .chain(
            bank.active_reconciliations
                .values()
                .map(|c| (c.cutoff_date, c.statement_closing, &c.cleared_journal_ids)),
        )
        .filter(|(date, _, _)| *date < req.statement_date)
        .map(|(date, closing, ids)| {
            prior_locked_ids.extend(ids.iter().cloned());
            (date, closing)
        })
        .max_by_key(|(date, _)| *date);
    let header = bank.header(req.statement_date, previous.map(|p| p.0), saved.is_some());
    let opening_cleared_balance = current
        .map(|done| done.opening_cleared_balance)
        .or_else(|| saved.map(|r| r.statement_opening))
        .or(req.opening_balance)
        .or_else(|| previous.map(|p| p.1))
        .or_else(|| header.map(|s| s.opening_balance))
        .unwrap_or_else(|| {
            gl_entries
                .iter()
                .filter(|g| g.posting_date <= req.statement_date && is_opening_gl_movement(g))
                .map(|g| g.signed_impact)
                .sum()
        });
    let opening_cleared_balance = round_ccy(opening_cleared_balance, ccy);
    let ending_balance = current
        .map(|done| done.ending_balance)
        .or_else(|| saved.map(|r| r.statement_closing))
        .or(req.ending_balance)
        .or_else(|| header.map(|s| s.closing_balance))
        .map(|balance| round_ccy(balance, ccy));
    let period_start = if let Some(done) = current {
        done.period_start
    } else {
        header
            .filter(|h| {
                h.opening_balance == opening_cleared_balance
                    && Some(h.closing_balance) == ending_balance
            })
            .and_then(|h| h.period_start)
            .filter(|start| previous.is_none_or(|(prev, _)| *start > prev))
            .or_else(|| previous.and_then(|(date, _)| date.succ_opt()))
    };
    let bank_matches = bank.matched_entries(req.statement_date);
    let active_cleared_set = if let Some(done) = current {
        done.cleared_entry_ids.iter().cloned().collect()
    } else if let Some(done) = saved {
        done.cleared_journal_ids.iter().cloned().collect()
    } else {
        paper_state
            .session_cleared
            .into_iter()
            .chain(bank_matches.keys().cloned())
            .collect::<BTreeSet<_>>()
    };
    let (reversed, reversals) = find_reversed_and_reversal_journal_ids(ws, req.statement_date)?;

    let mut all_entries = Vec::new();
    let mut uncleared_entries = Vec::new();
    let mut cleared_entry_ids = Vec::new();
    let mut cleared_entries_total = Decimal::ZERO;

    let mut eligible: Vec<&GlAccountMovement> = gl_entries
        .iter()
        .filter(|g| {
            g.posting_date <= req.statement_date
                && !is_opening_gl_movement(g)
                && !prior_locked_ids.contains(&g.journal_entry_id)
                && !reversed.contains(&g.journal_entry_id)
                && !reversals.contains(&g.journal_entry_id)
        })
        .collect();
    eligible.sort_by(|a, b| {
        a.posting_date
            .cmp(&b.posting_date)
            .then(a.journal_entry_id.cmp(&b.journal_entry_id))
    });

    for g in eligible {
        let is_cleared = active_cleared_set.contains(&g.journal_entry_id);
        let (clean_desc, payee_name) = if let Some(je) = je_by_id.get(&g.journal_entry_id) {
            let (_raw, clean, payee) = humanizer.humanize(je);
            (clean, payee)
        } else {
            let fallback = if g.memo.trim().is_empty() {
                g.reference.clone()
            } else {
                g.memo.clone()
            };
            (fallback, None)
        };
        let row = PaperReconcileEntry {
            journal_entry_id: g.journal_entry_id.clone(),
            date: g.posting_date,
            reference: g.reference.clone(),
            display_description: Some(clean_desc.clone()),
            description: clean_desc,
            payee_name,
            amount: round_ccy(g.signed_impact, ccy),
            cleared: is_cleared,
            bank_match: bank_matches.contains_key(&g.journal_entry_id),
        };
        if is_cleared {
            cleared_entries_total = round_ccy(cleared_entries_total + row.amount, ccy);
            cleared_entry_ids.push(row.journal_entry_id.clone());
        } else {
            uncleared_entries.push(row.clone());
        }
        all_entries.push(row);
    }

    let cleared_balance = round_ccy(opening_cleared_balance + cleared_entries_total, ccy);
    let difference =
        ending_balance.map(|balance| normalize_zero(round_ccy(cleared_balance - balance, ccy)));
    let is_balanced = difference == Some(Decimal::ZERO);
    let is_completed = current.is_some() || saved.is_some();
    let status = if is_completed {
        "completed".to_string()
    } else if ending_balance.is_none() {
        "missing_ending_balance".to_string()
    } else if is_balanced {
        "ready_to_complete".to_string()
    } else {
        "in_progress".to_string()
    };

    Ok(PaperReconcileStatusReport {
        period_start,
        account_code: code,
        account_name: acct.name.clone(),
        statement_date: req.statement_date,
        opening_cleared_balance,
        ending_balance,
        cleared_entries_total,
        cleared_balance,
        difference,
        books_balance,
        cleared_entry_ids,
        uncleared_entries,
        all_entries,
        is_balanced,
        is_completed,
        status,
        reconciliation_id: current
            .map(|c| c.reconciliation_id.clone())
            .or_else(|| saved.map(|s| s.reconciliation_id.clone())),
    })
}

/// Checks or unchecks a GL journal entry in an active Classic Paper-Statement Reconciliation session
/// (`books.reconcile.paper_toggle`).
pub fn paper_reconcile_toggle(
    ws: &BooksWorkspace,
    req: PaperReconcileToggleRequest,
) -> ErpResult<PaperReconcileToggleResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.paper_toggle")?;
    let code = AccountCode::from(req.account_code.trim());
    let je_id = req.journal_entry_id.trim();
    if je_id.is_empty() {
        return Err(ErpError::Validation(
            "journal_entry_id must not be empty".into(),
        ));
    }

    let report = paper_reconcile_status(
        ws,
        PaperReconcileStatusRequest {
            account_code: req.account_code,
            statement_date: req.statement_date,
            ending_balance: req.ending_balance,
            opening_balance: None,
        },
    )?;
    if report.is_completed {
        return Err(ErpError::Validation(
            "Reopen this statement before changing cleared items.".into(),
        ));
    }
    let entry = report
        .all_entries
        .iter()
        .find(|e| e.journal_entry_id == je_id)
        .ok_or_else(|| {
            ErpError::Validation("This entry is not available on this statement.".into())
        })?;
    let new_cleared = req.cleared.unwrap_or(!entry.cleared);
    if entry.bank_match && !new_cleared {
        return Err(ErpError::Validation(
            "Unmatch this entry in Bank feed first.".into(),
        ));
    }

    let payload = PaperReconcileTogglePayload {
        account_code: code.clone(),
        statement_date: req.statement_date,
        journal_entry_id: je_id.to_string(),
        cleared: new_cleared,
    };
    let session_agg_id = format!("{}::{}", code.as_str(), req.statement_date);
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_paper_reconciliation",
        &session_agg_id,
        "books.paper_reconcile_toggled",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.statement_date));
    ws.store().append(&[ev])?;

    let mut next_cleared = BTreeSet::from_iter(report.cleared_entry_ids);
    let mut cleared_balance = report.cleared_balance;
    if new_cleared && next_cleared.insert(je_id.to_string()) {
        cleared_balance += entry.amount;
    } else if !new_cleared && next_cleared.remove(je_id) {
        cleared_balance -= entry.amount;
    }
    let difference = report
        .ending_balance
        .map(|end| normalize_zero(cleared_balance - end));

    Ok(PaperReconcileToggleResult {
        account_code: code,
        statement_date: req.statement_date,
        journal_entry_id: je_id.to_string(),
        cleared: new_cleared,
        cleared_entry_ids: next_cleared.into_iter().collect(),
        opening_cleared_balance: report.opening_cleared_balance,
        cleared_balance,
        difference,
    })
}

/// Locks the checked entries and the bank balance on the selected statement.
pub fn paper_reconcile_complete(
    ws: &BooksWorkspace,
    req: PaperReconcileCompleteRequest,
) -> ErpResult<PaperReconcileStatusReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.paper_complete")?;
    let code = AccountCode::from(req.account_code.trim());
    let ending_balance = round_ccy(req.ending_balance, ws.currency());
    let report = paper_reconcile_status(
        ws,
        PaperReconcileStatusRequest {
            account_code: req.account_code.clone(),
            statement_date: req.statement_date,
            ending_balance: Some(ending_balance),
            opening_balance: req.opening_balance,
        },
    )?;
    if report.is_completed {
        if report.ending_balance == Some(ending_balance) {
            return Ok(report);
        }
        return Err(ErpError::Validation(
            "Reopen this statement before changing its balance.".into(),
        ));
    }
    let recon_id = req
        .reconciliation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("PAPER-RECON-{}-{}", code.as_str(), req.statement_date));
    let cleared_set: BTreeSet<String> = req
        .cleared_entry_ids
        .unwrap_or(report.cleared_entry_ids)
        .into_iter()
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect();
    let mut count = 0;
    let opening_cleared_balance = report.opening_cleared_balance;
    let mut cleared_balance = opening_cleared_balance;
    for entry in report.all_entries {
        if cleared_set.contains(&entry.journal_entry_id) {
            count += 1;
            cleared_balance += entry.amount;
        } else if entry.bank_match {
            return Err(ErpError::Validation(
                "A bank match has changed. Review the cleared items before finishing.".into(),
            ));
        }
    }
    if count != cleared_set.len() {
        return Err(ErpError::Validation(
            "A checked entry is no longer available. Review this statement before finishing."
                .into(),
        ));
    }
    let difference = normalize_zero(cleared_balance - ending_balance);
    if !difference.is_zero() {
        return Err(ErpError::Validation(format!(
            "The difference is {} {}. Check the statement balance and cleared items.",
            fmt_money_2(difference),
            ws.currency()
        )));
    }

    let payload = PaperReconciliationCompletedPayload {
        prepared_by: Some(actor.display_name),
        utc_offset_minutes: req.utc_offset_minutes,
        period_start: report.period_start,
        reconciliation_id: recon_id.clone(),
        account_code: code.clone(),
        statement_date: req.statement_date,
        opening_cleared_balance,
        ending_balance,
        cleared_balance,
        cleared_entry_ids: cleared_set.into_iter().collect(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_paper_reconciliation",
        &recon_id,
        "books.paper_reconciliation_completed",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.statement_date));
    ws.store().append(&[ev])?;

    paper_reconcile_status(
        ws,
        PaperReconcileStatusRequest {
            account_code: req.account_code,
            statement_date: req.statement_date,
            ending_balance: Some(ending_balance),
            opening_balance: Some(opening_cleared_balance),
        },
    )
}

/// Statement history for the checkbook, newest first.
pub fn paper_reconcile_history(
    ws: &BooksWorkspace,
    req: PaperReconcileHistoryRequest,
) -> ErpResult<Vec<PaperReconcileHistoryItem>> {
    let account = req
        .account_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    reconciliation_history(ws, account, true)
}

fn reconciliation_history(
    ws: &BooksWorkspace,
    account: Option<&str>,
    include_feed: bool,
) -> ErpResult<Vec<PaperReconcileHistoryItem>> {
    use ReconciliationSource::{BankFeed, Paper};

    let catalog = load_accounts_catalog(ws)?;
    let query = |aggregate: &str| {
        ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some(aggregate.to_owned()),
            ..Default::default()
        })
    };
    let mut events = query("books_paper_reconciliation")?;
    if include_feed {
        events.extend(query("books_reconciliation")?);
    }
    events.sort_by_key(|ev| ev.seq);
    let mut by_id: BTreeMap<_, PaperReconcileHistoryItem> = BTreeMap::new();
    for ev in events {
        let source = if ev.aggregate_type == "books_reconciliation" {
            BankFeed
        } else {
            Paper
        };
        match ev.event_type.as_str() {
            "books.paper_reconciliation_completed" | "books.reconciliation_completed" => {}
            "books.paper_reconciliation_reopened" | "books.reconciliation_reopened" => {
                if let Some(item) = by_id.get_mut(&(source, ev.aggregate_id)) {
                    item.status = "reopened".into();
                    item.reopened_at = Some(ev.recorded_at);
                    item.reopened_by = Some(ev.actor_id);
                    item.reopen_reason = ev.payload["reason"].as_str().map(str::to_owned);
                }
                continue;
            }
            _ => continue,
        };
        let mut done: PaperReconciliationCompletedPayload = serde_json::from_value(ev.payload)?;
        if account.is_some_and(|code| code != done.account_code.as_str()) {
            continue;
        }
        if source == BankFeed {
            // A cumulative bank snapshot includes matches already in the opening balance.
            let previous: BTreeSet<_> = by_id
                .values()
                .filter(|row| {
                    row.account_code == done.account_code
                        && row.status == "completed"
                        && row.statement_date < done.statement_date
                })
                .flat_map(|row| &row.cleared_entry_ids)
                .collect();
            done.cleared_entry_ids.retain(|id| !previous.contains(id));
        }
        let account_name = catalog
            .get(&done.account_code)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| done.account_code.as_str().to_owned());
        by_id.insert(
            (source, done.reconciliation_id.clone()),
            PaperReconcileHistoryItem {
                source,
                reconciliation_id: done.reconciliation_id,
                account_code: done.account_code,
                account_name,
                statement_date: done.statement_date,
                opening_cleared_balance: done.opening_cleared_balance,
                ending_balance: done.ending_balance,
                cleared_balance: done.cleared_balance,
                cleared_count: done.cleared_entry_ids.len(),
                cleared_entry_ids: done.cleared_entry_ids,
                status: "completed".into(),
                completed_by: done.prepared_by.unwrap_or_else(|| {
                    if ev.actor_id == "local-owner" {
                        "Owner".into()
                    } else {
                        ev.actor_id
                    }
                }),
                completed_at: ev.recorded_at,
                completed_on: business_date(ev.recorded_at, done.utc_offset_minutes),
                reopened_at: None,
                reopened_by: None,
                reopen_reason: None,
            },
        );
    }
    let mut out: Vec<PaperReconcileHistoryItem> = by_id.into_values().collect();
    out.sort_by(|a, b| {
        b.statement_date
            .cmp(&a.statement_date)
            .then(b.completed_at.cmp(&a.completed_at))
            .then(a.reconciliation_id.cmp(&b.reconciliation_id))
    });
    Ok(out)
}

/// Reopens a completed Classic Paper-Statement Reconciliation (`books.reconcile.paper_reopen`)
/// with a permanent audit event (`status = "reopened"`), preserving prior cleared checkboxes so
/// the owner can fix a mistake and re-lock.
pub fn paper_reconcile_reopen(
    ws: &BooksWorkspace,
    req: PaperReconcileReopenRequest,
) -> ErpResult<PaperReconcileHistoryItem> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.paper_reopen")?;
    let rid = req.reconciliation_id.trim();
    if rid.is_empty() {
        return Err(ErpError::Validation(
            "reconciliation_id must not be empty".into(),
        ));
    }

    let history = reconciliation_history(ws, None, false)?;
    let mut item = history
        .into_iter()
        .find(|h| h.reconciliation_id == rid)
        .ok_or_else(|| {
            ErpError::NotFound(format!("paper reconciliation '{rid}' not found"))
        })?;

    if item.status == "reopened" {
        return Ok(item);
    }

    let reason = if req.reason.trim().is_empty() {
        "Reopened for correction".to_string()
    } else {
        req.reason.trim().to_string()
    };

    let payload = PaperReconciliationReopenedPayload {
        reconciliation_id: item.reconciliation_id.clone(),
        account_code: item.account_code.clone(),
        statement_date: item.statement_date,
        reason: reason.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_paper_reconciliation",
        rid,
        "books.paper_reconciliation_reopened",
        serde_json::to_value(&payload)?,
    );
    let recorded_at = ev.recorded_at;
    ws.store().append(&[ev])?;

    item.status = "reopened".to_string();
    item.reopened_at = Some(recorded_at);
    item.reopened_by = Some(actor.id);
    item.reopen_reason = Some(reason);
    Ok(item)
}

/// Internal helper returning currently active (`status == "completed"`) paper reconciliations for
/// `account` (used by CPA `09_bank_reconciliation.pdf` and `close_month`).
pub(crate) fn active_paper_reconciliations_for_account(
    ws: &BooksWorkspace,
    account: &AccountCode,
) -> ErpResult<Vec<PaperReconcileHistoryItem>> {
    let items = reconciliation_history(ws, Some(account.as_str()), false)?;
    Ok(items
        .into_iter()
        .filter(|i| i.status == "completed")
        .collect())
}

/// Shared helper returning a live map of `journal_entry_id -> cleared reference` for all currently
/// matched bank statement lines and all journal entries cleared inside active completed paper
/// reconciliations (used by `checks.rs` for `Cleared` status and void locking).
pub(crate) fn active_matched_journals_map(
    ws: &BooksWorkspace,
) -> ErpResult<BTreeMap<String, String>> {
    let mut match_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_match".to_string()),
        ..Default::default()
    })?;
    match_events.sort_by_key(|ev| ev.seq);
    let mut by_line: BTreeMap<String, String> = BTreeMap::new();
    for ev in match_events {
        match ev.event_type.as_str() {
            "books.statement_line_matched" => {
                if let Ok(m) = serde_json::from_value::<StatementMatchPayload>(ev.payload) {
                    by_line.insert(m.line_id, m.journal_entry_id);
                }
            }
            "books.statement_line_unmatched" => {
                if let Some(lid) = ev.payload.get("line_id").and_then(|v| v.as_str()) {
                    by_line.remove(lid);
                }
            }
            _ => {}
        }
    }

    let mut active_paper_recons: BTreeMap<String, PaperReconciliationCompletedPayload> =
        BTreeMap::new();
    let mut paper_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_paper_reconciliation".to_string()),
        ..Default::default()
    })?;
    paper_events.sort_by_key(|ev| ev.seq);
    for ev in paper_events {
        match ev.event_type.as_str() {
            "books.paper_reconciliation_completed" => {
                if let Ok(c) =
                    serde_json::from_value::<PaperReconciliationCompletedPayload>(ev.payload)
                {
                    active_paper_recons.insert(c.reconciliation_id.clone(), c);
                }
            }
            "books.paper_reconciliation_reopened" => {
                if let Ok(r) =
                    serde_json::from_value::<PaperReconciliationReopenedPayload>(ev.payload)
                {
                    active_paper_recons.remove(&r.reconciliation_id);
                }
            }
            _ => {}
        }
    }

    let mut matched: BTreeMap<String, String> = by_line
        .into_iter()
        .map(|(line_id, je_id)| (je_id, line_id))
        .collect();
    for rec in active_paper_recons.values() {
        let marker = format!("paper_reconciliation:{}", rec.reconciliation_id);
        for je_id in &rec.cleared_entry_ids {
            matched
                .entry(je_id.clone())
                .or_insert_with(|| marker.clone());
        }
    }
    Ok(matched)
}

fn expected_gl_impact(
    stmt_amount: Decimal,
    conv: StatementSignConvention,
    acct_type: AccountType,
) -> Decimal {
    match (conv, acct_type) {
        // Bank statement: +deposit increases Asset, -withdrawal decreases Asset.
        (StatementSignConvention::BankChecking, AccountType::Asset) => stmt_amount,
        // Card/LOC/Loan natural statement: +charge/draw increases Liability, -payment decreases it.
        (StatementSignConvention::CreditCard, AccountType::Liability) => stmt_amount,
        // Cash-flow signed statement on a Liability (e.g. raw OFX `-74.20` charge, `+333.25` payment):
        // negative outflow INCREASES liability (+74.20), positive payment DECREASES liability (-333.25).
        (StatementSignConvention::BankChecking, AccountType::Liability) => -stmt_amount,
        (StatementSignConvention::CreditCard, AccountType::Asset) => -stmt_amount,
        _ => stmt_amount,
    }
}

struct GlAccountMovement {
    journal_entry_id: String,
    posting_date: NaiveDate,
    reference: String,
    memo: String,
    signed_impact: Decimal,
    reverses_entry_id: Option<String>,
}

fn load_account_gl_entries(
    ws: &BooksWorkspace,
    account: &AccountCode,
    acct_type: AccountType,
) -> ErpResult<Vec<GlAccountMovement>> {
    let engine = build_finance_engine(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| account_movement(entry, account, acct_type))
        .collect())
}

fn account_movement(
    entry: JournalEntry,
    account: &AccountCode,
    acct_type: AccountType,
) -> Option<GlAccountMovement> {
    let mut matching = entry
        .lines
        .iter()
        .filter(|l| &l.account == account)
        .peekable();
    matching.peek()?;
    let mut memo = String::new();
    let mut net = Decimal::ZERO;
    for line in matching {
        if memo.is_empty() {
            memo = line.memo.clone();
        }
        net += line.functional_debit - line.functional_credit;
    }
    Some(GlAccountMovement {
        journal_entry_id: entry.id,
        posting_date: entry.posting_date,
        reference: entry.reference,
        memo,
        signed_impact: if acct_type == AccountType::Liability {
            -net
        } else {
            net
        },
        reverses_entry_id: entry.reverses_entry_id,
    })
}

fn find_reversed_journal_ids(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<BTreeSet<String>> {
    let (reversed, _) = find_reversed_and_reversal_journal_ids(ws, as_of)?;
    Ok(reversed)
}

fn find_reversed_and_reversal_journal_ids(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
) -> ErpResult<(BTreeSet<String>, BTreeSet<String>)> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    let mut reversed = BTreeSet::new();
    let mut reversals = BTreeSet::new();
    for ev in events {
        if let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload)
            && entry.posting_date <= as_of
            && let Some(orig) = entry.reverses_entry_id
        {
            reversed.insert(orig);
            reversals.insert(entry.id);
        }
    }
    Ok((reversed, reversals))
}

fn current_aggregate_version(
    ws: &BooksWorkspace,
    aggregate_type: &str,
    aggregate_id: &str,
) -> ErpResult<u64> {
    let events = ws.store().query(&EventFilter {
        aggregate_type: Some(aggregate_type.to_string()),
        aggregate_id: Some(aggregate_id.to_string()),
        ..Default::default()
    })?;
    Ok(events.len() as u64)
}

fn next_available_statement_je_id(ws: &BooksWorkspace, base: &str) -> ErpResult<String> {
    if find_existing_journal(ws, base)?.is_none() {
        return Ok(base.to_string());
    }
    for rev in 2..=1000 {
        let candidate = format!("{base}-R{rev}");
        if find_existing_journal(ws, &candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    Ok(format!("{base}-{}", &uuid::Uuid::now_v7().to_string()[..8]))
}

fn load_active_undeposited_batches(
    ws: &BooksWorkspace,
) -> ErpResult<BTreeMap<String, UndepositedBatchPayload>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_undeposited_batch".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut active = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.undeposited_batch_matched" => {
                if let Ok(b) = serde_json::from_value::<UndepositedBatchPayload>(ev.payload) {
                    active.insert(b.batch_id.clone(), b);
                }
            }
            "books.undeposited_batch_unmatched" => {
                if let Some(bid) = ev.payload.get("batch_id").and_then(|v| v.as_str()) {
                    active.remove(bid);
                }
            }
            _ => {}
        }
    }
    Ok(active)
}

struct StatementState {
    headers: Vec<StatementHeaderPayload>,
    imported_balances: Vec<StatementBalanceImportedPayload>,
    lines: BTreeMap<String, StatementLinePayload>,
    matches: BTreeMap<String, StatementMatchPayload>,
    active_reconciliations: BTreeMap<String, ReconciliationCompletedPayload>,
}

impl StatementState {
    fn header(
        &self,
        date: NaiveDate,
        previous: Option<NaiveDate>,
        saved: bool,
    ) -> Option<&StatementHeaderPayload> {
        self.headers
            .iter()
            .rev()
            .find(|h| h.period_end == Some(date) || h.balance_as_of == Some(date))
            .or_else(|| {
                // Match an imported OFX `<LEDGERBAL>` whose balance/end date falls in the same fiscal
                // month on or before `cutoff_date` (e.g. Friday month-end business day).
                self.headers.iter().rev().find(|h| {
                    h.opening_balance_inferred
                        && h.balance_as_of.or(h.period_end).is_some_and(|d| {
                            d <= date
                                && d.year() == date.year()
                                && d.month() == date.month()
                                && previous.is_none_or(|p| d > p)
                        })
                })
            })
            .or_else(|| {
                self.headers.iter().rev().find(|h| {
                    h.period_end.is_none()
                        && h.balance_as_of.is_none()
                        && h.period_start.is_none_or(|s| s <= date)
                        && !saved
                        && previous.is_none()
                        && self.headers.iter().all(|other| other.period_end.is_none())
                })
            })
    }

    fn matched_entries(&self, through: NaiveDate) -> BTreeMap<String, NaiveDate> {
        self.lines
            .values()
            .filter(|line| line.date <= through && !line.removed && !line.pending)
            .filter_map(|line| {
                self.matches
                    .get(&line.line_id)
                    .map(|m| (m.journal_entry_id.clone(), line.date))
            })
            .collect()
    }
}

pub(crate) fn account_clearances(
    ws: &BooksWorkspace,
    code: &AccountCode,
) -> ErpResult<BTreeMap<String, NaiveDate>> {
    let mut by_id = load_statement_state(ws, code)?.matched_entries(NaiveDate::MAX);
    for statement in load_paper_reconcile_state(ws, code, NaiveDate::MAX)?.completed {
        for id in statement.cleared_entry_ids {
            by_id.entry(id).or_insert(statement.statement_date);
        }
    }
    Ok(by_id)
}

fn load_statement_state(ws: &BooksWorkspace, account: &AccountCode) -> ErpResult<StatementState> {
    let mut headers = Vec::new();
    let mut explicit_stmt_ids = BTreeSet::new();
    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_header".to_string()),
        ..Default::default()
    })? {
        if let Ok(h) = serde_json::from_value::<StatementHeaderPayload>(ev.payload)
            && &h.account_code == account
        {
            explicit_stmt_ids.insert(h.statement_id.clone());
            headers.push(h);
        }
    }

    let mut imported_balances = Vec::new();
    let mut bal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_balance".to_string()),
        ..Default::default()
    })?;
    bal_events.sort_by_key(|ev| ev.seq);
    for ev in bal_events {
        if ev.event_type == "books.statement_balance_imported"
            && let Ok(b) = serde_json::from_value::<StatementBalanceImportedPayload>(ev.payload)
            && &b.account_code == account
        {
            if !explicit_stmt_ids.contains(&b.statement_id) {
                headers.push(StatementHeaderPayload {
                    statement_id: b.statement_id.clone(),
                    account_code: b.account_code.clone(),
                    period_start: b.period_start,
                    period_end: b.period_end,
                    balance_as_of: b.balance_as_of,
                    opening_balance: b.inferred_opening_balance,
                    closing_balance: b.closing_balance,
                    opening_balance_inferred: true,
                    attachment_id: b.attachment_id.clone(),
                    source_label: b.source_label.clone(),
                });
            }
            imported_balances.push(b);
        }
    }

    let mut line_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_line".to_string()),
        ..Default::default()
    })?;
    line_events.sort_by_key(|ev| ev.seq);
    let mut lines = BTreeMap::new();
    for ev in line_events {
        if let Ok(l) = serde_json::from_value::<StatementLinePayload>(ev.payload)
            && &l.account_code == account
        {
            lines.insert(l.line_id.clone(), l);
        }
    }

    let mut match_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_match".to_string()),
        ..Default::default()
    })?;
    match_events.sort_by_key(|ev| ev.seq);
    let mut matches = BTreeMap::new();
    for ev in match_events {
        match ev.event_type.as_str() {
            "books.statement_line_matched" => {
                if let Ok(m) = serde_json::from_value::<StatementMatchPayload>(ev.payload)
                    && &m.account_code == account
                {
                    matches.insert(m.line_id.clone(), m);
                }
            }
            "books.statement_line_unmatched" => {
                if let Some(lid) = ev.payload.get("line_id").and_then(|v| v.as_str()) {
                    matches.remove(lid);
                }
            }
            _ => {}
        }
    }

    let mut rec_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_reconciliation".to_string()),
        ..Default::default()
    })?;
    rec_events.sort_by_key(|ev| ev.seq);
    let mut active_reconciliations = BTreeMap::new();
    for ev in rec_events {
        match ev.event_type.as_str() {
            "books.reconciliation_completed" => {
                if let Ok(mut r) =
                    serde_json::from_value::<ReconciliationCompletedPayload>(ev.payload)
                    && &r.account_code == account
                {
                    r.completed_on = Some(business_date(ev.recorded_at, r.utc_offset_minutes));
                    active_reconciliations.insert(r.reconciliation_id.clone(), r);
                }
            }
            "books.reconciliation_reopened" => {
                if let Some(rid) = ev.payload.get("reconciliation_id").and_then(|v| v.as_str()) {
                    active_reconciliations.remove(rid);
                }
            }
            _ => {}
        }
    }

    Ok(StatementState {
        headers,
        imported_balances,
        lines,
        matches,
        active_reconciliations,
    })
}

fn find_statement_line_any_account(
    ws: &BooksWorkspace,
    line_id: &str,
) -> ErpResult<StatementLinePayload> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_line".to_string()),
        aggregate_id: Some(line_id.to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest = None;
    for ev in events {
        if let Ok(p) = serde_json::from_value::<StatementLinePayload>(ev.payload) {
            latest = Some(p);
        }
    }
    latest.ok_or_else(|| ErpError::NotFound(format!("statement line '{line_id}' not found")))
}

// ============================================================================
// Real US Bank CSV Parser (Chase, Amex, Mercury, Capital One, Pinnacle, QBO CSV)
// ============================================================================

struct ParsedCsvInternal {
    lines: Vec<RawStatementLine>,
    has_debit_credit_columns: bool,
    detected_chase_cc_negative_sales: bool,
}

/// Parses real-world US bank & credit-card CSV statements (Chase, Amex, Mercury, Capital One,
/// Pinnacle Bank, QuickBooks exports) supporting all US date formats, currency formatting,
/// parenthesized negatives `($74.20)`, and two-column `Debit`/`Credit` layouts (`Credit - Debit`).
pub fn parse_csv_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    parse_csv_statement_with_map(raw, None)
}

/// Parses a US bank/card CSV statement with an optional explicit [`CsvColumnMap`] override.
pub fn parse_csv_statement_with_map(
    raw: &str,
    column_map: Option<&CsvColumnMap>,
) -> ErpResult<Vec<RawStatementLine>> {
    Ok(parse_csv_statement_internal(raw, column_map)?.lines)
}

fn normalize_csv_header(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn resolve_explicit_col(headers: &[String], spec: &str) -> ErpResult<usize> {
    let trimmed = spec.trim();
    if let Ok(idx) = trimmed.parse::<usize>()
        && idx < headers.len()
    {
        return Ok(idx);
    }
    let norm = normalize_csv_header(trimmed);
    headers
        .iter()
        .position(|h| h == &norm)
        .ok_or_else(|| ErpError::Validation(format!("CSV column override '{spec}' not found")))
}

fn find_header_by_priority(headers: &[String], candidates: &[&str]) -> Option<usize> {
    for &cand in candidates {
        if let Some(pos) = headers.iter().position(|h| h == cand) {
            return Some(pos);
        }
    }
    None
}

/// Parses all real-world US bank date formats:
/// `YYYY-MM-DD`, `YYYY/MM/DD`, `MM/DD/YYYY`, `M/D/YYYY`, `MM-DD-YYYY`, `M-D-YYYY`,
/// `MM/DD/YY`, `M/D/YY`, `MM-DD-YY`, `M-D-YY`, plus ISO timestamp prefixes.
pub fn parse_flexible_us_date(raw: &str, explicit_format: Option<&str>) -> ErpResult<NaiveDate> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err(ErpError::Validation("empty date value".into()));
    }
    if let Some(fmt) = explicit_format.map(str::trim).filter(|s| !s.is_empty()) {
        return NaiveDate::parse_from_str(trimmed, fmt).map_err(|e| {
            ErpError::Validation(format!("invalid date '{trimmed}' for format '{fmt}': {e}"))
        });
    }
    // Strip trailing time/timezone portion if present (e.g. `2026-06-12T14:30:00Z` or `06/12/2026 12:00:00`).
    let date_part = trimmed
        .split(['T', ' '])
        .next()
        .unwrap_or(trimmed)
        .trim();

    // Dispatch strictly by 4-digit vs 2-digit year position so chrono's `%Y` never greedily
    // parses `6/5/26` as year `0006`!
    for sep in ['-', '/'] {
        let parts: Vec<&str> = date_part.split(sep).collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            let fmt = if parts[0].len() == 4 {
                if sep == '-' { "%Y-%m-%d" } else { "%Y/%m/%d" }
            } else if parts[2].len() == 4 {
                if sep == '-' { "%m-%d-%Y" } else { "%m/%d/%Y" }
            } else if parts[2].len() == 2 {
                if sep == '-' { "%m-%d-%y" } else { "%m/%d/%y" }
            } else {
                continue;
            };
            if let Ok(d) = NaiveDate::parse_from_str(date_part, fmt) {
                return Ok(d);
            }
        }
    }
    Err(ErpError::Validation(format!(
        "unsupported date format '{trimmed}' (expected YYYY-MM-DD, MM/DD/YYYY, M/D/YYYY, MM-DD-YYYY, MM/DD/YY, or M/D/YY)"
    )))
}

/// Parses currency-formatted bank amounts: `$1,234.56`, `-$74.20`, `$-74.20`, `($74.20)`, `(74.20)`, `74.20-`, `+$195.00`.
pub fn parse_flexible_money(raw: &str) -> ErpResult<Decimal> {
    let mut s = raw.trim().trim_matches('"').trim().to_string();
    if s.is_empty() {
        return Err(ErpError::Validation("empty money amount".into()));
    }
    let mut neg = false;
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        neg = true;
        s = s[1..s.len() - 1].trim().to_string();
    }
    if s.ends_with('-') {
        neg = !neg;
        s.pop();
        s = s.trim().to_string();
    }
    let cleaned = s
        .replace("USD", "")
        .replace("usd", "")
        .replace(['$', ',', ' ', '\u{00a0}'], "");
    let val = cleaned
        .parse::<Decimal>()
        .map_err(|e| ErpError::Validation(format!("invalid money amount '{raw}': {e}")))?;
    Ok(normalize_zero(if neg { -val.abs() } else { val }))
}

fn parse_csv_statement_internal(
    raw: &str,
    column_map: Option<&CsvColumnMap>,
) -> ErpResult<ParsedCsvInternal> {
    let stripped = raw.trim_start_matches('\u{feff}');
    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(stripped.as_bytes());
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ErpError::Validation(format!("invalid CSV header: {e}")))?
        .iter()
        .map(normalize_csv_header)
        .collect();

    let date_idx = if let Some(spec) = column_map.and_then(|m| m.date_column.as_deref()) {
        resolve_explicit_col(&headers, spec)?
    } else {
        find_header_by_priority(
            &headers,
            &[
                "posting date",
                "posting_date",
                "post date",
                "post_date",
                "posted date",
                "posted_date",
                "date",
                "date (utc)",
                "date utc",
                "date_utc",
                "transaction date",
                "transaction_date",
                "trans. date",
                "trans date",
                "trans_date",
                "txn date",
                "txn_date",
                "effective date",
                "settlement date",
                "trade date",
                "value date",
            ],
        )
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'date' column".into()))?
    };

    // Secondary date column fallback (e.g. Chase Ink / Capital One have `Post Date` + `Transaction Date`,
    // where pending items may have empty `Post Date` and populated `Transaction Date`).
    let fallback_date_idx = if column_map.and_then(|m| m.date_column.as_ref()).is_some() {
        None
    } else {
        find_header_by_priority(
            &headers,
            &[
                "transaction date",
                "transaction_date",
                "trans. date",
                "trans date",
                "txn date",
                "txn_date",
            ],
        )
        .filter(|&i| i != date_idx)
    };

    let desc_idx = if let Some(spec) = column_map.and_then(|m| m.description_column.as_deref()) {
        resolve_explicit_col(&headers, spec)?
    } else {
        // Prefer `description` / `merchant` / `payee` / `name` BEFORE `details` / `memo`,
        // because Chase Checking puts `"DEBIT"`/`"CREDIT"` in `Details` and the real payee in `Description`!
        find_header_by_priority(
            &headers,
            &[
                "description",
                "bank description",
                "transaction description",
                "original description",
                "merchant",
                "merchant name",
                "merchant_name",
                "payee",
                "vendor",
                "name",
                "memo",
                "details",
                "narrative",
                "particulars",
            ],
        )
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'description' column".into()))?
    };

    let memo_extra_idx = if headers.get(desc_idx).map(String::as_str) == Some("description") {
        find_header_by_priority(&headers, &["memo", "note"]).filter(|&i| i != desc_idx)
    } else {
        None
    };

    let explicit_amt = column_map
        .and_then(|m| m.amount_column.as_deref())
        .map(|s| resolve_explicit_col(&headers, s))
        .transpose()?;
    let explicit_debit = column_map
        .and_then(|m| m.debit_column.as_deref())
        .map(|s| resolve_explicit_col(&headers, s))
        .transpose()?;
    let explicit_credit = column_map
        .and_then(|m| m.credit_column.as_deref())
        .map(|s| resolve_explicit_col(&headers, s))
        .transpose()?;

    let amt_idx = explicit_amt.or_else(|| {
        if explicit_debit.is_some() || explicit_credit.is_some() {
            None
        } else {
            find_header_by_priority(
                &headers,
                &[
                    "amount",
                    "amt",
                    "amount (usd)",
                    "transaction amount",
                    "net amount",
                    "value",
                    "total",
                ],
            )
        }
    });

    let (debit_idx, credit_idx) = if amt_idx.is_none() {
        let d_idx = explicit_debit.or_else(|| {
            find_header_by_priority(
                &headers,
                &[
                    "debit",
                    "debits",
                    "debit amount",
                    "withdrawal",
                    "withdrawals",
                    "payment",
                    "payments",
                    "outflow",
                    "charge",
                    "charges",
                    "money out",
                ],
            )
        });
        let c_idx = explicit_credit.or_else(|| {
            find_header_by_priority(
                &headers,
                &[
                    "credit",
                    "credits",
                    "credit amount",
                    "deposit",
                    "deposits",
                    "inflow",
                    "money in",
                ],
            )
        });
        if d_idx.is_none() && c_idx.is_none() {
            return Err(ErpError::Validation(
                "CSV statement missing 'amount' or 'debit'/'credit' columns".into(),
            ));
        }
        (d_idx, c_idx)
    } else {
        (None, None)
    };
    let has_debit_credit_columns = amt_idx.is_none() && (debit_idx.is_some() || credit_idx.is_some());

    let id_idx = if let Some(spec) = column_map.and_then(|m| m.external_id_column.as_deref()) {
        Some(resolve_explicit_col(&headers, spec)?)
    } else {
        find_header_by_priority(
            &headers,
            &[
                "id",
                "external_id",
                "external id",
                "fitid",
                "transaction id",
                "transaction_id",
                "trans id",
                "ref",
                "reference",
                "confirmation",
                "trace number",
            ],
        )
    };

    let check_idx = if let Some(spec) = column_map.and_then(|m| m.check_number_column.as_deref()) {
        Some(resolve_explicit_col(&headers, spec)?)
    } else {
        find_header_by_priority(
            &headers,
            &[
                "check number",
                "check_number",
                "check #",
                "check#",
                "check no",
                "check no.",
                "check or slip #",
                "check/slip #",
                "checknum",
                "check",
                "cheque number",
            ],
        )
    };

    let pending_idx = if let Some(spec) = column_map.and_then(|m| m.status_column.as_deref()) {
        Some(resolve_explicit_col(&headers, spec)?)
    } else {
        find_header_by_priority(&headers, &["pending", "status"])
    };

    let type_idx = find_header_by_priority(&headers, &["type", "transaction type", "txn type"]);
    let explicit_date_fmt = column_map.and_then(|m| m.date_format.as_deref());

    let mut out = Vec::new();
    let mut saw_neg_sale = false;
    let mut saw_pos_sale = false;

    for (row_num, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| {
            ErpError::Validation(format!("invalid CSV row {}: {e}", row_num + 2))
        })?;
        let mut raw_date = rec.get(date_idx).unwrap_or("").trim();
        let mut date_came_from_fallback = false;
        if raw_date.is_empty()
            && let Some(fb) = fallback_date_idx
        {
            raw_date = rec.get(fb).unwrap_or("").trim();
            date_came_from_fallback = true;
        }
        if raw_date.is_empty() {
            continue;
        }
        let date = parse_flexible_us_date(raw_date, explicit_date_fmt).map_err(|e| {
            ErpError::Validation(format!("row {}: {e}", row_num + 2))
        })?;

        let base_desc = rec.get(desc_idx).unwrap_or("").trim();
        let extra_memo = memo_extra_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let desc = match extra_memo {
            Some(m) if !base_desc.is_empty() && !base_desc.to_ascii_lowercase().contains(&m.to_ascii_lowercase()) => {
                format!("{base_desc} — {m}")
            }
            Some(m) if base_desc.is_empty() => m.to_string(),
            _ => base_desc.to_string(),
        };

        let amount = if let Some(a_idx) = amt_idx {
            let raw_amt = rec.get(a_idx).unwrap_or("").trim();
            if raw_amt.is_empty() {
                continue;
            }
            parse_flexible_money(raw_amt).map_err(|e| {
                ErpError::Validation(format!("row {}: {e}", row_num + 2))
            })?
        } else {
            let raw_debit = debit_idx.and_then(|i| rec.get(i)).unwrap_or("").trim();
            let raw_credit = credit_idx.and_then(|i| rec.get(i)).unwrap_or("").trim();
            if raw_debit.is_empty() && raw_credit.is_empty() {
                continue;
            }
            let debit_mag = if raw_debit.is_empty() {
                Decimal::ZERO
            } else {
                parse_flexible_money(raw_debit)
                    .map_err(|e| ErpError::Validation(format!("row {} debit: {e}", row_num + 2)))?
                    .abs()
            };
            let credit_mag = if raw_credit.is_empty() {
                Decimal::ZERO
            } else {
                parse_flexible_money(raw_credit)
                    .map_err(|e| ErpError::Validation(format!("row {} credit: {e}", row_num + 2)))?
                    .abs()
            };
            normalize_zero(credit_mag - debit_mag)
        };

        if let Some(t_idx) = type_idx {
            let t_val = rec.get(t_idx).unwrap_or("").trim().to_ascii_lowercase();
            if matches!(t_val.as_str(), "sale" | "purchase" | "fee" | "charge") {
                if amount < Decimal::ZERO {
                    saw_neg_sale = true;
                } else if amount > Decimal::ZERO {
                    saw_pos_sale = true;
                }
            }
        }

        let external_id = id_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let check_number = check_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let pending = pending_idx
            .and_then(|i| rec.get(i))
            .map(|s| {
                matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "pending" | "processing"
                )
            })
            .unwrap_or(date_came_from_fallback);

        out.push(RawStatementLine {
            date,
            external_id,
            description: desc,
            amount,
            pending,
            replaces_pending_id: None,
            removed: false,
            check_number,
        });
    }

    Ok(ParsedCsvInternal {
        lines: out,
        has_debit_credit_columns,
        detected_chase_cc_negative_sales: saw_neg_sale && !saw_pos_sale,
    })
}

// ============================================================================
// OFX / QFX / QBO Parser (SGML v1 & XML v2)
// ============================================================================

/// Parses SGML/XML OFX / QFX / QBO `<STMTTRN>` transaction blocks cleanly offline,
/// including `<CHECKNUM>`.
pub fn parse_ofx_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    Ok(parse_ofx_statement_full(raw)?.lines)
}

/// Parses an OFX / QFX / QBO document into transactions PLUS envelope metadata:
/// `<CREDITCARDMSGSRSV1>`/`<CCSTMTTRNRS>`/`<CCACCTFROM>` detection, `<CHECKNUM>`,
/// `<LEDGERBAL><BALAMT>` + `<DTASOF>`, and `<DTSTART>` / `<DTEND>`.
pub fn parse_ofx_statement_full(raw: &str) -> ErpResult<ParsedOfxStatement> {
    let upper = raw.to_ascii_uppercase();
    let is_credit_card = upper.contains("<CREDITCARDMSGSRSV1>")
        || upper.contains("<CCSTMTTRNRS>")
        || upper.contains("<CCSTMTRS>")
        || upper.contains("<CCACCTFROM>");

    // Extract account ID from <BANKACCTFROM> or <CCACCTFROM>.
    let account_id = extract_ofx_section(raw, &upper, "CCACCTFROM")
        .or_else(|| extract_ofx_section(raw, &upper, "BANKACCTFROM"))
        .and_then(|sec| extract_ofx_tag(sec, "ACCTID"))
        .filter(|s| !s.is_empty());

    // Extract statement date range <DTSTART> / <DTEND> from <BANKTRANLIST> header (before first <STMTTRN>).
    let tranlist_header = if let Some(bt_pos) = upper.find("<BANKTRANLIST>") {
        let after = bt_pos + "<BANKTRANLIST>".len();
        let stop = upper[after..]
            .find("<STMTTRN>")
            .or_else(|| upper[after..].find("</BANKTRANLIST>"))
            .map(|rel| after + rel)
            .unwrap_or(raw.len());
        &raw[after..stop]
    } else {
        raw
    };
    let period_start = extract_ofx_tag(tranlist_header, "DTSTART")
        .and_then(|s| parse_ofx_date(&s).ok());
    let period_end = extract_ofx_tag(tranlist_header, "DTEND")
        .and_then(|s| parse_ofx_date(&s).ok());

    // Extract <LEDGERBAL><BALAMT> and <DTASOF> strictly inside <LEDGERBAL>.
    let (ledger_balance, balance_as_of) =
        if let Some(lb_sec) = extract_ofx_section(raw, &upper, "LEDGERBAL") {
            let bal = extract_ofx_tag(lb_sec, "BALAMT")
                .map(|s| parse_ofx_decimal(&s))
                .transpose()?;
            let as_of = extract_ofx_tag(lb_sec, "DTASOF")
                .and_then(|s| parse_ofx_date(&s).ok());
            (bal, as_of)
        } else {
            (None, None)
        };

    // Parse every <STMTTRN> block (works with or without closing </STMTTRN> tags in OFX 1.x SGML!).
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = upper[cursor..].find("<STMTTRN>") {
        let start = cursor + rel_start + "<STMTTRN>".len();
        let next_close = upper[start..].find("</STMTTRN>");
        let next_open = upper[start..].find("<STMTTRN>");
        let next_list_end = upper[start..].find("</BANKTRANLIST>");
        let end_rel = [next_close, next_open, next_list_end]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(raw.len() - start);
        let end = start + end_rel;
        let block = &raw[start..end];
        cursor = if next_close == Some(end_rel) {
            end + "</STMTTRN>".len()
        } else {
            end
        };

        let dt_raw = extract_ofx_tag(block, "DTPOSTED").unwrap_or_default();
        let date = parse_ofx_date(&dt_raw)?;

        let amt_raw = extract_ofx_tag(block, "TRNAMT")
            .ok_or_else(|| ErpError::Validation("OFX STMTTRN missing <TRNAMT>".into()))?;
        let amount = parse_ofx_decimal(&amt_raw)?;

        let fitid = extract_ofx_tag(block, "FITID").filter(|s| !s.is_empty());
        let check_number = extract_ofx_tag(block, "CHECKNUM").filter(|s| !s.is_empty());
        let name = extract_ofx_tag(block, "NAME")
            .map(|s| unescape_ofx_entities(&s))
            .unwrap_or_default();
        let memo = extract_ofx_tag(block, "MEMO")
            .map(|s| unescape_ofx_entities(&s))
            .unwrap_or_default();
        let description = match (name.is_empty(), memo.is_empty()) {
            (false, false) => {
                if name.eq_ignore_ascii_case(&memo) {
                    name
                } else {
                    format!("{name} — {memo}")
                }
            }
            (false, true) => name,
            (true, false) => memo,
            (true, true) => "OFX Transaction".to_string(),
        };
        out.push(RawStatementLine {
            date,
            external_id: fitid,
            description,
            amount,
            pending: false,
            replaces_pending_id: None,
            removed: false,
            check_number,
        });
    }

    Ok(ParsedOfxStatement {
        lines: out,
        is_credit_card,
        ledger_balance,
        balance_as_of,
        period_start,
        period_end,
        account_id,
    })
}

fn extract_ofx_section<'a>(raw: &'a str, upper: &str, tag: &str) -> Option<&'a str> {
    let open = format!("<{}>", tag.to_ascii_uppercase());
    let close = format!("</{}>", tag.to_ascii_uppercase());
    let start_pos = upper.find(&open)? + open.len();
    let end_rel = upper[start_pos..]
        .find(&close)
        .or_else(|| upper[start_pos..].find("<AVAILBAL>"))
        .or_else(|| upper[start_pos..].find("</STMTRS>"))
        .or_else(|| upper[start_pos..].find("</CCSTMTRS>"))
        .unwrap_or(raw.len() - start_pos);
    Some(&raw[start_pos..start_pos + end_rel])
}

fn parse_ofx_date(raw: &str) -> ErpResult<NaiveDate> {
    let dt_digits: String = raw.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
    if dt_digits.len() != 8 {
        return Err(ErpError::Validation(format!(
            "invalid OFX date value '{raw}'"
        )));
    }
    NaiveDate::parse_from_str(&dt_digits, "%Y%m%d")
        .map_err(|e| ErpError::Validation(format!("invalid OFX date '{dt_digits}': {e}")))
}

fn parse_ofx_decimal(raw: &str) -> ErpResult<Decimal> {
    let cleaned = raw.trim().replace([',', '$', ' '], "");
    cleaned
        .parse::<Decimal>()
        .map_err(|e| ErpError::Validation(format!("invalid OFX decimal '{raw}': {e}")))
}

fn unescape_ofx_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn extract_ofx_tag(block: &str, tag: &str) -> Option<String> {
    let needle = format!("<{}>", tag.to_ascii_uppercase());
    let upper = block.to_ascii_uppercase();
    let idx = upper.find(&needle)?;
    let rest = &block[idx + needle.len()..];
    let val_end = rest.find(['<', '\n', '\r']).unwrap_or(rest.len());
    Some(rest[..val_end].trim().to_string())
}

fn parse_json_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    serde_json::from_str(raw)
        .map_err(|e| ErpError::Validation(format!("invalid JSON statement lines: {e}")))
}

/// Parses a Plaid `/transactions/sync`-shaped sandbox fixture JSON (`added`, `modified`, `removed`)
/// into the exact same [`RawStatementLine`] pipeline as CSV/OFX files!
/// Note: Plaid uses positive for outflow and negative for inflow on depository accounts;
/// this adapter normalizes depository accounts to bank-checking sign (`+deposit / -withdrawal`)
/// unless `already_signed: true` is specified on the fixture.
pub fn parse_plaid_sandbox_feed(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| ErpError::Validation(format!("invalid Plaid sandbox fixture JSON: {e}")))?;
    let already_signed = val
        .get("already_signed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut out = Vec::new();

    for key in ["added", "modified"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                let date_str = item
                    .get("date")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ErpError::Validation("Plaid fixture txn missing 'date'".into())
                    })?;
                let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").map_err(|e| {
                    ErpError::Validation(format!("invalid Plaid fixture date '{date_str}': {e}"))
                })?;
                let raw_amt_val = item.get("amount").ok_or_else(|| {
                    ErpError::Validation("Plaid fixture txn missing 'amount'".into())
                })?;
                let raw_amt: Decimal = if let Some(s) = raw_amt_val.as_str() {
                    s.parse()
                        .map_err(|e| ErpError::Validation(format!("invalid amount '{s}': {e}")))?
                } else if let Some(f) = raw_amt_val.as_f64() {
                    Decimal::try_from(f)
                        .map_err(|e| ErpError::Validation(format!("invalid float amount: {e}")))?
                } else {
                    return Err(ErpError::Validation("invalid Plaid fixture amount".into()));
                };
                let amount = if already_signed { raw_amt } else { -raw_amt };
                let desc = item
                    .get("name")
                    .or_else(|| item.get("merchant_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Feed transaction")
                    .to_string();
                let ext = item
                    .get("transaction_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let pending = item
                    .get("pending")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let replaces_pending_id = item
                    .get("pending_transaction_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let check_number = item
                    .get("check_number")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                out.push(RawStatementLine {
                    date,
                    external_id: ext,
                    description: desc,
                    amount,
                    pending,
                    replaces_pending_id,
                    removed: false,
                    check_number,
                });
            }
        }
    }

    if let Some(arr) = val.get("removed").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(tid) = item.get("transaction_id").and_then(|v| v.as_str()) {
                out.push(RawStatementLine {
                    date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    external_id: Some(tid.to_string()),
                    description: "Removed pending authorization".to_string(),
                    amount: Decimal::ZERO,
                    pending: true,
                    replaces_pending_id: None,
                    removed: true,
                    check_number: None,
                });
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    use bomcad_erp_core::Currency;
    use tempfile::TempDir;

    use crate::accounts::{
        CreateAccountRequest, OpeningBalanceLine, OpeningBalanceRequest, create_account,
        list_accounts, record_opening_balances, record_transfer, TransferRequest,
    };
    use crate::builds_sales::{
        CreateInvoiceRequest, InvoiceLineInput, RecordCustomerPaymentRequest,
        create_customer_invoice, record_customer_payment,
    };
    use crate::vault::CreateCompanyRequest;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("derek")
    }

    fn make_vault(tmp: &TempDir, name: &str) -> BooksWorkspace {
        let ws = BooksWorkspace::create_blank(
            tmp.path().join(name),
            CreateCompanyRequest {
                company_code: "FARM01".into(),
                legal_name: "Heartland Farm & Service LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: Some("47-1234567".into()),
                street: None,
                city: Some("Omaha".into()),
                state: Some("NE".into()),
                postal_code: Some("68102".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        // Ensure farm/service COA accounts exist in test vault regardless of default_books_accounts.
        let extras = [
            (accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", AccountType::Asset, AccountRole::Other),
            (accounts::FIXED_ASSETS, "Fixed Assets & Equipment", AccountType::Asset, AccountRole::Other),
            (accounts::OPERATING_LOC, "Operating Line of Credit", AccountType::Liability, AccountRole::Other),
            (accounts::LOANS_PAYABLE, "Equipment Loans Payable", AccountType::Liability, AccountRole::Other),
            (accounts::FUEL_OIL_EXPENSE, "Fuel & Oil", AccountType::Expense, AccountRole::Expense),
            (accounts::INTEREST_EXPENSE, "Interest Expense", AccountType::Expense, AccountRole::Expense),
        ];
        let existing = load_accounts_catalog(&ws).unwrap();
        for (code, acct_name, acct_type, role) in extras {
            if !existing.contains_key(&AccountCode::from(code)) {
                create_account(
                    &ws,
                    CreateAccountRequest {
                        code: code.into(),
                        name: acct_name.into(),
                        account_type: acct_type,
                        role,
                        tax_line_hint: None,
                        sign_off: owner(),
                    },
                )
                .unwrap();
            }
        }
        ws
    }

    #[test]
    fn chase_ink_credit_card_ofx_sign_inversion_posts_positive_fuel_and_increases_liability() {
        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp, "cc-ofx");

        // Opening balance: $5,000 checking, $333.25 Chase Ink card balance owed.
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-CC".into(),
                date: d(2026, 6, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("5000.00"), side: Some("debit".into()) },
                    OpeningBalanceLine { account: "2050".into(), amount: dec("333.25"), side: Some("credit".into()) },
                    OpeningBalanceLine { account: "3000".into(), amount: dec("4666.75"), side: Some("credit".into()) },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Record the $333.25 Chase Ink payment from Checking.
        let pmt_je = record_transfer(
            &ws,
            TransferRequest {
                transfer_id: "CC-PMT-JUN".into(),
                date: d(2026, 6, 20),
                from_account: "1100".into(),
                to_account: "2050".into(),
                amount: dec("333.25"),
                memo: "Chase Ink autopay".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Real Chase Ink Business Unlimited OFX: purchase is -74.20, payment is +333.25,
        // ledger balance owed ($74.20) is -74.20!
        let chase_ink_ofx = r#"OFXHEADER:100
DATA:OFXSGML
<OFX>
  <CREDITCARDMSGSRSV1>
    <CCSTMTTRNRS>
      <CCSTMTRS>
        <CURDEF>USD
        <CCACCTFROM>
          <ACCTID>4242
        </CCACCTFROM>
        <BANKTRANLIST>
          <DTSTART>20260601000000
          <DTEND>20260630235959
          <STMTTRN>
            <TRNTYPE>DEBIT
            <DTPOSTED>20260612120000
            <TRNAMT>-74.20
            <FITID>CHASE-20260612-SHELL
            <NAME>SHELL OIL 5742
            <MEMO>DIESEL FUEL
          </STMTTRN>
          <STMTTRN>
            <TRNTYPE>CREDIT
            <DTPOSTED>20260620120000
            <TRNAMT>+333.25
            <FITID>CHASE-20260620-PMT
            <NAME>PAYMENT THANK YOU
          </STMTTRN>
        </BANKTRANLIST>
        <LEDGERBAL>
          <BALAMT>-74.20
          <DTASOF>20260630120000
        </LEDGERBAL>
      </CCSTMTRS>
    </CCSTMTTRNRS>
  </CREDITCARDMSGSRSV1>
</OFX>"#;

        let imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "2050".into(),
                format: StatementFormat::Ofx,
                source_label: "chase-ink-2026-06.qbo".into(),
                sign_convention: None,
                statement_id: Some("CHASE-INK-2026-06".into()),
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: Some(chase_ink_ofx.into()),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();

        assert_eq!(imp.imported_count, 2);
        assert!(imp.detected_credit_card_ofx);
        assert!(imp.signs_inverted);
        assert_eq!(imp.statement_balance, Some(dec("74.20")));
        assert_eq!(imp.balance_as_of, Some(d(2026, 6, 30)));
        assert_eq!(imp.period_start, Some(d(2026, 6, 1)));
        assert_eq!(imp.period_end, Some(d(2026, 6, 30)));

        let lines = list_statement_lines(&ws, "2050").unwrap();
        let fuel_line = lines
            .iter()
            .find(|l| l.external_id.as_deref() == Some("CHASE-20260612-SHELL"))
            .unwrap();
        let pmt_line = lines
            .iter()
            .find(|l| l.external_id.as_deref() == Some("CHASE-20260620-PMT"))
            .unwrap();
        assert_eq!(fuel_line.amount, dec("74.20"));
        assert_eq!(pmt_line.amount, dec("-333.25"));

        // Categorize Shell diesel -> MUST post Dr 6400 Fuel & Oil +74.20 / Cr 2050 Credit Card +74.20!
        let fuel_match = create_and_match_from_statement(
            &ws,
            CreateFromLineRequest {
                line_id: fuel_line.line_id.clone(),
                category_account: accounts::FUEL_OIL_EXPENSE.into(),
                memo: "Diesel for F-250".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let fuel_je = find_existing_journal(&ws, &fuel_match.journal_entry_id)
            .unwrap()
            .unwrap();
        let fuel_dr = fuel_je
            .entry
            .lines
            .iter()
            .find(|l| l.account.as_str() == accounts::FUEL_OIL_EXPENSE)
            .unwrap();
        let card_cr = fuel_je
            .entry
            .lines
            .iter()
            .find(|l| l.account.as_str() == "2050")
            .unwrap();
        assert_eq!(fuel_dr.debit, dec("74.20"), "fuel expense must be positive debit");
        assert_eq!(fuel_dr.credit, dec("0.00"));
        assert_eq!(card_cr.credit, dec("74.20"), "credit card liability must increase (credit)");
        assert_eq!(card_cr.debit, dec("0.00"));

        // Match payment line to the Checking->Card transfer!
        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: pmt_line.line_id.clone(),
                journal_entry_id: pmt_je.entry.id,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Verify natural account balances: 6400 Fuel = +74.20, 2050 Card = +74.20!
        let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        let fuel_bal = accts.iter().find(|a| a.code.as_str() == "6400").unwrap().balance;
        let card_bal = accts.iter().find(|a| a.code.as_str() == "2050").unwrap().balance;
        assert_eq!(fuel_bal, dec("74.20"));
        assert_eq!(card_bal, dec("74.20"));

        let statement = reconcile_statement(
            &ws,
            ReconcileStatusRequest {
                account_code: "2050".into(),
                cutoff_date: d(2026, 6, 30),
                statement_opening: None,
                statement_closing: None,
            },
        )
        .unwrap();
        assert_eq!(statement.period_start, Some(d(2026, 6, 1)));
        let mut matched: Vec<_> = statement.cleared.iter().map(|line| line.amount).collect();
        matched.sort();
        assert_eq!(matched, [dec("-333.25"), dec("74.20")]);
        let rec = statement.report;
        assert!(rec.review_notes().is_empty());
        assert_eq!(rec.status, "ready_to_lock");
        assert_eq!(rec.statement_opening, dec("333.25"));
        assert_eq!(rec.statement_closing, dec("74.20"));
        assert_eq!(rec.reconciliation_difference, dec("0.00"));
        assert!(rec.is_reconciled);
    }

    #[test]
    fn real_us_bank_csvs_and_qbo_checknum_ledgerbal_parse_cleanly() {
        // 1. Chase Checking CSV (MM/DD/YYYY + M/D/YYYY + Check or Slip # + Details vs Description)
        let chase_chk = "\u{feff}Details,Posting Date,Description,Amount,Type,Balance,Check or Slip #\n\
            DEBIT,06/12/2026,\"SHELL OIL 5742\",-74.20,DEBIT_CARD,14250.75,\n\
            CHECK,6/15/2026,\"CHECK 1042\",-450.00,CHECK_PAID,13800.75,1042\n\
            CREDIT,06/19/2026,\"MOBILE DEPOSIT\",195.00,ACH_CREDIT,13995.75,\n";
        let rows = parse_csv_statement(chase_chk).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].date, d(2026, 6, 12));
        assert_eq!(rows[0].description, "SHELL OIL 5742");
        assert_eq!(rows[0].amount, dec("-74.20"));
        assert_eq!(rows[1].date, d(2026, 6, 15));
        assert_eq!(rows[1].check_number.as_deref(), Some("1042"));
        assert_eq!(rows[2].amount, dec("195.00"));

        // 2. Amex CSV (M/D/YY, MM/DD/YY, $, parenthesized negative)
        let amex_csv = "Date,Description,Amount\n\
            6/5/26,\"HOME DEPOT #3201\",\"$128.45\"\n\
            06/20/26,\"AUTOPAY PAYMENT\",\"($333.25)\"\n";
        let rows = parse_csv_statement(amex_csv).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].date, d(2026, 6, 5));
        assert_eq!(rows[0].amount, dec("128.45"));
        assert_eq!(rows[1].date, d(2026, 6, 20));
        assert_eq!(rows[1].amount, dec("-333.25"));

        // 3. Mercury CSV (Date (UTC), MM-DD-YYYY, ($1,250.50), Pending status, Check Number)
        let mercury_csv = "Date (UTC),Description,Amount,Status,Reference,Check Number\n\
            06-12-2026,Gusto Payroll,-3200.00,Sent,MERC-001,\n\
            06-15-2026,Acme Supply,\"($1,250.50)\",Pending,MERC-002,\n\
            06-18-2026,Landlord Rent,-2000.00,Sent,MERC-003,1043\n";
        let rows = parse_csv_statement(mercury_csv).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].date, d(2026, 6, 12));
        assert_eq!(rows[0].external_id.as_deref(), Some("MERC-001"));
        assert_eq!(rows[1].amount, dec("-1250.50"));
        assert!(rows[1].pending);
        assert_eq!(rows[2].check_number.as_deref(), Some("1043"));

        // 4. Capital One two-column Debit / Credit CSV
        let capone_csv = "Transaction Date,Posted Date,Card No.,Description,Category,Debit,Credit\n\
            2026-06-12,2026-06-13,4242,SHELL OIL 5742,Gas,74.20,\n\
            2026-06-20,2026-06-20,4242,AUTOPAY PYMT,Payment,,333.25\n";
        let rows = parse_csv_statement(capone_csv).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].date, d(2026, 6, 13));
        assert_eq!(rows[0].amount, dec("-74.20"));
        assert_eq!(rows[1].amount, dec("333.25"));

        // 5. Pinnacle Bank / QuickBooks two-column Debit/Credit CSV (Trans. Date + Details + $)
        let pinnacle_csv = "Trans. Date,Check #,Details,Debit,Credit\n\
            6/10/2026,1044,\"OPPD Electric\",\"$425.00\",\n\
            6/14/2026,,\"Mobile Check Deposit\",,\"$1,950.00\"\n";
        let rows = parse_csv_statement(pinnacle_csv).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].date, d(2026, 6, 10));
        assert_eq!(rows[0].check_number.as_deref(), Some("1044"));
        assert_eq!(rows[0].description, "OPPD Electric");
        assert_eq!(rows[0].amount, dec("-425.00"));
        assert_eq!(rows[1].amount, dec("1950.00"));

        // 6. Explicit csv_column_map override for non-standard bank headers
        let custom_csv = "When,PayeeName,MoneyOut,MoneyIn,Chq\n\
            15-06-2026,Coop Feed,500.00,,2001\n\
            16-06-2026,Grain Elevator,,12000.00,\n";
        let map = CsvColumnMap {
            date_column: Some("When".into()),
            description_column: Some("PayeeName".into()),
            debit_column: Some("MoneyOut".into()),
            credit_column: Some("MoneyIn".into()),
            check_number_column: Some("Chq".into()),
            date_format: Some("%d-%m-%Y".into()),
            ..Default::default()
        };
        let rows = parse_csv_statement_with_map(custom_csv, Some(&map)).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].date, d(2026, 6, 15));
        assert_eq!(rows[0].amount, dec("-500.00"));
        assert_eq!(rows[0].check_number.as_deref(), Some("2001"));
        assert_eq!(rows[1].amount, dec("12000.00"));

        // 7. QBO checking file with <CHECKNUM>, <LEDGERBAL><BALAMT>, <DTSTART>, <DTEND>, <DTASOF>
        let qbo = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKACCTFROM><ACCTID>9988</BANKACCTFROM>\
            <BANKTRANLIST><DTSTART>20260601<DTEND>20260630\
            <STMTTRN><TRNTYPE>CHECK<DTPOSTED>20260615<TRNAMT>-450.00<FITID>CHK1042<CHECKNUM>1042<NAME>SEED &amp; FERTILIZER CO\
            <STMTTRN><TRNTYPE>DEP<DTPOSTED>20260619<TRNAMT>195.00<FITID>DEP195<NAME>MOBILE DEPOSIT\
            </BANKTRANLIST><LEDGERBAL><BALAMT>14250.75<DTASOF>20260630</LEDGERBAL>\
            </STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";
        let parsed = parse_ofx_statement_full(qbo).unwrap();
        assert!(!parsed.is_credit_card);
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].check_number.as_deref(), Some("1042"));
        assert_eq!(parsed.lines[0].description, "SEED & FERTILIZER CO");
        assert_eq!(parsed.ledger_balance, Some(dec("14250.75")));
        assert_eq!(parsed.balance_as_of, Some(d(2026, 6, 30)));
        assert_eq!(parsed.period_start, Some(d(2026, 6, 1)));
        assert_eq!(parsed.period_end, Some(d(2026, 6, 30)));
    }

    #[test]
    fn undeposited_funds_many_to_one_batch_deposit_and_unmatch_works() {
        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp, "uf-batch");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-UF".into(),
                date: d(2026, 6, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("1000.00"), side: Some("debit".into()) },
                    OpeningBalanceLine { account: "3000".into(), amount: dec("1000.00"), side: Some("credit".into()) },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 3 homeowner mowing invoices ($65 each) paid by check into 1120 Undeposited Funds.
        let mut payment_jes = Vec::new();
        for i in 1..=3 {
            let inv_id = format!("MOW-00{i}");
            create_customer_invoice(
                &ws,
                CreateInvoiceRequest {
                    invoice_id: inv_id.clone(),
                    date: d(2026, 6, 12),
                    due_date: Some(d(2026, 6, 27)),
                    customer_id: format!("HOME-{i}"),
                    customer_name: format!("Homeowner {i}"),
                    shipment_id: None,
                    estimate_id: None,
                    revenue_account: Some("4300".into()),
                    lines: vec![InvoiceLineInput {
                        part_id: "MOW".into(),
                        description: "Weekly lawn mow".into(),
                        quantity: dec("1"),
                        unit_price: dec("65.00"),
                        is_service: true,
                    }],
                    tax_amount: None,
                    tax_note: String::new(),
                    sign_off: owner(),
                },
            )
            .unwrap();
            let pay = record_customer_payment(
                &ws,
                RecordCustomerPaymentRequest {
                    payment_id: format!("CHK-PAY-{i}"),
                    invoice_id: inv_id,
                    date: d(2026, 6, 13),
                    amount: dec("65.00"),
                    deposit_account: accounts::UNDEPOSITED_FUNDS.into(),
                    reference: format!("Homeowner check #{i}"),
                    sign_off: owner(),
                },
            )
            .unwrap();
            payment_jes.push(pay.journal.entry.id);
        }

        let open_uf = list_undeposited_receipts(&ws, None).unwrap();
        assert_eq!(open_uf.len(), 3);

        // Import bank statement with ONE $195.00 mobile check deposit.
        let imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Csv,
                source_label: "checking.csv".into(),
                sign_convention: None,
                statement_id: Some("CHK-UF-2026-06".into()),
                period_start: Some(d(2026, 6, 1)),
                period_end: Some(d(2026, 6, 30)),
                opening_balance: Some(dec("1000.00")),
                closing_balance: Some(dec("1195.00")),
                raw_content: Some(
                    "Date,Description,Amount\n06/15/2026,MOBILE CHECK DEPOSIT 3 ITEMS,195.00\n"
                        .into(),
                ),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();

        let dep_line_id = imp.line_ids[0].clone();
        let batch = match_undeposited_batch(
            &ws,
            MatchUndepositedBatchRequest {
                line_id: dep_line_id.clone(),
                receipt_journal_ids: payment_jes.clone(),
                undeposited_funds_account: accounts::UNDEPOSITED_FUNDS.into(),
                memo: "Friday mobile deposit (3 mowing checks)".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        assert_eq!(batch.total_amount, dec("195.00"));
        assert_eq!(batch.matched_receipt_journal_ids.len(), 3);
        assert!(list_undeposited_receipts(&ws, None).unwrap().is_empty());

        let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "1100").unwrap().balance, dec("1195.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "1120").unwrap().balance, dec("0.00"));

        // Verify unmatch + reversal restores the 3 undeposited receipts cleanly!
        let unm = unmatch_statement_line(
            &ws,
            UnmatchLineRequest {
                line_id: dep_line_id.clone(),
                reason: "Wrong deposit batch".into(),
                reverse_created_journal: true,
                reversal_date: Some(d(2026, 6, 15)),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(unm.reversed_journal_id.is_some());
        assert_eq!(list_undeposited_receipts(&ws, None).unwrap().len(), 3);

        // Re-match cleanly to prove unmatch is reversible without version conflicts!
        let rematch = match_undeposited_batch(
            &ws,
            MatchUndepositedBatchRequest {
                line_id: dep_line_id,
                receipt_journal_ids: payment_jes,
                undeposited_funds_account: accounts::UNDEPOSITED_FUNDS.into(),
                memo: "Confirmed mobile deposit".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(rematch.total_amount, dec("195.00"));
        let rec = reconciliation_status(
            &ws,
            ReconcileStatusRequest {
                account_code: "1100".into(),
                cutoff_date: d(2026, 6, 30),
                statement_opening: None,
                statement_closing: None,
            },
        )
        .unwrap();
        assert!(rec.is_reconciled, "reconciles cleanly even after unmatch+reversal+rematch: {:?}", rec);
    }

    #[test]
    fn multi_line_bank_splits_80_20_utility_and_loan_pi_plus_payee_rules_and_loc_reconciliation() {
        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp, "splits-rules-loc");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-FARM".into(),
                date: d(2026, 6, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("20000.00"), side: Some("debit".into()) },
                    OpeningBalanceLine { account: "2310".into(), amount: dec("50000.00"), side: Some("credit".into()) },
                    OpeningBalanceLine { account: "2500".into(), amount: dec("120000.00"), side: Some("credit".into()) },
                    OpeningBalanceLine { account: "1500".into(), amount: dec("150000.00"), side: Some("debit".into()) },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Upsert deterministic payee rules (contains + regex) with DimensionTags!
        upsert_payee_rule(
            &ws,
            UpsertPayeeRuleRequest {
                rule_id: "RULE-OPPD".into(),
                pattern: "OPPD".into(),
                match_kind: PayeeMatchKind::Contains,
                target_account: "6350".into(),
                account_code_filter: Some("1100".into()),
                memo_template: Some("OPPD Farm Electricity".into()),
                dimensions: Some(
                    DimensionTags::new()
                        .with_enterprise("Row Crops")
                        .with_tax_line_hint("Schedule F Line 30"),
                ),
                priority: 10,
                active: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        upsert_payee_rule(
            &ws,
            UpsertPayeeRuleRequest {
                rule_id: "RULE-DEERE-LOAN".into(),
                pattern: r"JOHN\s+DEERE\s+FIN".into(),
                match_kind: PayeeMatchKind::Regex,
                target_account: "2500".into(),
                account_code_filter: None,
                memo_template: Some("Combine Loan P+I".into()),
                dimensions: Some(DimensionTags::new().with_enterprise("Corn")),
                priority: 20,
                active: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(list_payee_rules(&ws).unwrap().len(), 2);

        // Import Checking statement with OPPD $500 utility + John Deere Combine Loan $3,200 P+I + $4,000 LOC paydown.
        let chk_csv = "Posting Date,Description,Amount\n\
            06/10/2026,OPPD ELECTRIC UTILITY,-500.00\n\
            06/15/2026,JOHN DEERE FINANCIAL COMBINE,-3200.00\n\
            06/20/2026,FIRST NATIONAL LOC PAYDOWN,-4000.00\n";
        let imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Csv,
                source_label: "farm-chk.csv".into(),
                sign_convention: None,
                statement_id: Some("CHK-FARM-2026-06".into()),
                period_start: Some(d(2026, 6, 1)),
                period_end: Some(d(2026, 6, 30)),
                opening_balance: Some(dec("20000.00")),
                closing_balance: Some(dec("12300.00")),
                raw_content: Some(chk_csv.into()),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();

        let suggestions = suggest_statement_categorizations(&ws, "1100").unwrap();
        assert_eq!(suggestions.len(), 2);
        assert!(suggestions.iter().any(|s| s.rule_id == "RULE-OPPD"
            && s.suggested_account.as_str() == "6350"
            && s.suggested_dimensions.as_ref().and_then(|d| d.enterprise.as_deref()) == Some("Row Crops")));
        assert!(suggestions.iter().any(|s| s.rule_id == "RULE-DEERE-LOAN"
            && s.suggested_account.as_str() == "2500"));

        // 80/20 Farm/Personal OPPD Utility split ($400 Expense 6350 + $100 Equity Owner's Draw 3300).
        let oppd_match = create_split_and_match_from_statement(
            &ws,
            CreateSplitFromLineRequest {
                line_id: imp.line_ids[0].clone(),
                splits: vec![
                    BankSplitLineInput {
                        account_code: "6350".into(),
                        amount: dec("400.00"),
                        memo: "80% farm utility".into(),
                        dimensions: Some(
                            DimensionTags::new()
                                .with_enterprise("Row Crops")
                                .with_field_tract("North-80"),
                        ),
                    },
                    BankSplitLineInput {
                        account_code: "3300".into(),
                        amount: dec("100.00"),
                        memo: "20% personal farmhouse draw".into(),
                        dimensions: None,
                    },
                ],
                memo: "OPPD June 80/20 split".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let oppd_je = find_existing_journal(&ws, &oppd_match.journal_entry_id)
            .unwrap()
            .unwrap();
        assert_eq!(oppd_je.entry.lines.len(), 3);
        assert_eq!(
            oppd_je.entry.lines[1]
                .dimensions
                .as_ref()
                .and_then(|d| d.field_tract.as_deref()),
            Some("North-80")
        );

        // Combine Loan P+I split ($2,450 Liability 2500 Principal + $750 Expense 6550 Interest).
        let loan_match = create_split_and_match_from_statement(
            &ws,
            CreateSplitFromLineRequest {
                line_id: imp.line_ids[1].clone(),
                splits: vec![
                    BankSplitLineInput {
                        account_code: "2500".into(),
                        amount: dec("2450.00"),
                        memo: "Combine loan principal".into(),
                        dimensions: None,
                    },
                    BankSplitLineInput {
                        account_code: "6550".into(),
                        amount: dec("750.00"),
                        memo: "Combine loan interest".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("Corn")),
                    },
                ],
                memo: "John Deere Combine P+I".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // LOC paydown ($4,000 Liability 2310).
        let loc_match = create_split_and_match_from_statement(
            &ws,
            CreateSplitFromLineRequest {
                line_id: imp.line_ids[2].clone(),
                splits: vec![BankSplitLineInput {
                    account_code: "2310".into(),
                    amount: dec("4000.00"),
                    memo: "Operating LOC paydown".into(),
                    dimensions: None,
                }],
                memo: "LOC paydown".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "6350").unwrap().balance, dec("400.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "3300").unwrap().balance, dec("-100.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "2500").unwrap().balance, dec("117550.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "6550").unwrap().balance, dec("750.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "2310").unwrap().balance, dec("46000.00"));

        // Reconcile Operating LOC (2310) AND Combine Loan (2500) directly!
        let loc_imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "2310".into(),
                format: StatementFormat::Csv,
                source_label: "loc-2026-06.csv".into(),
                sign_convention: None,
                statement_id: Some("LOC-2026-06".into()),
                period_start: Some(d(2026, 6, 1)),
                period_end: Some(d(2026, 6, 30)),
                opening_balance: Some(dec("50000.00")),
                closing_balance: Some(dec("46000.00")),
                raw_content: Some("Date,Description,Amount\n06/20/2026,Principal Paydown,-4000.00\n".into()),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: loc_imp.line_ids[0].clone(),
                journal_entry_id: loc_match.journal_entry_id,
                sign_off: owner(),
            },
        )
        .unwrap();
        let loc_rec = complete_reconciliation(
            &ws,
            CompleteReconciliationRequest {
                utc_offset_minutes: None,
                reconciliation_id: "REC-LOC-2026-06".into(),
                account_code: "2310".into(),
                cutoff_date: d(2026, 6, 30),
                statement_opening: dec("50000.00"),
                statement_closing: dec("46000.00"),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(loc_rec.is_reconciled);
        assert_eq!(loc_rec.status, "reconciled_locked");

        let loan_imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "2500".into(),
                format: StatementFormat::Csv,
                source_label: "loan-2026-06.csv".into(),
                sign_convention: None,
                statement_id: Some("LOAN-2026-06".into()),
                period_start: Some(d(2026, 6, 1)),
                period_end: Some(d(2026, 6, 30)),
                opening_balance: Some(dec("120000.00")),
                closing_balance: Some(dec("117550.00")),
                raw_content: Some("Date,Description,Amount\n06/15/2026,Principal Payment,-2450.00\n".into()),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: loan_imp.line_ids[0].clone(),
                journal_entry_id: loan_match.journal_entry_id,
                sign_off: owner(),
            },
        )
        .unwrap();
        let loan_rec = complete_reconciliation(
            &ws,
            CompleteReconciliationRequest {
                utc_offset_minutes: None,
                reconciliation_id: "REC-LOAN-2026-06".into(),
                account_code: "2500".into(),
                cutoff_date: d(2026, 6, 30),
                statement_opening: dec("120000.00"),
                statement_closing: dec("117550.00"),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(loan_rec.is_reconciled);
        assert_eq!(loan_rec.status, "reconciled_locked");
    }

    #[test]
    fn explicit_invert_signs_override_chase_cc_csv_and_qbo_ledgerbal_unblocks_month_close() {
        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp, "override-and-qbo-close");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-QBO".into(),
                date: d(2026, 6, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("2000.00"), side: Some("debit".into()) },
                    OpeningBalanceLine { account: "3000".into(), amount: dec("2000.00"), side: Some("credit".into()) },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 1. Checking QBO with <LEDGERBAL>1925.80 and NO manual opening/closing balances supplied.
        let qbo_chk = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>\
            <DTSTART>20260601<DTEND>20260630\
            <STMTTRN><TRNTYPE>CHECK<DTPOSTED>20260612<TRNAMT>-74.20<FITID>QBO-1<CHECKNUM>1042<NAME>SHELL DIESEL</STMTTRN>\
            </BANKTRANLIST><LEDGERBAL><BALAMT>1925.80<DTASOF>20260630</LEDGERBAL>\
            </STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";
        let qbo_imp = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Ofx,
                source_label: "checking-june.qbo".into(),
                sign_convention: None,
                statement_id: Some("QBO-CHK-2026-06".into()),
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: Some(qbo_chk.into()),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(qbo_imp.statement_balance, Some(dec("1925.80")));
        create_and_match_from_statement(
            &ws,
            CreateFromLineRequest {
                line_id: qbo_imp.line_ids[0].clone(),
                category_account: accounts::FUEL_OIL_EXPENSE.into(),
                memo: "Diesel".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Month close MUST succeed using the automatically imported <LEDGERBAL> (no `missing_statement`!)
        let closed = crate::reports::close_month(
            &ws,
            crate::reports::CloseMonthRequest {
                year: 2026,
                month: 6,
                require_bank_reconciliation: true,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(closed.ledger_balanced);
        assert_eq!(closed.bank_reconciliations_verified.len(), 1);
        assert_eq!(
            closed.bank_reconciliations_verified[0].statement_closing,
            dec("1925.80")
        );

        // 2. Explicit `invert_signs: Some(true)` override on custom CSV into 2050 Credit Card (July).
        let custom_card_csv = "Transaction Date,Description,Amount\n07/05/2026,SHELL OIL,-85.00\n";
        let inv_imp = import_statement_with_options(
            &ws,
            ImportStatementOptionsRequest {
                account_code: "2050".into(),
                format: StatementFormat::Csv,
                source_label: "card-july.csv".into(),
                sign_convention: None,
                statement_id: Some("CARD-2026-07".into()),
                period_start: Some(d(2026, 7, 1)),
                period_end: Some(d(2026, 7, 31)),
                opening_balance: Some(dec("0.00")),
                closing_balance: Some(dec("85.00")),
                raw_content: Some(custom_card_csv.into()),
                lines: vec![],
                invert_signs: Some(true),
                csv_column_map: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(inv_imp.signs_inverted);
        let card_lines = list_statement_lines(&ws, "2050").unwrap();
        assert_eq!(card_lines[0].amount, dec("85.00"));
        create_and_match_from_statement(
            &ws,
            CreateFromLineRequest {
                line_id: card_lines[0].line_id.clone(),
                category_account: accounts::FUEL_OIL_EXPENSE.into(),
                memo: "July diesel".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let accts_jul = list_accounts(&ws, d(2026, 7, 31)).unwrap();
        assert_eq!(
            accts_jul.iter().find(|a| a.code.as_str() == "2050").unwrap().balance,
            dec("85.00")
        );
        assert_eq!(
            accts_jul.iter().find(|a| a.code.as_str() == "6400").unwrap().balance,
            dec("159.20")
        );

        // C9: Verify `filename` serde alias maps to `source_label` cleanly!
        let parsed: ImportStatementOptionsRequest = serde_json::from_value(serde_json::json!({
            "account_code": "1100",
            "format": "csv",
            "filename": "chase-2026-07.csv",
            "raw_content": "Date,Description,Amount\n07/01/2026,Test,-10.00\n"
        }))
        .unwrap();
        assert_eq!(parsed.source_label, "chase-2026-07.csv");
    }

    #[test]
    fn paper_reconciled_check_turns_cleared_and_blocks_void_until_reopened() {
        use crate::checks::{
            CheckSplitLine, CheckStatus, VoidCheckRequest, WriteCheckRequest, list_checks,
            void_check, write_check,
        };

        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp, "paper-check-lock");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-PAPER-CHK".into(),
                date: d(2026, 6, 1),
                memo: "Opening checking balance".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("5000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("5000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        let chk = write_check(
            &ws,
            WriteCheckRequest {
                check_id: Some("CHK-PAPER-1".into()),
                check_number: Some("1051".into()),
                bank_account_code: "1100".into(),
                date: d(2026, 6, 12),
                payee_vendor_id: None,
                payee_name: "Heartland Seed Co.".into(),
                memo: "Seed corn delivery".into(),
                lines: vec![CheckSplitLine {
                    account_code: accounts::OFFICE_SHOP_SUPPLIES.into(),
                    amount: dec("1250.00"),
                    memo: "Seed corn".into(),
                    dimensions: None,
                }],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(chk.status, CheckStatus::Issued);

        paper_reconcile_toggle(
            &ws,
            PaperReconcileToggleRequest {
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                journal_entry_id: chk.journal_entry_id.clone(),
                cleared: Some(true),
                ending_balance: Some(dec("3750.00")),
                sign_off: owner(),
            },
        )
        .unwrap();
        let completed = paper_reconcile_complete(
            &ws,
            PaperReconcileCompleteRequest {
                utc_offset_minutes: None,
                reconciliation_id: Some("PAPER-JUN-2026".into()),
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                ending_balance: dec("3750.00"),
                opening_balance: None,
                cleared_entry_ids: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert!(completed.is_completed);
        let revisited = paper_reconcile_status(
            &ws,
            PaperReconcileStatusRequest {
                account_code: "1100".into(),
                statement_date: d(2026, 6, 30),
                ending_balance: None,
                opening_balance: Some(Decimal::ZERO),
            },
        )
        .unwrap();
        assert_eq!(revisited, completed);

        let cleared_list = list_checks(&ws).unwrap();
        assert_eq!(cleared_list.len(), 1);
        assert_eq!(cleared_list[0].status, CheckStatus::Cleared);
        assert_eq!(
            cleared_list[0].cleared_statement_line_id.as_deref(),
            Some("paper_reconciliation:PAPER-JUN-2026")
        );

        let void_err = void_check(
            &ws,
            VoidCheckRequest {
                check_id: chk.check_id.clone(),
                void_date: d(2026, 6, 30),
                reason: "Attempt void while paper reconciled".into(),
                sign_off: owner(),
            },
        )
        .unwrap_err();
        assert!(
            void_err.to_string().contains("paper reconciliation"),
            "unexpected void error: {void_err}"
        );

        paper_reconcile_reopen(
            &ws,
            PaperReconcileReopenRequest {
                reconciliation_id: "PAPER-JUN-2026".into(),
                reason: "Correcting June check".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let reopened_list = list_checks(&ws).unwrap();
        assert_eq!(reopened_list[0].status, CheckStatus::Issued);
        let voided = void_check(
            &ws,
            VoidCheckRequest {
                check_id: chk.check_id,
                void_date: d(2026, 6, 30),
                reason: "Void after reopening paper reconciliation".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(voided.status, CheckStatus::Voided);
    }
}
