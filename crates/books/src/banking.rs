mod matching;
mod parsers;
mod reconcile;
pub use matching::*;
pub use parsers::*;
pub use reconcile::*;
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
    register_delta, register_entries, require_active_account,
};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, fmt_money_2,
    round_ccy,
};
use crate::workspace::BooksWorkspace;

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
    /// Non-blocking review warnings emitted during statement import (for example, a re-downloaded
    /// reference whose description changed while date and amount stayed identical).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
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

    let saved_csv_invert = if is_liab_acct && req.format == StatementFormat::Csv {
        load_saved_csv_invert_signs(ws, &acct.code)?
    } else {
        None
    };

    // Determine whether parsed transaction signs must be inverted into `sign_conv`:
    // - Explicit `req.invert_signs` wins and is remembered per liability account for CSV imports.
    // - Standard OFX/QFX/QBO Credit Card / Operating LOC / Loan files report charges/draws as
    //   negative (`-74.20`) and payments/credits as positive (`+333.25`).
    // - Recognized Chase Ink / 2-column Debit-Credit card CSVs invert automatically.
    // - Generic single-amount CSVs on liability accounts fail closed until charge direction is
    //   confirmed once (`invert_signs: Some(true|false)`), preventing silent sign reversal.
    let should_invert = match req.invert_signs {
        Some(explicit) => explicit,
        None => {
            if sign_conv == StatementSignConvention::CreditCard {
                match req.format {
                    StatementFormat::Ofx => detected_credit_card_ofx || is_liab_acct,
                    StatementFormat::Csv => {
                        let bal_inferred = match (req.opening_balance, req.closing_balance) {
                            (Some(open), Some(close)) => {
                                let raw_net: Decimal = parsed_lines
                                    .iter()
                                    .filter(|l| !l.pending && !l.removed)
                                    .map(|l| l.amount)
                                    .sum();
                                let expected_delta = close - open;
                                if !raw_net.is_zero() && raw_net == expected_delta {
                                    Some(false)
                                } else if !raw_net.is_zero() && -raw_net == expected_delta {
                                    Some(true)
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };
                        if csv_auto_invert_for_card {
                            true
                        } else if let Some(inferred) = bal_inferred {
                            inferred
                        } else if let Some(saved) = saved_csv_invert {
                            saved
                        } else if is_liab_acct
                            && req.raw_content.is_some()
                            && parsed_lines.iter().any(|l| !l.amount.is_zero())
                        {
                            let preview: Vec<String> = parsed_lines
                                .iter()
                                .take(3)
                                .map(|l| {
                                    format!(
                                        "{} '{}' raw={}",
                                        l.date,
                                        l.description.trim(),
                                        fmt_money_2(l.amount)
                                    )
                                })
                                .collect();
                            return Err(ErpError::Validation(format!(
                                "Ambiguous credit-card CSV sign convention for account '{}' ({}): generic single-amount CSVs vary by card issuer. Preview: [{}]. Confirm charge direction with --invert-signs true (invert_signs=true) when purchases are negative and payments are positive, or --invert-signs false (invert_signs=false) when purchases are positive and payments are negative. Once confirmed, this mapping is remembered for account '{}'.",
                                acct.code.as_str(),
                                acct.name,
                                preview.join("; "),
                                acct.code.as_str()
                            )));
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            } else {
                false
            }
        }
    };
    let should_persist_sign_pref = is_liab_acct
        && req.format == StatementFormat::Csv
        && req.invert_signs.is_some()
        && saved_csv_invert != Some(should_invert);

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

    let import_id = format!("IMP-{}", uuid::Uuid::now_v7().simple());
    let stmt_id = req
        .statement_id
        .clone()
        .unwrap_or_else(|| format!("STMT-{}-{}", acct.code.as_str(), &attachment.sha256[..8]));

    let acct_code = acct.code.clone();
    ws.post_events(|| {
        // Replay existing imported statement lines inside the snapshot retry loop so concurrent
        // imports of the same statement serialize cleanly without duplicate audit events.
        let existing = load_statement_state(ws, &acct_code)?;
        let mut existing_by_dedup: BTreeMap<String, StatementLinePayload> = BTreeMap::new();
        let mut existing_by_ext: BTreeMap<String, StatementLinePayload> = BTreeMap::new();
        for line in existing.lines.values() {
            existing_by_dedup.insert(line.dedup_key.clone(), line.clone());
            if let Some(ref ext) = line.external_id {
                existing_by_ext.insert(ext.clone(), line.clone());
            }
        }

        let mut batch = Vec::new();
        let mut warnings = Vec::new();

        if should_persist_sign_pref {
            batch.push(EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_sign_pref",
                acct_code.as_str(),
                "books.statement_sign_preference_recorded",
                serde_json::json!({
                    "account_code": acct_code.as_str(),
                    "invert_signs": should_invert,
                    "sign_convention": sign_conv,
                }),
            ));
        }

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

    // Track per-file occurrence index for identical (date, desc, amount) lines without external IDs
    // so two genuine identical charges in one statement both import cleanly, while re-importing
    // the exact same file (or overlapping file with those same 2 charges) skips both cleanly.
    let mut per_file_occ: BTreeMap<(NaiveDate, String, String), usize> = BTreeMap::new();
    let mut batch_ext_occ: BTreeMap<(String, NaiveDate, String), usize> = BTreeMap::new();
    let mut imported_count = 0usize;
    let mut duplicate_skipped_count = 0usize;
    let mut updated_pending_count = 0usize;
    let mut removed_pending_count = 0usize;
    let mut line_ids = Vec::new();

    for raw_line in parsed_lines.clone() {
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

        // Compute deterministic, file-order-independent dedup key:
        // - With external_id: track per-file occurrence index on (external_id, date, amount).
        //   Occurrence #1 uses `ext|<acct>|<ext>` unless that key already holds a different date or
        //   amount (recurring reference), in which case it uses `ext_dated|<acct>|<ext>|<date>|<amt>|1`.
        //   Occurrence #k (k >= 2) always uses `ext_dated|<acct>|<ext>|<date>|<amt>|<k>`, so
        //   importing [row1] then [row1, row2] yields the exact same rows as importing [row1, row2].
        //   A re-download with identical (external_id, date, amount) and revised description skips
        //   duplicate insertion and records a review warning instead of inflating statement activity.
        // - Without external_id: key on (account, date, description, amount, per-file occurrence #k).
        let mut dedup_key = if let Some(ref ext) = ext_opt {
            let ext_occ_key = (ext.clone(), raw_line.date, fmt_money_2(amt));
            let occ = batch_ext_occ.entry(ext_occ_key).or_insert(0);
            *occ += 1;
            if *occ == 1 {
                format!("ext|{}|{}", acct.code.as_str(), ext)
            } else {
                format!(
                    "ext_dated|{}|{}|{}|{}|{}",
                    acct.code.as_str(),
                    ext,
                    raw_line.date,
                    fmt_money_2(amt),
                    *occ
                )
            }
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
                continue;
            }
            if !prev.pending
                && !raw_line.pending
                && (prev.amount != amt || prev.date != raw_line.date)
                && let Some(ref ext) = ext_opt
            {
                if prev.date == raw_line.date && prev.amount != amt {
                    warnings.push(format!(
                        "Reference '{}' on {} already exists with amount {}; imported revised amount {} separately for reconciliation review",
                        ext,
                        raw_line.date,
                        fmt_money_2(prev.amount),
                        fmt_money_2(amt)
                    ));
                }
                dedup_key = format!(
                    "ext_dated|{}|{}|{}|{}|1",
                    acct.code.as_str(),
                    ext,
                    raw_line.date,
                    fmt_money_2(amt),
                );
                if let Some(prev_dated) = existing_by_dedup.get(&dedup_key) {
                    if !prev_dated.description.eq_ignore_ascii_case(&norm_desc) {
                        warnings.push(format!(
                            "Skipped duplicate reference '{}' on {} ({}): description changed from '{}' to '{}'",
                            ext,
                            raw_line.date,
                            fmt_money_2(amt),
                            prev_dated.description,
                            norm_desc
                        ));
                    }
                    duplicate_skipped_count += 1;
                    line_ids.push(prev_dated.line_id.clone());
                    continue;
                }
            } else {
                if let Some(ref ext) = ext_opt
                    && !prev.description.eq_ignore_ascii_case(&norm_desc)
                {
                    warnings.push(format!(
                        "Skipped duplicate reference '{}' on {} ({}): description changed from '{}' to '{}'",
                        ext,
                        raw_line.date,
                        fmt_money_2(amt),
                        prev.description,
                        norm_desc
                    ));
                }
                duplicate_skipped_count += 1;
                line_ids.push(prev.line_id.clone());
                continue;
            }
        }

        let line_id = format!(
            "STL-{}-{}",
            acct.code.as_str(),
            &crate::workspace::sha256_hex(dedup_key.as_bytes())[..12]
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

        Ok((
            StatementImportResult {
                import_id: import_id.clone(),
                account_code: acct_code.clone(),
                attachment_id: attachment.attachment_id.clone(),
                mode: mode.clone(),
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
                warnings,
            },
            batch,
        ))
    })
}

fn load_saved_csv_invert_signs(
    ws: &BooksWorkspace,
    account: &AccountCode,
) -> ErpResult<Option<bool>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_sign_pref".to_string()),
        aggregate_id: Some(account.as_str().to_string()),
        event_type: Some("books.statement_sign_preference_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    Ok(events
        .last()
        .and_then(|ev| ev.payload.get("invert_signs").and_then(|v| v.as_bool())))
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


#[cfg(test)]
mod tests;
