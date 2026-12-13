#![forbid(unsafe_code)]
//! QuickBooks Desktop (`.IIF`), QuickBooks CSV (COA, Trial Balance, Customers, Vendors, GL),
//! and QuickBooks Online (QBO JSON) migration importer with automatic Trial Balance tie-out.
//!
//! Guarantees:
//! - Parses QuickBooks Desktop `.IIF` (`!ACCNT`, `!CUST`, `!VEND`, `!INVITEM`, `!TRNS`/`!SPL`/`ENDTRNS`)
//!   with tab-delimited quoted strings, `MM/DD/YYYY` dates, `Parent:Child` account hierarchy,
//!   QuickBooks `CLASS` analytical dimensions, and QuickBooks signed-amount conventions
//!   (positive = Debit, negative = Credit).
//! - Parses QuickBooks CSV reports (Chart of Accounts, Trial Balance, Customers, Vendors,
//!   General Ledger) and QBO JSON exports (`Account`, `Customer`, `Vendor`, `Item`,
//!   `JournalEntry`, `Invoice`, `Bill`, optional `TrialBalance`).
//! - Performs strict Trial Balance tie-out (`DR == CR` per transaction AND aggregate TB variance
//!   == `$0.00` AND exact tie-out against source Trial Balance when supplied).
//! - Fails closed on `commit: true` if ANY transaction is unbalanced or ANY error exists,
//!   writing ZERO rows to `MasterStore` or `TenantDb`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::str::FromStr;

use bomcad_books::{
    AccountRole, ActionSignOff, BooksWorkspace, CreateAccountV2Request, CreateCompanyRequest,
    create_account, load_accounts_catalog,
};
use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, Currency, CustomerId, DimensionTags, ErpError,
    ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry,
    JournalLine, PartId, Unit, VendorId, accounts,
};
use bomcad_master::{
    CustomerRecord, Form1099Type, ItemKind, ItemRecord, MasterEntity, MasterStore, PostalAddress,
    UpsertAccountInput, VendorRecord,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MIGRATION_WRITER_ID: &str = "qb-migrator";

/// Supported QuickBooks input formats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickBooksFormat {
    #[default]
    Auto,
    Iif,
    Csv,
    QboJson,
}

impl QuickBooksFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Iif => "iif",
            Self::Csv => "csv",
            Self::QboJson => "qbo_json",
        }
    }
}

impl FromStr for QuickBooksFormat {
    type Err = ErpError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Ok(Self::Auto),
            "iif" | "qbd" | "qb_iif" => Ok(Self::Iif),
            "csv" => Ok(Self::Csv),
            "qbo_json" | "qbo-json" | "qbo" | "json" => Ok(Self::QboJson),
            other => Err(ErpError::Validation(format!(
                "unsupported QuickBooks format '{other}'; expected auto, iif, csv, or qbo_json"
            ))),
        }
    }
}

/// Optional source Trial Balance expectations to tie out against to `$0.00`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedTrialBalance {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub total_debits: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub total_credits: Option<Decimal>,
    /// Expected net balance (`debit - credit`) per account code or account name.
    #[serde(default)]
    pub account_net_balances: BTreeMap<String, Decimal>,
}

/// Configuration for [`QuickBooksImporter`].
#[derive(Debug, Clone)]
pub struct QuickBooksImportOptions {
    pub company: CompanyCode,
    pub currency: Currency,
    pub format: QuickBooksFormat,
    /// When `false` (default), runs full parsing, mapping, and Trial Balance tie-out without writing.
    pub commit: bool,
    pub actor_id: String,
    /// Default posting date used for Trial Balance CSV imports lacking a Date column.
    pub as_of_date: NaiveDate,
    /// Optional explicit source Trial Balance totals / per-account balances to verify to `$0.00`.
    pub expected_tb: Option<ExpectedTrialBalance>,
}

impl Default for QuickBooksImportOptions {
    fn default() -> Self {
        Self {
            company: CompanyCode::new("US01"),
            currency: Currency::USD,
            format: QuickBooksFormat::Auto,
            commit: false,
            actor_id: "migration".to_string(),
            as_of_date: Utc::now().date_naive(),
            expected_tb: None,
        }
    }
}

impl QuickBooksImportOptions {
    /// Parses an ISO `YYYY-MM-DD` date string into `self.as_of_date`.
    pub fn with_as_of_iso(mut self, iso_date: &str) -> ErpResult<Self> {
        let parsed = NaiveDate::parse_from_str(iso_date.trim(), "%Y-%m-%d").map_err(|_| {
            ErpError::Validation(format!(
                "invalid date '{iso_date}'; expected YYYY-MM-DD"
            ))
        })?;
        self.as_of_date = parsed;
        Ok(self)
    }
}

/// Per-account Trial Balance tie-out line included in [`MigrationTieOutReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountTieOutLine {
    pub account_code: String,
    pub account_name: String,
    pub account_type: AccountType,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_debit_minus_credit: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub source_expected_net: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub variance: Decimal,
}

/// Structured dry-run preview & commit verification report for QuickBooks migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationTieOutReport {
    pub source_format: String,
    pub company: CompanyCode,
    pub commit_requested: bool,
    pub committed: bool,
    pub accounts_mapped: usize,
    pub customers: usize,
    pub vendors: usize,
    pub items: usize,
    pub transactions: usize,
    pub journal_lines: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_credits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_variance: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub source_trial_balance_debits: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub source_trial_balance_credits: Option<Decimal>,
    pub balanced: bool,
    pub tied_out_to_source: bool,
    pub accounts_persisted: usize,
    pub customers_persisted: usize,
    pub vendors_persisted: usize,
    pub items_persisted: usize,
    pub journals_persisted: usize,
    pub trial_balance_lines: Vec<AccountTieOutLine>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Staged QuickBooks account mapped to canonical BOMCAD COA fields.
#[derive(Debug, Clone)]
struct StagedAccount {
    code: String,
    name: String,
    full_name: String,
    account_type: AccountType,
    parent_code: Option<String>,
    role: Option<String>,
    is_control: bool,
    is_active: bool,
}

#[derive(Debug, Default)]
struct StagedMigration {
    detected_format: String,
    accounts: Vec<StagedAccount>,
    /// Case-insensitive lookup by QuickBooks name, full_name, accnum, or QBO id -> AccountCode.
    account_lookup: BTreeMap<String, String>,
    used_codes: BTreeSet<String>,
    next_code_counters: BTreeMap<u32, u32>,
    customers: BTreeMap<String, CustomerRecord>,
    vendors: BTreeMap<String, VendorRecord>,
    items: BTreeMap<String, ItemRecord>,
    journals: Vec<JournalEntry>,
    seen_journal_ids: BTreeSet<String>,
    source_tb_debits: Option<Decimal>,
    source_tb_credits: Option<Decimal>,
    source_account_nets: BTreeMap<String, Decimal>,
    warnings: Vec<String>,
    errors: Vec<String>,
}

impl StagedMigration {
    fn new(format_label: impl Into<String>) -> Self {
        Self {
            detected_format: format_label.into(),
            ..Default::default()
        }
    }

    fn allocate_account_code(&mut self, account_type: AccountType, role: Option<&str>, name: &str) -> String {
        let lower = name.trim().to_ascii_lowercase();
        let canonical = match lower.as_str() {
            "checking" | "operating checking" | "cash" | "cash on hand" => Some(accounts::CASH),
            "undeposited funds" => Some(accounts::UNDEPOSITED_FUNDS),
            "accounts receivable" | "accounts receivable (a/r)" | "a/r" => {
                Some(accounts::ACCOUNTS_RECEIVABLE)
            }
            "inventory" | "inventory asset" => Some(accounts::INVENTORY_RAW),
            "prepaid expenses" => Some(accounts::PREPAID_EXPENSES),
            "accumulated depreciation" => Some(accounts::ACCUMULATED_DEPRECIATION),
            "accounts payable" | "accounts payable (a/p)" | "a/p" => {
                Some(accounts::ACCOUNTS_PAYABLE)
            }
            "sales tax payable" => Some(accounts::TAX_PAYABLE),
            "opening balance equity" => Some(accounts::COMMON_STOCK),
            "retained earnings" => Some(accounts::RETAINED_EARNINGS),
            "owner's draw" | "owners draw" | "owner's equity:draws" => Some(accounts::OWNERS_DRAW),
            "cost of goods sold" | "cogs" => Some(accounts::COGS),
            _ => None,
        };
        if let Some(code) = canonical
            && !self.used_codes.contains(code)
        {
            self.used_codes.insert(code.to_string());
            return code.to_string();
        }

        let base: u32 = match (account_type, role) {
            (AccountType::Asset, Some("bank")) => 1100,
            (AccountType::Asset, Some("receivable")) => 1200,
            (AccountType::Asset, Some("inventory")) => 1300,
            (AccountType::Asset, _) => 1500,
            (AccountType::ContraAsset, _) => 1590,
            (AccountType::Liability, Some("credit_card")) => 2050,
            (AccountType::Liability, Some("payable")) => 2100,
            (AccountType::Liability, Some("tax_payable")) => 2200,
            (AccountType::Liability, _) => 2400,
            (AccountType::Clearing, _) => 2110,
            (AccountType::Equity, _) => 3000,
            (AccountType::Revenue, _) => 4000,
            (AccountType::Expense, Some("cogs")) => 5000,
            (AccountType::Expense, _) => 6000,
        };
        let counter = self.next_code_counters.entry(base).or_insert(base);
        loop {
            let candidate = format!("{:04}", *counter);
            *counter += 1;
            if !self.used_codes.contains(&candidate) {
                self.used_codes.insert(candidate.clone());
                return candidate;
            }
        }
    }

    fn register_account(
        &mut self,
        full_name: &str,
        explicit_code: Option<&str>,
        external_id: Option<&str>,
        account_type: AccountType,
        role: Option<String>,
        is_control: bool,
        is_active: bool,
    ) -> String {
        let full_trim = full_name.trim();
        let norm_full = normalize_key(full_trim);

        if let Some(existing_code) = self.account_lookup.get(&norm_full).cloned() {
            if let Some(ext_id) = external_id.map(str::trim).filter(|s| !s.is_empty()) {
                self.account_lookup
                    .insert(format!("id:{}", normalize_key(ext_id)), existing_code.clone());
            }
            return existing_code;
        }

        // Handle QuickBooks `Parent:Child` nesting: ensure parent exists first.
        let (parent_full_name, display_name) = match full_trim.rsplit_once(':') {
            Some((parent, child)) if !parent.trim().is_empty() && !child.trim().is_empty() => {
                let p_trim = parent.trim();
                if !self.account_lookup.contains_key(&normalize_key(p_trim)) {
                    self.register_account(
                        p_trim,
                        None,
                        None,
                        account_type,
                        role.clone(),
                        false,
                        true,
                    );
                }
                (Some(p_trim.to_string()), child.trim().to_string())
            }
            _ => (None, full_trim.to_string()),
        };

        let code = match explicit_code.map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) if !self.used_codes.contains(c) => {
                self.used_codes.insert(c.to_string());
                c.to_string()
            }
            Some(c) => {
                // If explicit code already maps to another account, reuse if same name or allocate fresh.
                if let Some(existing) = self.accounts.iter().find(|a| a.code == c)
                    && normalize_key(&existing.full_name) == norm_full
                {
                    return c.to_string();
                }
                let fresh = self.allocate_account_code(account_type, role.as_deref(), &display_name);
                self.warnings.push(format!(
                    "Duplicate account number '{c}' on '{full_trim}'; assigned '{fresh}'"
                ));
                fresh
            }
            None => self.allocate_account_code(account_type, role.as_deref(), &display_name),
        };

        let parent_code = parent_full_name
            .as_deref()
            .and_then(|p| self.account_lookup.get(&normalize_key(p)).cloned());

        self.account_lookup.insert(norm_full, code.clone());
        self.account_lookup
            .entry(normalize_key(&display_name))
            .or_insert_with(|| code.clone());
        self.account_lookup
            .insert(normalize_key(&code), code.clone());
        if let Some(ext_id) = external_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.account_lookup
                .insert(format!("id:{}", normalize_key(ext_id)), code.clone());
        }

        self.accounts.push(StagedAccount {
            code: code.clone(),
            name: display_name,
            full_name: full_trim.to_string(),
            account_type,
            parent_code,
            role,
            is_control,
            is_active,
        });

        code
    }

    fn resolve_or_infer_account(&mut self, name_or_code: &str, ref_id: Option<&str>) -> String {
        if let Some(id) = ref_id.map(str::trim).filter(|s| !s.is_empty())
            && let Some(code) = self.account_lookup.get(&format!("id:{}", normalize_key(id)))
        {
            return code.clone();
        }
        let raw = name_or_code.trim();
        let norm = normalize_key(raw);
        if let Some(code) = self.account_lookup.get(&norm) {
            return code.clone();
        }
        // Check leading account code prefix such as "1100 Checking" or "1100 · Checking".
        if let Some((first_tok, rest)) = raw.split_once(|c: char| c.is_whitespace() || c == '·') {
            let tok = first_tok.trim();
            if tok.len() >= 3
                && tok.len() <= 10
                && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            {
                if let Some(code) = self.account_lookup.get(&normalize_key(tok)) {
                    return code.clone();
                }
                let rest_name = rest.trim_start_matches(['·', '-', ' ']).trim();
                let acct_name = if rest_name.is_empty() { raw } else { rest_name };
                let (acct_type, role, is_ctrl) = infer_account_type_from_name(acct_name);
                let code = self.register_account(
                    acct_name,
                    Some(tok),
                    ref_id,
                    acct_type,
                    role.map(ToOwned::to_owned),
                    is_ctrl,
                    true,
                );
                self.account_lookup.insert(norm, code.clone());
                self.warnings.push(format!(
                    "Account '{raw}' was not pre-declared in COA; inferred as {acct_type:?} ({code})"
                ));
                return code;
            }
        }

        let (acct_type, role, is_ctrl) = infer_account_type_from_name(raw);
        let code = self.register_account(
            raw,
            None,
            ref_id,
            acct_type,
            role.map(ToOwned::to_owned),
            is_ctrl,
            true,
        );
        self.warnings.push(format!(
            "Account '{raw}' was not pre-declared in COA; inferred as {acct_type:?} ({code})"
        ));
        code
    }

    fn unique_journal_id(&mut self, preferred: &str) -> String {
        let base = preferred.trim();
        let base = if base.is_empty() { "QB-JE" } else { base };
        if self.seen_journal_ids.insert(base.to_string()) {
            return base.to_string();
        }
        let mut idx = 2usize;
        loop {
            let candidate = format!("{base}-{idx}");
            if self.seen_journal_ids.insert(candidate.clone()) {
                return candidate;
            }
            idx += 1;
        }
    }
}

/// QuickBooks `.IIF` / CSV / QBO JSON importer with Trial Balance tie-out and atomic persistence.
pub struct QuickBooksImporter;

impl QuickBooksImporter {
    /// Imports QuickBooks payload text (`.IIF`, CSV, or QBO JSON) into `db` (dry-run when `options.commit == false`).
    pub fn import_payload(
        payload: &str,
        db: &TenantDb,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        Self::import_payload_with_books(payload, db, None, options)
    }

    /// Imports QuickBooks payload text into `db` and optionally syncs into the tenant's `BooksWorkspace` directory.
    pub fn import_payload_with_books(
        payload: &str,
        db: &TenantDb,
        books_vault_dir: Option<&Path>,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        let trimmed = strip_bom(payload).trim();
        if trimmed.is_empty() {
            return Err(ErpError::Validation(
                "QuickBooks migration payload must not be empty".into(),
            ));
        }
        let fmt = resolve_format(options.format, None, trimmed);
        let mut staged = StagedMigration::new(fmt.as_str());
        match fmt {
            QuickBooksFormat::Iif => parse_iif(trimmed, options, &mut staged),
            QuickBooksFormat::Csv => parse_single_csv("payload.csv", trimmed, options, &mut staged),
            QuickBooksFormat::QboJson => parse_qbo_json(trimmed, options, &mut staged),
            QuickBooksFormat::Auto => unreachable!(),
        }
        finalize_and_maybe_commit(staged, db, books_vault_dir, options)
    }

    /// Imports a multi-file QuickBooks CSV/IIF/JSON map (`filename -> contents`).
    pub fn import_files_map(
        files: &BTreeMap<String, String>,
        db: &TenantDb,
        books_vault_dir: Option<&Path>,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        if files.is_empty() {
            return Err(ErpError::Validation(
                "QuickBooks multi-file migration requires at least one file".into(),
            ));
        }
        let mut staged = StagedMigration::new(match options.format {
            QuickBooksFormat::Auto => "csv",
            other => other.as_str(),
        });

        // Process COA / master files first so account numbers and names resolve cleanly before GL/TB.
        let mut ordered: Vec<(&String, &String)> = files.iter().collect();
        ordered.sort_by_key(|(name, content)| file_import_priority(name, content));

        for (name, content) in ordered {
            let clean = strip_bom(content).trim();
            if clean.is_empty() {
                continue;
            }
            let fmt = resolve_format(options.format, Some(Path::new(name)), clean);
            match fmt {
                QuickBooksFormat::Iif => {
                    staged.detected_format = "iif".to_string();
                    parse_iif(clean, options, &mut staged);
                }
                QuickBooksFormat::QboJson => {
                    staged.detected_format = "qbo_json".to_string();
                    parse_qbo_json(clean, options, &mut staged);
                }
                QuickBooksFormat::Csv | QuickBooksFormat::Auto => {
                    parse_single_csv(name, clean, options, &mut staged);
                }
            }
        }

        finalize_and_maybe_commit(staged, db, books_vault_dir, options)
    }

    /// Imports a QuickBooks file (`.iif`, `.csv`, `.json`) or directory of CSV/IIF files from disk.
    pub fn import_path(
        path: &Path,
        db: &TenantDb,
        books_vault_dir: Option<&Path>,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        if path.is_dir() {
            let mut files = BTreeMap::new();
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(ext.as_str(), "iif" | "csv" | "json")
                    && let Some(fname) = p.file_name().and_then(|s| s.to_str())
                {
                    files.insert(fname.to_string(), fs::read_to_string(&p)?);
                }
            }
            return Self::import_files_map(&files, db, books_vault_dir, options);
        }

        if !path.is_file() {
            return Err(ErpError::NotFound(format!(
                "QuickBooks import path '{}' does not exist",
                path.display()
            )));
        }

        let raw = fs::read_to_string(path)?;
        let clean = strip_bom(&raw).trim();
        if clean.is_empty() {
            return Err(ErpError::Validation(format!(
                "QuickBooks import file '{}' is empty",
                path.display()
            )));
        }
        let fmt = resolve_format(options.format, Some(path), clean);
        let mut opts = options.clone();
        opts.format = fmt;
        Self::import_payload_with_books(clean, db, books_vault_dir, &opts)
    }
}

fn file_import_priority(name: &str, content: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    let sample = content.lines().take(5).collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    if lower.ends_with(".iif") {
        0
    } else if lower.contains("coa")
        || lower.contains("account")
        || sample.contains("detail type")
    {
        1
    } else if lower.contains("cust") || lower.contains("vend") || lower.contains("item") {
        2
    } else if lower.contains("trial") || lower.contains("tb") {
        3
    } else {
        4
    }
}

fn resolve_format(
    requested: QuickBooksFormat,
    path: Option<&Path>,
    content: &str,
) -> QuickBooksFormat {
    if requested != QuickBooksFormat::Auto {
        return requested;
    }
    if let Some(p) = path
        && let Some(ext) = p.extension().and_then(|s| s.to_str())
    {
        match ext.to_ascii_lowercase().as_str() {
            "iif" => return QuickBooksFormat::Iif,
            "json" => return QuickBooksFormat::QboJson,
            "csv" => return QuickBooksFormat::Csv,
            _ => {}
        }
    }
    let first = content.trim_start();
    if first.starts_with('{') || first.starts_with('[') {
        QuickBooksFormat::QboJson
    } else if first.starts_with('!')
        || first.lines().take(10).any(|l| {
            let t = l.trim_start();
            t.starts_with("!ACCNT\t")
                || t.starts_with("!TRNS\t")
                || t.starts_with("!CUST\t")
                || t.starts_with("!VEND\t")
                || t.starts_with("!INVITEM\t")
        })
    {
        QuickBooksFormat::Iif
    } else {
        QuickBooksFormat::Csv
    }
}

// ============================================================================
// 1. QuickBooks Desktop .IIF Parser
// ============================================================================

struct PendingIifTx {
    line_no: usize,
    trns_id: String,
    trns_type: String,
    date_str: String,
    doc_num: String,
    memo: String,
    rows: Vec<IifTxRow>,
}

struct IifTxRow {
    line_no: usize,
    accnt: String,
    amount_str: String,
    memo: String,
    class: String,
    name: String,
}

fn parse_iif(input: &str, options: &QuickBooksImportOptions, staged: &mut StagedMigration) {
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut active_tx: Option<PendingIifTx> = None;
    let mut tx_counter = 0usize;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let cols = split_iif_tabs(line);
        let Some(tag_raw) = cols.first() else {
            continue;
        };
        let tag = tag_raw.trim().to_ascii_uppercase();
        if tag.is_empty() {
            continue;
        }

        // Section header definition (starts with `!`)
        if let Some(section) = tag.strip_prefix('!') {
            let col_names: Vec<String> = cols
                .iter()
                .skip(1)
                .map(|c| c.trim().to_ascii_uppercase())
                .collect();
            headers.insert(section.to_string(), col_names);
            continue;
        }

        let row_map = |section: &str| -> BTreeMap<String, String> {
            let mut m = BTreeMap::new();
            if let Some(hdr) = headers.get(section) {
                for (i, key) in hdr.iter().enumerate() {
                    if let Some(val) = cols.get(i + 1) {
                        m.insert(key.clone(), val.trim().to_string());
                    }
                }
            }
            m
        };

        match tag.as_str() {
            "ACCNT" => {
                let m = row_map("ACCNT");
                let name = m.get("NAME").cloned().unwrap_or_default();
                if name.is_empty() {
                    staged
                        .warnings
                        .push(format!("IIF line {line_no}: skipped ACCNT row with blank NAME"));
                    continue;
                }
                let qbd_type = m.get("ACCNTTYPE").map(String::as_str).unwrap_or("");
                if qbd_type.eq_ignore_ascii_case("NONPOSTING") {
                    staged.warnings.push(format!(
                        "IIF line {line_no}: skipped NONPOSTING account '{name}'"
                    ));
                    continue;
                }
                let (acct_type, role, is_control) = map_qb_account_type(qbd_type, &name);
                let accnum = m.get("ACCNUM").map(String::as_str).filter(|s| !s.is_empty());
                let hidden = m
                    .get("HIDDEN")
                    .map(|s| s.eq_ignore_ascii_case("Y") || s.eq_ignore_ascii_case("TRUE"))
                    .unwrap_or(false);
                staged.register_account(
                    &name,
                    accnum,
                    m.get("REFNUM").map(String::as_str),
                    acct_type,
                    role.map(ToOwned::to_owned),
                    is_control,
                    !hidden,
                );
            }
            "CUST" => {
                let m = row_map("CUST");
                let name = m.get("NAME").cloned().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let code = non_empty_ref(m.get("REFNUM"))
                    .map(|r| format!("CUST-{r}"))
                    .unwrap_or_else(|| slug_id("CUST", &name));
                let billing = parse_iif_address(&m, "BADDR");
                let shipping = parse_iif_address(&m, "SADDR");
                let terms_days = parse_terms_days(m.get("TERMS").map(String::as_str).unwrap_or(""));
                let credit_limit = m
                    .get("LIMIT")
                    .and_then(|s| parse_decimal_opt(s))
                    .filter(|d| *d > Decimal::ZERO);
                let tax_exempt = m
                    .get("TAXABLE")
                    .map(|s| s.eq_ignore_ascii_case("N") || s.eq_ignore_ascii_case("FALSE"))
                    .unwrap_or(false);
                staged.customers.insert(
                    code.clone(),
                    CustomerRecord {
                        id: CustomerId::new(&code),
                        company: options.company.clone(),
                        code,
                        name,
                        email: non_empty_ref(m.get("EMAIL")).map(ToOwned::to_owned),
                        phone: non_empty_ref(m.get("PHONE1"))
                            .or_else(|| non_empty_ref(m.get("ALTPHONE")))
                            .map(ToOwned::to_owned),
                        sms_opt_in: false,
                        billing_address: billing,
                        shipping_address: shipping,
                        payment_terms_days: terms_days,
                        credit_limit,
                        tax_exempt,
                        exemption_cert_no: non_empty_ref(m.get("RESALENUM")).map(ToOwned::to_owned),
                        saved_payment_ref: None,
                        properties: Vec::new(),
                    },
                );
            }
            "VEND" => {
                let m = row_map("VEND");
                let name = m.get("NAME").cloned().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let code = non_empty_ref(m.get("REFNUM"))
                    .map(|r| format!("VEND-{r}"))
                    .unwrap_or_else(|| slug_id("VEND", &name));
                let addr = parse_iif_address(&m, "ADDR");
                let track_1099 = m
                    .get("1099")
                    .map(|s| {
                        s.eq_ignore_ascii_case("Y")
                            || s.eq_ignore_ascii_case("YES")
                            || s.eq_ignore_ascii_case("TRUE")
                            || s == "1"
                    })
                    .unwrap_or(false);
                let terms_days = parse_terms_days(m.get("TERMS").map(String::as_str).unwrap_or(""));
                staged.vendors.insert(
                    code.clone(),
                    VendorRecord {
                        id: VendorId::new(&code),
                        company: options.company.clone(),
                        code,
                        name,
                        email: non_empty_ref(m.get("EMAIL")).map(ToOwned::to_owned),
                        phone: non_empty_ref(m.get("PHONE1")).map(ToOwned::to_owned),
                        address: addr,
                        currency: options.currency,
                        payment_terms_days: terms_days,
                        tax_id_tin: non_empty_ref(m.get("TAXID")).map(ToOwned::to_owned),
                        legal_entity_type: non_empty_ref(m.get("VTYPE")).map(ToOwned::to_owned),
                        track_1099,
                        form_1099_type: if track_1099 {
                            Form1099Type::Nec
                        } else {
                            Form1099Type::None
                        },
                        default_expense_account: None,
                        is_subcontractor: false,
                        intercompany_partner: None,
                    },
                );
            }
            "INVITEM" => {
                let m = row_map("INVITEM");
                let name = m.get("NAME").cloned().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let item_type = m
                    .get("INVITEMTYPE")
                    .map(String::as_str)
                    .unwrap_or("INVENTORY");
                let kind = map_qb_item_kind(item_type);
                let sku = slug_id("ITEM", &name);
                let price = m
                    .get("PRICE")
                    .and_then(|s| parse_decimal_opt(s))
                    .unwrap_or(Decimal::ZERO);
                let cost = m
                    .get("COST")
                    .and_then(|s| parse_decimal_opt(s))
                    .unwrap_or(Decimal::ZERO)
                    .round_dp(6);
                let rev_acct = non_empty_ref(m.get("ACCNT"))
                    .map(|a| AccountCode::new(staged.resolve_or_infer_account(a, None)));
                let cogs_acct = non_empty_ref(m.get("COGSACCNT"))
                    .map(|a| AccountCode::new(staged.resolve_or_infer_account(a, None)));
                let inv_acct = non_empty_ref(m.get("ASSETACCNT"))
                    .map(|a| AccountCode::new(staged.resolve_or_infer_account(a, None)));
                let desc = non_empty_ref(m.get("DESC"))
                    .or_else(|| non_empty_ref(m.get("PURCHASEDESC")))
                    .unwrap_or(&name)
                    .to_string();
                staged.items.insert(
                    sku.clone(),
                    ItemRecord {
                        id: PartId::new(&sku),
                        company: options.company.clone(),
                        sku,
                        name,
                        description: desc,
                        kind,
                        base_unit: Unit::Ea,
                        uom_conversions: Vec::new(),
                        standard_unit_cost_6dp: cost,
                        default_sell_price: price,
                        revenue_account: rev_acct,
                        cogs_account: cogs_acct,
                        inventory_account: inv_acct,
                        service_tax_category: None,
                        cad_part_id: None,
                        cad_file: None,
                        cad_digest: None,
                        plant_mrp: BTreeMap::new(),
                    },
                );
            }
            "TRNS" => {
                if let Some(unclosed) = active_tx.take() {
                    staged.errors.push(format!(
                        "IIF line {}: TRNS '{}' was not closed by ENDTRNS before next TRNS on line {line_no}",
                        unclosed.line_no, unclosed.trns_id
                    ));
                }
                tx_counter += 1;
                let m = row_map("TRNS");
                let trns_id = non_empty_ref(m.get("TRNSID"))
                    .map(|s| format!("QB-IIF-{s}"))
                    .unwrap_or_else(|| format!("QB-IIF-TX-{tx_counter:05}"));
                let trns_type = m
                    .get("TRNSTYPE")
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "GENERAL JOURNAL".to_string());
                let date_str = m.get("DATE").cloned().unwrap_or_default();
                let doc_num = m.get("DOCNUM").cloned().unwrap_or_default();
                let memo = m.get("MEMO").cloned().unwrap_or_default();
                let accnt = m.get("ACCNT").cloned().unwrap_or_default();
                let amount_str = m.get("AMOUNT").cloned().unwrap_or_default();
                let class = m.get("CLASS").cloned().unwrap_or_default();
                let name = m.get("NAME").cloned().unwrap_or_default();

                active_tx = Some(PendingIifTx {
                    line_no,
                    trns_id,
                    trns_type,
                    date_str,
                    doc_num,
                    memo: memo.clone(),
                    rows: vec![IifTxRow {
                        line_no,
                        accnt,
                        amount_str,
                        memo,
                        class,
                        name,
                    }],
                });
            }
            "SPL" => {
                let m = row_map("SPL");
                match active_tx.as_mut() {
                    Some(tx) => {
                        tx.rows.push(IifTxRow {
                            line_no,
                            accnt: m.get("ACCNT").cloned().unwrap_or_default(),
                            amount_str: m.get("AMOUNT").cloned().unwrap_or_default(),
                            memo: m.get("MEMO").cloned().unwrap_or_default(),
                            class: m.get("CLASS").cloned().unwrap_or_default(),
                            name: m.get("NAME").cloned().unwrap_or_default(),
                        });
                    }
                    None => {
                        staged.errors.push(format!(
                            "IIF line {line_no}: orphan SPL row outside TRNS..ENDTRNS block"
                        ));
                    }
                }
            }
            "ENDTRNS" => {
                if let Some(tx) = active_tx.take() {
                    finalize_iif_tx(tx, options, staged);
                } else {
                    staged.warnings.push(format!(
                        "IIF line {line_no}: unexpected ENDTRNS without open TRNS"
                    ));
                }
            }
            _ => {
                // Non-financial QuickBooks metadata sections (HDR, CLASS, OTHERNAME, TIMEACT, etc.)
            }
        }
    }

    if let Some(unclosed) = active_tx {
        staged.errors.push(format!(
            "IIF line {}: unterminated TRNS '{}' missing ENDTRNS at EOF",
            unclosed.line_no, unclosed.trns_id
        ));
    }
}

fn finalize_iif_tx(
    tx: PendingIifTx,
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    let posting_date = match parse_qb_date(&tx.date_str) {
        Ok(d) => d,
        Err(msg) => {
            staged.errors.push(format!(
                "IIF line {} ({}): invalid DATE '{}': {msg}",
                tx.line_no, tx.trns_id, tx.date_str
            ));
            return;
        }
    };

    let mut lines = Vec::new();
    let mut tx_debits = Decimal::ZERO;
    let mut tx_credits = Decimal::ZERO;

    for row in &tx.rows {
        if row.accnt.trim().is_empty() {
            staged.errors.push(format!(
                "IIF line {} ({}): missing ACCNT on transaction line",
                row.line_no, tx.trns_id
            ));
            continue;
        }
        let amount = match parse_decimal_strict(&row.amount_str) {
            Ok(a) => a.round_dp(2),
            Err(_) => {
                staged.errors.push(format!(
                    "IIF line {} ({}): invalid AMOUNT '{}'",
                    row.line_no, tx.trns_id, row.amount_str
                ));
                continue;
            }
        };
        if amount.is_zero() {
            continue;
        }

        let acct_code = staged.resolve_or_infer_account(&row.accnt, None);
        let line_memo = if !row.memo.trim().is_empty() {
            row.memo.trim().to_string()
        } else if !row.name.trim().is_empty() {
            format!("{} ({})", tx.trns_type, row.name.trim())
        } else {
            tx.memo.clone()
        };

        // QuickBooks IIF convention: positive AMOUNT = Debit, negative AMOUNT = Credit.
        let mut jl = if amount > Decimal::ZERO {
            tx_debits += amount;
            JournalLine::debit(AccountCode::new(acct_code), amount, options.currency, line_memo)
        } else {
            let cr = amount.abs();
            tx_credits += cr;
            JournalLine::credit(AccountCode::new(acct_code), cr, options.currency, line_memo)
        };

        if !row.class.trim().is_empty() {
            jl = jl.with_dimensions(DimensionTags::new().with_class(row.class.trim()));
        }
        lines.push(jl);
    }

    if lines.is_empty() {
        staged.warnings.push(format!(
            "IIF line {} ({}): skipped zero-amount transaction",
            tx.line_no, tx.trns_id
        ));
        return;
    }

    let diff = tx_debits - tx_credits;
    if !diff.is_zero() {
        staged.errors.push(format!(
            "IIF line {} ({} {} doc={}): unbalanced transaction — debits={} credits={} diff={}",
            tx.line_no, tx.trns_id, tx.trns_type, tx.doc_num, tx_debits, tx_credits, diff
        ));
    }

    let je_id = staged.unique_journal_id(&tx.trns_id);
    let reference = if !tx.doc_num.trim().is_empty() {
        format!("{} #{}", tx.trns_type, tx.doc_num.trim())
    } else if !tx.memo.trim().is_empty() {
        format!("{}: {}", tx.trns_type, tx.memo.trim())
    } else {
        tx.trns_type
    };

    staged.journals.push(JournalEntry {
        id: je_id,
        company: options.company.clone(),
        posting_date,
        document_date: posting_date,
        period: FiscalPeriod::from_date(posting_date),
        reference,
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: options.actor_id.clone(),
    });
}

/// Parses a QuickBooks `.IIF` tab-delimited line supporting quoted strings with `""` escaping.
fn split_iif_tabs(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == '"' && cur.is_empty() {
            in_quotes = true;
        } else if ch == '\t' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur);
    fields
}

fn parse_iif_address(map: &BTreeMap<String, String>, prefix: &str) -> Option<PostalAddress> {
    let lines: Vec<String> = (1..=5)
        .filter_map(|i| map.get(&format!("{prefix}{i}")))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    // QuickBooks often puts company/person name in ADDR1, street in ADDR2, "City, ST ZIP" in ADDR3.
    let (street, city_line) = if lines.len() >= 3 {
        (lines[1].clone(), Some(lines[2].as_str()))
    } else if lines.len() == 2 {
        (lines[0].clone(), Some(lines[1].as_str()))
    } else {
        (lines[0].clone(), None)
    };
    let (city, state, postal) = city_line.map(parse_city_state_zip).unwrap_or_default();
    Some(PostalAddress {
        street,
        street2: None,
        city,
        state,
        postal_code: postal,
        country_iso2: "US".to_string(),
    })
}

// ============================================================================
// 2. QuickBooks CSV Parser (COA, Trial Balance, Customers, Vendors, GL)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CsvReportKind {
    TrialBalance,
    GeneralLedger,
    ChartOfAccounts,
    Customers,
    Vendors,
}

fn parse_single_csv(
    file_name: &str,
    input: &str,
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(input.as_bytes());

    let mut rows: Vec<Vec<String>> = Vec::new();
    for rec in rdr.records() {
        match rec {
            Ok(r) => rows.push(r.iter().map(|s| s.trim().to_string()).collect()),
            Err(e) => {
                staged
                    .errors
                    .push(format!("CSV '{file_name}' parse error: {e}"));
                return;
            }
        }
    }

    // Locate the real header row (skipping QuickBooks title banners like company name / date range).
    let Some((header_idx, kind)) = detect_csv_header(&rows, file_name) else {
        staged.errors.push(format!(
            "CSV '{file_name}': unable to detect QuickBooks CSV header (expected Trial Balance, General Ledger, Chart of Accounts, Customers, or Vendors columns)"
        ));
        return;
    };

    let headers: Vec<String> = rows[header_idx]
        .iter()
        .map(|h| normalize_csv_col(h))
        .collect();
    let data_rows = &rows[(header_idx + 1)..];

    match kind {
        CsvReportKind::ChartOfAccounts => {
            parse_coa_csv(file_name, &headers, data_rows, staged);
        }
        CsvReportKind::TrialBalance => {
            parse_trial_balance_csv(file_name, &headers, data_rows, options, staged);
        }
        CsvReportKind::GeneralLedger => {
            parse_gl_csv(file_name, &headers, data_rows, options, staged);
        }
        CsvReportKind::Customers => {
            parse_customers_csv(&headers, data_rows, options, staged);
        }
        CsvReportKind::Vendors => {
            parse_vendors_csv(&headers, data_rows, options, staged);
        }
    }
}

fn detect_csv_header(rows: &[Vec<String>], file_name: &str) -> Option<(usize, CsvReportKind)> {
    let lower_name = file_name.to_ascii_lowercase();
    for (idx, row) in rows.iter().enumerate().take(12) {
        let cols: Vec<String> = row.iter().map(|c| normalize_csv_col(c)).collect();
        let has = |k: &str| cols.iter().any(|c| c == k);
        let has_any = |keys: &[&str]| keys.iter().any(|k| has(k));

        let has_date = has_any(&["date", "txn date", "transaction date", "posting date"]);
        let has_debit = has("debit");
        let has_credit = has("credit");
        let has_amount = has_any(&["amount", "net amount"]);
        let has_account = has_any(&[
            "account",
            "account name",
            "account number",
            "split",
            "distribution account",
        ]);

        if has_date && (has_debit && has_credit || has_amount) && has_account {
            return Some((idx, CsvReportKind::GeneralLedger));
        }
        if has_debit && has_credit && !has_date {
            return Some((idx, CsvReportKind::TrialBalance));
        }
        if has_any(&["detail type", "account type", "accnttype"])
            || (has_any(&["account", "account name"]) && has("type") && !has_date)
        {
            return Some((idx, CsvReportKind::ChartOfAccounts));
        }
        if has_any(&["vendor", "vendor name", "supplier", "1099", "track 1099"])
            || (lower_name.contains("vend") && has_any(&["name", "display name", "company"]))
        {
            return Some((idx, CsvReportKind::Vendors));
        }
        if has_any(&["customer", "customer full name", "customer name"])
            || (lower_name.contains("cust") && has_any(&["name", "display name", "company"]))
            || (has_any(&["display name", "company"]) && has_any(&["email", "phone", "billing address"]))
        {
            return Some((idx, CsvReportKind::Customers));
        }
    }
    None
}

fn col_val<'a>(headers: &[String], row: &'a [String], names: &[&str]) -> &'a str {
    for target in names {
        if let Some(pos) = headers.iter().position(|h| h == target)
            && let Some(val) = row.get(pos)
        {
            let t = val.trim();
            if !t.is_empty() {
                return t;
            }
        }
    }
    ""
}

fn parse_coa_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    staged: &mut StagedMigration,
) {
    for (i, row) in rows.iter().enumerate() {
        if row.iter().all(|c| c.is_empty()) {
            continue;
        }
        let name = col_val(headers, row, &["account name", "account", "name", "full name"]);
        if name.is_empty() || name.eq_ignore_ascii_case("total") {
            continue;
        }
        let number = col_val(headers, row, &["account number", "number", "acctnum", "code"]);
        let raw_type = col_val(headers, row, &["type", "account type", "accnttype", "detail type"]);
        if raw_type.eq_ignore_ascii_case("nonposting") {
            continue;
        }
        let (acct_type, role, is_ctrl) = if raw_type.is_empty() {
            infer_account_type_from_name(name)
        } else {
            map_qb_account_type(raw_type, name)
        };
        let active_str = col_val(headers, row, &["active", "status"]);
        let is_active = !active_str.eq_ignore_ascii_case("false")
            && !active_str.eq_ignore_ascii_case("inactive")
            && !active_str.eq_ignore_ascii_case("no");
        let explicit = (!number.is_empty()).then_some(number);
        staged.register_account(
            name,
            explicit,
            None,
            acct_type,
            role.map(ToOwned::to_owned),
            is_ctrl,
            is_active,
        );
        let _ = (file_name, i);
    }
}

fn parse_trial_balance_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    let mut lines = Vec::new();
    let mut total_dr = Decimal::ZERO;
    let mut total_cr = Decimal::ZERO;

    for (idx, row) in rows.iter().enumerate() {
        if row.iter().all(|c| c.is_empty()) {
            continue;
        }
        let acct_name = {
            let named = col_val(headers, row, &["account", "account name", "name"]);
            if !named.is_empty() {
                named
            } else {
                row.first().map(String::as_str).unwrap_or("").trim()
            }
        };
        let acct_num = col_val(headers, row, &["account number", "number", "code"]);
        let dr_raw = col_val(headers, row, &["debit"]);
        let cr_raw = col_val(headers, row, &["credit"]);

        let dr = if dr_raw.is_empty() {
            Decimal::ZERO
        } else {
            match parse_decimal_strict(dr_raw) {
                Ok(v) => v.round_dp(2),
                Err(_) => {
                    staged.errors.push(format!(
                        "CSV '{file_name}' row {}: invalid Debit '{dr_raw}'",
                        idx + 2
                    ));
                    continue;
                }
            }
        };
        let cr = if cr_raw.is_empty() {
            Decimal::ZERO
        } else {
            match parse_decimal_strict(cr_raw) {
                Ok(v) => v.round_dp(2),
                Err(_) => {
                    staged.errors.push(format!(
                        "CSV '{file_name}' row {}: invalid Credit '{cr_raw}'",
                        idx + 2
                    ));
                    continue;
                }
            }
        };

        if acct_name.eq_ignore_ascii_case("total")
            || acct_name.to_ascii_lowercase().starts_with("total ")
        {
            staged.source_tb_debits = Some(dr);
            staged.source_tb_credits = Some(cr);
            continue;
        }
        if acct_name.is_empty() || (dr.is_zero() && cr.is_zero()) {
            continue;
        }

        let code = if !acct_num.is_empty() {
            let (t, role, ctrl) = infer_account_type_from_name(acct_name);
            staged.register_account(
                acct_name,
                Some(acct_num),
                None,
                t,
                role.map(ToOwned::to_owned),
                ctrl,
                true,
            )
        } else {
            staged.resolve_or_infer_account(acct_name, None)
        };

        *staged.source_account_nets.entry(code.clone()).or_insert(Decimal::ZERO) += dr - cr;

        if dr > Decimal::ZERO {
            total_dr += dr;
            lines.push(JournalLine::debit(
                AccountCode::new(code.clone()),
                dr,
                options.currency,
                format!("Opening Trial Balance ({acct_name})"),
            ));
        } else if dr < Decimal::ZERO {
            let abs = dr.abs();
            total_cr += abs;
            lines.push(JournalLine::credit(
                AccountCode::new(code.clone()),
                abs,
                options.currency,
                format!("Opening Trial Balance ({acct_name})"),
            ));
        }
        if cr > Decimal::ZERO {
            total_cr += cr;
            lines.push(JournalLine::credit(
                AccountCode::new(code),
                cr,
                options.currency,
                format!("Opening Trial Balance ({acct_name})"),
            ));
        } else if cr < Decimal::ZERO {
            let abs = cr.abs();
            total_dr += abs;
            lines.push(JournalLine::debit(
                AccountCode::new(code),
                abs,
                options.currency,
                format!("Opening Trial Balance ({acct_name})"),
            ));
        }
    }

    if lines.is_empty() {
        staged.warnings.push(format!(
            "CSV '{file_name}': Trial Balance contained no non-zero rows"
        ));
        return;
    }

    let diff = total_dr - total_cr;
    if !diff.is_zero() {
        staged.errors.push(format!(
            "CSV '{file_name}': Trial Balance is out of balance — debits={total_dr}, credits={total_cr}, diff={diff}"
        ));
    }

    let je_id = staged.unique_journal_id(&format!("QB-CSV-TB-{}", options.as_of_date));
    staged.journals.push(JournalEntry {
        id: je_id,
        company: options.company.clone(),
        posting_date: options.as_of_date,
        document_date: options.as_of_date,
        period: FiscalPeriod::from_date(options.as_of_date),
        reference: format!("QuickBooks Trial Balance Import ({file_name})"),
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: options.actor_id.clone(),
    });
}

fn parse_gl_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    // Group rows by (date, ref/num) into balanced journal entries.
    let mut grouped: BTreeMap<(String, String), Vec<(usize, String, Decimal, Decimal, String, String)>> =
        BTreeMap::new();
    let mut anon_group = 0usize;

    for (idx, row) in rows.iter().enumerate() {
        if row.iter().all(|c| c.is_empty()) {
            continue;
        }
        let date_str = col_val(
            headers,
            row,
            &["date", "txn date", "transaction date", "posting date"],
        );
        if date_str.is_empty() || date_str.eq_ignore_ascii_case("total") {
            continue;
        }
        let acct = col_val(
            headers,
            row,
            &["account", "account name", "distribution account", "split"],
        );
        if acct.is_empty() {
            continue;
        }
        let num = col_val(
            headers,
            row,
            &["num", "ref", "journal no", "docnum", "transaction id", "id"],
        );
        let group_key = if num.is_empty() {
            anon_group += 1;
            format!("ROW-{anon_group:05}")
        } else {
            num.to_string()
        };
        let memo = col_val(headers, row, &["memo/description", "memo", "description", "name"]);
        let class = col_val(headers, row, &["class", "location"]);
        let dr_raw = col_val(headers, row, &["debit"]);
        let cr_raw = col_val(headers, row, &["credit"]);
        let amt_raw = col_val(headers, row, &["amount", "net amount"]);

        let (dr, cr) = if !dr_raw.is_empty() || !cr_raw.is_empty() {
            let d = if dr_raw.is_empty() {
                Decimal::ZERO
            } else {
                match parse_decimal_strict(dr_raw) {
                    Ok(v) => v.round_dp(2),
                    Err(_) => {
                        staged.errors.push(format!(
                            "CSV '{file_name}' row {}: invalid Debit '{dr_raw}'",
                            idx + 2
                        ));
                        continue;
                    }
                }
            };
            let c = if cr_raw.is_empty() {
                Decimal::ZERO
            } else {
                match parse_decimal_strict(cr_raw) {
                    Ok(v) => v.round_dp(2),
                    Err(_) => {
                        staged.errors.push(format!(
                            "CSV '{file_name}' row {}: invalid Credit '{cr_raw}'",
                            idx + 2
                        ));
                        continue;
                    }
                }
            };
            (d, c)
        } else if !amt_raw.is_empty() {
            match parse_decimal_strict(amt_raw) {
                Ok(v) => {
                    let v = v.round_dp(2);
                    if v >= Decimal::ZERO {
                        (v, Decimal::ZERO)
                    } else {
                        (Decimal::ZERO, v.abs())
                    }
                }
                Err(_) => {
                    staged.errors.push(format!(
                        "CSV '{file_name}' row {}: invalid Amount '{amt_raw}'",
                        idx + 2
                    ));
                    continue;
                }
            }
        } else {
            continue;
        };

        grouped
            .entry((date_str.to_string(), group_key))
            .or_default()
            .push((
                idx + 2,
                acct.to_string(),
                dr,
                cr,
                memo.to_string(),
                class.to_string(),
            ));
    }

    for ((date_str, doc_ref), gl_rows) in grouped {
        let posting_date = match parse_qb_date(&date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "CSV '{file_name}' ({doc_ref}): invalid Date '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let mut lines = Vec::new();
        let mut sum_dr = Decimal::ZERO;
        let mut sum_cr = Decimal::ZERO;
        for (_, acct, dr, cr, memo, class) in gl_rows {
            let code = staged.resolve_or_infer_account(&acct, None);
            if dr > Decimal::ZERO {
                sum_dr += dr;
                let mut jl = JournalLine::debit(
                    AccountCode::new(code.clone()),
                    dr,
                    options.currency,
                    memo.clone(),
                );
                if !class.is_empty() {
                    jl = jl.with_dimensions(DimensionTags::new().with_class(class.clone()));
                }
                lines.push(jl);
            }
            if cr > Decimal::ZERO {
                sum_cr += cr;
                let mut jl =
                    JournalLine::credit(AccountCode::new(code), cr, options.currency, memo);
                if !class.is_empty() {
                    jl = jl.with_dimensions(DimensionTags::new().with_class(class));
                }
                lines.push(jl);
            }
        }
        if lines.is_empty() {
            continue;
        }
        let diff = sum_dr - sum_cr;
        if !diff.is_zero() {
            staged.errors.push(format!(
                "CSV '{file_name}' journal '{doc_ref}' ({posting_date}): unbalanced — debits={sum_dr}, credits={sum_cr}, diff={diff}"
            ));
        }
        let je_id = staged.unique_journal_id(&format!("QB-CSV-{doc_ref}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QuickBooks GL Import #{doc_ref}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }
}

fn parse_customers_csv(
    headers: &[String],
    rows: &[Vec<String>],
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    for row in rows {
        if row.iter().all(|c| c.is_empty()) {
            continue;
        }
        let name = col_val(
            headers,
            row,
            &["customer", "customer full name", "customer name", "display name", "name", "company"],
        );
        if name.is_empty() {
            continue;
        }
        let code = {
            let explicit = col_val(headers, row, &["code", "id", "customer id"]);
            if explicit.is_empty() {
                slug_id("CUST", name)
            } else {
                explicit.to_string()
            }
        };
        let email = non_empty_str(col_val(headers, row, &["email", "main email"]));
        let phone = non_empty_str(col_val(headers, row, &["phone", "main phone", "phone numbers"]));
        let street = col_val(headers, row, &["billing address", "street", "address"]);
        let addr = (!street.is_empty()).then(|| PostalAddress {
            street: street.to_string(),
            street2: None,
            city: col_val(headers, row, &["city"]).to_string(),
            state: col_val(headers, row, &["state"]).to_string(),
            postal_code: col_val(headers, row, &["zip", "postal code"]).to_string(),
            country_iso2: "US".to_string(),
        });
        let terms_days = parse_terms_days(col_val(headers, row, &["terms"]));
        staged.customers.insert(
            code.clone(),
            CustomerRecord {
                id: CustomerId::new(&code),
                company: options.company.clone(),
                code,
                name: name.to_string(),
                email: email.map(ToOwned::to_owned),
                phone: phone.map(ToOwned::to_owned),
                sms_opt_in: false,
                billing_address: addr,
                shipping_address: None,
                payment_terms_days: terms_days,
                credit_limit: None,
                tax_exempt: false,
                exemption_cert_no: None,
                saved_payment_ref: None,
                properties: Vec::new(),
            },
        );
    }
}

fn parse_vendors_csv(
    headers: &[String],
    rows: &[Vec<String>],
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    for row in rows {
        if row.iter().all(|c| c.is_empty()) {
            continue;
        }
        let name = col_val(
            headers,
            row,
            &["vendor", "vendor name", "supplier", "display name", "name", "company"],
        );
        if name.is_empty() {
            continue;
        }
        let code = {
            let explicit = col_val(headers, row, &["code", "id", "vendor id"]);
            if explicit.is_empty() {
                slug_id("VEND", name)
            } else {
                explicit.to_string()
            }
        };
        let email = non_empty_str(col_val(headers, row, &["email", "main email"]));
        let phone = non_empty_str(col_val(headers, row, &["phone", "main phone"]));
        let tin = non_empty_str(col_val(headers, row, &["tax id", "tin", "ein", "business id"]));
        let flag_1099 = col_val(headers, row, &["1099", "track 1099", "1099 tracking"]);
        let track_1099 = flag_1099.eq_ignore_ascii_case("y")
            || flag_1099.eq_ignore_ascii_case("yes")
            || flag_1099.eq_ignore_ascii_case("true")
            || flag_1099 == "1";
        let terms_days = parse_terms_days(col_val(headers, row, &["terms"]));
        staged.vendors.insert(
            code.clone(),
            VendorRecord {
                id: VendorId::new(&code),
                company: options.company.clone(),
                code,
                name: name.to_string(),
                email: email.map(ToOwned::to_owned),
                phone: phone.map(ToOwned::to_owned),
                address: None,
                currency: options.currency,
                payment_terms_days: terms_days,
                tax_id_tin: tin.map(ToOwned::to_owned),
                legal_entity_type: None,
                track_1099,
                form_1099_type: if track_1099 {
                    Form1099Type::Nec
                } else {
                    Form1099Type::None
                },
                default_expense_account: None,
                is_subcontractor: false,
                intercompany_partner: None,
            },
        );
    }
}

// ============================================================================
// 3. QuickBooks Online (QBO) JSON Parser
// ============================================================================

fn parse_qbo_json(input: &str, options: &QuickBooksImportOptions, staged: &mut StagedMigration) {
    let root: Value = match serde_json::from_str(input) {
        Ok(v) => v,
        Err(e) => {
            staged.errors.push(format!("invalid QBO JSON payload: {e}"));
            return;
        }
    };

    let container = root.get("QueryResponse").unwrap_or(&root);

    // 1. Accounts
    for acct in json_array_variants(container, &["Account", "Accounts", "accounts"]) {
        let name = json_str(acct, &["FullyQualifiedName", "Name", "name"]).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let acct_num = json_str(acct, &["AcctNum", "acct_num", "code"]);
        let qbo_id = json_str(acct, &["Id", "id"]);
        let raw_type = json_str(acct, &["AccountType", "account_type", "type"]).unwrap_or("");
        let (acct_type, role, is_ctrl) = if raw_type.is_empty() {
            infer_account_type_from_name(name)
        } else {
            map_qb_account_type(raw_type, name)
        };
        let is_active = acct.get("Active").and_then(Value::as_bool).unwrap_or(true);
        staged.register_account(
            name,
            acct_num,
            qbo_id,
            acct_type,
            role.map(ToOwned::to_owned),
            is_ctrl,
            is_active,
        );
    }

    // 2. Customers
    for cust in json_array_variants(container, &["Customer", "Customers", "customers"]) {
        let name = json_str(cust, &["DisplayName", "CompanyName", "FullyQualifiedName", "name"])
            .unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let code = json_str(cust, &["Id", "id"])
            .map(|id| format!("QBO-CUST-{id}"))
            .unwrap_or_else(|| slug_id("CUST", name));
        let email = cust
            .get("PrimaryEmailAddr")
            .and_then(|o| json_str(o, &["Address", "address"]))
            .or_else(|| json_str(cust, &["email"]));
        let phone = cust
            .get("PrimaryPhone")
            .and_then(|o| json_str(o, &["FreeFormNumber", "number"]))
            .or_else(|| json_str(cust, &["phone"]));
        let billing_address = cust.get("BillAddr").and_then(parse_qbo_addr);
        let shipping_address = cust.get("ShipAddr").and_then(parse_qbo_addr);
        let tax_exempt = cust
            .get("Taxable")
            .and_then(Value::as_bool)
            .map(|t| !t)
            .unwrap_or(false);
        let terms = cust
            .get("SalesTermRef")
            .and_then(|o| json_str(o, &["name"]))
            .map(parse_terms_days)
            .unwrap_or(30);

        staged.customers.insert(
            code.clone(),
            CustomerRecord {
                id: CustomerId::new(&code),
                company: options.company.clone(),
                code,
                name: name.to_string(),
                email: email.map(ToOwned::to_owned),
                phone: phone.map(ToOwned::to_owned),
                sms_opt_in: false,
                billing_address,
                shipping_address,
                payment_terms_days: terms,
                credit_limit: None,
                tax_exempt,
                exemption_cert_no: None,
                saved_payment_ref: None,
                properties: Vec::new(),
            },
        );
    }

    // 3. Vendors
    for vend in json_array_variants(container, &["Vendor", "Vendors", "vendors"]) {
        let name = json_str(vend, &["DisplayName", "CompanyName", "name"]).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let code = json_str(vend, &["Id", "id"])
            .map(|id| format!("QBO-VEND-{id}"))
            .unwrap_or_else(|| slug_id("VEND", name));
        let email = vend
            .get("PrimaryEmailAddr")
            .and_then(|o| json_str(o, &["Address", "address"]))
            .or_else(|| json_str(vend, &["email"]));
        let phone = vend
            .get("PrimaryPhone")
            .and_then(|o| json_str(o, &["FreeFormNumber", "number"]))
            .or_else(|| json_str(vend, &["phone"]));
        let address = vend.get("BillAddr").and_then(parse_qbo_addr);
        let track_1099 = vend
            .get("Vendor1099")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let tin = json_str(vend, &["TaxIdentifier", "tax_id_tin"]);
        let terms = vend
            .get("TermRef")
            .and_then(|o| json_str(o, &["name"]))
            .map(parse_terms_days)
            .unwrap_or(30);

        staged.vendors.insert(
            code.clone(),
            VendorRecord {
                id: VendorId::new(&code),
                company: options.company.clone(),
                code,
                name: name.to_string(),
                email: email.map(ToOwned::to_owned),
                phone: phone.map(ToOwned::to_owned),
                address,
                currency: options.currency,
                payment_terms_days: terms,
                tax_id_tin: tin.map(ToOwned::to_owned),
                legal_entity_type: None,
                track_1099,
                form_1099_type: if track_1099 {
                    Form1099Type::Nec
                } else {
                    Form1099Type::None
                },
                default_expense_account: None,
                is_subcontractor: false,
                intercompany_partner: None,
            },
        );
    }

    // 4. Items
    let mut qbo_item_income_acct: BTreeMap<String, String> = BTreeMap::new();
    let mut qbo_item_expense_acct: BTreeMap<String, String> = BTreeMap::new();
    for item in json_array_variants(container, &["Item", "Items", "items"]) {
        let name = json_str(item, &["Name", "FullyQualifiedName", "name"]).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let qbo_id = json_str(item, &["Id", "id"]);
        let sku = json_str(item, &["Sku", "sku"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                qbo_id
                    .map(|id| format!("QBO-ITEM-{id}"))
                    .unwrap_or_else(|| slug_id("ITEM", name))
            });
        let kind = map_qb_item_kind(json_str(item, &["Type", "type"]).unwrap_or("NonInventory"));
        let sell_price = json_decimal(item, &["UnitPrice", "unit_price"]).unwrap_or(Decimal::ZERO);
        let cost = json_decimal(item, &["PurchaseCost", "purchase_cost"])
            .unwrap_or(Decimal::ZERO)
            .round_dp(6);
        let rev_acct = resolve_qbo_ref(item.get("IncomeAccountRef"), staged);
        let cogs_acct = resolve_qbo_ref(item.get("ExpenseAccountRef"), staged);
        let inv_acct = resolve_qbo_ref(item.get("AssetAccountRef"), staged);
        if let Some(id) = qbo_id {
            if let Some(ref r) = rev_acct {
                qbo_item_income_acct.insert(id.to_string(), r.clone());
            }
            if let Some(ref c) = cogs_acct {
                qbo_item_expense_acct.insert(id.to_string(), c.clone());
            }
        }
        let desc = json_str(item, &["Description", "PurchaseDesc", "description"])
            .unwrap_or(name)
            .to_string();

        staged.items.insert(
            sku.clone(),
            ItemRecord {
                id: PartId::new(&sku),
                company: options.company.clone(),
                sku,
                name: name.to_string(),
                description: desc,
                kind,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: cost,
                default_sell_price: sell_price,
                revenue_account: rev_acct.map(AccountCode::new),
                cogs_account: cogs_acct.map(AccountCode::new),
                inventory_account: inv_acct.map(AccountCode::new),
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                plant_mrp: BTreeMap::new(),
            },
        );
    }

    // 5. JournalEntries
    for (idx, je) in json_array_variants(
        container,
        &["JournalEntry", "JournalEntries", "journal_entries"],
    )
    .into_iter()
    .enumerate()
    {
        let doc_num = json_str(je, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("JE-{}", idx + 1));
        let date_str = json_str(je, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO JournalEntry '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let private_note = json_str(je, &["PrivateNote", "memo"]).unwrap_or("");
        let mut lines = Vec::new();
        let mut sum_dr = Decimal::ZERO;
        let mut sum_cr = Decimal::ZERO;

        if let Some(raw_lines) = je.get("Line").and_then(Value::as_array) {
            for line in raw_lines {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail = line.get("JournalEntryLineDetail").unwrap_or(line);
                let posting_type = json_str(detail, &["PostingType", "posting_type"]).unwrap_or("");
                let acct_code = resolve_qbo_ref(detail.get("AccountRef"), staged)
                    .or_else(|| {
                        json_str(detail, &["account", "Account"])
                            .map(|a| staged.resolve_or_infer_account(a, None))
                    })
                    .unwrap_or_default();
                if acct_code.is_empty() {
                    staged.errors.push(format!(
                        "QBO JournalEntry '{doc_num}': line missing AccountRef"
                    ));
                    continue;
                }
                let memo = json_str(line, &["Description", "description"])
                    .unwrap_or(private_note)
                    .to_string();
                let mut jl = if posting_type.eq_ignore_ascii_case("Debit") {
                    sum_dr += amt.abs();
                    JournalLine::debit(
                        AccountCode::new(acct_code),
                        amt.abs(),
                        options.currency,
                        memo,
                    )
                } else if posting_type.eq_ignore_ascii_case("Credit") {
                    sum_cr += amt.abs();
                    JournalLine::credit(
                        AccountCode::new(acct_code),
                        amt.abs(),
                        options.currency,
                        memo,
                    )
                } else {
                    staged.errors.push(format!(
                        "QBO JournalEntry '{doc_num}': invalid PostingType '{posting_type}'"
                    ));
                    continue;
                };
                if let Some(cls) = detail
                    .get("ClassRef")
                    .and_then(|c| json_str(c, &["name", "value"]))
                {
                    jl = jl.with_dimensions(DimensionTags::new().with_class(cls));
                }
                lines.push(jl);
            }
        }

        if lines.is_empty() {
            continue;
        }
        let diff = sum_dr - sum_cr;
        if !diff.is_zero() {
            staged.errors.push(format!(
                "QBO JournalEntry '{doc_num}': unbalanced — debits={sum_dr}, credits={sum_cr}, diff={diff}"
            ));
        }
        let je_id = staged.unique_journal_id(&format!("QBO-JE-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: if private_note.is_empty() {
                format!("QBO JournalEntry #{doc_num}")
            } else {
                format!("QBO JE #{doc_num}: {private_note}")
            },
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 6. Invoices (DR Accounts Receivable, CR Revenue + Sales Tax Payable)
    for (idx, inv) in json_array_variants(container, &["Invoice", "Invoices", "invoices"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(inv, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("INV-{}", idx + 1));
        let date_str = json_str(inv, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO Invoice '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let ar_code = staged.resolve_or_infer_account("Accounts Receivable", None);
        let mut lines = Vec::new();
        let mut sum_cr = Decimal::ZERO;

        if let Some(raw_lines) = inv.get("Line").and_then(Value::as_array) {
            for line in raw_lines {
                if json_str(line, &["DetailType"]) == Some("SubTotalLineDetail") {
                    continue;
                }
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail = line.get("SalesItemLineDetail");
                let item_id = detail
                    .and_then(|d| d.get("ItemRef"))
                    .and_then(|r| json_str(r, &["value"]));
                let rev_code = detail
                    .and_then(|d| resolve_qbo_ref(d.get("AccountRef"), staged))
                    .or_else(|| item_id.and_then(|id| qbo_item_income_acct.get(id).cloned()))
                    .unwrap_or_else(|| staged.resolve_or_infer_account("Product Revenue", None));
                let desc = json_str(line, &["Description"]).unwrap_or("QBO Invoice Line");
                sum_cr += amt;
                if amt > Decimal::ZERO {
                    lines.push(JournalLine::credit(
                        AccountCode::new(rev_code),
                        amt,
                        options.currency,
                        desc,
                    ));
                } else {
                    lines.push(JournalLine::debit(
                        AccountCode::new(rev_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    ));
                }
            }
        }

        if let Some(tax) = inv
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
        {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            sum_cr += tax;
            lines.push(JournalLine::credit(
                AccountCode::new(tax_code),
                tax,
                options.currency,
                format!("Sales tax on QBO Invoice #{doc_num}"),
            ));
        }

        let total_amt = json_decimal(inv, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(sum_cr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.insert(
            0,
            JournalLine::debit(
                AccountCode::new(ar_code),
                total_amt,
                options.currency,
                format!("QBO Invoice #{doc_num}"),
            ),
        );
        if total_amt != sum_cr {
            staged.errors.push(format!(
                "QBO Invoice '{doc_num}': TotalAmt ({total_amt}) != line+tax credits ({sum_cr})"
            ));
        }
        let je_id = staged.unique_journal_id(&format!("QBO-INV-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO Invoice #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 7. Bills (DR Expense/Item, CR Accounts Payable)
    for (idx, bill) in json_array_variants(container, &["Bill", "Bills", "bills"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(bill, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("BILL-{}", idx + 1));
        let date_str = json_str(bill, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO Bill '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let ap_code = staged.resolve_or_infer_account("Accounts Payable", None);
        let mut lines = Vec::new();
        let mut sum_dr = Decimal::ZERO;

        if let Some(raw_lines) = bill.get("Line").and_then(Value::as_array) {
            for line in raw_lines {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let acct_code = line
                    .get("AccountBasedExpenseLineDetail")
                    .and_then(|d| resolve_qbo_ref(d.get("AccountRef"), staged))
                    .or_else(|| {
                        line.get("ItemBasedExpenseLineDetail")
                            .and_then(|d| d.get("ItemRef"))
                            .and_then(|r| json_str(r, &["value"]))
                            .and_then(|id| qbo_item_expense_acct.get(id).cloned())
                    })
                    .unwrap_or_else(|| staged.resolve_or_infer_account("Operating Expense", None));
                let desc = json_str(line, &["Description"]).unwrap_or("QBO Bill Line");
                sum_dr += amt;
                if amt > Decimal::ZERO {
                    lines.push(JournalLine::debit(
                        AccountCode::new(acct_code),
                        amt,
                        options.currency,
                        desc,
                    ));
                } else {
                    lines.push(JournalLine::credit(
                        AccountCode::new(acct_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    ));
                }
            }
        }

        let total_amt = json_decimal(bill, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(sum_dr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.push(JournalLine::credit(
            AccountCode::new(ap_code),
            total_amt,
            options.currency,
            format!("QBO Bill #{doc_num}"),
        ));
        if total_amt != sum_dr {
            staged.errors.push(format!(
                "QBO Bill '{doc_num}': TotalAmt ({total_amt}) != line debits ({sum_dr})"
            ));
        }
        let je_id = staged.unique_journal_id(&format!("QBO-BILL-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO Bill #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 8. Optional embedded TrialBalance expectations for tie-out
    if let Some(tb) = container
        .get("TrialBalance")
        .or_else(|| container.get("trial_balance"))
    {
        if let Some(d) = json_decimal(tb, &["total_debits", "TotalDebits"]) {
            staged.source_tb_debits = Some(d.round_dp(2));
        }
        if let Some(c) = json_decimal(tb, &["total_credits", "TotalCredits"]) {
            staged.source_tb_credits = Some(c.round_dp(2));
        }
        if let Some(accts) = tb.get("accounts").and_then(Value::as_object) {
            for (k, v) in accts {
                let code = staged.resolve_or_infer_account(k, None);
                let net = if let Some(n) = parse_json_decimal_value(v) {
                    n.round_dp(2)
                } else {
                    let dr = json_decimal(v, &["debit", "Debit"]).unwrap_or(Decimal::ZERO);
                    let cr = json_decimal(v, &["credit", "Credit"]).unwrap_or(Decimal::ZERO);
                    (dr - cr).round_dp(2)
                };
                staged.source_account_nets.insert(code, net);
            }
        }
    }
}

fn json_array_variants<'a>(obj: &'a Value, keys: &[&str]) -> Vec<&'a Value> {
    let mut out = Vec::new();
    for k in keys {
        if let Some(v) = obj.get(*k) {
            match v {
                Value::Array(arr) => out.extend(arr.iter()),
                Value::Object(_) => out.push(v),
                _ => {}
            }
        }
    }
    out
}

fn json_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn parse_json_decimal_value(v: &Value) -> Option<Decimal> {
    match v {
        Value::String(s) => parse_decimal_opt(s),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

fn json_decimal(obj: &Value, keys: &[&str]) -> Option<Decimal> {
    for k in keys {
        if let Some(v) = obj.get(*k).and_then(parse_json_decimal_value) {
            return Some(v);
        }
    }
    None
}

fn resolve_qbo_ref(ref_val: Option<&Value>, staged: &mut StagedMigration) -> Option<String> {
    let r = ref_val?;
    let id = json_str(r, &["value", "Id", "id"]);
    let name = json_str(r, &["name", "Name"]);
    match (name, id) {
        (Some(n), id) => Some(staged.resolve_or_infer_account(n, id)),
        (None, Some(id)) => Some(staged.resolve_or_infer_account(id, Some(id))),
        (None, None) => None,
    }
}

fn parse_qbo_addr(v: &Value) -> Option<PostalAddress> {
    let street = json_str(v, &["Line1", "street"]).unwrap_or("").to_string();
    let street2 = json_str(v, &["Line2", "street2"]).map(ToOwned::to_owned);
    let city = json_str(v, &["City", "city"]).unwrap_or("").to_string();
    let state = json_str(v, &["CountrySubDivisionCode", "state"])
        .unwrap_or("")
        .to_string();
    let postal_code = json_str(v, &["PostalCode", "postal_code"])
        .unwrap_or("")
        .to_string();
    let country_iso2 = json_str(v, &["Country", "country_iso2"])
        .unwrap_or("US")
        .to_string();
    if street.is_empty() && city.is_empty() && postal_code.is_empty() {
        return None;
    }
    Some(PostalAddress {
        street,
        street2,
        city,
        state,
        postal_code,
        country_iso2,
    })
}

// ============================================================================
// Trial Balance Tie-Out & Atomic Commit into MasterStore + TenantDb + Books
// ============================================================================

fn finalize_and_maybe_commit(
    mut staged: StagedMigration,
    db: &TenantDb,
    books_vault_dir: Option<&Path>,
    options: &QuickBooksImportOptions,
) -> ErpResult<MigrationTieOutReport> {
    // Merge explicit caller expected Trial Balance expectations if supplied.
    if let Some(ref exp) = options.expected_tb {
        if exp.total_debits.is_some() {
            staged.source_tb_debits = exp.total_debits.map(|d| d.round_dp(2));
        }
        if exp.total_credits.is_some() {
            staged.source_tb_credits = exp.total_credits.map(|d| d.round_dp(2));
        }
        for (acct_key, net) in &exp.account_net_balances {
            let code = staged.resolve_or_infer_account(acct_key, None);
            staged.source_account_nets.insert(code, net.round_dp(2));
        }
    }

    let acct_meta: BTreeMap<String, &StagedAccount> = staged
        .accounts
        .iter()
        .map(|a| (a.code.clone(), a))
        .collect();

    let mut per_account: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    let mut total_debits = Decimal::ZERO;
    let mut total_credits = Decimal::ZERO;
    let mut journal_lines_total = 0usize;

    for je in &staged.journals {
        for line in &je.lines {
            journal_lines_total += 1;
            total_debits += line.functional_debit;
            total_credits += line.functional_credit;
            let entry = per_account
                .entry(line.account.as_str().to_string())
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            entry.0 += line.functional_debit;
            entry.1 += line.functional_credit;
        }
    }

    let variance = (total_debits - total_credits).round_dp(2);
    let mut tied_out_to_source = true;

    if let Some(exp_dr) = staged.source_tb_debits
        && exp_dr != total_debits.round_dp(2)
    {
        tied_out_to_source = false;
        staged.errors.push(format!(
            "Trial Balance total debits ({total_debits}) do not match source Trial Balance debits ({exp_dr})"
        ));
    }
    if let Some(exp_cr) = staged.source_tb_credits
        && exp_cr != total_credits.round_dp(2)
    {
        tied_out_to_source = false;
        staged.errors.push(format!(
            "Trial Balance total credits ({total_credits}) do not match source Trial Balance credits ({exp_cr})"
        ));
    }

    let mut all_tb_codes: BTreeSet<String> = per_account.keys().cloned().collect();
    for k in staged.source_account_nets.keys() {
        all_tb_codes.insert(k.clone());
    }

    let mut tb_lines = Vec::with_capacity(all_tb_codes.len());
    for code in all_tb_codes {
        let (dr, cr) = per_account
            .get(&code)
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let net = (dr - cr).round_dp(2);
        let exp_net = staged.source_account_nets.get(&code).copied();
        let line_var = match exp_net {
            Some(exp) => (net - exp).round_dp(2),
            None => Decimal::ZERO,
        };
        if !line_var.is_zero() {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "Account '{code}' net balance ({net}) does not tie out to source expected net ({:?}); variance={line_var}",
                exp_net
            ));
        }
        let (name, account_type) = match acct_meta.get(&code) {
            Some(a) => (a.name.clone(), a.account_type),
            None => (code.clone(), AccountType::Asset),
        };
        tb_lines.push(AccountTieOutLine {
            account_code: code,
            account_name: name,
            account_type,
            total_debits: dr.round_dp(2),
            total_credits: cr.round_dp(2),
            net_debit_minus_credit: net,
            source_expected_net: exp_net,
            variance: line_var,
        });
    }

    let balanced = variance.is_zero()
        && staged.journals.iter().all(|j| j.validate_balanced().is_ok())
        && staged.errors.is_empty();

    let mut report = MigrationTieOutReport {
        source_format: staged.detected_format.clone(),
        company: options.company.clone(),
        commit_requested: options.commit,
        committed: false,
        accounts_mapped: staged.accounts.len(),
        customers: staged.customers.len(),
        vendors: staged.vendors.len(),
        items: staged.items.len(),
        transactions: staged.journals.len(),
        journal_lines: journal_lines_total,
        trial_balance_debits: total_debits.round_dp(2),
        trial_balance_credits: total_credits.round_dp(2),
        trial_balance_variance: variance,
        source_trial_balance_debits: staged.source_tb_debits,
        source_trial_balance_credits: staged.source_tb_credits,
        balanced,
        tied_out_to_source,
        accounts_persisted: 0,
        customers_persisted: 0,
        vendors_persisted: 0,
        items_persisted: 0,
        journals_persisted: 0,
        trial_balance_lines: tb_lines,
        warnings: staged.warnings,
        errors: staged.errors,
    };

    // Fail closed: NEVER persist a single record if unbalanced or any validation error occurred.
    if !options.commit || !report.balanced || !report.tied_out_to_source || !report.errors.is_empty()
    {
        return Ok(report);
    }

    // 1. Persist Chart of Accounts + Customers + Vendors + Items atomically in MasterStore.
    let ordered_accounts = sort_accounts_parents_first(&staged.accounts);
    let (accts_n, custs_n, vends_n, items_n) = db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;

        macro_rules! upsert_master {
            ($ty:ty, $rec:expr) => {{
                if let Some(existing) = MasterStore::get::<$ty>(tx, $rec.entity_id())? {
                    if existing.status == "archived" {
                        let restored =
                            MasterStore::restore(tx, <$ty as MasterEntity>::KIND, $rec.entity_id(), existing.version)?;
                        MasterStore::update(tx, $rec, restored)?;
                    } else {
                        MasterStore::update(tx, $rec, existing.version)?;
                    }
                } else {
                    MasterStore::create(tx, $rec)?;
                }
            }};
        }

        let mut a_count = 0usize;
        for acct in &ordered_accounts {
            let input = UpsertAccountInput {
                code: AccountCode::new(&acct.code),
                company: options.company.clone(),
                name: acct.name.clone(),
                account_type: acct.account_type,
                parent_code: acct.parent_code.as_deref().map(AccountCode::new),
                role: acct.role.clone(),
                tax_line_hint: None,
                is_control: acct.is_control,
                is_active: acct.is_active,
            };
            MasterStore::upsert_account(tx, &input)?;
            a_count += 1;
        }

        let mut c_count = 0usize;
        for cust in staged.customers.values() {
            upsert_master!(CustomerRecord, cust);
            c_count += 1;
        }

        let mut v_count = 0usize;
        for vend in staged.vendors.values() {
            upsert_master!(VendorRecord, vend);
            v_count += 1;
        }

        let mut i_count = 0usize;
        for item in staged.items.values() {
            upsert_master!(ItemRecord, item);
            i_count += 1;
        }

        Ok((a_count, c_count, v_count, i_count))
    })?;

    // 2. Append balanced JournalEntry events atomically to TenantDb (idempotent via deterministic EventId).
    let existing_journal_ids: BTreeSet<String> = db
        .query(&EventFilter {
            company: Some(options.company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .map(|ev| ev.aggregate_id)
        .collect();

    let mut envelopes = Vec::new();
    for je in &staged.journals {
        if existing_journal_ids.contains(&je.id) {
            continue;
        }
        je.validate_balanced()?;
        let mut ev = EventEnvelope::new(
            options.company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "journal",
            je.id.clone(),
            "journal.posted",
            serde_json::to_value(je)?,
        );
        ev.id = deterministic_event_id("qb-journal", options.company.as_str(), &je.id);
        let occurred = Utc
            .from_utc_datetime(
                &je.posting_date
                    .and_hms_opt(12, 0, 0)
                    .expect("noon is valid time"),
            );
        ev.occurred_at = occurred;
        envelopes.push(ev);
    }

    let appended_journals = if envelopes.is_empty() {
        0
    } else {
        db.append(&envelopes)?.len()
    };

    // 3. Optionally sync directly into the tenant's BooksWorkspace vault.
    if let Some(vault_dir) = books_vault_dir {
        if !vault_dir.join("vault.json").is_file() {
            let _ = BooksWorkspace::create_blank(
                vault_dir,
                CreateCompanyRequest {
                    company_code: options.company.as_str().to_string(),
                    legal_name: options.company.as_str().to_string(),
                    currency: options.currency,
                    fiscal_year_start_month: 1,
                    linked_cad_project: None,
                    tax_id: None,
                    street: None,
                    city: None,
                    state: None,
                    postal_code: None,
                    country_iso2: "US".to_string(),
                },
            )?;
        }
        let ws = BooksWorkspace::open(vault_dir)?;
        let catalog = load_accounts_catalog(&ws)?;
        let sign_off = ActionSignOff::owner_confirmed(&options.actor_id);
        for acct in &ordered_accounts {
            let code = AccountCode::new(&acct.code);
            if !catalog.contains_key(&code) {
                let _ = create_account(
                    &ws,
                    CreateAccountV2Request {
                        code: acct.code.clone(),
                        name: acct.name.clone(),
                        account_type: acct.account_type,
                        role: map_role_to_books_role(acct.role.as_deref(), acct.account_type),
                        parent_code: acct.parent_code.clone(),
                        tax_line_hint: None,
                        sign_off: sign_off.clone(),
                    },
                );
            }
        }
        if !envelopes.is_empty() {
            ws.store().append(&envelopes)?;
        }
    }

    report.accounts_persisted = accts_n;
    report.customers_persisted = custs_n;
    report.vendors_persisted = vends_n;
    report.items_persisted = items_n;
    report.journals_persisted = appended_journals;
    report.committed = true;

    Ok(report)
}

fn sort_accounts_parents_first(accounts: &[StagedAccount]) -> Vec<StagedAccount> {
    let mut remaining: Vec<StagedAccount> = accounts.to_vec();
    let mut emitted_codes: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::with_capacity(accounts.len());

    // Repeated passes emit roots first, then children whose parent_code has been emitted.
    let max_passes = remaining.len() + 1;
    for _ in 0..max_passes {
        if remaining.is_empty() {
            break;
        }
        let mut next_remaining = Vec::new();
        let mut progressed = false;
        for acct in remaining {
            let parent_ready = acct
                .parent_code
                .as_ref()
                .map(|p| emitted_codes.contains(p))
                .unwrap_or(true);
            if parent_ready {
                emitted_codes.insert(acct.code.clone());
                out.push(acct);
                progressed = true;
            } else {
                next_remaining.push(acct);
            }
        }
        remaining = next_remaining;
        if !progressed {
            // Break any unresolved external parent link cleanly so remaining accounts still import.
            for mut orphan in remaining {
                orphan.parent_code = None;
                emitted_codes.insert(orphan.code.clone());
                out.push(orphan);
            }
            break;
        }
    }
    out
}

fn deterministic_event_id(namespace: &str, company: &str, key: &str) -> EventId {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(b":");
    hasher.update(company.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set RFC 4122 version 5 / variant 1 bits for clean UUID formatting.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    EventId::from_uuid(Uuid::from_bytes(bytes))
}

fn map_role_to_books_role(role: Option<&str>, account_type: AccountType) -> AccountRole {
    if let Some(r) = role {
        match r {
            "bank" => return AccountRole::Bank,
            "credit_card" => return AccountRole::CreditCard,
            "receivable" => return AccountRole::Receivable,
            "inventory" => return AccountRole::Inventory,
            "payable" => return AccountRole::Payable,
            "tax_payable" => return AccountRole::TaxPayable,
            "equity" => return AccountRole::Equity,
            "revenue" => return AccountRole::Revenue,
            "cogs" => return AccountRole::Cogs,
            "expense" => return AccountRole::Expense,
            _ => {}
        }
    }
    match account_type {
        AccountType::Asset | AccountType::ContraAsset => AccountRole::Other,
        AccountType::Liability => AccountRole::Payable,
        AccountType::Clearing => AccountRole::ReceiptClearing,
        AccountType::Equity => AccountRole::Equity,
        AccountType::Revenue => AccountRole::Revenue,
        AccountType::Expense => AccountRole::Expense,
    }
}

// ============================================================================
// Parsing & Classification Helpers
// ============================================================================

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn normalize_key(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

fn normalize_csv_col(s: &str) -> String {
    s.trim()
        .to_ascii_lowercase()
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn non_empty_ref(opt: Option<&String>) -> Option<&str> {
    opt.map(String::as_str).and_then(non_empty_str)
}

fn non_empty_str(s: &str) -> Option<&str> {
    let t = s.trim();
    if t.is_empty() { None } else { Some(t) }
}

fn slug_id(prefix: &str, name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_uppercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let shortened: String = trimmed.chars().take(36).collect();
    if shortened.is_empty() {
        format!("{prefix}-UNNAMED")
    } else {
        format!("{prefix}-{shortened}")
    }
}

fn map_qb_account_type(raw_type: &str, name: &str) -> (AccountType, Option<&'static str>, bool) {
    let lower_name = name.to_ascii_lowercase();
    if lower_name.contains("accum") && lower_name.contains("deprec") {
        return (AccountType::ContraAsset, None, false);
    }
    match raw_type.trim().to_ascii_uppercase().as_str() {
        "BANK" | "CHECKING" | "SAVINGS" | "CASH" => (AccountType::Asset, Some("bank"), false),
        "AR" | "ACCOUNTS RECEIVABLE" | "ACCOUNTS RECEIVABLE (A/R)" => {
            (AccountType::Asset, Some("receivable"), true)
        }
        "OCASSET" | "OTHER CURRENT ASSET" | "OTHER CURRENT ASSETS" => {
            let role = if lower_name.contains("inventory") {
                Some("inventory")
            } else {
                None
            };
            (AccountType::Asset, role, false)
        }
        "FIXASSET" | "FIXED ASSET" | "FIXED ASSETS" | "OASSET" | "OTHER ASSET" | "OTHER ASSETS" => {
            (AccountType::Asset, None, false)
        }
        "AP" | "ACCOUNTS PAYABLE" | "ACCOUNTS PAYABLE (A/P)" => {
            (AccountType::Liability, Some("payable"), true)
        }
        "CCARD" | "CREDIT CARD" => (AccountType::Liability, Some("credit_card"), false),
        "OCLIAB" | "OTHER CURRENT LIABILITY" | "OTHER CURRENT LIABILITIES" => {
            let role = if lower_name.contains("tax") {
                Some("tax_payable")
            } else {
                None
            };
            (AccountType::Liability, role, false)
        }
        "LTLIAB" | "LONG TERM LIABILITY" | "LONG TERM LIABILITIES" => {
            (AccountType::Liability, None, false)
        }
        "EQUITY" => (AccountType::Equity, Some("equity"), false),
        "INC" | "EXINC" | "INCOME" | "OTHER INCOME" | "REVENUE" => {
            (AccountType::Revenue, Some("revenue"), false)
        }
        "COGS" | "COST OF GOODS SOLD" => (AccountType::Expense, Some("cogs"), false),
        "EXP" | "EXEXP" | "EXPENSE" | "EXPENSES" | "OTHER EXPENSE" => {
            (AccountType::Expense, Some("expense"), false)
        }
        _ => infer_account_type_from_name(name),
    }
}

fn infer_account_type_from_name(name: &str) -> (AccountType, Option<&'static str>, bool) {
    let lower = name.to_ascii_lowercase();
    if lower.contains("accum") && lower.contains("deprec") {
        (AccountType::ContraAsset, None, false)
    } else if lower.contains("checking") || lower.contains("savings") || lower.contains("bank") || lower.contains("cash") {
        (AccountType::Asset, Some("bank"), false)
    } else if lower.contains("receivable") || lower == "a/r" {
        (AccountType::Asset, Some("receivable"), true)
    } else if lower.contains("inventory") || lower.contains("grain on hand") {
        (AccountType::Asset, Some("inventory"), false)
    } else if lower.contains("equipment") || lower.contains("tractor") || lower.contains("machinery") || lower.contains("land") || lower.contains("building") || lower.contains("prepaid") || lower.contains("undeposited") {
        (AccountType::Asset, None, false)
    } else if lower.contains("credit card") {
        (AccountType::Liability, Some("credit_card"), false)
    } else if lower.contains("accounts payable") || lower == "a/p" {
        (AccountType::Liability, Some("payable"), true)
    } else if lower.contains("tax payable") || lower.contains("payroll liab") {
        (AccountType::Liability, Some("tax_payable"), false)
    } else if lower.contains("loan") || lower.contains("note payable") || lower.contains("line of credit") || lower.contains("payable") || lower.contains("liability") {
        (AccountType::Liability, None, false)
    } else if lower.contains("equity") || lower.contains("retained") || lower.contains("capital") || lower.contains("draw") || lower.contains("stock") {
        (AccountType::Equity, Some("equity"), false)
    } else if lower.contains("cogs") || lower.contains("cost of goods") {
        (AccountType::Expense, Some("cogs"), false)
    } else if lower.contains("sales") || lower.contains("revenue") || lower.contains("income") {
        (AccountType::Revenue, Some("revenue"), false)
    } else {
        (AccountType::Expense, Some("expense"), false)
    }
}

fn map_qb_item_kind(raw: &str) -> ItemKind {
    match raw.trim().to_ascii_uppercase().as_str() {
        "INVENTORY" | "INVENTORY PART" => ItemKind::Purchased,
        "INVENTORY ASSEMBLY" | "ASSEMBLY" => ItemKind::Manufactured,
        "SERV" | "SERVICE" => ItemKind::Service,
        _ => ItemKind::NonInventory,
    }
}

fn parse_qb_date(raw: &str) -> Result<NaiveDate, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty date".into());
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(d);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%m/%d/%Y") {
        return Ok(d);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%-m/%-d/%Y") {
        return Ok(d);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%m-%d-%Y") {
        return Ok(d);
    }
    // Support QuickBooks Desktop 2-digit year `M/D/YY` (e.g. `4/15/25` -> 2025-04-15).
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() == 3
        && let (Ok(m), Ok(day), Ok(yr)) = (
            parts[0].trim().parse::<u32>(),
            parts[1].trim().parse::<u32>(),
            parts[2].trim().parse::<i32>(),
        )
    {
        let full_year = if yr < 100 {
            if yr >= 70 { 1900 + yr } else { 2000 + yr }
        } else {
            yr
        };
        if let Some(d) = NaiveDate::from_ymd_opt(full_year, m, day) {
            return Ok(d);
        }
    }
    Err(format!("unrecognized date format '{s}'"))
}

fn parse_decimal_strict(raw: &str) -> Result<Decimal, String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return Ok(Decimal::ZERO);
    }
    let negative_parens = s.starts_with('(') && s.ends_with(')');
    if negative_parens {
        s = s[1..s.len() - 1].trim().to_string();
    }
    s = s.replace(['$', ',', ' '], "");
    let mut val = Decimal::from_str(&s).map_err(|e| format!("invalid decimal '{raw}': {e}"))?;
    if negative_parens {
        val = -val;
    }
    Ok(val)
}

fn parse_decimal_opt(raw: &str) -> Option<Decimal> {
    if raw.trim().is_empty() {
        return None;
    }
    parse_decimal_strict(raw).ok()
}

fn parse_terms_days(raw: &str) -> u16 {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains("receipt") || lower.contains("cod") {
        return 0;
    }
    let digits: String = lower.chars().filter(char::is_ascii_digit).collect();
    digits.parse::<u16>().unwrap_or(30)
}

fn parse_city_state_zip(line: &str) -> (String, String, String) {
    if let Some((city, rest)) = line.split_once(',') {
        let mut parts = rest.split_whitespace();
        let state = parts.next().unwrap_or("").to_string();
        let postal = parts.next().unwrap_or("").to_string();
        (city.trim().to_string(), state, postal)
    } else {
        (line.trim().to_string(), String::new(), String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_master::ListQuery;

    /// Real-world family farm QuickBooks Desktop `.IIF` with accounts, sub-accounts,
    /// customers, 1099 vendors, inventory items, class tags, and multi-split balanced transactions.
    const SAMPLE_FARM_IIF: &str = "\
!ACCNT\tNAME\tREFNUM\tACCNTTYPE\tOBAMOUNT\tDESC\tACCNUM\tHIDDEN
ACCNT\tFirst State Ag Checking\t1\tBANK\t0.00\tOperating checking\t1100\tN
ACCNT\tAccounts Receivable\t2\tAR\t0.00\tTrade AR\t1200\tN
ACCNT\tMachinery & Equipment\t3\tFIXASSET\t0.00\tTractors & combines\t1500\tN
ACCNT\tAccounts Payable\t4\tAP\t0.00\tTrade AP\t2100\tN
ACCNT\tOperating Line of Credit\t5\tOCLIAB\t0.00\tAg LOC\t2310\tN
ACCNT\tOpening Balance Equity\t6\tEQUITY\t0.00\tOpening equity\t3000\tN
ACCNT\tGrain Sales\t7\tINC\t0.00\tCorn & Soybean Elevator Sales\t4010\tN
ACCNT\tCrop Inputs\t8\tEXP\t0.00\tParent crop input category\t6100\tN
ACCNT\tCrop Inputs:Seed & Fertilizer\t9\tEXP\t0.00\tHybrid corn seed & NPK\t6110\tN
ACCNT\tFuel & Diesel\t10\tEXP\t0.00\tOff-road farm diesel\t6400\tN
!CUST\tNAME\tREFNUM\tBADDR1\tBADDR2\tBADDR3\tPHONE1\tEMAIL\tTERMS\tTAXABLE
CUST\tMidwest Grain Co-op\t101\tMidwest Grain Co-op\t400 Elevator Rd\tAmes, IA 50010\t515-555-0140\tscale@midwestgrain.example\tNet 15\tN
!VEND\tNAME\tREFNUM\tADDR1\tADDR2\tADDR3\tPHONE1\tEMAIL\tTAXID\t1099\tTERMS
VEND\tHeartland Ag Supply\t201\tHeartland Ag Supply\t910 Hwy 30\tBoone, IA 50036\t515-555-0199\tar@heartlandag.example\t42-1234567\tY\tNet 30
VEND\tBoone Valley Fuel LLC\t202\tBoone Valley Fuel LLC\t12 Co-op Way\tBoone, IA 50036\t515-555-0188\tbilling@boonefuel.example\t42-7654321\tN\tNet 15
!INVITEM\tNAME\tREFNUM\tINVITEMTYPE\tDESC\tACCNT\tCOGSACCNT\tASSETACCNT\tPRICE\tCOST
INVITEM\tCORN-BUSHEL\t301\tINVENTORY\tNo. 2 Yellow Corn (bu)\tGrain Sales\tCrop Inputs:Seed & Fertilizer\tMachinery & Equipment\t4.85\t3.20
INVITEM\tCUSTOM-COMBINE\t302\tSERV\tCustom Combining per Acre\tGrain Sales\t\t\t48.00\t0.00
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tCLASS\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t1001\tGENERAL JOURNAL\t01/01/2026\tFirst State Ag Checking\t\tFarm-North\t125000.00\tOB-2026\tOpening farm balances
SPL\t1002\tGENERAL JOURNAL\t01/01/2026\tMachinery & Equipment\t\tFarm-North\t240000.00\tOB-2026\tJohn Deere 8R & combine
SPL\t1003\tGENERAL JOURNAL\t01/01/2026\tOperating Line of Credit\t\tFarm-North\t-65000.00\tOB-2026\tAg LOC carryforward
SPL\t1004\tGENERAL JOURNAL\t01/01/2026\tOpening Balance Equity\t\tFarm-North\t-300000.00\tOB-2026\tOpening farm equity
ENDTRNS
TRNS\t1005\tBILL\t03/15/2026\tAccounts Payable\tHeartland Ag Supply\tCorn-2026\t-18450.75\tINV-8821\tSpring seed & starter fertilizer
SPL\t1006\tBILL\t03/15/2026\tCrop Inputs:Seed & Fertilizer\tHeartland Ag Supply\tCorn-2026\t18450.75\tINV-8821\t\"DKC 62-08 hybrid seed, 80 bags\"
ENDTRNS
TRNS\t1007\tCHECK\t04/02/2026\tFirst State Ag Checking\tBoone Valley Fuel LLC\tCorn-2026\t-3240.50\tCHK-4410\tDyed off-road diesel delivery
SPL\t1008\tCHECK\t04/02/2026\tFuel & Diesel\tBoone Valley Fuel LLC\tCorn-2026\t3240.50\tCHK-4410\t900 gal dyed diesel
ENDTRNS
TRNS\t1009\tINVOICE\t10/20/2026\tAccounts Receivable\tMidwest Grain Co-op\tCorn-2026\t97000.00\tTKT-9001\t20000 bu yellow corn @ $4.85
SPL\t1010\tINVOICE\t10/20/2026\tGrain Sales\tMidwest Grain Co-op\tCorn-2026\t-97000.00\tTKT-9001\tFall harvest corn delivery
ENDTRNS
";

    #[test]
    fn farm_iif_dry_run_and_commit_ties_out_trial_balance_to_zero() {
        let db = TenantDb::open_in_memory().expect("tenant db");
        let books_dir = tempfile::tempdir().expect("books dir");
        let mut opts = QuickBooksImportOptions {
            company: CompanyCode::new("VOSS"),
            currency: Currency::USD,
            format: QuickBooksFormat::Iif,
            commit: false,
            actor_id: "derek".to_string(),
            as_of_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            expected_tb: Some(ExpectedTrialBalance {
                total_debits: Some(Decimal::from_str("483691.25").unwrap()),
                total_credits: Some(Decimal::from_str("483691.25").unwrap()),
                account_net_balances: BTreeMap::from([
                    ("1100".to_string(), Decimal::from_str("121759.50").unwrap()),
                    ("4010".to_string(), Decimal::from_str("-97000.00").unwrap()),
                ]),
            }),
        };

        // 1. Dry-run preview must NOT persist anything.
        let dry = QuickBooksImporter::import_payload_with_books(
            SAMPLE_FARM_IIF,
            &db,
            Some(books_dir.path()),
            &opts,
        )
        .expect("dry run");
        assert!(dry.balanced, "errors={:?}", dry.errors);
        assert!(dry.tied_out_to_source, "errors={:?}", dry.errors);
        assert!(!dry.committed);
        assert_eq!(dry.accounts_mapped, 10);
        assert_eq!(dry.customers, 1);
        assert_eq!(dry.vendors, 2);
        assert_eq!(dry.items, 2);
        assert_eq!(dry.transactions, 4);
        assert_eq!(dry.trial_balance_debits, Decimal::from_str("483691.25").unwrap());
        assert_eq!(dry.trial_balance_credits, Decimal::from_str("483691.25").unwrap());
        assert_eq!(dry.trial_balance_variance, Decimal::ZERO);
        assert_eq!(db.health_stats().unwrap().event_count, 0);

        // 2. Commit persists COA (with parent/child hierarchy), customers, 1099 vendors, items, and balanced GL!
        opts.commit = true;
        let committed = QuickBooksImporter::import_payload_with_books(
            SAMPLE_FARM_IIF,
            &db,
            Some(books_dir.path()),
            &opts,
        )
        .expect("commit");
        assert!(committed.committed);
        assert!(committed.balanced);
        assert!(committed.tied_out_to_source);
        assert_eq!(committed.accounts_persisted, 10);
        assert_eq!(committed.customers_persisted, 1);
        assert_eq!(committed.vendors_persisted, 2);
        assert_eq!(committed.items_persisted, 2);
        assert_eq!(committed.journals_persisted, 4);

        // Verify MasterStore entities + parent_code hierarchy + 1099 vendor tracking.
        db.with_reader(|conn| {
            let seed_acct = MasterStore::get_account(conn, "VOSS", "6110")?.expect("6110");
            assert_eq!(seed_acct.parent_code, Some(AccountCode::new("6100")));
            let custs = MasterStore::list::<CustomerRecord>(conn, &ListQuery::default())?;
            assert_eq!(custs.total, 1);
            assert_eq!(custs.items[0].data.payment_terms_days, 15);
            let vends = MasterStore::list::<VendorRecord>(conn, &ListQuery::default())?;
            assert_eq!(vends.total, 2);
            let heartland = vends
                .items
                .iter()
                .find(|v| v.data.name == "Heartland Ag Supply")
                .expect("Heartland");
            assert!(heartland.data.track_1099);
            assert_eq!(heartland.data.form_1099_type, Form1099Type::Nec);
            assert_eq!(heartland.data.tax_id_tin.as_deref(), Some("42-1234567"));
            let items = MasterStore::list::<ItemRecord>(conn, &ListQuery::default())?;
            assert_eq!(items.total, 2);
            Ok(())
        })
        .expect("master verification");

        // Verify TenantDb CQRS GL balance projection ties out DR == CR to exact cent.
        let gl_bals = db
            .query_gl_balances(&CompanyCode::new("VOSS"), None)
            .expect("gl balances");
        let sum_dr: i64 = gl_bals.iter().map(|b| b.debit_cents).sum();
        let sum_cr: i64 = gl_bals.iter().map(|b| b.credit_cents).sum();
        assert_eq!(sum_dr, 48_369_125);
        assert_eq!(sum_cr, 48_369_125);

        // Verify FinanceEngine replay over TenantDb matches exact Checking & Grain Sales balances.
        let ws = BooksWorkspace::open(books_dir.path()).expect("open synced books");
        let engine = bomcad_books::build_finance_engine(&ws).expect("finance engine");
        let tb = engine
            .trial_balance(
                ws.store(),
                &CompanyCode::new("VOSS"),
                NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            )
            .expect("trial balance");
        assert_eq!(
            tb.account_debit_minus_credit("1100"),
            Decimal::from_str("121759.50").unwrap()
        );
        assert_eq!(
            tb.account_debit_minus_credit("4010"),
            Decimal::from_str("-97000.00").unwrap()
        );

        // 3. Re-committing identical payload is idempotent (0 duplicate journals appended).
        let second = QuickBooksImporter::import_payload_with_books(
            SAMPLE_FARM_IIF,
            &db,
            Some(books_dir.path()),
            &opts,
        )
        .expect("idempotent re-commit");
        assert!(second.committed);
        assert_eq!(second.journals_persisted, 0);
    }

    #[test]
    fn unbalanced_iif_is_rejected_fail_closed_with_zero_writes() {
        let unbalanced_iif = "\
!ACCNT\tNAME\tACCNTTYPE\tACCNUM
ACCNT\tChecking\tBANK\t1100
ACCNT\tGrain Sales\tINC\t4010
!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO
!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO
!ENDTRNS
TRNS\t99\tDEPOSIT\t05/01/2026\tChecking\t1000.00\tDEP-1\tShort credit
SPL\t100\tDEPOSIT\t05/01/2026\tGrain Sales\t-950.00\tDEP-1\tMissing $50
ENDTRNS
";
        let db = TenantDb::open_in_memory().expect("db");
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("US01"),
            commit: true,
            ..Default::default()
        };
        let report = QuickBooksImporter::import_payload(unbalanced_iif, &db, &opts).expect("report");
        assert!(!report.balanced);
        assert!(!report.committed);
        assert_eq!(report.trial_balance_variance, Decimal::from_str("50.00").unwrap());
        assert!(!report.errors.is_empty());
        assert_eq!(report.accounts_persisted, 0);
        assert_eq!(report.journals_persisted, 0);
        assert_eq!(db.health_stats().unwrap().event_count, 0);
    }

    #[test]
    fn qbo_json_import_maps_entities_invoices_bills_journals_and_ties_out() {
        let qbo_json = r#"{
            "Account": [
                { "Id": "1", "AcctNum": "1100", "Name": "Operating Checking", "AccountType": "Bank", "Active": true },
                { "Id": "2", "AcctNum": "1200", "Name": "Accounts Receivable", "AccountType": "Accounts Receivable", "Active": true },
                { "Id": "3", "AcctNum": "2100", "Name": "Accounts Payable", "AccountType": "Accounts Payable", "Active": true },
                { "Id": "4", "AcctNum": "3000", "Name": "Opening Balance Equity", "AccountType": "Equity", "Active": true },
                { "Id": "5", "AcctNum": "4000", "Name": "Product Revenue", "AccountType": "Income", "Active": true },
                { "Id": "6", "AcctNum": "6300", "Name": "Shop Rent", "AccountType": "Expense", "Active": true }
            ],
            "Customer": [
                { "Id": "10", "DisplayName": "Apex Robotics", "PrimaryEmailAddr": { "Address": "ap@apex.example" }, "SalesTermRef": { "name": "Net 30" } }
            ],
            "Vendor": [
                { "Id": "20", "DisplayName": "Midwest Industrial Park", "Vendor1099": true, "TaxIdentifier": "88-1122334" }
            ],
            "Item": [
                { "Id": "30", "Name": "CNC Bracket", "Sku": "BRK-001", "Type": "Inventory", "UnitPrice": 150.00, "PurchaseCost": 45.00, "IncomeAccountRef": { "value": "5", "name": "Product Revenue" } }
            ],
            "JournalEntry": [
                {
                    "Id": "100",
                    "DocNumber": "OB-1",
                    "TxnDate": "2026-01-01",
                    "PrivateNote": "Opening cash",
                    "Line": [
                        { "Amount": 50000.00, "JournalEntryLineDetail": { "PostingType": "Debit", "AccountRef": { "value": "1", "name": "Operating Checking" } } },
                        { "Amount": 50000.00, "JournalEntryLineDetail": { "PostingType": "Credit", "AccountRef": { "value": "4", "name": "Opening Balance Equity" } } }
                    ]
                }
            ],
            "Invoice": [
                {
                    "Id": "200",
                    "DocNumber": "INV-1001",
                    "TxnDate": "2026-02-10",
                    "TotalAmt": 1500.00,
                    "Line": [
                        { "Amount": 1500.00, "DetailType": "SalesItemLineDetail", "Description": "10x CNC Bracket", "SalesItemLineDetail": { "ItemRef": { "value": "30" } } }
                    ]
                }
            ],
            "Bill": [
                {
                    "Id": "300",
                    "DocNumber": "BILL-501",
                    "TxnDate": "2026-02-15",
                    "TotalAmt": 2200.00,
                    "Line": [
                        { "Amount": 2200.00, "Description": "February Shop Lease", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "6", "name": "Shop Rent" } } }
                    ]
                }
            ],
            "TrialBalance": {
                "total_debits": "53700.00",
                "total_credits": "53700.00"
            }
        }"#;

        let db = TenantDb::open_in_memory().expect("db");
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("CNC01"),
            format: QuickBooksFormat::QboJson,
            commit: true,
            ..Default::default()
        };
        let report = QuickBooksImporter::import_payload(qbo_json, &db, &opts).expect("qbo import");
        assert!(report.balanced, "errors={:?}", report.errors);
        assert!(report.tied_out_to_source, "errors={:?}", report.errors);
        assert!(report.committed);
        assert_eq!(report.accounts_persisted, 6);
        assert_eq!(report.customers_persisted, 1);
        assert_eq!(report.vendors_persisted, 1);
        assert_eq!(report.items_persisted, 1);
        assert_eq!(report.journals_persisted, 3);
        assert_eq!(report.trial_balance_debits, Decimal::from_str("53700.00").unwrap());
        assert_eq!(report.trial_balance_credits, Decimal::from_str("53700.00").unwrap());
    }

    #[test]
    fn quickbooks_trial_balance_csv_ties_out_and_commits() {
        let tb_csv = "\
Voss Family Farms
Trial Balance
As of December 31, 2025

,Debit,Credit
1100 Checking,85000.00,
1500 Farm Equipment,120000.00,
2100 Accounts Payable,,15000.00
3000 Opening Balance Equity,,190000.00
TOTAL,205000.00,205000.00
";
        let db = TenantDb::open_in_memory().expect("db");
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("VOSS"),
            format: QuickBooksFormat::Csv,
            commit: true,
            as_of_date: NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            ..Default::default()
        };
        let report = QuickBooksImporter::import_payload(tb_csv, &db, &opts).expect("tb csv");
        assert!(report.balanced, "errors={:?}", report.errors);
        assert!(report.tied_out_to_source);
        assert!(report.committed);
        assert_eq!(report.trial_balance_debits, Decimal::from_str("205000.00").unwrap());
        assert_eq!(report.trial_balance_credits, Decimal::from_str("205000.00").unwrap());
        assert_eq!(report.journals_persisted, 1);
    }

    #[test]
    fn quickbooks_multi_csv_bundle_imports_coa_customers_vendors_and_gl() {
        let files = BTreeMap::from([
            (
                "chart_of_accounts.csv".to_string(),
                "Account Number,Account Name,Type,Active\n\
                 1100,Operating Checking,Bank,true\n\
                 4300,Lawn Service Revenue,Income,true\n\
                 6400,Mower Fuel,Expense,true\n"
                    .to_string(),
            ),
            (
                "customers.csv".to_string(),
                "Customer,Email,Phone,Billing Address,City,State,Zip,Terms\n\
                 Oakridge HOA,board@oakridge.example,515-555-0101,100 Oak Dr,Des Moines,IA,50309,Net 15\n"
                    .to_string(),
            ),
            (
                "vendors.csv".to_string(),
                "Vendor,Email,Tax ID,1099,Terms\n\
                 Turf Care Supply,ap@turfcare.example,42-9988776,Y,Net 30\n"
                    .to_string(),
            ),
            (
                "general_ledger.csv".to_string(),
                "Date,Num,Account,Memo,Class,Debit,Credit\n\
                 05/12/2026,JE-10,1100,Weekly lawn contracts,Commercial,3200.00,\n\
                 05/12/2026,JE-10,4300,Weekly lawn contracts,Commercial,,3200.00\n\
                 05/14/2026,JE-11,6400,Fuel fill-up,Commercial,280.50,\n\
                 05/14/2026,JE-11,1100,Fuel fill-up,Commercial,,280.50\n"
                    .to_string(),
            ),
        ]);

        let db = TenantDb::open_in_memory().expect("db");
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("LAWN"),
            format: QuickBooksFormat::Csv,
            commit: true,
            ..Default::default()
        };
        let report = QuickBooksImporter::import_files_map(&files, &db, None, &opts)
            .expect("multi-csv bundle");
        assert!(report.balanced, "errors={:?}", report.errors);
        assert!(report.committed);
        assert_eq!(report.accounts_persisted, 3);
        assert_eq!(report.customers_persisted, 1);
        assert_eq!(report.vendors_persisted, 1);
        assert_eq!(report.journals_persisted, 2);
        assert_eq!(report.trial_balance_debits, Decimal::from_str("3480.50").unwrap());
        assert_eq!(report.trial_balance_credits, Decimal::from_str("3480.50").unwrap());
    }
}
