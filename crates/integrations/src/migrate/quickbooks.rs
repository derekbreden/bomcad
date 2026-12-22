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
use std::io::{Cursor, Read};
use std::path::Path;
use std::str::FromStr;

use base64::Engine as _;
use bomcad_books::{
    BillLineInput, CheckSplitLine, Form1099Type as BooksForm1099Type,
    InvoiceLineInput, ServiceCustomer, VendorEntityType, VendorTaxProfile, scoped_internal_bill_id,
};
use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, Currency, CustomerId, DimensionTags, ErpError,
    ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, InvoiceKind,
    JournalEntry, JournalLine, LotId, PartId, PlantId, Qty, SerialNo, StorageLocation, Unit,
    VendorId, accounts,
};
use bomcad_ledger::{
    InventoryClass, LayerDelta, MovementType, StockBucket, StockEventPayload, StockKey,
    ValuationMethod,
};
use bomcad_master::{
    BusinessProfile, CompanyRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord,
    MasterEntity, MasterStore, PostalAddress, UpsertAccountInput, VendorRecord,
};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, Duration, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::ZipArchive;

const MIGRATION_WRITER_ID: &str = "qb-migrator";
const MAX_QB_ZIP_BYTES: usize = 64 * 1024 * 1024;
const MAX_QB_ZIP_UNCOMPRESSED_BYTES: usize = 128 * 1024 * 1024;
const MAX_QB_ZIP_FILES: usize = 256;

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
            "auto" | "" | "zip" => Ok(Self::Auto),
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
    /// Optional target business profile (`AgFarm`, `SmbGeneral`, etc.). When `None`,
    /// auto-detects `AgFarm` when farm/Schedule F accounts are present, else `SmbGeneral`.
    pub business_profile: Option<BusinessProfile>,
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
            business_profile: None,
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
    /// True only when an independent source Trial Balance was supplied and every account matched.
    #[serde(default)]
    pub source_trial_balance_verified: bool,
    /// Distinguishes verified source trial-balance tie-out from imports with no source TB supplied.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_tie_out_status: String,
    pub accounts_persisted: usize,
    pub customers_persisted: usize,
    pub vendors_persisted: usize,
    #[serde(default)]
    pub items_persisted: usize,
    pub journals_persisted: usize,
    #[serde(default)]
    pub stock_layers_persisted: usize,
    #[serde(default)]
    pub invoices_hydrated: usize,
    #[serde(default)]
    pub bills_hydrated: usize,
    #[serde(default)]
    pub checks_hydrated: usize,
    #[serde(default)]
    pub vendor_tax_profiles_hydrated: usize,
    #[serde(default)]
    pub service_customers_hydrated: usize,
    #[serde(default)]
    pub open_receipts_hydrated: usize,
    #[serde(default)]
    pub customer_deposits_hydrated: usize,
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

#[derive(Debug, Clone)]
struct StagedBill {
    source_id: Option<String>,
    internal_bill_id: String,
    bill_id: String,
    vendor_id: String,
    vendor_name: String,
    vendor_tax_id: String,
    printed_reference: String,
    date: NaiveDate,
    due_date: NaiveDate,
    receipt_id: Option<String>,
    ap_account: AccountCode,
    offset_account: AccountCode,
    description: String,
    currency: Currency,
    booking_fx_rate: Decimal,
    amount: Decimal,
    functional_amount: Decimal,
    journal_entry_id: String,
    lines: Vec<BillLineInput>,
}

#[derive(Debug, Clone)]
struct StagedBillPayment {
    settlement_id: String,
    target_source_bill_id: String,
    date: NaiveDate,
    currency: Currency,
    settlement_fx_rate: Decimal,
    amount: Decimal,
    booked_functional_amount: Decimal,
    cash_functional_amount: Decimal,
    journal_entry_id: String,
}

#[derive(Debug, Clone)]
struct StagedInvoice {
    source_id: Option<String>,
    invoice_id: String,
    customer_id: String,
    customer_name: String,
    date: NaiveDate,
    due_date: NaiveDate,
    ar_account: AccountCode,
    revenue_account: AccountCode,
    subtotal: Decimal,
    tax_amount: Decimal,
    grand_total: Decimal,
    journal_entry_id: String,
    customer_po: Option<String>,
    lines: Vec<InvoiceLineInput>,
    ship_to_street: Option<String>,
    ship_to_city: Option<String>,
    ship_to_state: Option<String>,
    ship_to_postal_code: Option<String>,
    ship_to_country: Option<String>,
}

#[derive(Debug, Clone)]
struct StagedInvoicePayment {
    settlement_id: String,
    target_source_invoice_id: String,
    date: NaiveDate,
    amount: Decimal,
    journal_entry_id: String,
}

#[derive(Debug, Clone)]
struct StagedCreditNote {
    is_ar: bool,
    credit_note_id: String,
    counterparty_id: String,
    counterparty_name: String,
    date: NaiveDate,
    control_account: AccountCode,
    amount: Decimal,
    journal_entry_id: String,
}

#[derive(Debug, Clone)]
struct StagedCheck {
    check_id: String,
    check_number: String,
    bank_account_code: AccountCode,
    date: NaiveDate,
    payee_vendor_id: Option<String>,
    payee_name: String,
    memo: String,
    lines: Vec<CheckSplitLine>,
    total_amount: Decimal,
    journal_entry_id: String,
    applied_bill_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct StagedPendingPayment {
    is_ar: bool,
    settlement_id: String,
    counterparty_id: String,
    counterparty_name: String,
    doc_num: String,
    memo: String,
    date: NaiveDate,
    currency: Currency,
    fx_rate: Decimal,
    amount: Decimal,
    functional_amount: Decimal,
    journal_entry_id: String,
}

#[derive(Debug, Clone)]
struct StagedStockLayer {
    explicit_layer_id: Option<String>,
    part_id: String,
    sku: String,
    plant: PlantId,
    storage_location: StorageLocation,
    lot_id: Option<LotId>,
    serial_no: Option<SerialNo>,
    received_date: NaiveDate,
    unit: Unit,
    remaining_qty: Decimal,
    unit_cost: Decimal,
    remaining_value: Decimal,
    valuation_method: ValuationMethod,
    inventory_class: InventoryClass,
}

#[derive(Debug, Clone)]
struct StagedOpenReceiptLine {
    po_line_no: u32,
    part_id: String,
    unit: Unit,
    quantity_received: Decimal,
    unit_price: Decimal,
    extended_value: Decimal,
    functional_amount: Decimal,
    storage_location: Option<String>,
}

#[derive(Debug, Clone)]
struct StagedOpenReceipt {
    gr_id: String,
    po_id: String,
    plant: PlantId,
    vendor_id: VendorId,
    receipt_date: NaiveDate,
    currency: Currency,
    fx_rate: Decimal,
    journal_entry_id: String,
    delivery_note: Option<String>,
    lines: Vec<StagedOpenReceiptLine>,
}

#[derive(Debug, Clone)]
struct StagedCustomerDeposit {
    deposit_id: String,
    date: NaiveDate,
    customer_id: String,
    customer_name: String,
    original_amount: Decimal,
    deposit_account: AccountCode,
    deferred_revenue_account: AccountCode,
    target_revenue_account: Option<AccountCode>,
    reference_order_id: Option<String>,
    description: String,
    journal_entry_id: String,
}

#[derive(Debug, Clone)]
struct StagedDepositRecognition {
    recognition_id: String,
    deposit_id: String,
    date: NaiveDate,
    amount: Decimal,
    offset_account: AccountCode,
    applied_invoice_id: Option<String>,
    memo: String,
    journal_entry_id: String,
}

#[derive(Debug, Default)]
struct StagedMigration {
    detected_format: String,
    accounts: Vec<StagedAccount>,
    /// Case-insensitive lookup by exact QuickBooks full_name, accnum, or QBO id -> AccountCode.
    account_lookup: BTreeMap<String, String>,
    /// Short leaf-name aliases (`display_name` -> `Some(code)` when unique, `None` when ambiguous).
    account_leaf_aliases: BTreeMap<String, Option<String>>,
    account_types: BTreeMap<String, AccountType>,
    used_codes: BTreeSet<String>,
    next_code_counters: BTreeMap<u32, u32>,
    customers: BTreeMap<String, CustomerRecord>,
    vendors: BTreeMap<String, VendorRecord>,
    items: BTreeMap<String, ItemRecord>,
    stock_layers: Vec<StagedStockLayer>,
    open_receipts: Vec<StagedOpenReceipt>,
    customer_deposits: Vec<StagedCustomerDeposit>,
    deposit_recognitions: Vec<StagedDepositRecognition>,
    iif_items_with_onhand: usize,
    journals: Vec<JournalEntry>,
    tb_opening_journal: Option<JournalEntry>,
    seen_journal_ids: BTreeSet<String>,
    synthetic_tx_counter: usize,
    bills: Vec<StagedBill>,
    bill_payments: Vec<StagedBillPayment>,
    invoices: Vec<StagedInvoice>,
    invoice_payments: Vec<StagedInvoicePayment>,
    pending_payments: Vec<StagedPendingPayment>,
    credit_notes: Vec<StagedCreditNote>,
    checks: Vec<StagedCheck>,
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
            (AccountType::Asset, Some("undeposited_funds")) => 1120,
            (AccountType::Asset, Some("receivable")) => 1200,
            (AccountType::Asset, Some("inventory")) => 1300,
            (AccountType::Asset, _) => 1500,
            (AccountType::ContraAsset, _) => 1590,
            (AccountType::Liability, Some("credit_card")) => 2050,
            (AccountType::Liability, Some("payable")) => 2100,
            (AccountType::Liability, Some("tax_payable")) => 2200,
            (AccountType::Liability, Some("payroll_liability")) => 2230,
            (AccountType::Liability, Some("operating_loc")) => 2310,
            (AccountType::Liability, Some("deferred_revenue")) => 2400,
            (AccountType::Liability, Some("term_loan")) => 2500,
            (AccountType::Liability, _) => 2410,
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
        let explicit_clean = explicit_code.map(str::trim).filter(|s| !s.is_empty());

        if let Some(existing_code) = self.account_lookup.get(&norm_full).cloned() {
            // Only reuse an existing account with the exact same normalized full name when either
            // no explicit code was given or the explicit code matches the existing account.
            if explicit_clean.is_none_or(|c| c == existing_code) {
                if let Some(ext_id) = external_id.map(str::trim).filter(|s| !s.is_empty()) {
                    self.account_lookup
                        .insert(format!("id:{}", normalize_key(ext_id)), existing_code.clone());
                }
                return existing_code;
            }
            if let Some(c) = explicit_clean {
                self.errors.push(format!(
                    "Conflicting account numbers for '{full_trim}': already registered as '{existing_code}', cannot re-register as '{c}'"
                ));
                return existing_code;
            }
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

        let code = match explicit_clean {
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
        let leaf_norm = normalize_key(&display_name);
        self.account_leaf_aliases
            .entry(leaf_norm)
            .and_modify(|slot| {
                if slot.as_deref() != Some(code.as_str()) {
                    *slot = None;
                }
            })
            .or_insert_with(|| Some(code.clone()));
        self.account_lookup
            .insert(normalize_key(&code), code.clone());
        if let Some(ext_id) = external_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.account_lookup
                .insert(format!("id:{}", normalize_key(ext_id)), code.clone());
        }
        self.account_types.insert(code.clone(), account_type);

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

    fn account_type_for_code(&self, code: &str) -> AccountType {
        self.account_types
            .get(code)
            .copied()
            .unwrap_or(AccountType::Expense)
    }

    fn find_vendor_by_name(&self, name: &str) -> Option<&VendorRecord> {
        let target = normalize_key(name);
        if target.is_empty() {
            return None;
        }
        self.vendors
            .values()
            .find(|v| normalize_key(&v.name) == target || normalize_key(&v.code) == target)
    }

    fn find_customer_by_name(&self, name: &str) -> Option<&CustomerRecord> {
        let target = normalize_key(name);
        if target.is_empty() {
            return None;
        }
        self.customers
            .values()
            .find(|c| normalize_key(&c.name) == target || normalize_key(&c.code) == target)
    }

    fn resolve_collision_free_code(
        prefix: &str,
        raw_name: &str,
        preferred: Option<&str>,
        refnum: Option<&str>,
        matches_same: impl Fn(&str) -> bool,
    ) -> String {
        let base = preferred
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| slug_id(prefix, raw_name));
        let want = raw_name.trim();
        if matches_same(&base) {
            return base;
        }
        if let Some(r) = refnum.map(str::trim).filter(|s| !s.is_empty()) {
            let clean_r: String = r
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !clean_r.is_empty() {
                let cand = format!("{base}-R{clean_r}");
                if matches_same(&cand) {
                    return cand;
                }
            }
        }
        let mut hasher = Sha256::new();
        hasher.update(want.as_bytes());
        let digest = hasher.finalize();
        let suffix = format!("{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2]);
        let hashed = format!("{base}-{suffix}");
        if matches_same(&hashed) {
            return hashed;
        }
        for n in 2..=9999u32 {
            let cand = format!("{hashed}-{n}");
            if matches_same(&cand) {
                return cand;
            }
        }
        hashed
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
        // Check unambiguous leaf-name alias only when exact full-name/code lookup did not match.
        if !raw.contains(':')
            && let Some(slot) = self.account_leaf_aliases.get(&norm)
        {
            match slot {
                Some(code) => return code.clone(),
                None => {
                    self.errors.push(format!(
                        "Ambiguous account reference '{raw}' matches multiple sub-accounts; qualify with Parent:Child or explicit account number"
                    ));
                    return raw.to_string();
                }
            }
        }

        // Handle hierarchical `Parent:Child` (including optional leading codes on any segment,
        // e.g. `"6100 · Crop Inputs:6110 · Seed & Fertilizer"` or `"Crop Inputs:Seed & Fertilizer"`).
        if raw.contains(':') {
            let segs: Vec<&str> = raw
                .split(':')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if segs.len() >= 2 {
                let (_, leaf_name_clean) = split_leading_account_code(segs[segs.len() - 1]);
                let (leaf_type, leaf_role, leaf_ctrl) =
                    infer_account_type_from_name(leaf_name_clean);
                let mut clean_parts: Vec<String> = Vec::with_capacity(segs.len());
                let mut last_code = String::new();
                for (i, seg) in segs.iter().enumerate() {
                    let is_leaf = i + 1 == segs.len();
                    let (seg_code, seg_name) = split_leading_account_code(seg);
                    let display = if seg_name.is_empty() { *seg } else { seg_name };
                    clean_parts.push(display.to_string());
                    let path_clean = clean_parts.join(":");
                    let seg_norm = normalize_key(&path_clean);
                    if let Some(existing) = self.account_lookup.get(&seg_norm).cloned() {
                        last_code = existing;
                        continue;
                    }
                    if let Some(sc) = seg_code
                        && let Some(existing) = self.account_lookup.get(&normalize_key(sc)).cloned()
                    {
                        self.account_lookup.insert(seg_norm, existing.clone());
                        last_code = existing;
                        continue;
                    }
                    let (t, r, ctrl) = if is_leaf {
                        (leaf_type, leaf_role, leaf_ctrl)
                    } else {
                        let (pt, pr, _) = infer_account_type_from_name(display);
                        if pt == AccountType::Expense && leaf_type != AccountType::Expense {
                            (leaf_type, leaf_role, false)
                        } else {
                            (pt, pr, false)
                        }
                    };
                    last_code = self.register_account(
                        &path_clean,
                        seg_code,
                        if is_leaf { ref_id } else { None },
                        t,
                        r.map(ToOwned::to_owned),
                        ctrl,
                        true,
                    );
                    if is_leaf {
                        self.warnings.push(format!(
                            "Account '{raw}' was not pre-declared in COA; inferred as {t:?} ({last_code})"
                        ));
                    }
                }
                if !last_code.is_empty() {
                    self.account_lookup.insert(norm, last_code.clone());
                    return last_code;
                }
            }
        }

        // Check leading numeric account code prefix such as "1100 Checking" or "1100 · Checking".
        let (leading_code, rest_name) = split_leading_account_code(raw);
        if let Some(tok) = leading_code {
            if let Some(code) = self.account_lookup.get(&normalize_key(tok)) {
                return code.clone();
            }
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

/// Decodes a base64-encoded QuickBooks upload payload (stripping optional `data:...;base64,` URI
/// headers and ASCII whitespace).
pub fn decode_quickbooks_base64(content_base64: &str) -> ErpResult<Vec<u8>> {
    let stripped = match content_base64.trim().split_once(";base64,") {
        Some((_, b64)) => b64,
        None => content_base64.trim(),
    };
    let compact: String = stripped
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return Err(ErpError::Validation(
            "QuickBooks base64 payload must not be empty".into(),
        ));
    }
    base64::engine::general_purpose::STANDARD
        .decode(compact.as_bytes())
        .map_err(|e| ErpError::Validation(format!("invalid base64 QuickBooks payload: {e}")))
}

/// Unpacks a QuickBooks backup/export `.zip` archive into a safe `filename -> UTF-8 text` map
/// suitable for [`QuickBooksImporter::import_files_map`].
///
/// Enforces archive size, uncompressed zip-bomb bounds, entry-count caps, and path-traversal
/// rejection while ignoring macOS `__MACOSX/` and `._*` AppleDouble entries.
pub fn unpack_quickbooks_zip_bytes(zip_bytes: &[u8]) -> ErpResult<BTreeMap<String, String>> {
    if zip_bytes.is_empty() {
        return Err(ErpError::Validation(
            "QuickBooks .zip archive must not be empty".into(),
        ));
    }
    if zip_bytes.len() > MAX_QB_ZIP_BYTES {
        return Err(ErpError::Validation(format!(
            "QuickBooks .zip archive exceeds maximum size of {} bytes",
            MAX_QB_ZIP_BYTES
        )));
    }
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| ErpError::Validation(format!("invalid QuickBooks .zip archive: {e}")))?;
    if archive.len() > MAX_QB_ZIP_FILES {
        return Err(ErpError::Validation(format!(
            "QuickBooks .zip archive contains {} entries (maximum supported is {})",
            archive.len(),
            MAX_QB_ZIP_FILES
        )));
    }

    let mut files = BTreeMap::new();
    let mut total_uncompressed = 0usize;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| ErpError::Validation(format!("failed reading .zip entry #{idx}: {e}")))?;
        if entry.is_dir() {
            continue;
        }
        let Some(safe_path) = entry.enclosed_name() else {
            return Err(ErpError::Validation(format!(
                "QuickBooks .zip contains unsafe path traversal entry '{}'",
                entry.name()
            )));
        };
        let norm_rel = safe_path.to_string_lossy().replace('\\', "/");
        if norm_rel.starts_with("__MACOSX/") || norm_rel.contains("/__MACOSX/") {
            continue;
        }
        let fname = safe_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if fname.is_empty() || fname.starts_with("._") || fname.starts_with('.') {
            continue;
        }
        let ext = safe_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "iif" | "csv" | "json" | "txt") {
            continue;
        }

        let remaining = MAX_QB_ZIP_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let mut raw = Vec::new();
        entry
            .by_ref()
            .take((remaining as u64).saturating_add(1))
            .read_to_end(&mut raw)
            .map_err(|e| {
                ErpError::Validation(format!("failed reading .zip file '{norm_rel}': {e}"))
            })?;
        if raw.len() > remaining {
            return Err(ErpError::Validation(format!(
                "QuickBooks .zip uncompressed payload exceeds maximum {} bytes",
                MAX_QB_ZIP_UNCOMPRESSED_BYTES
            )));
        }
        total_uncompressed += raw.len();

        let text = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        };
        if ext == "txt" {
            let t = strip_bom(&text).trim_start();
            let looks_qb = t.starts_with('!')
                || t.starts_with('{')
                || t.starts_with('[')
                || t.contains('\t')
                || t.contains(',');
            if !looks_qb {
                continue;
            }
        }
        let key = if files.contains_key(fname) {
            norm_rel
        } else {
            fname.to_string()
        };
        files.insert(key, text);
    }

    if files.is_empty() {
        return Err(ErpError::Validation(
            "QuickBooks .zip archive contained no supported .iif, .csv, or .json files".into(),
        ));
    }
    Ok(files)
}

fn is_zip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes[0] == b'P'
        && bytes[1] == b'K'
        && ((bytes[2] == 0x03 && bytes[3] == 0x04)
            || (bytes[2] == 0x05 && bytes[3] == 0x06)
            || (bytes[2] == 0x07 && bytes[3] == 0x08))
}

/// QuickBooks `.IIF` / CSV / QBO JSON importer with Trial Balance tie-out and atomic persistence.
pub struct QuickBooksImporter;

impl QuickBooksImporter {
    /// Unpacks a QuickBooks `.zip` archive into a `filename -> content` map for inspection or import.
    pub fn unpack_zip_bytes(zip_bytes: &[u8]) -> ErpResult<BTreeMap<String, String>> {
        unpack_quickbooks_zip_bytes(zip_bytes)
    }

    /// Decodes a base64-encoded `.zip` archive into a `filename -> content` map.
    pub fn unpack_zip_base64(content_base64: &str) -> ErpResult<BTreeMap<String, String>> {
        let bytes = decode_quickbooks_base64(content_base64)?;
        unpack_quickbooks_zip_bytes(&bytes)
    }

    /// Imports QuickBooks payload text (`.IIF`, CSV, or QBO JSON) into `db` (dry-run when `options.commit == false`).
    pub fn import_payload(
        payload: &str,
        db: &TenantDb,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        Self::import_named_payload("payload.csv", payload, db, options)
    }

    fn import_named_payload(
        file_name: &str,
        payload: &str,
        db: &TenantDb,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        let trimmed = strip_bom(payload).trim();
        if trimmed.is_empty() {
            return Err(ErpError::Validation(
                "QuickBooks migration payload must not be empty".into(),
            ));
        }
        let hint_path = (file_name != "payload.csv").then(|| Path::new(file_name));
        let fmt = resolve_format(options.format, hint_path, trimmed);
        let mut staged = StagedMigration::new(fmt.as_str());
        match fmt {
            QuickBooksFormat::Iif => parse_iif(trimmed, options, &mut staged),
            QuickBooksFormat::Csv => parse_single_csv(file_name, trimmed, options, &mut staged),
            QuickBooksFormat::QboJson => parse_qbo_json(trimmed, options, &mut staged),
            QuickBooksFormat::Auto => unreachable!(),
        }
        finalize_and_maybe_commit(staged, db, options)
    }

    /// Imports a multi-file QuickBooks CSV/IIF/JSON map (`filename -> contents`).
    pub fn import_files_map(
        files: &BTreeMap<String, String>,
        db: &TenantDb,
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

        finalize_and_maybe_commit(staged, db, options)
    }

    /// Unpacks and imports a raw `.zip` archive of QuickBooks `.iif`/`.csv`/`.json` files.
    pub fn import_zip_bytes(
        zip_bytes: &[u8],
        db: &TenantDb,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        let files = unpack_quickbooks_zip_bytes(zip_bytes)?;
        Self::import_files_map(&files, db, options)
    }

    /// Imports a QuickBooks file (`.iif`, `.csv`, `.json`, `.zip`) or directory of CSV/IIF files from disk.
    pub fn import_path(
        path: &Path,
        db: &TenantDb,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        Self::import_path_with_stock_layers(path, None, db, options)
    }

    /// Imports a QuickBooks file/directory plus an optional explicit companion stock-layers CSV.
    /// When `stock_layers_path` is `None` and `path` is a single file (e.g. `export.iif`),
    /// automatically discovers a sibling `<stem>.stock-layers.csv` if present on disk.
    pub fn import_path_with_stock_layers(
        path: &Path,
        stock_layers_path: Option<&Path>,
        db: &TenantDb,
        options: &QuickBooksImportOptions,
    ) -> ErpResult<MigrationTieOutReport> {
        let load_stock_layers = |p: &Path| -> ErpResult<(String, String)> {
            if !p.is_file() {
                return Err(ErpError::NotFound(format!(
                    "stock layers CSV '{}' does not exist",
                    p.display()
                )));
            }
            let raw_bytes = fs::read(p)?;
            let text = match String::from_utf8(raw_bytes) {
                Ok(s) => s,
                Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
            };
            let fname = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("stock-layers.csv")
                .to_string();
            Ok((fname, text))
        };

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
                if ext == "zip" {
                    let zip_bytes = fs::read(&p)?;
                    for (k, v) in unpack_quickbooks_zip_bytes(&zip_bytes)? {
                        files.insert(k, v);
                    }
                } else if matches!(ext.as_str(), "iif" | "csv" | "json")
                    && let Some(fname) = p.file_name().and_then(|s| s.to_str())
                {
                    let raw_bytes = fs::read(&p)?;
                    let text = match String::from_utf8(raw_bytes) {
                        Ok(s) => s,
                        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
                    };
                    files.insert(fname.to_string(), text);
                }
            }
            if let Some(lp) = stock_layers_path {
                let (fname, text) = load_stock_layers(lp)?;
                files.insert(fname, text);
            }
            return Self::import_files_map(&files, db, options);
        }

        if !path.is_file() {
            return Err(ErpError::NotFound(format!(
                "QuickBooks import path '{}' does not exist",
                path.display()
            )));
        }

        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let raw_bytes = fs::read(path)?;
        if ext == "zip" || is_zip_magic(&raw_bytes) {
            if let Some(lp) = stock_layers_path {
                let mut files = unpack_quickbooks_zip_bytes(&raw_bytes)?;
                let (fname, text) = load_stock_layers(lp)?;
                files.insert(fname, text);
                return Self::import_files_map(&files, db, options);
            }
            return Self::import_zip_bytes(&raw_bytes, db, options);
        }

        let raw = match String::from_utf8(raw_bytes) {
            Ok(s) => s,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        };
        let clean = strip_bom(&raw).trim();
        if clean.is_empty() {
            return Err(ErpError::Validation(format!(
                "QuickBooks import file '{}' is empty",
                path.display()
            )));
        }
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("payload.csv");
        let sibling_layers = if stock_layers_path.is_none() && ext == "iif" {
            let candidate = path.with_extension("stock-layers.csv");
            candidate.is_file().then_some(candidate)
        } else {
            None
        };
        let sibling_receipts = if ext == "iif" {
            let candidate = path.with_extension("open-receipts.csv");
            candidate.is_file().then_some(candidate)
        } else {
            None
        };
        let sibling_deposits = if ext == "iif" {
            let candidate = path.with_extension("open-deposits.csv");
            candidate.is_file().then_some(candidate)
        } else {
            None
        };
        let effective_layers = stock_layers_path.or(sibling_layers.as_deref());
        if effective_layers.is_some() || sibling_receipts.is_some() || sibling_deposits.is_some() {
            let mut files = BTreeMap::new();
            files.insert(fname.to_string(), clean.to_string());
            if let Some(lp) = effective_layers {
                let (l_name, l_text) = load_stock_layers(lp)?;
                files.insert(l_name, l_text);
            }
            if let Some(ref rp) = sibling_receipts {
                let (r_name, r_text) = load_stock_layers(rp)?;
                files.insert(r_name, r_text);
            }
            if let Some(ref dp) = sibling_deposits {
                let (d_name, d_text) = load_stock_layers(dp)?;
                files.insert(d_name, d_text);
            }
            return Self::import_files_map(&files, db, options);
        }

        let fmt = resolve_format(options.format, Some(path), clean);
        let mut opts = options.clone();
        opts.format = fmt;
        Self::import_named_payload(fname, clean, db, &opts)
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
    has_explicit_trns_id: bool,
    trns_type: String,
    date_str: String,
    due_date_str: String,
    terms_str: String,
    doc_num: String,
    memo: String,
    currency_str: String,
    exch_rate_str: String,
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
                let refnum = non_empty_ref(m.get("REFNUM"));
                let preferred = refnum.map(|r| format!("CUST-{r}"));
                let code = StagedMigration::resolve_collision_free_code(
                    "CUST",
                    &name,
                    preferred.as_deref(),
                    refnum,
                    |k| {
                        staged
                            .customers
                            .get(k)
                            .is_none_or(|c| c.name.trim().eq_ignore_ascii_case(name.trim()))
                    },
                );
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
                        credit_hold: false,
                        delivery_block: None,
                        billing_block: None,
                        contacts: Vec::new(),
                        customer_tier: None,
                        price_list_id: None,
                    },
                );
            }
            "VEND" => {
                let m = row_map("VEND");
                let name = m.get("NAME").cloned().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let refnum = non_empty_ref(m.get("REFNUM"));
                let preferred = refnum.map(|r| format!("VEND-{r}"));
                let code = StagedMigration::resolve_collision_free_code(
                    "VEND",
                    &name,
                    preferred.as_deref(),
                    refnum,
                    |k| {
                        staged
                            .vendors
                            .get(k)
                            .is_none_or(|v| v.name.trim().eq_ignore_ascii_case(name.trim()))
                    },
                );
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
                let refnum = non_empty_ref(m.get("REFNUM"));
                let sku = StagedMigration::resolve_collision_free_code(
                    "ITEM",
                    &name,
                    None,
                    refnum,
                    |k| {
                        staged
                            .items
                            .get(k)
                            .is_none_or(|it| it.name.trim().eq_ignore_ascii_case(name.trim()))
                    },
                );
                let price = m
                    .get("PRICE")
                    .and_then(|s| parse_decimal_opt(s))
                    .unwrap_or(Decimal::ZERO);
                let cost = m
                    .get("COST")
                    .and_then(|s| parse_decimal_opt(s))
                    .unwrap_or(Decimal::ZERO)
                    .round_dp(6);
                let on_hand_qty = m
                    .get("QNTY")
                    .and_then(|s| parse_decimal_opt(s))
                    .unwrap_or(Decimal::ZERO);
                let on_hand_val = m
                    .get("VALUE")
                    .and_then(|s| parse_decimal_opt(s))
                    .unwrap_or(Decimal::ZERO);
                if !on_hand_qty.is_zero() || !on_hand_val.is_zero() {
                    staged.iif_items_with_onhand += 1;
                }
                if let Some(prev) = staged.items.get(&sku)
                    && (prev.default_sell_price != price || prev.standard_unit_cost_6dp != cost)
                {
                    staged.errors.push(format!(
                        "Duplicate item '{name}' (SKU '{sku}') has conflicting price/cost ({}/{} vs {}/{})",
                        prev.default_sell_price, prev.standard_unit_cost_6dp, price, cost
                    ));
                    continue;
                }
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
                        min_remaining_shelf_life_days: None,
                        total_shelf_life_days: None,
                        valuation_method: None,
                        plant_mrp: BTreeMap::new(),
                        revision: None,
                        material_status: None,
                        purchasing_group: None,
                        procurement_type: None,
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
                let m = row_map("TRNS");
                let explicit_id = non_empty_ref(m.get("TRNSID"));
                let has_explicit_trns_id = explicit_id.is_some();
                let trns_id = explicit_id
                    .map(|s| format!("QB-IIF-{s}"))
                    .unwrap_or_else(|| {
                        staged.synthetic_tx_counter += 1;
                        format!("QB-IIF-TX-{:05}", staged.synthetic_tx_counter)
                    });
                let trns_type = m
                    .get("TRNSTYPE")
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "GENERAL JOURNAL".to_string());
                let date_str = m.get("DATE").cloned().unwrap_or_default();
                let due_date_str = m.get("DUEDATE").cloned().unwrap_or_default();
                let terms_str = m.get("TERMS").cloned().unwrap_or_default();
                let doc_num = m.get("DOCNUM").cloned().unwrap_or_default();
                let memo = m.get("MEMO").cloned().unwrap_or_default();
                let accnt = m.get("ACCNT").cloned().unwrap_or_default();
                let amount_str = m.get("AMOUNT").cloned().unwrap_or_default();
                let class = m.get("CLASS").cloned().unwrap_or_default();
                let name = m.get("NAME").cloned().unwrap_or_default();
                let currency_str = m
                    .get("CURRENCY")
                    .or_else(|| m.get("CURR"))
                    .cloned()
                    .unwrap_or_default();
                let exch_rate_str = m
                    .get("EXCHRATE")
                    .or_else(|| m.get("EXCHANGERATE"))
                    .or_else(|| m.get("FXRATE"))
                    .cloned()
                    .unwrap_or_default();

                active_tx = Some(PendingIifTx {
                    line_no,
                    trns_id,
                    has_explicit_trns_id,
                    trns_type,
                    date_str,
                    due_date_str,
                    terms_str,
                    doc_num,
                    memo: memo.clone(),
                    currency_str,
                    exch_rate_str,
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
                        let spl_date = m.get("DATE").map(String::as_str).unwrap_or("").trim();
                        if !spl_date.is_empty() {
                            match parse_qb_date(spl_date) {
                                Err(msg) => staged.errors.push(format!(
                                    "IIF line {line_no} ({}): invalid SPL DATE '{spl_date}': {msg}",
                                    tx.trns_id
                                )),
                                Ok(row_d) => {
                                    if !tx.date_str.trim().is_empty()
                                        && let Ok(hdr_d) = parse_qb_date(&tx.date_str)
                                        && row_d != hdr_d
                                    {
                                        staged.errors.push(format!(
                                            "IIF line {line_no} ({}): SPL date '{row_d}' conflicts with TRNS header date '{hdr_d}'",
                                            tx.trns_id
                                        ));
                                    }
                                }
                            }
                        }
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

    let (tx_currency, fx_rate) = match resolve_iif_tx_fx(
        &tx.currency_str,
        &tx.exch_rate_str,
        options.currency,
    ) {
        Ok(v) => v,
        Err(msg) => {
            staged.errors.push(format!(
                "IIF line {} ({}): {msg}",
                tx.line_no, tx.trns_id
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
        if row.amount_str.trim().is_empty() {
            staged.errors.push(format!(
                "IIF line {} ({}): missing AMOUNT on transaction line (blank amount is rejected instead of treated as zero; supply explicit 0.00 for an intentional zero/void line)",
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
            JournalLine::debit(AccountCode::new(acct_code), amount, tx_currency, line_memo)
        } else {
            let cr = amount.abs();
            tx_credits += cr;
            JournalLine::credit(AccountCode::new(acct_code), cr, tx_currency, line_memo)
        };
        if tx_currency != options.currency {
            match jl.try_with_functional(options.currency, fx_rate) {
                Ok(converted) => jl = converted,
                Err(err) => {
                    staged.errors.push(format!(
                        "IIF line {} ({}): {err}",
                        row.line_no, tx.trns_id
                    ));
                    continue;
                }
            }
        }

        let payee_tag = if !row.name.trim().is_empty() {
            row.name.trim()
        } else {
            tx.rows.first().map(|r| r.name.trim()).unwrap_or("")
        };
        if !row.class.trim().is_empty() || !payee_tag.is_empty() {
            let mut dims = DimensionTags::new();
            if !row.class.trim().is_empty() {
                let cls = row.class.trim();
                dims = dims.with_class(cls).with_enterprise(cls);
            }
            if !payee_tag.is_empty() {
                dims = dims.with_custom("payee", payee_tag);
            }
            jl = jl.with_dimensions(dims);
        }
        lines.push(jl);
    }

    if tx_currency != options.currency && tx_debits == tx_credits {
        reconcile_functional_rounding(&mut lines, options.currency);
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

    let trns_type_upper = tx.trns_type.trim().to_ascii_uppercase();
    let header_name = tx
        .rows
        .iter()
        .find_map(|r| non_empty_str(&r.name))
        .unwrap_or("")
        .to_string();
    let doc_num_clean = tx.doc_num.trim().to_string();
    let reference = if !doc_num_clean.is_empty() {
        format!("{} #{}", tx.trns_type, doc_num_clean)
    } else if !tx.memo.trim().is_empty() {
        format!("{}: {}", tx.trns_type, tx.memo.trim())
    } else {
        tx.trns_type.clone()
    };

    let candidate_entry = JournalEntry {
        id: tx.trns_id.clone(),
        company: options.company.clone(),
        posting_date,
        document_date: posting_date,
        period: FiscalPeriod::from_date(posting_date),
        reference,
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: options.actor_id.clone(),
    };

    if tx.has_explicit_trns_id
        && let Some(prev) = staged.journals.iter().find(|j| j.id == tx.trns_id)
    {
        if journal_financial_fingerprint(prev) == journal_financial_fingerprint(&candidate_entry) {
            staged.warnings.push(format!(
                "IIF line {} ({}): duplicate source transaction already staged with identical lines; skipped duplicate",
                tx.line_no, tx.trns_id
            ));
            return;
        }
        staged.errors.push(format!(
            "IIF line {} ({}): duplicate source transaction ID conflicts with an earlier staged transaction in this import batch; refusing ambiguous commit",
            tx.line_no, tx.trns_id
        ));
        return;
    }

    let cand_fp = journal_financial_fingerprint(&candidate_entry);
    if !tx.has_explicit_trns_id && !doc_num_clean.is_empty() {
        if staged
            .journals
            .iter()
            .any(|j| journal_financial_fingerprint(j) == cand_fp)
        {
            staged.warnings.push(format!(
                "IIF line {} ({} #{}): duplicate source transaction already staged with identical lines; skipped duplicate",
                tx.line_no, tx.trns_type, doc_num_clean
            ));
            return;
        }
    } else if let Some(prev) = staged
        .journals
        .iter()
        .find(|j| journal_financial_fingerprint(j) == cand_fp)
    {
        staged.warnings.push(format!(
            "IIF line {} ({}): possible duplicate in this import batch — matches earlier staged transaction '{}' on posting date, reference, memo, accounts, and amounts under a different ID; verify with an independent Trial Balance before committing",
            tx.line_no, tx.trns_id, prev.id
        ));
    }

    let je_id = staged.unique_journal_id(&tx.trns_id);
    let mut entry = candidate_entry;
    entry.id = je_id.clone();

    if diff.is_zero() {
        stage_iif_subledger_doc(
            &trns_type_upper,
            &je_id,
            &doc_num_clean,
            &header_name,
            &tx.memo,
            posting_date,
            &tx.due_date_str,
            &tx.terms_str,
            tx_currency,
            fx_rate,
            &entry.lines,
            staged,
        );
    }

    staged.journals.push(entry);
}

#[allow(clippy::too_many_arguments)]
fn stage_iif_subledger_doc(
    trns_type_upper: &str,
    je_id: &str,
    doc_num: &str,
    counterparty_name: &str,
    memo: &str,
    posting_date: NaiveDate,
    due_date_str: &str,
    terms_str: &str,
    tx_currency: Currency,
    fx_rate: Decimal,
    lines: &[JournalLine],
    staged: &mut StagedMigration,
) {
    let resolve_due_date = |master_terms: Option<u16>, warnings: &mut Vec<String>| -> NaiveDate {
        let trimmed_due = due_date_str.trim();
        if !trimmed_due.is_empty() {
            if let Ok(d) = parse_qb_date(trimmed_due) {
                return d;
            }
            warnings.push(format!(
                "IIF {trns_type_upper} '{doc_num}' ({je_id}): could not parse explicit DUEDATE '{trimmed_due}'; falling back to terms"
            ));
        }
        let trimmed_terms = terms_str.trim();
        if !trimmed_terms.is_empty() {
            if let Some(days) = parse_terms_days_opt(trimmed_terms) {
                return posting_date + Duration::days(i64::from(days));
            }
            warnings.push(format!(
                "IIF {trns_type_upper} '{doc_num}' ({je_id}): could not parse explicit TERMS '{trimmed_terms}'; falling back to master/default terms"
            ));
        }
        let days = match master_terms {
            Some(d) => d,
            None => {
                let fallback = posting_date + Duration::days(30);
                warnings.push(format!(
                    "IIF {trns_type_upper} '{doc_num}' ({je_id}): no DUEDATE or TERMS supplied; defaulted due date to {fallback} (Net 30)"
                ));
                30
            }
        };
        posting_date + Duration::days(i64::from(days))
    };
    match trns_type_upper {
        "BILL" => {
            if let Some(ap_line) = lines.iter().find(|l| {
                l.credit > Decimal::ZERO
                    && (l.account.as_str() == accounts::ACCOUNTS_PAYABLE
                        || staged
                            .accounts
                            .iter()
                            .any(|a| a.code == l.account.as_str() && a.role.as_deref() == Some("payable")))
            }) {
                let vendor = staged.find_vendor_by_name(counterparty_name).cloned();
                let vendor_id = vendor
                    .as_ref()
                    .map(|v| v.code.clone())
                    .unwrap_or_else(|| slug_id("VEND", counterparty_name));
                let vendor_name = vendor
                    .as_ref()
                    .map(|v| v.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if counterparty_name.is_empty() {
                            "Vendor".to_string()
                        } else {
                            counterparty_name.to_string()
                        }
                    });
                let due_date = resolve_due_date(
                    vendor.as_ref().map(|v| v.payment_terms_days),
                    &mut staged.warnings,
                );
                let bill_id = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                let bill_lines: Vec<BillLineInput> = lines
                    .iter()
                    .filter(|l| l.debit > Decimal::ZERO && l.account != ap_line.account)
                    .map(|l| BillLineInput {
                        account_code: l.account.as_str().to_string(),
                        amount: l.debit,
                        memo: l.memo.clone(),
                        dimensions: l.dimensions.clone(),
                    })
                    .collect();
                let offset_account = bill_lines
                    .first()
                    .map(|l| AccountCode::new(&l.account_code))
                    .unwrap_or_else(|| AccountCode::new("6000"));
                let internal_bill_id = scoped_internal_bill_id(&vendor_id, &bill_id);
                let parsed_gr_id = extract_bracket_tag(memo, "gr");
                staged.bills.push(StagedBill {
                    source_id: Some(internal_bill_id.clone()),
                    internal_bill_id,
                    bill_id: bill_id.clone(),
                    vendor_id,
                    vendor_name,
                    vendor_tax_id: vendor
                        .as_ref()
                        .and_then(|v| v.tax_id_tin.clone())
                        .unwrap_or_default(),
                    printed_reference: bill_id,
                    date: posting_date,
                    due_date,
                    receipt_id: parsed_gr_id,
                    ap_account: ap_line.account.clone(),
                    offset_account,
                    description: if memo.trim().is_empty() {
                        format!("QuickBooks Bill {doc_num}")
                    } else {
                        memo.trim().to_string()
                    },
                    currency: tx_currency,
                    booking_fx_rate: fx_rate,
                    amount: ap_line.credit,
                    functional_amount: ap_line.functional_credit,
                    journal_entry_id: je_id.to_string(),
                    lines: bill_lines,
                });
            }
        }
        "INVOICE" => {
            if let Some(ar_line) = lines.iter().find(|l| {
                l.debit > Decimal::ZERO
                    && (l.account.as_str() == accounts::ACCOUNTS_RECEIVABLE
                        || staged
                            .accounts
                            .iter()
                            .any(|a| a.code == l.account.as_str() && a.role.as_deref() == Some("receivable")))
            }) {
                let customer = staged.find_customer_by_name(counterparty_name).cloned();
                let customer_id = customer
                    .as_ref()
                    .map(|c| c.code.clone())
                    .unwrap_or_else(|| slug_id("CUST", counterparty_name));
                let customer_name = customer
                    .as_ref()
                    .map(|c| c.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if counterparty_name.is_empty() {
                            "Customer".to_string()
                        } else {
                            counterparty_name.to_string()
                        }
                    });
                let due_date = resolve_due_date(
                    customer.as_ref().map(|c| c.payment_terms_days),
                    &mut staged.warnings,
                );
                let invoice_id = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                let mut inv_lines = Vec::new();
                let mut rev_account = AccountCode::new(accounts::PRODUCT_REVENUE);
                let mut tax_amt = Decimal::ZERO;
                for l in lines.iter().filter(|l| l.account != ar_line.account) {
                    if l.account.as_str() == accounts::TAX_PAYABLE {
                        tax_amt += l.credit - l.debit;
                        continue;
                    }
                    if l.credit > Decimal::ZERO {
                        if inv_lines.is_empty() {
                            rev_account = l.account.clone();
                        }
                        inv_lines.push(InvoiceLineInput {
                            part_id: String::new(),
                            description: if l.memo.trim().is_empty() {
                                format!("QuickBooks Invoice #{invoice_id}")
                            } else {
                                l.memo.clone()
                            },
                            quantity: Decimal::ONE,
                            unit_price: l.credit,
                            is_service: false,
                            ..Default::default()
                        });
                    }
                }
                let subtotal = (ar_line.debit - tax_amt).max(Decimal::ZERO);
                staged.invoices.push(StagedInvoice {
                    source_id: Some(invoice_id.clone()),
                    invoice_id,
                    customer_id,
                    customer_name,
                    date: posting_date,
                    due_date,
                    ar_account: ar_line.account.clone(),
                    revenue_account: rev_account,
                    subtotal,
                    tax_amount: tax_amt.max(Decimal::ZERO),
                    grand_total: ar_line.debit,
                    journal_entry_id: je_id.to_string(),
                    customer_po: None,
                    lines: inv_lines,
                    ship_to_street: customer
                        .as_ref()
                        .and_then(|c| c.shipping_address.as_ref().or(c.billing_address.as_ref()))
                        .map(|a| a.street.clone()),
                    ship_to_city: customer
                        .as_ref()
                        .and_then(|c| c.shipping_address.as_ref().or(c.billing_address.as_ref()))
                        .map(|a| a.city.clone()),
                    ship_to_state: customer
                        .as_ref()
                        .and_then(|c| c.shipping_address.as_ref().or(c.billing_address.as_ref()))
                        .map(|a| a.state.clone()),
                    ship_to_postal_code: customer
                        .as_ref()
                        .and_then(|c| c.shipping_address.as_ref().or(c.billing_address.as_ref()))
                        .map(|a| a.postal_code.clone()),
                    ship_to_country: customer
                        .as_ref()
                        .and_then(|c| c.shipping_address.as_ref().or(c.billing_address.as_ref()))
                        .map(|a| a.country_iso2.clone()),
                });
            }
        }
        "PAYMENT" | "PMT" | "RECEIVE PAYMENT" | "CUSTPMT" | "CUSTOMER PAYMENT" => {
            if let Some(ar_line) = lines.iter().find(|l| {
                l.credit > Decimal::ZERO
                    && (l.account.as_str() == accounts::ACCOUNTS_RECEIVABLE
                        || staged.accounts.iter().any(|a| {
                            a.code == l.account.as_str() && a.role.as_deref() == Some("receivable")
                        }))
            }) {
                let customer = staged.find_customer_by_name(counterparty_name);
                let customer_id = customer
                    .map(|c| c.code.clone())
                    .unwrap_or_else(|| slug_id("CUST", counterparty_name));
                let customer_name = customer
                    .map(|c| c.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if counterparty_name.is_empty() {
                            "Customer".to_string()
                        } else {
                            counterparty_name.to_string()
                        }
                    });
                let settlement_id = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                let combined_memo = lines
                    .iter()
                    .map(|l| l.memo.trim())
                    .filter(|s| !s.is_empty())
                    .fold(memo.trim().to_string(), |mut acc, m| {
                        if !acc.contains(m) {
                            if !acc.is_empty() {
                                acc.push(' ');
                            }
                            acc.push_str(m);
                        }
                        acc
                    });
                staged.pending_payments.push(StagedPendingPayment {
                    is_ar: true,
                    settlement_id,
                    counterparty_id: customer_id,
                    counterparty_name: customer_name,
                    doc_num: doc_num.to_string(),
                    memo: combined_memo,
                    date: posting_date,
                    currency: tx_currency,
                    fx_rate,
                    amount: ar_line.credit,
                    functional_amount: ar_line.functional_credit,
                    journal_entry_id: je_id.to_string(),
                });
            }
        }
        "CREDIT MEMO" | "CREDITMEMO" => {
            if let Some(ar_line) = lines.iter().find(|l| {
                l.credit > Decimal::ZERO
                    && (l.account.as_str() == accounts::ACCOUNTS_RECEIVABLE
                        || staged.accounts.iter().any(|a| {
                            a.code == l.account.as_str() && a.role.as_deref() == Some("receivable")
                        }))
            }) {
                let customer = staged.find_customer_by_name(counterparty_name);
                let customer_id = customer
                    .map(|c| c.code.clone())
                    .unwrap_or_else(|| slug_id("CUST", counterparty_name));
                let customer_name = customer
                    .map(|c| c.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| counterparty_name.to_string());
                let cn_id = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                staged.credit_notes.push(StagedCreditNote {
                    is_ar: true,
                    credit_note_id: cn_id,
                    counterparty_id: customer_id,
                    counterparty_name: customer_name,
                    date: posting_date,
                    control_account: ar_line.account.clone(),
                    amount: ar_line.credit,
                    journal_entry_id: je_id.to_string(),
                });
            }
        }
        "BILL REFUND" | "VENDOR CREDIT" | "BILLCREDIT" => {
            if let Some(ap_line) = lines.iter().find(|l| {
                l.debit > Decimal::ZERO
                    && (l.account.as_str() == accounts::ACCOUNTS_PAYABLE
                        || staged.accounts.iter().any(|a| {
                            a.code == l.account.as_str() && a.role.as_deref() == Some("payable")
                        }))
            }) {
                let vendor = staged.find_vendor_by_name(counterparty_name);
                let vendor_id = vendor
                    .map(|v| v.code.clone())
                    .unwrap_or_else(|| slug_id("VEND", counterparty_name));
                let vendor_name = vendor
                    .map(|v| v.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| counterparty_name.to_string());
                let cn_id = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                staged.credit_notes.push(StagedCreditNote {
                    is_ar: false,
                    credit_note_id: cn_id,
                    counterparty_id: vendor_id,
                    counterparty_name: vendor_name,
                    date: posting_date,
                    control_account: ap_line.account.clone(),
                    amount: ap_line.debit,
                    journal_entry_id: je_id.to_string(),
                });
            }
        }
        "CHECK" | "BILLPMT" | "BILL PMT" | "BILL PMT -CHECK" | "BILL PAYMENT" | "BILL PMT -CCARD" | "BILL PAYMENT (CHECK)" => {
            if let Some(ap_line) = lines.iter().find(|l| {
                l.debit > Decimal::ZERO
                    && (l.account.as_str() == accounts::ACCOUNTS_PAYABLE
                        || staged.accounts.iter().any(|a| {
                            a.code == l.account.as_str() && a.role.as_deref() == Some("payable")
                        }))
            }) {
                let vendor = staged.find_vendor_by_name(counterparty_name);
                let vendor_id = vendor
                    .map(|v| v.code.clone())
                    .unwrap_or_else(|| slug_id("VEND", counterparty_name));
                let vendor_name = vendor
                    .map(|v| v.name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if counterparty_name.is_empty() {
                            "Vendor".to_string()
                        } else {
                            counterparty_name.to_string()
                        }
                    });
                let settlement_id = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                staged.pending_payments.push(StagedPendingPayment {
                    is_ar: false,
                    settlement_id,
                    counterparty_id: vendor_id,
                    counterparty_name: vendor_name,
                    doc_num: doc_num.to_string(),
                    memo: memo.trim().to_string(),
                    date: posting_date,
                    currency: tx_currency,
                    fx_rate,
                    amount: ap_line.debit,
                    functional_amount: ap_line.functional_debit,
                    journal_entry_id: je_id.to_string(),
                });
            }
            if let Some(bank_line) = lines.iter().find(|l| {
                l.credit > Decimal::ZERO
                    && (l.account.as_str() == accounts::CASH
                        || staged
                            .accounts
                            .iter()
                            .any(|a| a.code == l.account.as_str() && a.role.as_deref() == Some("bank")))
            }) {
                let vendor = staged.find_vendor_by_name(counterparty_name);
                let check_number = if doc_num.is_empty() {
                    je_id.to_string()
                } else {
                    doc_num.to_string()
                };
                let check_id = staged_check_id(bank_line.account.as_str(), &check_number, je_id);
                let split_lines: Vec<CheckSplitLine> = lines
                    .iter()
                    .filter(|l| l.debit > Decimal::ZERO && l.account != bank_line.account)
                    .map(|l| CheckSplitLine {
                        account_code: l.account.as_str().to_string(),
                        amount: l.debit,
                        memo: l.memo.clone(),
                        dimensions: l.dimensions.clone(),
                    })
                    .collect();
                staged.checks.push(StagedCheck {
                    check_id,
                    check_number,
                    bank_account_code: bank_line.account.clone(),
                    date: posting_date,
                    payee_vendor_id: vendor.map(|v| v.code.clone()),
                    payee_name: if counterparty_name.is_empty() {
                        "Payee".to_string()
                    } else {
                        counterparty_name.to_string()
                    },
                    memo: memo.trim().to_string(),
                    lines: split_lines,
                    total_amount: bank_line.credit,
                    journal_entry_id: je_id.to_string(),
                    applied_bill_ids: Vec::new(),
                });
            }
        }
        _ => {}
    }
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
    let mut col0_indents: Vec<usize> = Vec::new();
    for rec in rdr.records() {
        match rec {
            Ok(r) => {
                let indent = r
                    .get(0)
                    .map(|s| s.chars().take_while(|c| *c == ' ' || *c == '\t').count())
                    .unwrap_or(0);
                col0_indents.push(indent);
                rows.push(r.iter().map(|s| s.trim().to_string()).collect());
            }
            Err(e) => {
                staged
                    .errors
                    .push(format!("CSV '{file_name}' parse error: {e}"));
                return;
            }
        }
    }

    // Check for companion stock-layers CSV, open-receipts CSV, and open-deposits CSV.
    if let Some(first_row) = rows.first() {
        let cols: Vec<String> = first_row.iter().map(|c| normalize_csv_col(c)).collect();
        if cols.iter().any(|c| c == "gr id")
            && cols.iter().any(|c| c == "po id")
            && cols.iter().any(|c| c == "clearing amount")
        {
            parse_open_receipts_csv(file_name, &cols, &rows[1..], options, staged);
            return;
        }
        if cols.iter().any(|c| c == "deposit id")
            && cols.iter().any(|c| c == "deferred revenue account")
            && cols
                .iter()
                .any(|c| c == "remaining amount" || c == "original amount")
        {
            parse_open_deposits_csv(file_name, &cols, &rows[1..], staged);
            return;
        }
        if cols.iter().any(|c| c == "part_id" || c == "part id")
            && cols
                .iter()
                .any(|c| c == "remaining_qty" || c == "remaining qty" || c == "qty")
            && cols
                .iter()
                .any(|c| c == "remaining_value" || c == "remaining value" || c == "unit_cost" || c == "unit cost")
        {
            parse_stock_layers_csv(file_name, &cols, &rows[1..], options, staged);
            return;
        }
    }

    // Locate the real header row (skipping QuickBooks title banners like company name / date range).
    let Some((header_idx, kind)) = detect_csv_header(&rows, file_name) else {
        let looks_like_bank_csv = rows.iter().take(5).any(|row| {
            let cols: Vec<String> = row.iter().map(|c| normalize_csv_col(c)).collect();
            let has_date = cols.iter().any(|c| c == "date" || c == "post date" || c == "transaction date");
            let has_desc = cols.iter().any(|c| c == "description" || c == "memo" || c == "payee");
            let has_amt = cols.iter().any(|c| c == "amount" || c == "debit" || c == "credit");
            has_date && has_desc && has_amt
        });
        if looks_like_bank_csv {
            staged.errors.push(format!(
                "CSV '{file_name}' looks like a bank statement (Date/Description/Amount), not a QuickBooks ledger export; import it via `bomcad books import-bank` or Books > Banking"
            ));
        } else {
            staged.errors.push(format!(
                "CSV '{file_name}': unable to detect QuickBooks CSV header (expected Trial Balance, General Ledger, Chart of Accounts, Customers, or Vendors columns)"
            ));
        }
        return;
    };

    let headers: Vec<String> = rows[header_idx]
        .iter()
        .map(|h| normalize_csv_col(h))
        .collect();
    let data_rows = &rows[(header_idx + 1)..];
    let data_indents = &col0_indents[(header_idx + 1)..];

    match kind {
        CsvReportKind::ChartOfAccounts => {
            parse_coa_csv(file_name, &headers, data_rows, staged);
        }
        CsvReportKind::TrialBalance => {
            parse_trial_balance_csv(file_name, &headers, data_rows, options, staged);
        }
        CsvReportKind::GeneralLedger => {
            parse_gl_csv(
                file_name,
                &headers,
                data_rows,
                data_indents,
                header_idx + 2,
                options,
                staged,
            );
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
    for (idx, row) in rows.iter().enumerate().take(15) {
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
            "account full name",
            "account number",
            "split",
            "distribution account",
        ]);
        let has_gl_meta = has_any(&["type", "transaction type", "balance", "num", "memo", "memo/description"]);

        if has_date && ((has_debit && has_credit) || has_amount) && (has_account || has_gl_meta) {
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
        if acct_name.is_empty() || (dr_raw.is_empty() && cr_raw.is_empty()) {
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

        if staged.source_account_nets.contains_key(&code) {
            staged.errors.push(format!(
                "CSV '{file_name}' row {}: duplicate Trial Balance row resolved to account code '{code}' ('{acct_name}')",
                idx + 2
            ));
        }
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
    staged.tb_opening_journal = Some(JournalEntry {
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

#[derive(Debug, Clone, Copy)]
enum GlAmountInput {
    ExplicitDebitCredit { debit: Decimal, credit: Decimal },
    SingleAmount(Decimal),
}

#[derive(Debug, Clone)]
struct ParsedGlRow {
    row_no: usize,
    posting_date: NaiveDate,
    account_code: String,
    account_type: AccountType,
    amount: GlAmountInput,
    txn_type: String,
    num: String,
    name: String,
    memo: String,
    class: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum GlGroupKey {
    TxnId(String),
    Numbered {
        date: NaiveDate,
        txn_type: String,
        num: String,
    },
    Unnumbered {
        date: NaiveDate,
        txn_type: String,
        num: String,
        name: String,
    },
}

fn is_credit_normal_account(acct_type: AccountType) -> bool {
    matches!(
        acct_type,
        AccountType::Liability
            | AccountType::Equity
            | AccountType::Revenue
            | AccountType::ContraAsset
    )
}

fn resolve_gl_row_dr_cr(
    amount: GlAmountInput,
    account_type: AccountType,
    use_account_normal_signs: bool,
) -> (Decimal, Decimal) {
    match amount {
        GlAmountInput::ExplicitDebitCredit { debit, credit } => {
            let mut dr = Decimal::ZERO;
            let mut cr = Decimal::ZERO;
            if debit >= Decimal::ZERO {
                dr += debit;
            } else {
                cr += debit.abs();
            }
            if credit >= Decimal::ZERO {
                cr += credit;
            } else {
                dr += credit.abs();
            }
            (dr, cr)
        }
        GlAmountInput::SingleAmount(val) => {
            if val.is_zero() {
                return (Decimal::ZERO, Decimal::ZERO);
            }
            if use_account_normal_signs && is_credit_normal_account(account_type) {
                if val > Decimal::ZERO {
                    (Decimal::ZERO, val)
                } else {
                    (val.abs(), Decimal::ZERO)
                }
            } else if val > Decimal::ZERO {
                (val, Decimal::ZERO)
            } else {
                (Decimal::ZERO, val.abs())
            }
        }
    }
}

fn gl_rows_balance_under(rows: &[ParsedGlRow], use_account_normal_signs: bool) -> bool {
    let mut sum_dr = Decimal::ZERO;
    let mut sum_cr = Decimal::ZERO;
    for r in rows {
        let (dr, cr) = resolve_gl_row_dr_cr(r.amount, r.account_type, use_account_normal_signs);
        sum_dr += dr;
        sum_cr += cr;
    }
    sum_dr == sum_cr && sum_dr > Decimal::ZERO
}

fn strip_total_prefix(label: &str) -> Option<&str> {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "total" || lower == "grand total" {
        return Some("");
    }
    if lower.starts_with("total for ") {
        return Some(trimmed[10..].trim());
    }
    if lower.starts_with("total - ") {
        return Some(trimmed[8..].trim());
    }
    if lower.starts_with("total ") {
        return Some(trimmed[6..].trim());
    }
    None
}

fn split_unnumbered_gl_bucket(
    rows: Vec<ParsedGlRow>,
    use_account_normal_signs: bool,
) -> Vec<Vec<ParsedGlRow>> {
    if rows.len() <= 2 {
        return vec![rows];
    }

    // 1. Check consecutive balanced prefix boundaries (handles chronological blank-Num /
    //    auto-draft / depreciation JE rows exported back-to-back on the same day).
    let total_dr_all: Decimal = rows
        .iter()
        .map(|r| resolve_gl_row_dr_cr(r.amount, r.account_type, use_account_normal_signs).0)
        .sum();
    let total_cr_all: Decimal = rows
        .iter()
        .map(|r| resolve_gl_row_dr_cr(r.amount, r.account_type, use_account_normal_signs).1)
        .sum();

    if total_dr_all == total_cr_all && total_dr_all > Decimal::ZERO {
        let mut chunks: Vec<Vec<ParsedGlRow>> = Vec::new();
        let mut cur: Vec<ParsedGlRow> = Vec::new();
        let mut run_dr = Decimal::ZERO;
        let mut run_cr = Decimal::ZERO;
        for r in &rows {
            let (dr, cr) = resolve_gl_row_dr_cr(r.amount, r.account_type, use_account_normal_signs);
            run_dr += dr;
            run_cr += cr;
            cur.push(r.clone());
            if cur.len() >= 2 && run_dr == run_cr && run_dr > Decimal::ZERO {
                chunks.push(std::mem::take(&mut cur));
                run_dr = Decimal::ZERO;
                run_cr = Decimal::ZERO;
            }
        }
        if cur.is_empty() && chunks.len() > 1 {
            return chunks;
        }

        // 2. For account-section-grouped GL exports (non-consecutive legs), split by distinct
        //    non-empty memo ONLY when EVERY memo subgroup balances independently (so multi-line
        //    split Bills whose header memo differs from detail line memos stay cleanly together).
        let mut by_memo: BTreeMap<String, Vec<ParsedGlRow>> = BTreeMap::new();
        let mut all_have_memo = true;
        for r in &rows {
            let m = normalize_key(&r.memo);
            if m.is_empty() {
                all_have_memo = false;
                break;
            }
            by_memo.entry(m).or_default().push(r.clone());
        }
        if all_have_memo
            && by_memo.len() > 1
            && by_memo
                .values()
                .all(|grp| grp.len() >= 2 && gl_rows_balance_under(grp, use_account_normal_signs))
        {
            return by_memo.into_values().collect();
        }
    }

    vec![rows]
}

fn parse_gl_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    indents: &[usize],
    first_data_row_no: usize,
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    // Hierarchical QBD/QBO section stack: `(leading_indent, segment_label)`.
    let mut account_stack: Vec<(usize, String)> = Vec::new();
    let mut seen_tx_in_section = false;
    let mut last_ctx: Option<(NaiveDate, String, String, String, String)> = None;

    let mut grouped: BTreeMap<GlGroupKey, Vec<ParsedGlRow>> = BTreeMap::new();
    let mut group_order: Vec<GlGroupKey> = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        let row_no = first_data_row_no + idx;
        if row.iter().all(|c| c.is_empty()) {
            continue;
        }

        let date_str = col_val(
            headers,
            row,
            &["date", "txn date", "transaction date", "posting date"],
        );
        let explicit_acct = col_val(
            headers,
            row,
            &["account", "account name", "account full name", "distribution account"],
        );
        let split_col = col_val(headers, row, &["split"]);
        let dr_raw = col_val(headers, row, &["debit"]);
        let cr_raw = col_val(headers, row, &["credit"]);
        let amt_raw = col_val(headers, row, &["amount", "net amount"]);
        let has_any_amount = !dr_raw.is_empty() || !cr_raw.is_empty() || !amt_raw.is_empty();

        let col0 = row.first().map(String::as_str).unwrap_or("").trim();
        let col0_indent = indents.get(idx).copied().unwrap_or(0);

        // Skip report total / beginning-balance rows cleanly, warning when non-zero opening balances are omitted.
        let is_beginning_balance_row = date_str.eq_ignore_ascii_case("beginning balance")
            || date_str.eq_ignore_ascii_case("opening balance")
            || col0.eq_ignore_ascii_case("beginning balance")
            || col0.eq_ignore_ascii_case("opening balance");
        if date_str.eq_ignore_ascii_case("total")
            || date_str.to_ascii_lowercase().starts_with("total ")
            || is_beginning_balance_row
            || col0.eq_ignore_ascii_case("grand total")
            || col0.eq_ignore_ascii_case("total")
        {
            if is_beginning_balance_row {
                let bal_raw = col_val(headers, row, &["balance", "running balance"]);
                let omitted = [bal_raw, amt_raw, dr_raw, cr_raw]
                    .into_iter()
                    .find_map(|raw| {
                        let t = raw.trim();
                        if t.is_empty() {
                            return None;
                        }
                        parse_decimal_opt(t).filter(|v| !v.is_zero())
                    });
                if let Some(amt) = omitted {
                    let acct_label = if !explicit_acct.is_empty() {
                        explicit_acct.to_string()
                    } else if !account_stack.is_empty() {
                        account_stack
                            .iter()
                            .map(|(_, s)| s.as_str())
                            .collect::<Vec<_>>()
                            .join(":")
                    } else {
                        "unknown account".to_string()
                    };
                    staged.warnings.push(format!(
                        "GL CSV '{file_name}' row {row_no}: skipped non-zero Beginning/Opening Balance ({amt}) for '{acct_label}'; supply a Trial Balance CSV or opening-balance journal so prior-period balances are not omitted"
                    ));
                }
            }
            if let Some(target) = strip_total_prefix(col0) {
                if target.is_empty() {
                    account_stack.clear();
                } else {
                    let norm_t = normalize_key(target);
                    if let Some(pos) = account_stack
                        .iter()
                        .rposition(|(_, seg)| normalize_key(seg) == norm_t)
                    {
                        account_stack.truncate(pos);
                    } else {
                        let _ = account_stack.pop();
                    }
                }
                seen_tx_in_section = false;
            }
            continue;
        }

        // Hierarchical QuickBooks Desktop / QBO account section header & footer rows
        // (empty Date column + non-empty col0 label).
        if date_str.is_empty() {
            if let Some(target) = strip_total_prefix(col0) {
                if target.is_empty() {
                    account_stack.clear();
                } else {
                    let norm_t = normalize_key(target);
                    if let Some(pos) = account_stack
                        .iter()
                        .rposition(|(_, seg)| normalize_key(seg) == norm_t)
                    {
                        account_stack.truncate(pos);
                    } else {
                        let _ = account_stack.pop();
                    }
                }
                seen_tx_in_section = false;
                continue;
            }
            if !has_any_amount && !col0.is_empty() && !is_split_placeholder(col0) {
                if col0.contains(':') {
                    account_stack.clear();
                    account_stack.push((col0_indent, col0.to_string()));
                } else if let Some(&(top_indent, _)) = account_stack.last() {
                    if col0_indent > top_indent || !seen_tx_in_section {
                        account_stack.push((col0_indent, col0.to_string()));
                    } else {
                        while let Some(&(ind, _)) = account_stack.last() {
                            if ind >= col0_indent {
                                account_stack.pop();
                            } else {
                                break;
                            }
                        }
                        account_stack.push((col0_indent, col0.to_string()));
                    }
                } else {
                    account_stack.push((col0_indent, col0.to_string()));
                }
                seen_tx_in_section = false;
                continue;
            }
        }

        if !has_any_amount {
            continue;
        }

        // Support blank-Date split continuation rows in QBO Journal exports by carrying forward
        // the immediately preceding transaction context.
        let (posting_date, txn_type, num, name, txn_id) = if !date_str.is_empty() {
            let d = match parse_qb_date(date_str) {
                Ok(d) => d,
                Err(msg) => {
                    staged.errors.push(format!(
                        "CSV '{file_name}' row {row_no}: invalid Date '{date_str}': {msg}"
                    ));
                    continue;
                }
            };
            let t = col_val(headers, row, &["transaction type", "type", "txn type"]).to_string();
            let n = col_val(headers, row, &["num", "ref", "journal no", "docnum", "no."]).to_string();
            let nm = col_val(headers, row, &["name", "payee", "vendor", "customer"]).to_string();
            let tid = col_val(headers, row, &["transaction id", "txnid", "trans #", "id"]).to_string();
            last_ctx = Some((d, t.clone(), n.clone(), nm.clone(), tid.clone()));
            (d, t, n, nm, tid)
        } else if let Some((d, t, n, nm, tid)) = last_ctx.clone() {
            let row_name = col_val(headers, row, &["name", "payee", "vendor", "customer"]);
            let effective_name = if row_name.is_empty() {
                nm
            } else {
                row_name.to_string()
            };
            (d, t, n, effective_name, tid)
        } else {
            continue;
        };

        let section_acct = if account_stack.is_empty() {
            String::new()
        } else {
            account_stack
                .iter()
                .map(|(_, seg)| seg.as_str())
                .collect::<Vec<_>>()
                .join(":")
        };

        // Resolve primary account: explicit Account column -> hierarchical section header ->
        // ONLY fallback to Split if neither exists, and NEVER create a bogus `-SPLIT-` account!
        let primary_acct: String = if !explicit_acct.is_empty() {
            if is_split_placeholder(explicit_acct) {
                staged.warnings.push(format!(
                    "CSV '{file_name}' row {row_no}: skipped '{explicit_acct}' placeholder line"
                ));
                continue;
            }
            explicit_acct.to_string()
        } else if !section_acct.is_empty() {
            section_acct
        } else if !split_col.is_empty() {
            if is_split_placeholder(split_col) {
                staged.warnings.push(format!(
                    "CSV '{file_name}' row {row_no}: skipped '{split_col}' placeholder line without primary account"
                ));
                continue;
            }
            split_col.to_string()
        } else {
            continue;
        };

        let amount = if !dr_raw.is_empty() || !cr_raw.is_empty() {
            let d = if dr_raw.is_empty() {
                Decimal::ZERO
            } else {
                match parse_decimal_strict(dr_raw) {
                    Ok(v) => v.round_dp(2),
                    Err(_) => {
                        staged.errors.push(format!(
                            "CSV '{file_name}' row {row_no}: invalid Debit '{dr_raw}'"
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
                            "CSV '{file_name}' row {row_no}: invalid Credit '{cr_raw}'"
                        ));
                        continue;
                    }
                }
            };
            if d.is_zero() && c.is_zero() {
                continue;
            }
            GlAmountInput::ExplicitDebitCredit {
                debit: d,
                credit: c,
            }
        } else {
            match parse_decimal_strict(amt_raw) {
                Ok(v) => {
                    let v = v.round_dp(2);
                    if v.is_zero() {
                        continue;
                    }
                    GlAmountInput::SingleAmount(v)
                }
                Err(_) => {
                    staged.errors.push(format!(
                        "CSV '{file_name}' row {row_no}: invalid Amount '{amt_raw}'"
                    ));
                    continue;
                }
            }
        };

        let account_code = staged.resolve_or_infer_account(&primary_acct, None);
        let account_type = staged.account_type_for_code(&account_code);
        seen_tx_in_section = true;

        let memo = col_val(headers, row, &["memo/description", "memo", "description", "name"]);
        let class = col_val(headers, row, &["class", "location"]);

        let group_key = if !txn_id.is_empty() {
            GlGroupKey::TxnId(txn_id)
        } else if !num.is_empty() && !is_generic_num(&num) {
            GlGroupKey::Numbered {
                date: posting_date,
                txn_type: normalize_key(&txn_type),
                num: normalize_key(&num),
            }
        } else {
            GlGroupKey::Unnumbered {
                date: posting_date,
                txn_type: normalize_key(&txn_type),
                num: normalize_key(&num),
                name: normalize_key(&name),
            }
        };

        if !grouped.contains_key(&group_key) {
            group_order.push(group_key.clone());
        }
        grouped.entry(group_key).or_default().push(ParsedGlRow {
            row_no,
            posting_date,
            account_code,
            account_type,
            amount,
            txn_type,
            num,
            name,
            memo: memo.to_string(),
            class: class.to_string(),
        });
    }

    // Detect file-level sign convention for single-Amount GL exports:
    // QBD/QBO standard GL uses account-normal signs (positive Revenue/Liability/Equity = Credit),
    // while some flat exports use raw signed DR/CR (negative Credit on Revenue/Liability/Equity).
    let mut normal_only_votes = 0usize;
    let mut signed_only_votes = 0usize;
    for key in &group_order {
        let Some(rows_in_grp) = grouped.get(key) else {
            continue;
        };
        let has_single = rows_in_grp
            .iter()
            .any(|r| matches!(r.amount, GlAmountInput::SingleAmount(_)));
        let has_credit_normal = rows_in_grp
            .iter()
            .any(|r| is_credit_normal_account(r.account_type));
        let has_debit_normal = rows_in_grp
            .iter()
            .any(|r| !is_credit_normal_account(r.account_type));
        if has_single && has_credit_normal && has_debit_normal {
            let bal_normal = gl_rows_balance_under(rows_in_grp, true);
            let bal_signed = gl_rows_balance_under(rows_in_grp, false);
            if bal_normal && !bal_signed {
                normal_only_votes += 1;
            } else if bal_signed && !bal_normal {
                signed_only_votes += 1;
            }
        }
    }
    let file_uses_normal_signs = normal_only_votes >= signed_only_votes;

    let mut auto_tx_seq = 0usize;
    for key in group_order {
        let Some(bucket_rows) = grouped.remove(&key) else {
            continue;
        };
        let is_unnumbered = matches!(key, GlGroupKey::Unnumbered { .. });

        let group_use_normal = if bucket_rows
            .iter()
            .any(|r| matches!(r.amount, GlAmountInput::SingleAmount(_)))
        {
            if gl_rows_balance_under(&bucket_rows, file_uses_normal_signs) {
                file_uses_normal_signs
            } else if gl_rows_balance_under(&bucket_rows, !file_uses_normal_signs) {
                !file_uses_normal_signs
            } else {
                file_uses_normal_signs
            }
        } else {
            file_uses_normal_signs
        };

        let tx_chunks = if is_unnumbered {
            split_unnumbered_gl_bucket(bucket_rows, group_use_normal)
        } else {
            vec![bucket_rows]
        };

        for gl_rows in tx_chunks {
            if gl_rows.is_empty() {
                continue;
            }
            let posting_date = gl_rows[0].posting_date;
            let first_num = gl_rows[0].num.trim().to_string();
            let first_type = gl_rows[0].txn_type.trim().to_string();
            let first_name = gl_rows[0].name.trim().to_string();

            let doc_ref = if !first_num.is_empty() && !is_generic_num(&first_num) {
                first_num.clone()
            } else {
                auto_tx_seq += 1;
                let base_tag = if !first_num.is_empty() {
                    first_num.to_ascii_uppercase()
                } else if !first_type.is_empty() {
                    first_type.to_ascii_uppercase().replace(' ', "-")
                } else {
                    "GL".to_string()
                };
                if !first_name.is_empty() {
                    format!("{base_tag}-{}-{auto_tx_seq:04}", slug_id("TX", &first_name))
                } else {
                    format!("{base_tag}-{posting_date}-{auto_tx_seq:04}")
                }
            };

            let mut lines = Vec::new();
            let mut sum_dr = Decimal::ZERO;
            let mut sum_cr = Decimal::ZERO;
            for r in &gl_rows {
                let (dr, cr) = resolve_gl_row_dr_cr(r.amount, r.account_type, group_use_normal);
                let line_memo = if !r.memo.trim().is_empty() {
                    r.memo.trim().to_string()
                } else if !r.name.trim().is_empty() {
                    format!("{} ({})", r.txn_type, r.name.trim()).trim().to_string()
                } else {
                    format!("QuickBooks GL Import #{doc_ref}")
                };
                if dr > Decimal::ZERO {
                    sum_dr += dr;
                    let mut jl = JournalLine::debit(
                        AccountCode::new(&r.account_code),
                        dr,
                        options.currency,
                        line_memo.clone(),
                    );
                    if !r.class.is_empty() {
                        jl = jl.with_dimensions(DimensionTags::new().with_class(r.class.clone()));
                    }
                    lines.push(jl);
                }
                if cr > Decimal::ZERO {
                    sum_cr += cr;
                    let mut jl = JournalLine::credit(
                        AccountCode::new(&r.account_code),
                        cr,
                        options.currency,
                        line_memo,
                    );
                    if !r.class.is_empty() {
                        jl = jl.with_dimensions(DimensionTags::new().with_class(r.class.clone()));
                    }
                    lines.push(jl);
                }
            }
            if lines.is_empty() {
                continue;
            }
            let diff = sum_dr - sum_cr;
            if !diff.is_zero() {
                let row_hint = gl_rows[0].row_no;
                staged.errors.push(format!(
                    "CSV '{file_name}' row {row_hint} journal '{doc_ref}' ({posting_date}): unbalanced — debits={sum_dr}, credits={sum_cr}, diff={diff}"
                ));
            }
            let je_id = staged.unique_journal_id(&format!("QB-CSV-{doc_ref}"));
            let reference = if !first_type.is_empty() && !first_name.is_empty() {
                format!("{first_type} ({first_name}) #{doc_ref}")
            } else {
                format!("QuickBooks GL Import #{doc_ref}")
            };

            let first_memo = gl_rows
                .iter()
                .map(|r| r.memo.trim())
                .find(|m| !m.is_empty())
                .unwrap_or("");
            let effective_type = {
                let raw_t = first_type.trim().to_ascii_uppercase();
                let is_generic = raw_t.is_empty()
                    || raw_t == "GENERAL JOURNAL"
                    || raw_t == "JOURNAL ENTRY"
                    || raw_t == "JOURNAL";
                if !is_generic {
                    raw_t
                } else {
                    let is_ap = |c: &str| {
                        c == accounts::ACCOUNTS_PAYABLE
                            || staged
                                .accounts
                                .iter()
                                .any(|a| a.code == c && a.role.as_deref() == Some("payable"))
                    };
                    let is_ar = |c: &str| {
                        c == accounts::ACCOUNTS_RECEIVABLE
                            || staged
                                .accounts
                                .iter()
                                .any(|a| a.code == c && a.role.as_deref() == Some("receivable"))
                    };
                    let is_bank_or_cc = |c: &str| {
                        c == accounts::CASH
                            || staged.accounts.iter().any(|a| {
                                a.code == c
                                    && matches!(
                                        a.role.as_deref(),
                                        Some("bank" | "credit_card" | "undeposited_funds")
                                    )
                            })
                    };
                    let credits_ap = lines.iter().any(|l| l.credit > Decimal::ZERO && is_ap(l.account.as_str()));
                    let debits_ap = lines.iter().any(|l| l.debit > Decimal::ZERO && is_ap(l.account.as_str()));
                    let debits_ar = lines.iter().any(|l| l.debit > Decimal::ZERO && is_ar(l.account.as_str()));
                    let credits_ar = lines.iter().any(|l| l.credit > Decimal::ZERO && is_ar(l.account.as_str()));
                    let credits_bank = lines.iter().any(|l| l.credit > Decimal::ZERO && is_bank_or_cc(l.account.as_str()));
                    let debits_bank = lines.iter().any(|l| l.debit > Decimal::ZERO && is_bank_or_cc(l.account.as_str()));
                    if credits_ap && !debits_bank {
                        "BILL".to_string()
                    } else if debits_ap && credits_bank {
                        "BILLPMT".to_string()
                    } else if debits_ap {
                        "VENDOR CREDIT".to_string()
                    } else if debits_ar && !credits_bank {
                        "INVOICE".to_string()
                    } else if credits_ar && debits_bank {
                        "PAYMENT".to_string()
                    } else if credits_ar {
                        "CREDIT MEMO".to_string()
                    } else if credits_bank && !debits_bank {
                        "CHECK".to_string()
                    } else {
                        raw_t
                    }
                }
            };
            if diff.is_zero() && !effective_type.is_empty() {
                stage_iif_subledger_doc(
                    &effective_type,
                    &je_id,
                    &first_num,
                    &first_name,
                    first_memo,
                    posting_date,
                    "",
                    "",
                    options.currency,
                    Decimal::ONE,
                    &lines,
                    staged,
                );
            }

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
            let pref = (!explicit.is_empty()).then_some(explicit);
            StagedMigration::resolve_collision_free_code("CUST", name, pref, None, |k| {
                staged
                    .customers
                    .get(k)
                    .is_none_or(|c| c.name.trim().eq_ignore_ascii_case(name.trim()))
            })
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
                credit_hold: false,
                delivery_block: None,
                billing_block: None,
                contacts: Vec::new(),
                customer_tier: None,
                price_list_id: None,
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
            let pref = (!explicit.is_empty()).then_some(explicit);
            StagedMigration::resolve_collision_free_code("VEND", name, pref, None, |k| {
                staged
                    .vendors
                    .get(k)
                    .is_none_or(|v| v.name.trim().eq_ignore_ascii_case(name.trim()))
            })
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

/// Flattens QBO `Line` arrays, expanding nested `GroupLineDetail.Line` items while skipping
/// non-posting `SubTotalLineDetail` and `DescriptionOnly` summary lines.
fn expand_qbo_lines<'a>(raw_lines: &'a [Value]) -> Vec<&'a Value> {
    let mut out = Vec::new();
    for line in raw_lines {
        let detail_type = json_str(line, &["DetailType"]).unwrap_or("");
        if detail_type.eq_ignore_ascii_case("SubTotalLineDetail")
            || detail_type.eq_ignore_ascii_case("DescriptionOnly")
        {
            continue;
        }
        if detail_type.eq_ignore_ascii_case("GroupLineDetail")
            && let Some(nested) = line
                .get("GroupLineDetail")
                .and_then(|g| g.get("Line"))
                .and_then(Value::as_array)
        {
            out.extend(expand_qbo_lines(nested));
            continue;
        }
        out.push(line);
    }
    out
}

fn parse_qbo_json(input: &str, options: &QuickBooksImportOptions, staged: &mut StagedMigration) {
    let root: Value = match serde_json::from_str(input) {
        Ok(v) => v,
        Err(e) => {
            staged.errors.push(format!("invalid QBO JSON payload: {e}"));
            return;
        }
    };

    let container = root.get("QueryResponse").unwrap_or(&root);

    // 1. Accounts (register root accounts before SubAccount/ParentRef children for Parent:Child hierarchy)
    let raw_accounts = json_array_variants(container, &["Account", "Accounts", "accounts"]);
    let mut qbo_acct_full_names: BTreeMap<String, String> = BTreeMap::new();
    let mut ordered_accts: Vec<&Value> = raw_accounts;
    ordered_accts.sort_by_key(|a| {
        let is_sub = a.get("SubAccount").and_then(Value::as_bool).unwrap_or(false)
            || a.get("ParentRef").is_some();
        let depth = json_str(a, &["FullyQualifiedName", "Name", "name"])
            .map(|n| n.matches(':').count())
            .unwrap_or(0);
        (usize::from(is_sub), depth)
    });

    for acct in ordered_accts {
        let base_name = json_str(acct, &["FullyQualifiedName", "Name", "name"]).unwrap_or("");
        if base_name.is_empty() {
            continue;
        }
        let full_name: String = if base_name.contains(':') {
            base_name.to_string()
        } else if let Some(parent_ref) = acct.get("ParentRef") {
            let parent_id = json_str(parent_ref, &["value", "Id", "id"]);
            let parent_name = parent_id
                .and_then(|pid| qbo_acct_full_names.get(pid).map(String::as_str))
                .or_else(|| json_str(parent_ref, &["name", "Name"]));
            if let Some(pn) = parent_name {
                format!("{pn}:{base_name}")
            } else {
                base_name.to_string()
            }
        } else {
            base_name.to_string()
        };

        let acct_num = json_str(acct, &["AcctNum", "acct_num", "code"]);
        let qbo_id = json_str(acct, &["Id", "id"]);
        let raw_type = json_str(acct, &["AccountType", "account_type", "type"]).unwrap_or("");
        let sub_type = json_str(acct, &["AccountSubType", "account_sub_type"]).unwrap_or("");
        let (acct_type, role, is_ctrl) = if raw_type.is_empty() {
            infer_account_type_from_name(&full_name)
        } else {
            let (t, r, c) = map_qb_account_type(raw_type, &full_name);
            let refined_role = if sub_type.eq_ignore_ascii_case("UndepositedFunds") {
                Some("undeposited_funds")
            } else if sub_type.eq_ignore_ascii_case("LineOfCredit") {
                Some("operating_loc")
            } else if sub_type.eq_ignore_ascii_case("AccumulatedDepreciation") {
                Some("contra_asset")
            } else {
                r
            };
            (t, refined_role, c)
        };
        let is_active = acct.get("Active").and_then(Value::as_bool).unwrap_or(true);
        staged.register_account(
            &full_name,
            acct_num,
            qbo_id,
            acct_type,
            role.map(ToOwned::to_owned),
            is_ctrl,
            is_active,
        );
        if let Some(id) = qbo_id {
            qbo_acct_full_names.insert(id.to_string(), full_name);
        }
    }

    // 2. Customers
    let mut qbo_cust_code_by_id: BTreeMap<String, (String, String, u16)> = BTreeMap::new();
    for cust in json_array_variants(container, &["Customer", "Customers", "customers"]) {
        let name = json_str(cust, &["DisplayName", "CompanyName", "FullyQualifiedName", "name"])
            .unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let qbo_id = json_str(cust, &["Id", "id"]);
        let code = qbo_id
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

        if let Some(id) = qbo_id {
            qbo_cust_code_by_id.insert(id.to_string(), (code.clone(), name.to_string(), terms));
        }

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
                credit_hold: false,
                delivery_block: None,
                billing_block: None,
                contacts: Vec::new(),
                customer_tier: None,
                price_list_id: None,
            },
        );
    }

    // 3. Vendors
    let mut qbo_vend_code_by_id: BTreeMap<String, (String, String, u16, String)> = BTreeMap::new();
    for vend in json_array_variants(container, &["Vendor", "Vendors", "vendors"]) {
        let name = json_str(vend, &["DisplayName", "CompanyName", "name"]).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let qbo_id = json_str(vend, &["Id", "id"]);
        let code = qbo_id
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

        if let Some(id) = qbo_id {
            qbo_vend_code_by_id.insert(
                id.to_string(),
                (
                    code.clone(),
                    name.to_string(),
                    terms,
                    tin.unwrap_or("").to_string(),
                ),
            );
        }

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
        let pref_sku = json_str(item, &["Sku", "sku"])
            .map(ToOwned::to_owned)
            .or_else(|| qbo_id.map(|id| format!("QBO-ITEM-{id}")));
        let sku = StagedMigration::resolve_collision_free_code(
            "ITEM",
            name,
            pref_sku.as_deref(),
            qbo_id,
            |k| {
                staged
                    .items
                    .get(k)
                    .is_none_or(|it| it.name.trim().eq_ignore_ascii_case(name.trim()))
            },
        );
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
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: None,
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            },
        );
    }

    // Fail closed if non-Bill QBO JSON entities carry a foreign CurrencyRef so foreign amounts
    // are never silently posted in functional currency at par.
    for (kind, keys) in [
        ("JournalEntry", &["JournalEntry", "JournalEntries", "journal_entries"][..]),
        ("Invoice", &["Invoice", "Invoices", "invoices"][..]),
        ("Payment", &["Payment", "Payments", "payments"][..]),
        ("BillPayment", &["BillPayment", "BillPayments", "bill_payments"][..]),
        ("Purchase", &["Purchase", "Purchases", "purchases"][..]),
        ("Deposit", &["Deposit", "Deposits", "deposits"][..]),
        ("SalesReceipt", &["SalesReceipt", "SalesReceipts", "sales_receipts"][..]),
        ("CreditMemo", &["CreditMemo", "CreditMemos", "credit_memos"][..]),
        ("VendorCredit", &["VendorCredit", "VendorCredits", "vendor_credits"][..]),
        ("RefundReceipt", &["RefundReceipt", "RefundReceipts", "refund_receipts"][..]),
        ("Transfer", &["Transfer", "Transfers", "transfers"][..]),
    ] {
        for (idx, tx) in json_array_variants(container, keys).into_iter().enumerate() {
            let doc_num = json_str(tx, &["DocNumber", "PaymentRefNum", "Id", "id"])
                .unwrap_or("unknown");
            match resolve_qbo_tx_fx(tx, options.currency) {
                Ok((ccy, _)) if ccy != options.currency => {
                    staged.errors.push(format!(
                        "QBO {kind} '{doc_num}' (#{}): foreign currency '{ccy}' import is supported for Bills only; refusing silent 1:1 {} posting",
                        idx + 1,
                        options.currency
                    ));
                }
                Err(msg) => {
                    staged.errors.push(format!("QBO {kind} '{doc_num}' (#{}): {msg}", idx + 1));
                }
                Ok(_) => {}
            }
        }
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

    // 6. Invoices (DR Accounts Receivable + DR Discounts, CR Revenue + Sales Tax Payable)
    for (idx, inv) in json_array_variants(container, &["Invoice", "Invoices", "invoices"])
        .into_iter()
        .enumerate()
    {
        let qbo_id = json_str(inv, &["Id", "id"]).map(ToOwned::to_owned);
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
        let ar_code = resolve_qbo_ref(inv.get("ARAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Accounts Receivable", None));
        let mut lines = Vec::new();
        let mut net_cr = Decimal::ZERO;
        let mut inv_line_inputs = Vec::new();
        let mut primary_rev_code: Option<String> = None;

        if let Some(raw_lines) = inv.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail_type = json_str(line, &["DetailType"]).unwrap_or("");
                let desc = json_str(line, &["Description"]).unwrap_or("QBO Invoice Line");

                // QBO represents DiscountLineDetail with a POSITIVE Amount that REDUCES TotalAmt
                // (contra-revenue Debit to Sales Discounts!).
                if detail_type.eq_ignore_ascii_case("DiscountLineDetail")
                    || line.get("DiscountLineDetail").is_some()
                {
                    let disc_detail = line.get("DiscountLineDetail");
                    let disc_code = disc_detail
                        .and_then(|d| resolve_qbo_ref(d.get("DiscountAccountRef"), staged))
                        .unwrap_or_else(|| {
                            staged.resolve_or_infer_account("Sales Discounts", None)
                        });
                    let disc_amt = amt.abs();
                    if amt > Decimal::ZERO {
                        net_cr -= disc_amt;
                        let mut jl = JournalLine::debit(
                            AccountCode::new(&disc_code),
                            disc_amt,
                            options.currency,
                            desc,
                        );
                        if let Some(cls) = disc_detail
                            .and_then(|d| d.get("ClassRef"))
                            .and_then(|c| json_str(c, &["name", "value"]))
                        {
                            jl = jl.with_dimensions(DimensionTags::new().with_class(cls));
                        }
                        lines.push(jl);
                    } else {
                        net_cr += disc_amt;
                        lines.push(JournalLine::credit(
                            AccountCode::new(&disc_code),
                            disc_amt,
                            options.currency,
                            desc,
                        ));
                    }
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
                if primary_rev_code.is_none() && amt > Decimal::ZERO {
                    primary_rev_code = Some(rev_code.clone());
                }
                net_cr += amt;
                let mut jl = if amt > Decimal::ZERO {
                    JournalLine::credit(
                        AccountCode::new(&rev_code),
                        amt,
                        options.currency,
                        desc,
                    )
                } else {
                    JournalLine::debit(
                        AccountCode::new(&rev_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                };
                if let Some(cls) = detail
                    .and_then(|d| d.get("ClassRef"))
                    .and_then(|c| json_str(c, &["name", "value"]))
                {
                    jl = jl.with_dimensions(DimensionTags::new().with_class(cls));
                }
                lines.push(jl);

                let qty = detail
                    .and_then(|d| json_decimal(d, &["Qty", "qty"]))
                    .filter(|q| *q > Decimal::ZERO)
                    .unwrap_or(Decimal::ONE);
                let unit_price = (amt / qty).round_dp(2);
                inv_line_inputs.push(InvoiceLineInput {
                    part_id: item_id.unwrap_or("").to_string(),
                    description: desc.to_string(),
                    quantity: qty,
                    unit_price,
                    is_service: false,
                    ..Default::default()
                });
            }
        }

        let tax_amount = inv
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
            .unwrap_or(Decimal::ZERO);
        if tax_amount > Decimal::ZERO {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            net_cr += tax_amount;
            lines.push(JournalLine::credit(
                AccountCode::new(tax_code),
                tax_amount,
                options.currency,
                format!("Sales tax on QBO Invoice #{doc_num}"),
            ));
        }

        let total_amt = json_decimal(inv, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(net_cr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        if total_amt > Decimal::ZERO {
            lines.insert(
                0,
                JournalLine::debit(
                    AccountCode::new(&ar_code),
                    total_amt,
                    options.currency,
                    format!("QBO Invoice #{doc_num}"),
                ),
            );
        } else if total_amt < Decimal::ZERO {
            lines.insert(
                0,
                JournalLine::credit(
                    AccountCode::new(&ar_code),
                    total_amt.abs(),
                    options.currency,
                    format!("QBO Invoice #{doc_num}"),
                ),
            );
        }
        if total_amt != net_cr {
            staged.errors.push(format!(
                "QBO Invoice '{doc_num}': TotalAmt ({total_amt}) != net line+tax-discount credits ({net_cr})"
            ));
        }
        let je_id = staged.unique_journal_id(&format!("QBO-INV-{doc_num}"));

        if total_amt > Decimal::ZERO && total_amt == net_cr {
            let cust_ref_id = inv
                .get("CustomerRef")
                .and_then(|c| json_str(c, &["value", "Id", "id"]));
            let cust_ref_name = inv
                .get("CustomerRef")
                .and_then(|c| json_str(c, &["name", "Name"]));
            let (customer_id, customer_name, terms_days) = cust_ref_id
                .and_then(|id| qbo_cust_code_by_id.get(id).cloned())
                .unwrap_or_else(|| {
                    let nm = cust_ref_name.unwrap_or("Customer").to_string();
                    let cid = cust_ref_id
                        .map(|id| format!("QBO-CUST-{id}"))
                        .unwrap_or_else(|| slug_id("CUST", &nm));
                    (cid, nm, 30)
                });
            let due_date = json_str(inv, &["DueDate", "due_date"])
                .and_then(|s| parse_qb_date(s).ok())
                .unwrap_or_else(|| posting_date + Duration::days(i64::from(terms_days)));
            let ship_addr = inv
                .get("ShipAddr")
                .or_else(|| inv.get("BillAddr"))
                .and_then(parse_qbo_addr);
            staged.invoices.push(StagedInvoice {
                source_id: qbo_id,
                invoice_id: doc_num.clone(),
                customer_id,
                customer_name,
                date: posting_date,
                due_date,
                ar_account: AccountCode::new(&ar_code),
                revenue_account: AccountCode::new(
                    primary_rev_code.unwrap_or_else(|| accounts::PRODUCT_REVENUE.to_string()),
                ),
                subtotal: (total_amt - tax_amount).max(Decimal::ZERO),
                tax_amount,
                grand_total: total_amt,
                journal_entry_id: je_id.clone(),
                customer_po: json_str(inv, &["PONumber", "po_number"]).map(ToOwned::to_owned),
                lines: inv_line_inputs,
                ship_to_street: ship_addr.as_ref().map(|a| a.street.clone()),
                ship_to_city: ship_addr.as_ref().map(|a| a.city.clone()),
                ship_to_state: ship_addr.as_ref().map(|a| a.state.clone()),
                ship_to_postal_code: ship_addr.as_ref().map(|a| a.postal_code.clone()),
                ship_to_country: ship_addr.as_ref().map(|a| a.country_iso2.clone()),
            });
        }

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
        let qbo_id = json_str(bill, &["Id", "id"]).map(ToOwned::to_owned);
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
        let (tx_currency, fx_rate) = match resolve_qbo_tx_fx(bill, options.currency) {
            Ok(v) => v,
            Err(msg) => {
                staged.errors.push(format!("QBO Bill '{doc_num}': {msg}"));
                continue;
            }
        };
        let ap_code = resolve_qbo_ref(bill.get("APAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Accounts Payable", None));
        let mut lines = Vec::new();
        let mut sum_dr = Decimal::ZERO;
        let mut bill_line_inputs = Vec::new();
        let mut primary_offset: Option<String> = None;

        if let Some(raw_lines) = bill.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let acct_detail = line.get("AccountBasedExpenseLineDetail");
                let item_detail = line.get("ItemBasedExpenseLineDetail");
                let acct_code = acct_detail
                    .and_then(|d| resolve_qbo_ref(d.get("AccountRef"), staged))
                    .or_else(|| {
                        item_detail
                            .and_then(|d| d.get("ItemRef"))
                            .and_then(|r| json_str(r, &["value"]))
                            .and_then(|id| qbo_item_expense_acct.get(id).cloned())
                    })
                    .unwrap_or_else(|| staged.resolve_or_infer_account("Operating Expense", None));
                let desc = json_str(line, &["Description"]).unwrap_or("QBO Bill Line");
                let class = acct_detail
                    .or(item_detail)
                    .and_then(|d| d.get("ClassRef"))
                    .and_then(|c| json_str(c, &["name", "value"]));
                if primary_offset.is_none() && amt > Decimal::ZERO {
                    primary_offset = Some(acct_code.clone());
                }
                sum_dr += amt;
                let mut jl = if amt > Decimal::ZERO {
                    JournalLine::debit(
                        AccountCode::new(&acct_code),
                        amt,
                        tx_currency,
                        desc,
                    )
                } else {
                    JournalLine::credit(
                        AccountCode::new(&acct_code),
                        amt.abs(),
                        tx_currency,
                        desc,
                    )
                };
                if tx_currency != options.currency {
                    match jl.try_with_functional(options.currency, fx_rate) {
                        Ok(converted) => jl = converted,
                        Err(err) => {
                            staged.errors.push(format!("QBO Bill '{doc_num}': {err}"));
                            continue;
                        }
                    }
                }
                let dims = class.map(|c| DimensionTags::new().with_class(c).with_enterprise(c));
                if let Some(ref d) = dims {
                    jl = jl.with_dimensions(d.clone());
                }
                lines.push(jl);
                if amt > Decimal::ZERO {
                    bill_line_inputs.push(BillLineInput {
                        account_code: acct_code,
                        amount: amt,
                        memo: desc.to_string(),
                        dimensions: dims,
                    });
                }
            }
        }

        let total_amt = json_decimal(bill, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(sum_dr);
        if let Some(tax) = bill
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
            && sum_dr + tax == total_amt
        {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            sum_dr += tax;
            let mut tax_line = JournalLine::debit(
                AccountCode::new(tax_code),
                tax,
                tx_currency,
                format!("Tax on QBO Bill #{doc_num}"),
            );
            if tx_currency != options.currency {
                match tax_line.try_with_functional(options.currency, fx_rate) {
                    Ok(converted) => tax_line = converted,
                    Err(err) => {
                        staged.errors.push(format!("QBO Bill '{doc_num}': {err}"));
                        continue;
                    }
                }
            }
            lines.push(tax_line);
        }

        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        let mut ap_line = JournalLine::credit(
            AccountCode::new(&ap_code),
            total_amt,
            tx_currency,
            format!("QBO Bill #{doc_num}"),
        );
        if tx_currency != options.currency {
            match ap_line.try_with_functional(options.currency, fx_rate) {
                Ok(converted) => ap_line = converted,
                Err(err) => {
                    staged.errors.push(format!("QBO Bill '{doc_num}': {err}"));
                    continue;
                }
            }
        }
        let functional_total = ap_line.functional_credit;
        lines.push(ap_line);
        if tx_currency != options.currency && total_amt == sum_dr {
            reconcile_functional_rounding(&mut lines, options.currency);
        }
        if total_amt != sum_dr {
            staged.errors.push(format!(
                "QBO Bill '{doc_num}': TotalAmt ({total_amt}) != line debits ({sum_dr})"
            ));
        }
        let je_id = staged.unique_journal_id(&format!("QBO-BILL-{doc_num}"));

        if total_amt > Decimal::ZERO && total_amt == sum_dr {
            let vend_ref_id = bill
                .get("VendorRef")
                .and_then(|v| json_str(v, &["value", "Id", "id"]));
            let vend_ref_name = bill
                .get("VendorRef")
                .and_then(|v| json_str(v, &["name", "Name"]));
            let (vendor_id, vendor_name, terms_days, vendor_tin) = vend_ref_id
                .and_then(|id| qbo_vend_code_by_id.get(id).cloned())
                .unwrap_or_else(|| {
                    let nm = vend_ref_name.unwrap_or("Vendor").to_string();
                    let vid = vend_ref_id
                        .map(|id| format!("QBO-VEND-{id}"))
                        .unwrap_or_else(|| slug_id("VEND", &nm));
                    (vid, nm, 30, String::new())
                });
            let due_date = json_str(bill, &["DueDate", "due_date"])
                .and_then(|s| parse_qb_date(s).ok())
                .unwrap_or_else(|| posting_date + Duration::days(i64::from(terms_days)));
            let internal_bill_id = scoped_internal_bill_id(&vendor_id, &doc_num);
            staged.bills.push(StagedBill {
                source_id: qbo_id,
                internal_bill_id,
                bill_id: doc_num.clone(),
                vendor_id,
                vendor_name,
                vendor_tax_id: vendor_tin,
                printed_reference: doc_num.clone(),
                date: posting_date,
                due_date,
                receipt_id: None,
                ap_account: AccountCode::new(&ap_code),
                offset_account: AccountCode::new(
                    primary_offset.unwrap_or_else(|| "6000".to_string()),
                ),
                description: json_str(bill, &["PrivateNote", "memo"])
                    .unwrap_or(&format!("QBO Bill #{doc_num}"))
                    .to_string(),
                currency: tx_currency,
                booking_fx_rate: fx_rate,
                amount: total_amt,
                functional_amount: functional_total,
                journal_entry_id: je_id.clone(),
                lines: bill_line_inputs,
            });
        }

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

    // 8. Customer Payments (DR DepositToAccountRef / Undeposited Funds, CR Accounts Receivable)
    for (idx, pmt) in json_array_variants(container, &["Payment", "Payments", "payments"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(pmt, &["PaymentRefNum", "DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("PMT-{}", idx + 1));
        let date_str = json_str(pmt, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO Payment '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let total_amt = json_decimal(pmt, &["TotalAmt", "total_amt", "Amount"])
            .map(|d| d.round_dp(2))
            .unwrap_or(Decimal::ZERO);
        if total_amt.is_zero() {
            continue;
        }
        let deposit_code = resolve_qbo_ref(pmt.get("DepositToAccountRef"), staged)
            .or_else(|| resolve_qbo_ref(pmt.get("AccountRef"), staged))
            .unwrap_or_else(|| staged.resolve_or_infer_account("Undeposited Funds", None));
        let ar_code = resolve_qbo_ref(pmt.get("ARAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Accounts Receivable", None));
        let cust_name = pmt
            .get("CustomerRef")
            .and_then(|c| json_str(c, &["name", "Name"]))
            .unwrap_or("Customer");
        let memo = json_str(pmt, &["PrivateNote", "memo"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Customer Payment #{doc_num} ({cust_name})"));

        let abs_amt = total_amt.abs();
        let lines = if total_amt > Decimal::ZERO {
            vec![
                JournalLine::debit(
                    AccountCode::new(&deposit_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
                JournalLine::credit(
                    AccountCode::new(&ar_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
            ]
        } else {
            vec![
                JournalLine::debit(
                    AccountCode::new(&ar_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
                JournalLine::credit(
                    AccountCode::new(&deposit_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
            ]
        };

        let je_id = staged.unique_journal_id(&format!("QBO-PMT-{doc_num}"));

        // Record linked invoice settlements for Books AR subledger open-item hydration.
        if total_amt > Decimal::ZERO
            && let Some(raw_lines) = pmt.get("Line").and_then(Value::as_array)
        {
            for (li, line) in raw_lines.iter().enumerate() {
                let line_amt = json_decimal(line, &["Amount", "amount"])
                    .map(|d| d.round_dp(2))
                    .unwrap_or(Decimal::ZERO);
                if line_amt <= Decimal::ZERO {
                    continue;
                }
                if let Some(linked) = line.get("LinkedTxn").and_then(Value::as_array) {
                    for ltx in linked {
                        let txn_type = json_str(ltx, &["TxnType", "txn_type"]).unwrap_or("");
                        if txn_type.eq_ignore_ascii_case("Invoice")
                            && let Some(target_id) = json_str(ltx, &["TxnId", "txn_id"])
                        {
                            staged.invoice_payments.push(StagedInvoicePayment {
                                settlement_id: format!("{je_id}-L{}", li + 1),
                                target_source_invoice_id: target_id.to_string(),
                                date: posting_date,
                                amount: line_amt,
                                journal_entry_id: je_id.clone(),
                            });
                        }
                    }
                }
            }
        }

        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO Payment #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 9. BillPayments (DR Accounts Payable, CR Bank or Credit Card)
    for (idx, bp) in json_array_variants(container, &["BillPayment", "BillPayments", "bill_payments"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(bp, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("BP-{}", idx + 1));
        let date_str = json_str(bp, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO BillPayment '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let total_amt = json_decimal(bp, &["TotalAmt", "total_amt", "Amount"])
            .map(|d| d.round_dp(2))
            .unwrap_or(Decimal::ZERO);
        if total_amt.is_zero() {
            continue;
        }
        let pay_type = json_str(bp, &["PayType", "pay_type"]).unwrap_or("Check");
        let is_cc = pay_type.eq_ignore_ascii_case("CreditCard")
            || bp.get("CreditCardPayment").is_some();
        let pay_from_code = if is_cc {
            bp.get("CreditCardPayment")
                .and_then(|c| resolve_qbo_ref(c.get("CCAccountRef"), staged))
                .or_else(|| resolve_qbo_ref(bp.get("CCAccountRef"), staged))
                .or_else(|| resolve_qbo_ref(bp.get("AccountRef"), staged))
                .unwrap_or_else(|| staged.resolve_or_infer_account("Credit Card", None))
        } else {
            bp.get("CheckPayment")
                .and_then(|c| resolve_qbo_ref(c.get("BankAccountRef"), staged))
                .or_else(|| resolve_qbo_ref(bp.get("BankAccountRef"), staged))
                .or_else(|| resolve_qbo_ref(bp.get("AccountRef"), staged))
                .unwrap_or_else(|| staged.resolve_or_infer_account("Checking", None))
        };
        let ap_code = resolve_qbo_ref(bp.get("APAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Accounts Payable", None));
        let vend_ref_id = bp
            .get("VendorRef")
            .and_then(|v| json_str(v, &["value", "Id", "id"]));
        let vend_name = bp
            .get("VendorRef")
            .and_then(|v| json_str(v, &["name", "Name"]))
            .unwrap_or("Vendor");
        let memo = json_str(bp, &["PrivateNote", "memo"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Bill Payment #{doc_num} ({vend_name})"));

        let abs_amt = total_amt.abs();
        let lines = if total_amt > Decimal::ZERO {
            vec![
                JournalLine::debit(
                    AccountCode::new(&ap_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
                JournalLine::credit(
                    AccountCode::new(&pay_from_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
            ]
        } else {
            vec![
                JournalLine::debit(
                    AccountCode::new(&pay_from_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
                JournalLine::credit(
                    AccountCode::new(&ap_code),
                    abs_amt,
                    options.currency,
                    memo.clone(),
                ),
            ]
        };

        let je_id = staged.unique_journal_id(&format!("QBO-BP-{doc_num}"));
        let mut applied_source_bill_ids = Vec::new();
        if total_amt > Decimal::ZERO
            && let Some(raw_lines) = bp.get("Line").and_then(Value::as_array)
        {
            for (li, line) in raw_lines.iter().enumerate() {
                let line_amt = json_decimal(line, &["Amount", "amount"])
                    .map(|d| d.round_dp(2))
                    .unwrap_or(Decimal::ZERO);
                if line_amt <= Decimal::ZERO {
                    continue;
                }
                if let Some(linked) = line.get("LinkedTxn").and_then(Value::as_array) {
                    for ltx in linked {
                        let txn_type = json_str(ltx, &["TxnType", "txn_type"]).unwrap_or("");
                        if txn_type.eq_ignore_ascii_case("Bill")
                            && let Some(target_id) = json_str(ltx, &["TxnId", "txn_id"])
                        {
                            applied_source_bill_ids.push(target_id.to_string());
                            staged.bill_payments.push(StagedBillPayment {
                                settlement_id: format!("{je_id}-L{}", li + 1),
                                target_source_bill_id: target_id.to_string(),
                                date: posting_date,
                                currency: options.currency,
                                settlement_fx_rate: Decimal::ONE,
                                amount: line_amt,
                                booked_functional_amount: line_amt,
                                cash_functional_amount: line_amt,
                                journal_entry_id: je_id.clone(),
                            });
                        }
                    }
                }
            }
        }

        if !is_cc && total_amt > Decimal::ZERO {
            let vendor_code = vend_ref_id
                .and_then(|id| qbo_vend_code_by_id.get(id).map(|v| v.0.clone()))
                .or_else(|| vend_ref_id.map(|id| format!("QBO-VEND-{id}")));
            staged.checks.push(StagedCheck {
                check_id: staged_check_id(&pay_from_code, &doc_num, &je_id),
                check_number: doc_num.clone(),
                bank_account_code: AccountCode::new(&pay_from_code),
                date: posting_date,
                payee_vendor_id: vendor_code,
                payee_name: vend_name.to_string(),
                memo: memo.clone(),
                lines: vec![CheckSplitLine {
                    account_code: ap_code.clone(),
                    amount: total_amt,
                    memo: memo.clone(),
                    dimensions: None,
                }],
                total_amount: total_amt,
                journal_entry_id: je_id.clone(),
                applied_bill_ids: applied_source_bill_ids,
            });
        }

        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO BillPayment #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 10. Purchases (Checking Checks, Cash Expenses, AND Credit Card Charges / Credit Card Credits!)
    for (idx, pur) in json_array_variants(container, &["Purchase", "Purchases", "purchases"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(pur, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("PUR-{}", idx + 1));
        let date_str = json_str(pur, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO Purchase '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let payment_type = json_str(pur, &["PaymentType", "payment_type"]).unwrap_or("Cash");
        let is_cc_credit = pur.get("Credit").and_then(Value::as_bool).unwrap_or(false);
        let default_pay_acct = if payment_type.eq_ignore_ascii_case("CreditCard") {
            "Credit Card"
        } else {
            "Checking"
        };
        let pay_acct_code = resolve_qbo_ref(pur.get("AccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account(default_pay_acct, None));

        let mut lines = Vec::new();
        let mut sum_exp = Decimal::ZERO;
        let mut check_splits = Vec::new();

        if let Some(raw_lines) = pur.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let acct_detail = line.get("AccountBasedExpenseLineDetail");
                let item_detail = line.get("ItemBasedExpenseLineDetail");
                let acct_code = acct_detail
                    .and_then(|d| resolve_qbo_ref(d.get("AccountRef"), staged))
                    .or_else(|| {
                        item_detail
                            .and_then(|d| d.get("ItemRef"))
                            .and_then(|r| json_str(r, &["value"]))
                            .and_then(|id| qbo_item_expense_acct.get(id).cloned())
                    })
                    .unwrap_or_else(|| staged.resolve_or_infer_account("Operating Expense", None));
                let desc = json_str(line, &["Description"]).unwrap_or("QBO Purchase Line");
                let class = acct_detail
                    .or(item_detail)
                    .and_then(|d| d.get("ClassRef"))
                    .and_then(|c| json_str(c, &["name", "value"]));
                let dims = class.map(|c| DimensionTags::new().with_class(c));
                sum_exp += amt;

                let is_debit_leg = if is_cc_credit {
                    amt < Decimal::ZERO
                } else {
                    amt > Decimal::ZERO
                };
                let mut jl = if is_debit_leg {
                    JournalLine::debit(
                        AccountCode::new(&acct_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                } else {
                    JournalLine::credit(
                        AccountCode::new(&acct_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                };
                if let Some(ref d) = dims {
                    jl = jl.with_dimensions(d.clone());
                }
                lines.push(jl);
                if !is_cc_credit && amt > Decimal::ZERO {
                    check_splits.push(CheckSplitLine {
                        account_code: acct_code,
                        amount: amt,
                        memo: desc.to_string(),
                        dimensions: dims,
                    });
                }
            }
        }

        let total_amt = json_decimal(pur, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(sum_exp);
        if let Some(tax) = pur
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
            && sum_exp + tax == total_amt
        {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            sum_exp += tax;
            lines.push(if is_cc_credit {
                JournalLine::credit(
                    AccountCode::new(tax_code),
                    tax,
                    options.currency,
                    format!("Tax on QBO Purchase #{doc_num}"),
                )
            } else {
                JournalLine::debit(
                    AccountCode::new(tax_code),
                    tax,
                    options.currency,
                    format!("Tax on QBO Purchase #{doc_num}"),
                )
            });
        }

        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        let pay_memo = json_str(pur, &["PrivateNote", "memo"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("QBO {payment_type} Purchase #{doc_num}"));

        // Normal purchase credits Checking/Cash/CC; CC Credit (`Credit: true`) debits CC!
        let offset_is_debit = (is_cc_credit && total_amt > Decimal::ZERO)
            || (!is_cc_credit && total_amt < Decimal::ZERO);
        lines.push(if offset_is_debit {
            JournalLine::debit(
                AccountCode::new(&pay_acct_code),
                total_amt.abs(),
                options.currency,
                pay_memo.clone(),
            )
        } else {
            JournalLine::credit(
                AccountCode::new(&pay_acct_code),
                total_amt.abs(),
                options.currency,
                pay_memo.clone(),
            )
        });
        if total_amt != sum_exp {
            staged.errors.push(format!(
                "QBO Purchase '{doc_num}': TotalAmt ({total_amt}) != line total ({sum_exp})"
            ));
        }

        let je_id = staged.unique_journal_id(&format!("QBO-PUR-{doc_num}"));

        if payment_type.eq_ignore_ascii_case("Check")
            && !is_cc_credit
            && total_amt > Decimal::ZERO
            && total_amt == sum_exp
        {
            let entity_ref = pur.get("EntityRef");
            let entity_id = entity_ref.and_then(|e| json_str(e, &["value", "Id", "id"]));
            let entity_name = entity_ref
                .and_then(|e| json_str(e, &["name", "Name"]))
                .unwrap_or("Payee");
            let payee_vendor_id = entity_id
                .and_then(|id| qbo_vend_code_by_id.get(id).map(|v| v.0.clone()))
                .or_else(|| {
                    entity_ref
                        .and_then(|e| json_str(e, &["type"]))
                        .filter(|t| t.eq_ignore_ascii_case("Vendor"))
                        .and_then(|_| entity_id.map(|id| format!("QBO-VEND-{id}")))
                });
            staged.checks.push(StagedCheck {
                check_id: staged_check_id(&pay_acct_code, &doc_num, &je_id),
                check_number: doc_num.clone(),
                bank_account_code: AccountCode::new(&pay_acct_code),
                date: posting_date,
                payee_vendor_id,
                payee_name: entity_name.to_string(),
                memo: pay_memo.clone(),
                lines: check_splits,
                total_amount: total_amt,
                journal_entry_id: je_id.clone(),
                applied_bill_ids: Vec::new(),
            });
        }

        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO {payment_type} #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 11. Deposits (DR DepositToAccountRef + optional DR CashBack, CR source accounts / Undeposited Funds)
    for (idx, dep) in json_array_variants(container, &["Deposit", "Deposits", "deposits"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(dep, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("DEP-{}", idx + 1));
        let date_str = json_str(dep, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO Deposit '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let bank_code = resolve_qbo_ref(dep.get("DepositToAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Checking", None));
        let mut lines = Vec::new();
        let mut net_cr = Decimal::ZERO;

        if let Some(raw_lines) = dep.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail = line.get("DepositLineDetail");
                let has_linked_payment = line
                    .get("LinkedTxn")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty());
                let src_code = detail
                    .and_then(|d| resolve_qbo_ref(d.get("AccountRef"), staged))
                    .unwrap_or_else(|| {
                        if has_linked_payment {
                            staged.resolve_or_infer_account("Undeposited Funds", None)
                        } else {
                            staged.resolve_or_infer_account("Other Income", None)
                        }
                    });
                let desc = json_str(line, &["Description"]).unwrap_or("QBO Deposit Line");
                net_cr += amt;
                let mut jl = if amt > Decimal::ZERO {
                    JournalLine::credit(
                        AccountCode::new(&src_code),
                        amt,
                        options.currency,
                        desc,
                    )
                } else {
                    JournalLine::debit(
                        AccountCode::new(&src_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                };
                if let Some(cls) = detail
                    .and_then(|d| d.get("ClassRef"))
                    .and_then(|c| json_str(c, &["name", "value"]))
                {
                    jl = jl.with_dimensions(DimensionTags::new().with_class(cls));
                }
                lines.push(jl);
            }
        }

        if let Some(cb) = dep.get("CashBack")
            && let Some(cb_amt) = json_decimal(cb, &["Amount", "amount"])
                .map(|d| d.round_dp(2))
                .filter(|d| *d > Decimal::ZERO)
        {
            let cb_code = resolve_qbo_ref(cb.get("AccountRef"), staged)
                .unwrap_or_else(|| staged.resolve_or_infer_account("Cash", None));
            let cb_memo = json_str(cb, &["Memo"]).unwrap_or("Deposit Cash Back");
            net_cr -= cb_amt;
            lines.push(JournalLine::debit(
                AccountCode::new(cb_code),
                cb_amt,
                options.currency,
                cb_memo,
            ));
        }

        let total_amt = json_decimal(dep, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(net_cr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.insert(
            0,
            if total_amt >= Decimal::ZERO {
                JournalLine::debit(
                    AccountCode::new(&bank_code),
                    total_amt,
                    options.currency,
                    format!("QBO Deposit #{doc_num}"),
                )
            } else {
                JournalLine::credit(
                    AccountCode::new(&bank_code),
                    total_amt.abs(),
                    options.currency,
                    format!("QBO Deposit #{doc_num}"),
                )
            },
        );
        if total_amt != net_cr {
            staged.errors.push(format!(
                "QBO Deposit '{doc_num}': TotalAmt ({total_amt}) != deposit lines minus cash back ({net_cr})"
            ));
        }

        let je_id = staged.unique_journal_id(&format!("QBO-DEP-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO Deposit #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 12. SalesReceipts (DR DepositToAccountRef / Undeposited Funds + DR Discounts, CR Revenue + Tax)
    for (idx, sr) in
        json_array_variants(container, &["SalesReceipt", "SalesReceipts", "sales_receipts"])
            .into_iter()
            .enumerate()
    {
        let doc_num = json_str(sr, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("SR-{}", idx + 1));
        let date_str = json_str(sr, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO SalesReceipt '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let deposit_code = resolve_qbo_ref(sr.get("DepositToAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Undeposited Funds", None));
        let mut lines = Vec::new();
        let mut net_cr = Decimal::ZERO;

        if let Some(raw_lines) = sr.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail_type = json_str(line, &["DetailType"]).unwrap_or("");
                let desc = json_str(line, &["Description"]).unwrap_or("QBO SalesReceipt Line");
                if detail_type.eq_ignore_ascii_case("DiscountLineDetail")
                    || line.get("DiscountLineDetail").is_some()
                {
                    let disc_code = line
                        .get("DiscountLineDetail")
                        .and_then(|d| resolve_qbo_ref(d.get("DiscountAccountRef"), staged))
                        .unwrap_or_else(|| {
                            staged.resolve_or_infer_account("Sales Discounts", None)
                        });
                    let disc_amt = amt.abs();
                    if amt > Decimal::ZERO {
                        net_cr -= disc_amt;
                        lines.push(JournalLine::debit(
                            AccountCode::new(disc_code),
                            disc_amt,
                            options.currency,
                            desc,
                        ));
                    } else {
                        net_cr += disc_amt;
                        lines.push(JournalLine::credit(
                            AccountCode::new(disc_code),
                            disc_amt,
                            options.currency,
                            desc,
                        ));
                    }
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
                net_cr += amt;
                lines.push(if amt > Decimal::ZERO {
                    JournalLine::credit(AccountCode::new(rev_code), amt, options.currency, desc)
                } else {
                    JournalLine::debit(
                        AccountCode::new(rev_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                });
            }
        }

        if let Some(tax) = sr
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
        {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            net_cr += tax;
            lines.push(JournalLine::credit(
                AccountCode::new(tax_code),
                tax,
                options.currency,
                format!("Sales tax on QBO SalesReceipt #{doc_num}"),
            ));
        }

        let total_amt = json_decimal(sr, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(net_cr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.insert(
            0,
            JournalLine::debit(
                AccountCode::new(&deposit_code),
                total_amt,
                options.currency,
                format!("QBO SalesReceipt #{doc_num}"),
            ),
        );
        if total_amt != net_cr {
            staged.errors.push(format!(
                "QBO SalesReceipt '{doc_num}': TotalAmt ({total_amt}) != line+tax-discount credits ({net_cr})"
            ));
        }

        let je_id = staged.unique_journal_id(&format!("QBO-SR-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO SalesReceipt #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 13. CreditMemos (DR Revenue + DR Sales Tax, CR Accounts Receivable + CR Discounts)
    for (idx, cm) in json_array_variants(container, &["CreditMemo", "CreditMemos", "credit_memos"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(cm, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("CM-{}", idx + 1));
        let date_str = json_str(cm, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO CreditMemo '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let ar_code = resolve_qbo_ref(cm.get("ARAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Accounts Receivable", None));
        let mut lines = Vec::new();
        let mut net_dr = Decimal::ZERO;

        if let Some(raw_lines) = cm.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail_type = json_str(line, &["DetailType"]).unwrap_or("");
                let desc = json_str(line, &["Description"]).unwrap_or("QBO CreditMemo Line");
                if detail_type.eq_ignore_ascii_case("DiscountLineDetail")
                    || line.get("DiscountLineDetail").is_some()
                {
                    let disc_code = line
                        .get("DiscountLineDetail")
                        .and_then(|d| resolve_qbo_ref(d.get("DiscountAccountRef"), staged))
                        .unwrap_or_else(|| {
                            staged.resolve_or_infer_account("Sales Discounts", None)
                        });
                    let disc_amt = amt.abs();
                    net_dr -= disc_amt;
                    lines.push(JournalLine::credit(
                        AccountCode::new(disc_code),
                        disc_amt,
                        options.currency,
                        desc,
                    ));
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
                net_dr += amt;
                lines.push(if amt > Decimal::ZERO {
                    JournalLine::debit(AccountCode::new(rev_code), amt, options.currency, desc)
                } else {
                    JournalLine::credit(
                        AccountCode::new(rev_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                });
            }
        }

        if let Some(tax) = cm
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
        {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            net_dr += tax;
            lines.push(JournalLine::debit(
                AccountCode::new(tax_code),
                tax,
                options.currency,
                format!("Sales tax credit on QBO CreditMemo #{doc_num}"),
            ));
        }

        let total_amt = json_decimal(cm, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(net_dr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.push(JournalLine::credit(
            AccountCode::new(&ar_code),
            total_amt,
            options.currency,
            format!("QBO CreditMemo #{doc_num}"),
        ));
        if total_amt != net_dr {
            staged.errors.push(format!(
                "QBO CreditMemo '{doc_num}': TotalAmt ({total_amt}) != line+tax-discount debits ({net_dr})"
            ));
        }

        let je_id = staged.unique_journal_id(&format!("QBO-CM-{doc_num}"));
        if total_amt > Decimal::ZERO && total_amt == net_dr {
            let cust_ref_id = cm
                .get("CustomerRef")
                .and_then(|c| json_str(c, &["value", "Id", "id"]));
            let cust_ref_name = cm
                .get("CustomerRef")
                .and_then(|c| json_str(c, &["name", "Name"]))
                .unwrap_or("Customer");
            let cust_id = cust_ref_id
                .and_then(|id| qbo_cust_code_by_id.get(id).map(|c| c.0.clone()))
                .unwrap_or_else(|| slug_id("CUST", cust_ref_name));
            staged.credit_notes.push(StagedCreditNote {
                is_ar: true,
                credit_note_id: format!("CM-{doc_num}"),
                counterparty_id: cust_id,
                counterparty_name: cust_ref_name.to_string(),
                date: posting_date,
                control_account: AccountCode::new(&ar_code),
                amount: total_amt,
                journal_entry_id: je_id.clone(),
            });
        }

        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO CreditMemo #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 14. VendorCredits (DR Accounts Payable, CR Expense/Item)
    for (idx, vc) in
        json_array_variants(container, &["VendorCredit", "VendorCredits", "vendor_credits"])
            .into_iter()
            .enumerate()
    {
        let doc_num = json_str(vc, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("VC-{}", idx + 1));
        let date_str = json_str(vc, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO VendorCredit '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let ap_code = resolve_qbo_ref(vc.get("APAccountRef"), staged)
            .unwrap_or_else(|| staged.resolve_or_infer_account("Accounts Payable", None));
        let mut lines = Vec::new();
        let mut sum_cr = Decimal::ZERO;

        if let Some(raw_lines) = vc.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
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
                let desc = json_str(line, &["Description"]).unwrap_or("QBO VendorCredit Line");
                sum_cr += amt;
                lines.push(if amt > Decimal::ZERO {
                    JournalLine::credit(AccountCode::new(acct_code), amt, options.currency, desc)
                } else {
                    JournalLine::debit(
                        AccountCode::new(acct_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                });
            }
        }

        let total_amt = json_decimal(vc, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(sum_cr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.insert(
            0,
            JournalLine::debit(
                AccountCode::new(&ap_code),
                total_amt,
                options.currency,
                format!("QBO VendorCredit #{doc_num}"),
            ),
        );
        if total_amt != sum_cr {
            staged.errors.push(format!(
                "QBO VendorCredit '{doc_num}': TotalAmt ({total_amt}) != line credits ({sum_cr})"
            ));
        }

        let je_id = staged.unique_journal_id(&format!("QBO-VC-{doc_num}"));
        if total_amt > Decimal::ZERO && total_amt == sum_cr {
            let vend_ref_id = vc
                .get("VendorRef")
                .and_then(|v| json_str(v, &["value", "Id", "id"]));
            let vend_ref_name = vc
                .get("VendorRef")
                .and_then(|v| json_str(v, &["name", "Name"]))
                .unwrap_or("Vendor");
            let vend_id = vend_ref_id
                .and_then(|id| qbo_vend_code_by_id.get(id).map(|v| v.0.clone()))
                .unwrap_or_else(|| slug_id("VEND", vend_ref_name));
            staged.credit_notes.push(StagedCreditNote {
                is_ar: false,
                credit_note_id: scoped_internal_bill_id(&vend_id, &format!("VC-{doc_num}")),
                counterparty_id: vend_id,
                counterparty_name: vend_ref_name.to_string(),
                date: posting_date,
                control_account: AccountCode::new(&ap_code),
                amount: total_amt,
                journal_entry_id: je_id.clone(),
            });
        }

        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO VendorCredit #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 15. RefundReceipts (DR Revenue + DR Tax, CR DepositToAccountRef + CR Discounts)
    for (idx, rr) in json_array_variants(
        container,
        &["RefundReceipt", "RefundReceipts", "refund_receipts"],
    )
    .into_iter()
    .enumerate()
    {
        let doc_num = json_str(rr, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("RR-{}", idx + 1));
        let date_str = json_str(rr, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO RefundReceipt '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let pay_from_code = resolve_qbo_ref(rr.get("DepositToAccountRef"), staged)
            .or_else(|| resolve_qbo_ref(rr.get("AccountRef"), staged))
            .unwrap_or_else(|| staged.resolve_or_infer_account("Checking", None));
        let mut lines = Vec::new();
        let mut net_dr = Decimal::ZERO;

        if let Some(raw_lines) = rr.get("Line").and_then(Value::as_array) {
            for line in expand_qbo_lines(raw_lines) {
                let Some(amt) = json_decimal(line, &["Amount", "amount"]).map(|d| d.round_dp(2))
                else {
                    continue;
                };
                if amt.is_zero() {
                    continue;
                }
                let detail_type = json_str(line, &["DetailType"]).unwrap_or("");
                let desc = json_str(line, &["Description"]).unwrap_or("QBO RefundReceipt Line");
                if detail_type.eq_ignore_ascii_case("DiscountLineDetail")
                    || line.get("DiscountLineDetail").is_some()
                {
                    let disc_code = line
                        .get("DiscountLineDetail")
                        .and_then(|d| resolve_qbo_ref(d.get("DiscountAccountRef"), staged))
                        .unwrap_or_else(|| {
                            staged.resolve_or_infer_account("Sales Discounts", None)
                        });
                    let disc_amt = amt.abs();
                    net_dr -= disc_amt;
                    lines.push(JournalLine::credit(
                        AccountCode::new(disc_code),
                        disc_amt,
                        options.currency,
                        desc,
                    ));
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
                net_dr += amt;
                lines.push(if amt > Decimal::ZERO {
                    JournalLine::debit(AccountCode::new(rev_code), amt, options.currency, desc)
                } else {
                    JournalLine::credit(
                        AccountCode::new(rev_code),
                        amt.abs(),
                        options.currency,
                        desc,
                    )
                });
            }
        }

        if let Some(tax) = rr
            .get("TxnTaxDetail")
            .and_then(|t| json_decimal(t, &["TotalTax"]))
            .map(|d| d.round_dp(2))
            .filter(|d| *d > Decimal::ZERO)
        {
            let tax_code = staged.resolve_or_infer_account("Sales Tax Payable", None);
            net_dr += tax;
            lines.push(JournalLine::debit(
                AccountCode::new(tax_code),
                tax,
                options.currency,
                format!("Sales tax refund on QBO RefundReceipt #{doc_num}"),
            ));
        }

        let total_amt = json_decimal(rr, &["TotalAmt", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(net_dr);
        if total_amt.is_zero() && lines.is_empty() {
            continue;
        }
        lines.push(JournalLine::credit(
            AccountCode::new(&pay_from_code),
            total_amt,
            options.currency,
            format!("QBO RefundReceipt #{doc_num}"),
        ));
        if total_amt != net_dr {
            staged.errors.push(format!(
                "QBO RefundReceipt '{doc_num}': TotalAmt ({total_amt}) != line+tax-discount debits ({net_dr})"
            ));
        }

        let je_id = staged.unique_journal_id(&format!("QBO-RR-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO RefundReceipt #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 16. Transfers (DR ToAccountRef, CR FromAccountRef)
    for (idx, tr) in json_array_variants(container, &["Transfer", "Transfers", "transfers"])
        .into_iter()
        .enumerate()
    {
        let doc_num = json_str(tr, &["DocNumber", "Id", "id"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("XFER-{}", idx + 1));
        let date_str = json_str(tr, &["TxnDate", "date"]).unwrap_or("");
        let posting_date = match parse_qb_date(date_str) {
            Ok(d) => d,
            Err(msg) => {
                staged.errors.push(format!(
                    "QBO Transfer '{doc_num}': invalid TxnDate '{date_str}': {msg}"
                ));
                continue;
            }
        };
        let amount = json_decimal(tr, &["Amount", "TotalAmt", "amount", "total_amt"])
            .map(|d| d.round_dp(2))
            .unwrap_or(Decimal::ZERO);
        if amount.is_zero() {
            continue;
        }
        let Some(from_code) = resolve_qbo_ref(tr.get("FromAccountRef"), staged) else {
            staged.errors.push(format!(
                "QBO Transfer '{doc_num}': missing FromAccountRef"
            ));
            continue;
        };
        let Some(to_code) = resolve_qbo_ref(tr.get("ToAccountRef"), staged) else {
            staged.errors.push(format!(
                "QBO Transfer '{doc_num}': missing ToAccountRef"
            ));
            continue;
        };
        let memo = json_str(tr, &["PrivateNote", "memo"])
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("QBO Transfer #{doc_num} ({from_code} -> {to_code})"));
        let abs_amt = amount.abs();
        let lines = if amount > Decimal::ZERO {
            vec![
                JournalLine::debit(AccountCode::new(&to_code), abs_amt, options.currency, memo.clone()),
                JournalLine::credit(AccountCode::new(&from_code), abs_amt, options.currency, memo),
            ]
        } else {
            vec![
                JournalLine::debit(AccountCode::new(&from_code), abs_amt, options.currency, memo.clone()),
                JournalLine::credit(AccountCode::new(&to_code), abs_amt, options.currency, memo),
            ]
        };

        let je_id = staged.unique_journal_id(&format!("QBO-XFER-{doc_num}"));
        staged.journals.push(JournalEntry {
            id: je_id,
            company: options.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: format!("QBO Transfer #{doc_num}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: options.actor_id.clone(),
        });
    }

    // 17. Optional embedded TrialBalance expectations for tie-out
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

    // 18. Emit explicit warnings for ANY unrecognized or unsupported QBO entity type (zero silent drops!).
    if let Some(map) = container.as_object() {
        const KNOWN_QBO_KEYS: &[&str] = &[
            "account",
            "accounts",
            "customer",
            "customers",
            "vendor",
            "vendors",
            "item",
            "items",
            "journalentry",
            "journalentries",
            "journal_entries",
            "invoice",
            "invoices",
            "bill",
            "bills",
            "payment",
            "payments",
            "billpayment",
            "billpayments",
            "bill_payments",
            "purchase",
            "purchases",
            "deposit",
            "deposits",
            "salesreceipt",
            "salesreceipts",
            "sales_receipts",
            "creditmemo",
            "creditmemos",
            "credit_memos",
            "vendorcredit",
            "vendorcredits",
            "vendor_credits",
            "refundreceipt",
            "refundreceipts",
            "refund_receipts",
            "transfer",
            "transfers",
            "trialbalance",
            "trial_balance",
            // Standard QBO API envelope / non-posting reference metadata
            "time",
            "startposition",
            "maxresults",
            "totalcount",
            "queryresponse",
            "companyinfo",
            "preferences",
            "class",
            "classes",
            "department",
            "departments",
            "term",
            "terms",
            "paymentmethod",
            "paymentmethods",
            "taxcode",
            "taxcodes",
            "taxrate",
            "taxrates",
            "taxagency",
            "meta",
            "metadata",
        ];
        for (key, val) in map {
            let norm = key.trim().to_ascii_lowercase();
            if KNOWN_QBO_KEYS.contains(&norm.as_str()) {
                continue;
            }
            let count = match val {
                Value::Array(arr) => arr.len(),
                Value::Object(_) => 1,
                Value::Null => 0,
                _ => 1,
            };
            if count > 0 {
                staged.warnings.push(format!(
                    "QBO JSON contains unsupported/unrecognized entity type '{key}' ({count} record(s)); skipped — review manually if posting impact is expected"
                ));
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

fn text_contains_doc_token(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.len() < 2 {
        return false;
    }
    let hay_lower = haystack.to_ascii_lowercase();
    let ned_lower = needle.to_ascii_lowercase();
    hay_lower.match_indices(&ned_lower).any(|(start, _)| {
        let before_ok = start == 0
            || !hay_lower[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        let after = start + ned_lower.len();
        let after_ok = after == hay_lower.len()
            || !hay_lower[after..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        before_ok && after_ok
    })
}

fn extract_explicit_doc_refs(memo: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = memo.as_bytes();
    let upper = memo.to_ascii_uppercase();
    let prefixes = ["INVOICE", "INV", "BILL"];
    let mut i = 0usize;
    while i < bytes.len() {
        let boundary_before = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if boundary_before {
            let mut matched = false;
            for pref in prefixes {
                if upper[i..].starts_with(pref) {
                    let after_pref = i + pref.len();
                    if after_pref < bytes.len() {
                        let sep = bytes[after_pref];
                        if sep == b'-' || sep == b'#' || sep == b' ' {
                            let mut j = after_pref;
                            while j < bytes.len()
                                && (bytes[j] == b'-' || bytes[j] == b'#' || bytes[j] == b' ')
                            {
                                j += 1;
                            }
                            let start_tok = j;
                            while j < bytes.len()
                                && (bytes[j].is_ascii_alphanumeric()
                                    || bytes[j] == b'-'
                                    || bytes[j] == b'_')
                            {
                                j += 1;
                            }
                            if j > start_tok
                                && bytes[start_tok..j].iter().any(|b| b.is_ascii_digit())
                            {
                                found.push(memo[i..j].trim().to_string());
                                i = j;
                                matched = true;
                                break;
                            }
                        }
                    }
                }
            }
            if matched {
                continue;
            }
        }
        i += 1;
    }
    found
}

fn resolve_pending_iif_payments(staged: &mut StagedMigration) {
    if staged.pending_payments.is_empty() {
        return;
    }
    let mut pending = std::mem::take(&mut staged.pending_payments);
    pending.sort_by(|a, b| (a.date, &a.settlement_id).cmp(&(b.date, &b.settlement_id)));

    struct OpenDoc {
        source_id: String,
        display_id: String,
        counterparty_id: String,
        counterparty_name: String,
        date: NaiveDate,
        remaining: Decimal,
        booking_fx_rate: Decimal,
    }

    let mut open_invoices: Vec<OpenDoc> = staged
        .invoices
        .iter()
        .filter_map(|inv| {
            let sid = inv.source_id.clone()?;
            Some(OpenDoc {
                source_id: sid,
                display_id: inv.invoice_id.clone(),
                counterparty_id: inv.customer_id.clone(),
                counterparty_name: inv.customer_name.clone(),
                date: inv.date,
                remaining: inv.grand_total.round_dp(2),
                booking_fx_rate: Decimal::ONE,
            })
        })
        .collect();
    open_invoices.sort_by(|a, b| (a.date, &a.display_id).cmp(&(b.date, &b.display_id)));

    let mut open_bills: Vec<OpenDoc> = staged
        .bills
        .iter()
        .filter_map(|bill| {
            let sid = bill.source_id.clone()?;
            Some(OpenDoc {
                source_id: sid,
                display_id: bill.bill_id.clone(),
                counterparty_id: bill.vendor_id.clone(),
                counterparty_name: bill.vendor_name.clone(),
                date: bill.date,
                remaining: bill.amount.round_dp(2),
                booking_fx_rate: bill.booking_fx_rate,
            })
        })
        .collect();
    open_bills.sort_by(|a, b| (a.date, &a.display_id).cmp(&(b.date, &b.display_id)));

    for pay in pending {
        let docs = if pay.is_ar {
            &mut open_invoices
        } else {
            &mut open_bills
        };
        let label = if pay.is_ar {
            "customer payment"
        } else {
            "vendor bill payment"
        };
        let amount = pay.amount.round_dp(2);
        let search_text = format!("{} {}", pay.doc_num, pay.memo);

        let same_party = |d: &OpenDoc| {
            (!pay.counterparty_id.is_empty() && d.counterparty_id == pay.counterparty_id)
                || (!pay.counterparty_name.is_empty()
                    && d.counterparty_name.eq_ignore_ascii_case(&pay.counterparty_name))
        };

        let has_party = !pay.counterparty_id.is_empty() || !pay.counterparty_name.is_empty();

        // 1. Explicit document reference in memo or doc_num. Never match another party's open
        //    document when the payment identifies a customer or vendor; reject conflicting memos.
        let ref_idxs: Vec<usize> = docs
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                d.remaining > Decimal::ZERO
                    && (!has_party || same_party(d))
                    && (text_contains_doc_token(&search_text, &d.display_id)
                        || text_contains_doc_token(&search_text, &d.source_id))
            })
            .map(|(i, _)| i)
            .collect();
        if has_party && ref_idxs.is_empty() {
            if let Some(other) = docs.iter().find(|d| {
                d.remaining > Decimal::ZERO
                    && !same_party(d)
                    && (text_contains_doc_token(&search_text, &d.display_id)
                        || text_contains_doc_token(&search_text, &d.source_id))
            }) {
                staged.errors.push(format!(
                    "Conflicting payer/document identity on IIF {label} '{}' ({} on {} for '{}'): memo references '{}' which belongs to '{}'",
                    pay.settlement_id,
                    amount,
                    pay.date,
                    pay.counterparty_name,
                    other.display_id,
                    other.counterparty_name
                ));
                continue;
            }
        }

        let selected: Option<Vec<usize>> = if !ref_idxs.is_empty() {
            if let Some(&future_idx) = ref_idxs.iter().find(|&&i| docs[i].date > pay.date) {
                staged.errors.push(format!(
                    "IIF {label} '{}' on {} predates referenced document '{}' ({}); record pre-invoice advances as a customer deposit / vendor prepayment or correct the dates before import",
                    pay.settlement_id, pay.date, docs[future_idx].display_id, docs[future_idx].date
                ));
                continue;
            }
            let total_avail: Decimal = ref_idxs.iter().map(|&i| docs[i].remaining).sum();
            if total_avail >= amount {
                Some(ref_idxs)
            } else {
                None
            }
        } else {
            let unknown_refs = extract_explicit_doc_refs(&pay.memo);
            if !unknown_refs.is_empty() {
                staged.errors.push(format!(
                    "Unmatched document reference(s) [{}] on IIF {label} '{}' ({} on {} for '{}'): refusing to match an unrelated open document by amount",
                    unknown_refs.join(", "),
                    pay.settlement_id,
                    amount,
                    pay.date,
                    pay.counterparty_name
                ));
                continue;
            }
            // 2. Same counterparty open documents on or before payment date (never auto-match future docs).
            let party_idxs: Vec<usize> = docs
                .iter()
                .enumerate()
                .filter(|(_, d)| d.remaining > Decimal::ZERO && same_party(d) && d.date <= pay.date)
                .map(|(i, _)| i)
                .collect();
            let exact_matches: Vec<usize> = party_idxs
                .iter()
                .copied()
                .filter(|&i| docs[i].remaining == amount)
                .collect();
            let party_total: Decimal = party_idxs.iter().map(|&i| docs[i].remaining).sum();
            if exact_matches.len() == 1 {
                Some(exact_matches)
            } else if party_idxs.len() == 1 && docs[party_idxs[0]].remaining >= amount {
                Some(party_idxs)
            } else if !party_idxs.is_empty() && party_total == amount {
                Some(party_idxs)
            } else {
                None
            }
        };

        let Some(target_idxs) = selected else {
            staged.errors.push(format!(
                "Ambiguous or unmatched IIF {label} '{}' ({} on {} for '{}'): could not unambiguously match open subledger document(s); reference the invoice/bill number in MEMO",
                pay.settlement_id, amount, pay.date, pay.counterparty_name
            ));
            continue;
        };

        let mut remaining_to_apply = amount;
        let multi = target_idxs.len() > 1;
        let mut applied_bill_ids = Vec::new();
        for (split_idx, doc_idx) in target_idxs.into_iter().enumerate() {
            if remaining_to_apply <= Decimal::ZERO {
                break;
            }
            let doc = &mut docs[doc_idx];
            let apply = remaining_to_apply.min(doc.remaining).round_dp(2);
            if apply <= Decimal::ZERO {
                continue;
            }
            doc.remaining -= apply;
            remaining_to_apply -= apply;
            let settlement_id = if multi {
                format!("{}-{}", pay.settlement_id, split_idx + 1)
            } else {
                pay.settlement_id.clone()
            };
            if pay.is_ar {
                staged.invoice_payments.push(StagedInvoicePayment {
                    settlement_id,
                    target_source_invoice_id: doc.source_id.clone(),
                    date: pay.date,
                    amount: apply,
                    journal_entry_id: pay.journal_entry_id.clone(),
                });
            } else {
                applied_bill_ids.push(doc.source_id.clone());
                let booked_fn = (apply * doc.booking_fx_rate).round_dp(2);
                let cash_fn = if !pay.amount.is_zero() && apply == pay.amount.round_dp(2) {
                    pay.functional_amount.round_dp(2)
                } else {
                    (apply * pay.fx_rate).round_dp(2)
                };
                staged.bill_payments.push(StagedBillPayment {
                    settlement_id,
                    target_source_bill_id: doc.source_id.clone(),
                    date: pay.date,
                    currency: pay.currency,
                    settlement_fx_rate: pay.fx_rate,
                    amount: apply,
                    booked_functional_amount: booked_fn,
                    cash_functional_amount: cash_fn,
                    journal_entry_id: pay.journal_entry_id.clone(),
                });
            }
        }
        if !applied_bill_ids.is_empty() {
            for chk in &mut staged.checks {
                if chk.journal_entry_id == pay.journal_entry_id {
                    chk.applied_bill_ids.extend(applied_bill_ids.clone());
                }
            }
        }
    }
}

fn journal_financial_fingerprint(
    je: &JournalEntry,
) -> (
    NaiveDate,
    String,
    Vec<(String, Decimal, Decimal, Decimal, Decimal, Option<String>, Option<String>, String)>,
) {
    let mut lines: Vec<(
        String,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        Option<String>,
        Option<String>,
        String,
    )> = je
        .lines
        .iter()
        .map(|l| {
            let dim = l
                .dimensions
                .as_ref()
                .and_then(|d| d.enterprise.clone().or_else(|| d.class.clone()));
            let payee = l
                .dimensions
                .as_ref()
                .and_then(|d| d.custom.get("payee"))
                .map(|p| p.trim().to_ascii_lowercase())
                .filter(|p| !p.is_empty());
            (
                l.account.as_str().to_string(),
                l.debit.round_dp(2),
                l.credit.round_dp(2),
                l.functional_debit.round_dp(2),
                l.functional_credit.round_dp(2),
                dim,
                payee,
                l.memo.trim().to_string(),
            )
        })
        .collect();
    lines.sort();
    (je.posting_date, je.reference.trim().to_string(), lines)
}

type StockLayerFingerprint = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    NaiveDate,
    Decimal,
    Decimal,
    Decimal,
);

fn stock_layer_fingerprint(payload: &StockEventPayload) -> Option<(String, StockLayerFingerprint)> {
    let delta = payload.layer_deltas.first()?;
    Some((
        delta.layer_id.clone(),
        (
            delta.stock_key.part_id.as_str().to_string(),
            delta.stock_key.plant.as_str().to_string(),
            delta.stock_key.storage_location.as_str().to_string(),
            delta.stock_key.lot_id.as_ref().map(|l| l.as_str().to_string()),
            delta.stock_key.serial_no.as_ref().map(|s| s.as_str().to_string()),
            payload.posting_date,
            delta.qty_delta.round_dp(6).normalize(),
            delta.unit_cost.round_dp(6).normalize(),
            delta.value_delta.round_dp(2),
        ),
    ))
}

fn infer_business_profile_from_accounts(accounts: &[StagedAccount]) -> BusinessProfile {
    let mut ag_hits = 0usize;
    for acct in accounts {
        let low = acct.name.to_ascii_lowercase();
        if low.contains("schedule f")
            || low.contains("grain sales")
            || low.contains("crop inputs")
            || low.contains("livestock")
            || low.contains("custom hire")
            || low.contains("ag checking")
            || low.contains("ag loc")
            || low.contains("farm ")
            || low.ends_with(" farm")
            || low.contains("seed &")
            || low.contains("fertilizer")
            || low.contains("herbicides")
            || low.contains("chemicals")
            || low.contains("tractor")
            || low.contains("combine")
            || low.contains("elevator")
        {
            ag_hits += 1;
        }
    }
    if ag_hits >= 2 {
        BusinessProfile::AgFarm
    } else {
        BusinessProfile::SmbGeneral
    }
}

fn finalize_and_maybe_commit(
    mut staged: StagedMigration,
    db: &TenantDb,
    options: &QuickBooksImportOptions,
) -> ErpResult<MigrationTieOutReport> {
    // Only treat a Trial Balance CSV as an opening journal when no detailed transaction journals
    // (GL CSV, IIF, or QBO JSON) are present; otherwise keep it strictly as the tie-out control.
    if staged.journals.is_empty()
        && let Some(tb_je) = staged.tb_opening_journal.take()
    {
        staged.journals.push(tb_je);
    }

    resolve_pending_iif_payments(&mut staged);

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

    // Load existing journals first so overlapping imports with renumbered TRNSIDs are deduplicated,
    // modified re-imports fail closed, and supplied source Trial Balances verify the resulting ledger.
    let existing_journals: BTreeMap<String, JournalEntry> = db
        .query(&EventFilter {
            company: Some(options.company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            serde_json::from_value::<JournalEntry>(ev.payload)
                .ok()
                .map(|je| (ev.aggregate_id, je))
        })
        .collect();

    let mut tied_out_to_source = true;
    let mut exact_id_matches: BTreeSet<String> = BTreeSet::new();
    let mut already_imported_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut skipped_duplicate_je_ids: BTreeSet<String> = BTreeSet::new();

    for je in &staged.journals {
        if let Some(existing) = existing_journals.get(&je.id) {
            exact_id_matches.insert(je.id.clone());
            if journal_financial_fingerprint(existing) != journal_financial_fingerprint(je) {
                tied_out_to_source = false;
                staged.errors.push(format!(
                    "Re-import conflict: journal '{}' already exists in company '{}' with different date, document reference, payee/memo, accounts, or amounts; refusing silent skip",
                    je.id, options.company
                ));
            } else {
                already_imported_je_ids.insert(je.id.clone());
            }
        }
    }

    let mut remaining_existing_by_fp: BTreeMap<_, Vec<String>> = BTreeMap::new();
    for (eid, eje) in &existing_journals {
        if !exact_id_matches.contains(eid) {
            remaining_existing_by_fp
                .entry(journal_financial_fingerprint(eje))
                .or_default()
                .push(eid.clone());
        }
    }
    for je in &staged.journals {
        if exact_id_matches.contains(&je.id) {
            continue;
        }
        let fp = journal_financial_fingerprint(je);
        if let Some(matches) = remaining_existing_by_fp.get_mut(&fp)
            && !matches.is_empty()
        {
            let matched_id = matches.remove(0);
            already_imported_je_ids.insert(je.id.clone());
            skipped_duplicate_je_ids.insert(je.id.clone());
            staged.warnings.push(format!(
                "Skipped overlapping journal '{}' (matches existing journal '{}' by posting date, reference, memo, accounts, and amounts)",
                je.id, matched_id
            ));
        }
    }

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
    let mut total_net_debits = Decimal::ZERO;
    let mut total_net_credits = Decimal::ZERO;
    for (dr, cr) in per_account.values() {
        let net = (*dr - *cr).round_dp(2);
        if net > Decimal::ZERO {
            total_net_debits += net;
        } else if net < Decimal::ZERO {
            total_net_credits += -net;
        }
    }

    let has_source_tb_early = !staged.source_account_nets.is_empty()
        || staged.source_tb_debits.is_some()
        || staged.source_tb_credits.is_some();
    let retained_earnings_code = acct_meta
        .values()
        .find(|a| a.role.as_deref() == Some("retained_earnings"))
        .map(|a| a.code.clone())
        .unwrap_or_else(|| accounts::RETAINED_EARNINGS.to_string());
    let is_pnl_account = |code: &str| match acct_meta.get(code) {
        Some(a) => matches!(a.account_type, AccountType::Revenue | AccountType::Expense),
        None => code.starts_with(['4', '5', '6', '7', '8', '9']),
    };
    let mut source_check_journals: Vec<&JournalEntry> = Vec::new();
    for je in existing_journals.values() {
        source_check_journals.push(je);
    }
    for je in &staged.journals {
        if !already_imported_je_ids.contains(&je.id) {
            source_check_journals.push(je);
        }
    }
    let effective_as_of = if source_check_journals
        .iter()
        .all(|j| j.posting_date > options.as_of_date)
    {
        source_check_journals
            .iter()
            .map(|j| j.posting_date)
            .max()
            .unwrap_or(options.as_of_date)
    } else {
        options.as_of_date
    };
    let fy_start = NaiveDate::from_ymd_opt(effective_as_of.year(), 1, 1)
        .unwrap_or(effective_as_of);

    let mut rolled_per_account: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    let mut rolled_total_debits = Decimal::ZERO;
    let mut rolled_total_credits = Decimal::ZERO;
    if has_source_tb_early {
        for je in &source_check_journals {
            if je.posting_date > effective_as_of {
                continue;
            }
            for line in &je.lines {
                rolled_total_debits += line.functional_debit;
                rolled_total_credits += line.functional_credit;
                let target_code = if je.posting_date < fy_start && is_pnl_account(line.account.as_str()) {
                    retained_earnings_code.clone()
                } else {
                    line.account.as_str().to_string()
                };
                let entry = rolled_per_account
                    .entry(target_code)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                entry.0 += line.functional_debit;
                entry.1 += line.functional_credit;
            }
        }
    }
    let mut rolled_net_debits = Decimal::ZERO;
    let mut rolled_net_credits = Decimal::ZERO;
    for (dr, cr) in rolled_per_account.values() {
        let net = (*dr - *cr).round_dp(2);
        if net > Decimal::ZERO {
            rolled_net_debits += net;
        } else if net < Decimal::ZERO {
            rolled_net_credits += -net;
        }
    }

    let tb_per_account = if has_source_tb_early {
        &rolled_per_account
    } else {
        &per_account
    };
    let tb_gross_dr = if has_source_tb_early {
        rolled_total_debits
    } else {
        total_debits
    };
    let tb_gross_cr = if has_source_tb_early {
        rolled_total_credits
    } else {
        total_credits
    };
    let tb_net_dr = if has_source_tb_early {
        rolled_net_debits
    } else {
        total_net_debits
    };
    let tb_net_cr = if has_source_tb_early {
        rolled_net_credits
    } else {
        total_net_credits
    };

    if let Some(exp_dr) = staged.source_tb_debits
        && exp_dr != tb_gross_dr.round_dp(2)
        && exp_dr != tb_net_dr.round_dp(2)
    {
        tied_out_to_source = false;
        staged.errors.push(format!(
            "Trial Balance total debits (gross {tb_gross_dr}, net {tb_net_dr}) do not match source Trial Balance debits ({exp_dr})"
        ));
    }
    if let Some(exp_cr) = staged.source_tb_credits
        && exp_cr != tb_gross_cr.round_dp(2)
        && exp_cr != tb_net_cr.round_dp(2)
    {
        tied_out_to_source = false;
        staged.errors.push(format!(
            "Trial Balance total credits (gross {tb_gross_cr}, net {tb_net_cr}) do not match source Trial Balance credits ({exp_cr})"
        ));
    }

    // Verify staged AR/AP subledgers tie out to GL control accounts before committing.
    let is_ar_code = |code: &str| {
        code == accounts::ACCOUNTS_RECEIVABLE
            || acct_meta
                .get(code)
                .is_some_and(|a| a.role.as_deref() == Some("receivable"))
    };
    let is_ap_code = |code: &str| {
        code == accounts::ACCOUNTS_PAYABLE
            || acct_meta
                .get(code)
                .is_some_and(|a| a.role.as_deref() == Some("payable"))
    };
    let gl_ar_net: Decimal = per_account
        .iter()
        .filter(|(code, _)| is_ar_code(code))
        .map(|(_, (dr, cr))| *dr - *cr)
        .sum::<Decimal>()
        .round_dp(2);
    let gl_ap_net: Decimal = per_account
        .iter()
        .filter(|(code, _)| is_ap_code(code))
        .map(|(_, (dr, cr))| *cr - *dr)
        .sum::<Decimal>()
        .round_dp(2);

    let has_ar_docs = !staged.invoices.is_empty()
        || !staged.invoice_payments.is_empty()
        || staged.credit_notes.iter().any(|c| c.is_ar);
    let is_tb_opening_only = !staged.journals.is_empty()
        && staged
            .journals
            .iter()
            .all(|j| j.id.starts_with("QB-CSV-TB-") || j.id.starts_with("QB-TB-"));
    if has_ar_docs {
        let ar_invoiced: Decimal = staged.invoices.iter().map(|i| i.grand_total).sum();
        let ar_credits: Decimal = staged
            .credit_notes
            .iter()
            .filter(|c| c.is_ar)
            .map(|c| c.amount)
            .sum();
        let ar_paid: Decimal = staged.invoice_payments.iter().map(|p| p.amount).sum();
        let staged_ar_open = (ar_invoiced - ar_credits - ar_paid).round_dp(2);
        if staged_ar_open != gl_ar_net {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "AR subledger open balance ({staged_ar_open}) does not tie out to GL Accounts Receivable ({gl_ar_net})"
            ));
        }
    } else if !gl_ar_net.is_zero() && !is_tb_opening_only {
        tied_out_to_source = false;
        let ar_refs: Vec<String> = staged
            .journals
            .iter()
            .filter(|j| j.lines.iter().any(|l| is_ar_code(l.account.as_str())))
            .map(|j| j.id.clone())
            .take(5)
            .collect();
        staged.errors.push(format!(
            "GL Accounts Receivable carries an open balance ({gl_ar_net}) without hydrated AR invoice/credit documents (journals: {}); supply invoice transaction types or customer detail so open receivables reconcile",
            ar_refs.join(", ")
        ));
    }

    let has_ap_docs = !staged.bills.is_empty()
        || !staged.bill_payments.is_empty()
        || staged.credit_notes.iter().any(|c| !c.is_ar);
    if has_ap_docs {
        let ap_billed: Decimal = staged.bills.iter().map(|b| b.functional_amount).sum();
        let ap_credits: Decimal = staged
            .credit_notes
            .iter()
            .filter(|c| !c.is_ar)
            .map(|c| c.amount)
            .sum();
        let ap_paid: Decimal = staged
            .bill_payments
            .iter()
            .map(|p| p.booked_functional_amount)
            .sum();
        let staged_ap_open = (ap_billed - ap_credits - ap_paid).round_dp(2);
        if staged_ap_open != gl_ap_net {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "AP subledger open balance ({staged_ap_open}) does not tie out to GL Accounts Payable ({gl_ap_net})"
            ));
        }
    } else if !gl_ap_net.is_zero() && !is_tb_opening_only {
        tied_out_to_source = false;
        let ap_refs: Vec<String> = staged
            .journals
            .iter()
            .filter(|j| j.lines.iter().any(|l| is_ap_code(l.account.as_str())))
            .map(|j| j.id.clone())
            .take(5)
            .collect();
        staged.errors.push(format!(
            "GL Accounts Payable carries an open balance ({gl_ap_net}) without hydrated AP bill/credit documents (journals: {}); supply bill transaction types or vendor detail so open payables reconcile",
            ap_refs.join(", ")
        ));
    }

    // Refuse hydrating a second bill, invoice, or check under a journal_entry_id that is already
    // bound to a different subledger document, or silently ignoring payee/memo edits on re-import.
    let query_existing_je_docs = |agg: &str, ev_type: &str, id_key: &str, party_key: &str, memo_key: &str|
        -> ErpResult<BTreeMap<String, (String, String, String, Option<String>)>> {
        Ok(db
            .query(&EventFilter {
                company: Some(options.company.clone()),
                aggregate_type: Some(agg.to_string()),
                event_type: Some(ev_type.to_string()),
                ..Default::default()
            })?
            .into_iter()
            .filter_map(|ev| {
                let je_id = ev.payload.get("journal_entry_id")?.as_str()?.to_string();
                let doc_id = ev.payload.get(id_key)?.as_str()?.to_string();
                let party = ev
                    .payload
                    .get(party_key)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let memo = ev
                    .payload
                    .get(memo_key)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let due = ev
                    .payload
                    .get("due_date")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                Some((je_id, (doc_id, party, memo, due)))
            })
            .collect())
    };
    let existing_bill_by_je = query_existing_je_docs(
        "books_bill",
        "books.bill_recorded",
        "internal_bill_id",
        "vendor_name",
        "description",
    )?;
    for bill in &staged.bills {
        let incoming_due = bill.due_date.to_string();
        if let Some((prev_id, prev_vendor, prev_desc, prev_due)) =
            existing_bill_by_je.get(&bill.journal_entry_id)
            && (prev_id != &bill.internal_bill_id
                || prev_vendor != bill.vendor_name.trim()
                || prev_desc != bill.description.trim()
                || prev_due.as_deref().is_some_and(|d| d != incoming_due))
        {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "Re-import conflict: journal '{}' is already bound to bill '{}' (vendor '{}', due {}); refusing silent skip for '{}' (due {})",
                bill.journal_entry_id,
                prev_id,
                prev_vendor,
                prev_due.as_deref().unwrap_or("unknown"),
                bill.internal_bill_id,
                incoming_due
            ));
        }
    }
    let existing_inv_by_je = query_existing_je_docs(
        "books_invoice",
        "books.invoice_recorded",
        "invoice_id",
        "customer_name",
        "tax_note",
    )?;
    for inv in &staged.invoices {
        let incoming_due = inv.due_date.to_string();
        if let Some((prev_id, prev_cust, _, prev_due)) =
            existing_inv_by_je.get(&inv.journal_entry_id)
            && (prev_id != &inv.invoice_id
                || prev_cust != inv.customer_name.trim()
                || prev_due.as_deref().is_some_and(|d| d != incoming_due))
        {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "Re-import conflict: journal '{}' is already bound to invoice '{}' (customer '{}', due {}); refusing silent skip for '{}' (due {})",
                inv.journal_entry_id,
                prev_id,
                prev_cust,
                prev_due.as_deref().unwrap_or("unknown"),
                inv.invoice_id,
                incoming_due
            ));
        }
    }
    let existing_check_by_je = query_existing_je_docs(
        "books_check",
        "books.check_written",
        "check_id",
        "payee_name",
        "memo",
    )?;
    let mut seen_batch_check_id: BTreeMap<String, String> = BTreeMap::new();
    let existing_check_by_id: BTreeMap<String, String> = db
        .query(&EventFilter {
            company: Some(options.company.clone()),
            aggregate_type: Some("books_check".to_string()),
            event_type: Some("books.check_written".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            let cid = ev.payload.get("check_id")?.as_str()?.to_string();
            let je = ev.payload.get("journal_entry_id")?.as_str()?.to_string();
            Some((cid, je))
        })
        .collect();
    for chk in &staged.checks {
        if skipped_duplicate_je_ids.contains(&chk.journal_entry_id) {
            continue;
        }
        if let Some((prev_id, prev_payee, prev_memo, _)) =
            existing_check_by_je.get(&chk.journal_entry_id)
            && (prev_id != &chk.check_id
                || prev_payee != chk.payee_name.trim()
                || prev_memo != chk.memo.trim())
        {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "Re-import conflict: journal '{}' is already bound to check '{}' (payee '{}'); refusing silent skip for '{}'",
                chk.journal_entry_id, prev_id, prev_payee, chk.check_id
            ));
        }
        if let Some(prev_je) = existing_check_by_id.get(&chk.check_id)
            && prev_je != &chk.journal_entry_id
        {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "Duplicate check number '{}' on bank account '{}' across distinct journals ('{}' and '{}'); remove the duplicate transaction or void the earlier check before committing",
                chk.check_number, chk.bank_account_code.as_str(), prev_je, chk.journal_entry_id
            ));
        }
        if let Some(prev_je) = seen_batch_check_id.get(&chk.check_id)
            && prev_je != &chk.journal_entry_id
        {
            tied_out_to_source = false;
            staged.errors.push(format!(
                "Duplicate check number '{}' on bank account '{}' across distinct journals ('{}' and '{}'); remove the duplicate transaction or void the earlier check before committing",
                chk.check_number, chk.bank_account_code.as_str(), prev_je, chk.journal_entry_id
            ));
        } else {
            seen_batch_check_id.insert(chk.check_id.clone(), chk.journal_entry_id.clone());
        }
    }
    if staged.iif_items_with_onhand > 0 {
        staged.warnings.push(format!(
            "IIF INVITEM rows carried on-hand quantities/values on {} item(s); catalog definitions were imported, while opening FIFO stock layers must be recorded separately to reconcile with GL inventory",
            staged.iif_items_with_onhand
        ));
    }

    // Warn when imported GL journals carry inventory or customer-deposit balances without
    // supporting stock layers or deposit subledger records.
    let gl_inv_net: Decimal = per_account
        .iter()
        .filter(|(code, _)| match acct_meta.get(code.as_str()) {
            Some(a) => match a.role.as_deref() {
                Some(role) => role == "inventory" || role == "subcontractor_inventory",
                None => matches!(
                    code.as_str(),
                    accounts::INVENTORY_RAW
                        | accounts::INVENTORY_WIP
                        | accounts::INVENTORY_FG
                        | accounts::INVENTORY_Q_STOCK
                        | accounts::INVENTORY_QUARANTINE
                        | accounts::INVENTORY_AT_SUBCONTRACTOR
                ),
            },
            None => matches!(
                code.as_str(),
                accounts::INVENTORY_RAW
                    | accounts::INVENTORY_WIP
                    | accounts::INVENTORY_FG
                    | accounts::INVENTORY_Q_STOCK
                    | accounts::INVENTORY_QUARANTINE
                    | accounts::INVENTORY_AT_SUBCONTRACTOR
            ),
        })
        .map(|(_, (dr, cr))| *dr - *cr)
        .sum::<Decimal>()
        .round_dp(2);
    if !gl_inv_net.is_zero() && staged.stock_layers.is_empty() {
        staged.warnings.push(format!(
            "Imported journals carry GL inventory balance ({gl_inv_net}) without opening stock FIFO layers; record opening stock layers or reconcile GL inventory before period close or CPA export"
        ));
    }
    let mut stock_layers_need_opening_gl = false;
    let is_inv_code = |code: &str| match acct_meta.get(code) {
        Some(a) => match a.role.as_deref() {
            Some(role) => role == "inventory" || role == "subcontractor_inventory",
            None => matches!(
                code,
                accounts::INVENTORY_RAW
                    | accounts::INVENTORY_WIP
                    | accounts::INVENTORY_FG
                    | accounts::INVENTORY_Q_STOCK
                    | accounts::INVENTORY_QUARANTINE
                    | accounts::INVENTORY_AT_SUBCONTRACTOR
            ),
        },
        None => matches!(
            code,
            accounts::INVENTORY_RAW
                | accounts::INVENTORY_WIP
                | accounts::INVENTORY_FG
                | accounts::INVENTORY_Q_STOCK
                | accounts::INVENTORY_QUARANTINE
                | accounts::INVENTORY_AT_SUBCONTRACTOR
        ),
    };
    let existing_non_open_stock_inv_net: Decimal = existing_journals
        .iter()
        .filter(|(id, _)| !id.starts_with("MIG-OPEN-STOCK-"))
        .flat_map(|(_, je)| je.lines.iter())
        .filter(|line| is_inv_code(line.account.as_str()))
        .map(|line| line.functional_debit - line.functional_credit)
        .sum::<Decimal>()
        .round_dp(2);
    if !staged.stock_layers.is_empty() {
        let layers_total: Decimal = staged
            .stock_layers
            .iter()
            .map(|l| l.remaining_value)
            .sum::<Decimal>()
            .round_dp(2);
        if !gl_inv_net.is_zero() {
            let inv_diff = (layers_total - gl_inv_net).round_dp(2);
            if !inv_diff.is_zero() {
                tied_out_to_source = false;
                staged.errors.push(format!(
                    "Companion stock-layers CSV total ({layers_total}) differs from imported GL inventory balance ({gl_inv_net}) by {inv_diff}; reconcile inventory layers before committing"
                ));
            }
        } else if layers_total > Decimal::ZERO && existing_non_open_stock_inv_net.is_zero() {
            stock_layers_need_opening_gl = true;
        }
    }

    let (stock_layer_envelopes, stock_gl_journals) = build_stock_layer_envelopes(
        &staged.stock_layers,
        options,
        stock_layers_need_opening_gl,
    )?;
    if !stock_layer_envelopes.is_empty() {
        let mut existing_stock_by_ev: BTreeMap<EventId, (String, StockLayerFingerprint)> =
            BTreeMap::new();
        let mut existing_stock_by_layer: BTreeMap<String, (EventId, StockLayerFingerprint)> =
            BTreeMap::new();
        for ev in db.query(&EventFilter {
            company: Some(options.company.clone()),
            aggregate_type: Some("stock".to_string()),
            event_type: Some("stock.received".to_string()),
            ..Default::default()
        })? {
            if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload)
                && let Some((layer_id, fp)) = stock_layer_fingerprint(&payload)
            {
                existing_stock_by_ev.insert(ev.id, (layer_id.clone(), fp.clone()));
                existing_stock_by_layer.insert(layer_id, (ev.id, fp));
            }
        }
        for ev in &stock_layer_envelopes {
            if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone())
                && let Some((layer_id, fp)) = stock_layer_fingerprint(&payload)
            {
                let conflict = existing_stock_by_ev
                    .get(&ev.id)
                    .map(|(_, efp)| efp != &fp)
                    .unwrap_or(false)
                    || existing_stock_by_layer
                        .get(&layer_id)
                        .map(|(_, efp)| efp != &fp)
                        .unwrap_or(false);
                if conflict {
                    tied_out_to_source = false;
                    staged.errors.push(format!(
                        "Re-import conflict: opening stock layer '{}' (part '{}', received {}) already exists in company '{}' with different quantity, unit cost, value, or location; refusing silent skip",
                        layer_id, fp.0, fp.5, options.company
                    ));
                }
            }
        }
        for (open_je, _) in &stock_gl_journals {
            if let Some(existing) = existing_journals.get(&open_je.id)
                && journal_financial_fingerprint(existing) != journal_financial_fingerprint(open_je)
            {
                tied_out_to_source = false;
                staged.errors.push(format!(
                    "Re-import conflict: opening stock journal '{}' already exists in company '{}' with different inventory totals; refusing silent skip",
                    open_je.id, options.company
                ));
            }
        }
    }
    let deferred_codes: BTreeSet<String> = per_account
        .keys()
        .filter(|code| match acct_meta.get(code.as_str()) {
            Some(a) => match a.role.as_deref() {
                Some(role) => role == "deferred_revenue",
                None => code.as_str() == accounts::DEFERRED_REVENUE,
            },
            None => code.as_str() == accounts::DEFERRED_REVENUE,
        })
        .cloned()
        .collect();
    let gl_dep_net: Decimal = per_account
        .iter()
        .filter(|(code, _)| deferred_codes.contains(code.as_str()))
        .map(|(_, (dr, cr))| *cr - *dr)
        .sum::<Decimal>()
        .round_dp(2);
    hydrate_iif_customer_deposits(
        &staged.journals,
        &staged.invoices,
        &staged.customers,
        &mut staged.customer_deposits,
        &mut staged.deposit_recognitions,
        &deferred_codes,
        &skipped_duplicate_je_ids,
    );

    // Check re-import conflicts on open goods receipts and customer deposits.
    if !staged.open_receipts.is_empty() {
        let existing_grs: BTreeMap<String, (NaiveDate, Decimal)> = db
            .query(&EventFilter {
                company: Some(options.company.clone()),
                aggregate_type: Some("po".to_string()),
                event_type: Some("po.received".to_string()),
                ..Default::default()
            })?
            .into_iter()
            .filter_map(|ev| {
                let rec = ev.payload.get("receipt")?;
                let gr_id = rec.get("gr_id")?.as_str()?.to_string();
                let dt = rec
                    .get("receipt_date")
                    .and_then(|v| v.as_str())
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())?;
                let clearing: Decimal = ev
                    .payload
                    .get("line_functional_amounts")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|pair| {
                                pair.as_array()
                                    .and_then(|a| a.get(1))
                                    .and_then(|v| v.as_str())
                                    .and_then(|s| Decimal::from_str(s).ok())
                            })
                            .sum::<Decimal>()
                    })
                    .unwrap_or(Decimal::ZERO)
                    .round_dp(2);
                Some((gr_id, (dt, clearing)))
            })
            .collect();
        for rec in &staged.open_receipts {
            let incoming_clearing: Decimal = rec
                .lines
                .iter()
                .map(|l| l.functional_amount)
                .sum::<Decimal>()
                .round_dp(2);
            if let Some((prev_dt, prev_clr)) = existing_grs.get(&rec.gr_id)
                && (*prev_dt != rec.receipt_date || *prev_clr != incoming_clearing)
            {
                tied_out_to_source = false;
                staged.errors.push(format!(
                    "Re-import conflict: goods receipt '{}' already exists in company '{}' with different date or GR/IR clearing amount; refusing silent skip",
                    rec.gr_id, options.company
                ));
            }
        }
    }
    if !staged.customer_deposits.is_empty() {
        let existing_deps: BTreeMap<String, (String, Decimal)> = db
            .query(&EventFilter {
                company: Some(options.company.clone()),
                aggregate_type: Some("books_customer_deposit".to_string()),
                event_type: Some("books.customer_deposit_recorded".to_string()),
                ..Default::default()
            })?
            .into_iter()
            .filter_map(|ev| {
                let dep_id = ev.payload.get("deposit_id")?.as_str()?.to_string();
                let cust = ev
                    .payload
                    .get("customer_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let amt = ev
                    .payload
                    .get("original_amount")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Decimal::from_str(s).ok())?
                    .round_dp(2);
                Some((dep_id, (cust, amt)))
            })
            .collect();
        for dep in &staged.customer_deposits {
            if let Some((prev_cust, prev_amt)) = existing_deps.get(&dep.deposit_id)
                && (prev_cust != dep.customer_name.trim()
                    || *prev_amt != dep.original_amount.round_dp(2))
            {
                tied_out_to_source = false;
                staged.errors.push(format!(
                    "Re-import conflict: customer deposit '{}' already exists in company '{}' with different customer or amount; refusing silent skip",
                    dep.deposit_id, options.company
                ));
            }
        }
    }

    let staged_open_dep_total: Decimal = (staged
        .customer_deposits
        .iter()
        .map(|d| d.original_amount)
        .sum::<Decimal>()
        - staged
            .deposit_recognitions
            .iter()
            .map(|r| r.amount)
            .sum::<Decimal>())
    .round_dp(2);
    if !gl_dep_net.is_zero() && (gl_dep_net - staged_open_dep_total).abs() > Decimal::new(1, 2) {
        staged.warnings.push(format!(
            "Imported journals carry GL customer deposits / deferred revenue ({gl_dep_net}) without matching customer deposit subledger records ({staged_open_dep_total} hydrated); record opening customer deposits before period close or CPA export"
        ));
    }

    let mut all_tb_codes: BTreeSet<String> = tb_per_account.keys().cloned().collect();
    for k in staged.source_account_nets.keys() {
        all_tb_codes.insert(k.clone());
    }

    let has_source_tb_lines = !staged.source_account_nets.is_empty();
    let mut tb_lines = Vec::with_capacity(all_tb_codes.len());
    for code in all_tb_codes {
        let (dr, cr) = tb_per_account
            .get(&code)
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let net = (dr - cr).round_dp(2);
        let exp_net = staged.source_account_nets.get(&code).copied();
        let line_var = match exp_net {
            Some(exp) => (net - exp).round_dp(2),
            None if has_source_tb_lines => net,
            None => Decimal::ZERO,
        };
        if !line_var.is_zero() {
            tied_out_to_source = false;
            match exp_net {
                Some(exp) => staged.errors.push(format!(
                    "Account '{code}' net balance ({net}) does not tie out to source expected net ({exp}); variance={line_var}"
                )),
                None => staged.errors.push(format!(
                    "Account '{code}' net balance ({net}) is missing from supplied source Trial Balance (expected 0.00); variance={line_var}"
                )),
            }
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
    if !balanced {
        tied_out_to_source = false;
    }
    let has_source_tb = !staged.source_account_nets.is_empty()
        || staged.source_tb_debits.is_some()
        || staged.source_tb_credits.is_some();
    let source_trial_balance_verified = has_source_tb && tied_out_to_source && balanced;
    let source_tie_out_status = if !has_source_tb {
        "no_source_trial_balance_supplied".to_string()
    } else if source_trial_balance_verified {
        "verified_against_source_trial_balance".to_string()
    } else {
        "source_trial_balance_mismatch".to_string()
    };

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
        source_trial_balance_verified,
        source_tie_out_status,
        accounts_persisted: 0,
        customers_persisted: 0,
        vendors_persisted: 0,
        items_persisted: 0,
        journals_persisted: 0,
        stock_layers_persisted: 0,
        invoices_hydrated: 0,
        bills_hydrated: 0,
        checks_hydrated: 0,
        vendor_tax_profiles_hydrated: 0,
        service_customers_hydrated: 0,
        open_receipts_hydrated: 0,
        customer_deposits_hydrated: 0,
        trial_balance_lines: tb_lines,
        warnings: std::mem::take(&mut staged.warnings),
        errors: std::mem::take(&mut staged.errors),
    };

    // Fail closed: do not persist any record if unbalanced or any validation error occurred.
    if !options.commit || !report.balanced || !report.tied_out_to_source || !report.errors.is_empty()
    {
        return Ok(report);
    }

    // Build all journal and subledger event envelopes before opening the single commit transaction.
    let ordered_accounts = sort_accounts_parents_first(&staged.accounts);
    let mut opening_stock_ev_by_date: BTreeMap<NaiveDate, EventId> = BTreeMap::new();
    if !stock_layers_need_opening_gl {
        for ev in &stock_layer_envelopes {
            opening_stock_ev_by_date
                .entry(ev.occurred_at.date_naive())
                .or_insert(ev.id);
        }
    }
    let acct_type_map: BTreeMap<AccountCode, AccountType> = ordered_accounts
        .iter()
        .map(|a| (AccountCode::from(a.code.as_str()), a.account_type))
        .collect();
    let mut journal_envelopes = Vec::new();
    for je in &staged.journals {
        if already_imported_je_ids.contains(&je.id) {
            continue;
        }
        je.validate_balanced()?;
        let mut je_to_store = je.clone();
        if je_to_store.source_event_id.is_none() && !opening_stock_ev_by_date.is_empty() {
            let ref_up = je_to_store.reference.to_ascii_uppercase();
            let has_open_ref = ref_up.starts_with("OPEN-")
                || ref_up.starts_with("OPEN:")
                || ref_up.contains("#OPEN-")
                || ref_up.contains("#OPEN:");
            let debits_inv = je_to_store.lines.iter().any(|l| {
                l.functional_debit > Decimal::ZERO && is_inv_code(l.account.as_str())
            });
            let credits_equity = je_to_store.lines.iter().any(|l| {
                l.functional_credit > Decimal::ZERO
                    && acct_type_map
                        .get(&l.account)
                        .is_some_and(|t| *t == AccountType::Equity)
            });
            if debits_inv && (has_open_ref || credits_equity) {
                let linked_ev = opening_stock_ev_by_date
                    .get(&je_to_store.posting_date)
                    .copied()
                    .or_else(|| {
                        (opening_stock_ev_by_date.len() == 1)
                            .then(|| *opening_stock_ev_by_date.values().next().unwrap())
                    });
                je_to_store.source_event_id = linked_ev;
            }
        }
        let mut ev = EventEnvelope::new(
            options.company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "journal",
            je_to_store.id.clone(),
            "journal.posted",
            serde_json::to_value(&je_to_store)?,
        );
        ev.id = deterministic_event_id("qb-journal", options.company.as_str(), &je_to_store.id);
        let occurred = Utc.from_utc_datetime(
            &je_to_store
                .posting_date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        ev.occurred_at = occurred;
        journal_envelopes.push(ev);
    }
    let appended_journals = journal_envelopes.len();

    let (subledger_envelopes, sub_counts) = build_books_subledger_envelopes(
        db,
        &staged,
        &ordered_accounts,
        &skipped_duplicate_je_ids,
        options,
    )?;

    let mut all_envelopes = Vec::with_capacity(
        journal_envelopes.len()
            + subledger_envelopes.len()
            + stock_layer_envelopes.len()
            + stock_gl_journals.len(),
    );
    all_envelopes.extend(journal_envelopes);
    all_envelopes.extend(subledger_envelopes);
    all_envelopes.extend(stock_layer_envelopes.iter().cloned());
    all_envelopes.extend(stock_gl_journals.iter().map(|(_, ev)| ev.clone()));

    let inferred_profile = options
        .business_profile
        .unwrap_or_else(|| infer_business_profile_from_accounts(&staged.accounts));

    // Persist Chart of Accounts, counterparties, items, journals, stock layers, and subledgers in ONE atomic
    // SQLite transaction so any failure rolls back the entire migration cleanly.
    let (accts_n, custs_n, vends_n, items_n, persisted_journals, persisted_layers) = db.with_writer_tx(|tx| {
        // Re-check existing journals inside the serialized writer transaction so two concurrent
        // imports with conflicting amounts under the same ID or overlapping fingerprints cannot corrupt state.
        let mut tx_existing_journals: BTreeMap<String, JournalEntry> = BTreeMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT aggregate_id, payload_json FROM events
                 WHERE company = ?1 AND aggregate_type = 'journal' AND event_type = 'journal.posted'",
            )?;
            let rows = stmt.query_map([options.company.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (agg_id, payload_json) = row?;
                if let Ok(je) = serde_json::from_str::<JournalEntry>(&payload_json) {
                    tx_existing_journals.insert(agg_id, je);
                }
            }
        }
        let mut tx_exact_ids: BTreeSet<String> = BTreeSet::new();
        for je in &staged.journals {
            if let Some(existing) = tx_existing_journals.get(&je.id) {
                tx_exact_ids.insert(je.id.clone());
                if journal_financial_fingerprint(existing) != journal_financial_fingerprint(je) {
                    return Err(ErpError::Validation(format!(
                        "Concurrent re-import conflict: journal '{}' already exists in company '{}' with different date, reference, accounts, or amounts",
                        je.id, options.company
                    )));
                }
            }
        }
        let mut tx_remaining_fp: BTreeMap<_, Vec<String>> = BTreeMap::new();
        for (eid, eje) in &tx_existing_journals {
            if !tx_exact_ids.contains(eid) {
                tx_remaining_fp
                    .entry(journal_financial_fingerprint(eje))
                    .or_default()
                    .push(eid.clone());
            }
        }
        let mut tx_skip_je_ids: BTreeSet<String> = BTreeSet::new();
        for je in &staged.journals {
            if tx_exact_ids.contains(&je.id) || already_imported_je_ids.contains(&je.id) {
                continue;
            }
            let fp = journal_financial_fingerprint(je);
            if let Some(matches) = tx_remaining_fp.get_mut(&fp)
                && !matches.is_empty()
            {
                matches.remove(0);
                tx_skip_je_ids.insert(je.id.clone());
            }
        }
        for (open_je, _) in &stock_gl_journals {
            if let Some(existing) = tx_existing_journals.get(&open_je.id)
                && journal_financial_fingerprint(existing) != journal_financial_fingerprint(open_je)
            {
                return Err(ErpError::Validation(format!(
                    "Concurrent re-import conflict: opening stock journal '{}' already exists in company '{}' with different inventory totals",
                    open_je.id, options.company
                )));
            }
        }

        // Re-check existing opening stock layers inside the serialized writer transaction.
        let mut tx_existing_layer_ids: BTreeSet<String> = BTreeSet::new();
        if !stock_layer_envelopes.is_empty() {
            let mut tx_stock_by_ev: BTreeMap<String, StockLayerFingerprint> = BTreeMap::new();
            let mut tx_stock_by_layer: BTreeMap<String, StockLayerFingerprint> = BTreeMap::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT event_id, payload_json FROM events
                     WHERE company = ?1 AND aggregate_type = 'stock' AND event_type = 'stock.received'",
                )?;
                let rows = stmt.query_map([options.company.as_str()], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (ev_id_str, payload_json) = row?;
                    if let Ok(payload) = serde_json::from_str::<StockEventPayload>(&payload_json)
                        && let Some((layer_id, fp)) = stock_layer_fingerprint(&payload)
                    {
                        tx_stock_by_ev.insert(ev_id_str, fp.clone());
                        tx_stock_by_layer.insert(layer_id, fp);
                    }
                }
            }
            for ev in &stock_layer_envelopes {
                if let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone())
                    && let Some((layer_id, fp)) = stock_layer_fingerprint(&payload)
                {
                    let ev_id_str = ev.id.to_string();
                    if let Some(efp) = tx_stock_by_ev.get(&ev_id_str) {
                        if efp != &fp {
                            return Err(ErpError::Validation(format!(
                                "Concurrent re-import conflict: opening stock layer '{}' already exists in company '{}' with different payload",
                                layer_id, options.company
                            )));
                        }
                        tx_existing_layer_ids.insert(layer_id.clone());
                    }
                    if let Some(efp) = tx_stock_by_layer.get(&layer_id) {
                        if efp != &fp {
                            return Err(ErpError::Validation(format!(
                                "Concurrent re-import conflict: opening stock layer '{}' already exists in company '{}' with different payload",
                                layer_id, options.company
                            )));
                        }
                        tx_existing_layer_ids.insert(layer_id);
                    }
                }
            }
        }

        MasterStore::init_schema(tx)?;
        match MasterStore::get::<CompanyRecord>(tx, options.company.as_str())? {
            None => {
                let co = CompanyRecord {
                    company_code: options.company.clone(),
                    legal_name: options.company.as_str().to_string(),
                    business_profile: inferred_profile,
                    base_currency: options.currency,
                    fiscal_year_start_month: 1,
                    tax_id: String::new(),
                    street: String::new(),
                    city: String::new(),
                    state: String::new(),
                    postal_code: String::new(),
                    country_iso2: "US".to_string(),
                    phone: None,
                    email: None,
                    website: None,
                    remit_to_note: None,
                    logo_base64: None,
                    show_barcode: false,
                    multi_entity_group_id: None,
                };
                MasterStore::create(tx, &co)?;
            }
            Some(existing_co) => {
                if let Some(explicit_profile) = options.business_profile
                    && existing_co.data.business_profile != explicit_profile
                {
                    let mut updated = existing_co.data;
                    updated.business_profile = explicit_profile;
                    MasterStore::update(tx, &updated, existing_co.version)?;
                }
            }
        }

        macro_rules! upsert_master {
            ($ty:ty, $rec:expr) => {{
                if let Some(existing) = MasterStore::get::<$ty>(tx, $rec.entity_id())? {
                    if existing.status == "archived" {
                        let restored = MasterStore::restore(
                            tx,
                            <$ty as MasterEntity>::KIND,
                            $rec.entity_id(),
                            existing.version,
                        )?;
                        MasterStore::update(tx, $rec, restored)?;
                    } else {
                        MasterStore::update(tx, $rec, existing.version)?;
                    }
                } else {
                    MasterStore::create(tx, $rec)?;
                }
            }};
        }

        let has_ledger_history: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE company = ?1 AND event_type IN ('journal.posted', 'period.closed'))",
                [options.company.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .map(|v| v != 0)?;

        let mut a_count = 0usize;
        for acct in &ordered_accounts {
            if let Some(existing) =
                MasterStore::get_account(tx, options.company.as_str(), &acct.code)?
                && existing.account_type != acct.account_type
                && has_ledger_history
            {
                return Err(ErpError::Validation(format!(
                    "Cannot reclassify existing account {} ({}) from {:?} to {:?} via import after journals or closed periods exist",
                    acct.code, acct.name, existing.account_type, acct.account_type
                )));
            }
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

        let mut new_envelopes = Vec::with_capacity(all_envelopes.len());
        let mut seen_batch_event_ids: BTreeSet<EventId> = BTreeSet::new();
        for ev in &all_envelopes {
            if ev.event_type == "journal.posted" && tx_skip_je_ids.contains(&ev.aggregate_id) {
                continue;
            }
            if let Some(je_ref) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str())
                && tx_skip_je_ids.contains(je_ref)
            {
                continue;
            }
            if ev.aggregate_type == "stock"
                && ev.event_type == "stock.received"
                && let Some(layer_id) = ev
                    .payload
                    .get("layer_deltas")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|d| d.get("layer_id"))
                    .and_then(|v| v.as_str())
                && tx_existing_layer_ids.contains(layer_id)
            {
                continue;
            }
            if !seen_batch_event_ids.insert(ev.id) {
                return Err(ErpError::Validation(format!(
                    "Duplicate event identity '{}' within migration batch ({}/{})",
                    ev.id, ev.aggregate_type, ev.aggregate_id
                )));
            }
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE event_id = ?1)",
                    [ev.id.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .map(|v| v != 0)?;
            if !exists {
                new_envelopes.push(ev.clone());
            }
        }
        let actual_journals = new_envelopes
            .iter()
            .filter(|e| e.event_type == "journal.posted")
            .count();
        let actual_layers = new_envelopes
            .iter()
            .filter(|e| e.aggregate_type == "stock" && e.event_type == "stock.received")
            .count();
        if !new_envelopes.is_empty() {
            TenantDb::append_events_in_tx(tx, &new_envelopes)?;
        }

        Ok((a_count, c_count, v_count, i_count, actual_journals, actual_layers))
    })?;

    let _ = appended_journals;
    report.accounts_persisted = accts_n;
    report.customers_persisted = custs_n;
    report.vendors_persisted = vends_n;
    report.items_persisted = items_n;
    report.journals_persisted = persisted_journals;
    report.stock_layers_persisted = persisted_layers;
    report.invoices_hydrated = sub_counts.invoices;
    report.bills_hydrated = sub_counts.bills;
    report.checks_hydrated = sub_counts.checks;
    report.vendor_tax_profiles_hydrated = sub_counts.vendor_tax_profiles;
    report.service_customers_hydrated = sub_counts.service_customers;
    report.open_receipts_hydrated = sub_counts.open_receipts;
    report.customer_deposits_hydrated = sub_counts.customer_deposits;
    report.committed = true;

    Ok(report)
}

#[derive(Default)]
struct SubledgerHydrationCounts {
    invoices: usize,
    bills: usize,
    checks: usize,
    vendor_tax_profiles: usize,
    service_customers: usize,
    open_receipts: usize,
    customer_deposits: usize,
}

fn infer_vendor_entity_type(legal_entity_type: Option<&str>, vendor_name: &str) -> VendorEntityType {
    let combined = format!(
        "{} {}",
        legal_entity_type.unwrap_or(""),
        vendor_name
    )
    .to_ascii_lowercase();
    if combined.contains("s-corp") || combined.contains("s corp") || combined.contains("scorp") {
        VendorEntityType::SCorp
    } else if combined.contains("c-corp")
        || combined.contains("c corp")
        || combined.contains("ccorp")
        || combined.contains(" inc")
        || combined.ends_with("inc.")
        || combined.contains(" corp")
    {
        VendorEntityType::CCorp
    } else if combined.contains("llc") || combined.contains("l.l.c") {
        VendorEntityType::Llc
    } else if combined.contains("llp") || combined.contains("partnership") {
        VendorEntityType::Partnership
    } else if combined.contains("sole") {
        VendorEntityType::SoleProp
    } else {
        VendorEntityType::Individual
    }
}

fn format_postal_address_one_line(addr: &PostalAddress) -> String {
    let mut parts = Vec::new();
    if !addr.street.trim().is_empty() {
        parts.push(addr.street.trim().to_string());
    }
    if let Some(ref s2) = addr.street2
        && !s2.trim().is_empty()
    {
        parts.push(s2.trim().to_string());
    }
    let city_state_zip = format!(
        "{}{}{}",
        addr.city.trim(),
        if !addr.city.trim().is_empty() && !addr.state.trim().is_empty() {
            ", "
        } else {
            ""
        },
        format!("{} {}", addr.state.trim(), addr.postal_code.trim()).trim()
    );
    if !city_state_zip.trim().is_empty() {
        parts.push(city_state_zip.trim().to_string());
    }
    parts.join(", ")
}

fn build_books_subledger_envelopes(
    db: &TenantDb,
    staged: &StagedMigration,
    ordered_accounts: &[StagedAccount],
    skipped_duplicate_je_ids: &BTreeSet<String>,
    options: &QuickBooksImportOptions,
) -> ErpResult<(Vec<EventEnvelope>, SubledgerHydrationCounts)> {
    let company = &options.company;
    let query_existing_ids = |agg: &str| -> ErpResult<BTreeSet<EventId>> {
        Ok(db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                ..Default::default()
            })?
            .into_iter()
            .map(|ev| ev.id)
            .collect())
    };

    let query_existing_ids_and_jes =
        |agg: &str, ev_type: Option<&str>| -> ErpResult<(BTreeSet<EventId>, BTreeSet<String>)> {
            let mut ids = BTreeSet::new();
            let mut jes = BTreeSet::new();
            for ev in db.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some(agg.to_string()),
                ..Default::default()
            })? {
                ids.insert(ev.id);
                if ev_type.is_none_or(|t| ev.event_type == t)
                    && let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str())
                {
                    jes.insert(je_id.to_string());
                }
            }
            Ok((ids, jes))
        };

    let existing_vtp = query_existing_ids("books_vendor_tax_profile")?;
    let existing_sc = query_existing_ids("books_service_customer")?;
    let (existing_bills, existing_bill_jes) =
        query_existing_ids_and_jes("books_bill", Some("books.bill_recorded"))?;
    let (existing_invs, existing_inv_jes) =
        query_existing_ids_and_jes("books_invoice", Some("books.invoice_recorded"))?;
    let (existing_checks, existing_check_jes) =
        query_existing_ids_and_jes("books_check", Some("books.check_written"))?;
    let (existing_ap, existing_ap_inv_jes) =
        query_existing_ids_and_jes("ap", Some("ap.invoice_posted"))?;
    let (existing_ar, existing_ar_inv_jes) =
        query_existing_ids_and_jes("ar", Some("ar.invoice_posted"))?;
    let existing_po_gr_ids: BTreeSet<String> = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            event_type: Some("po.received".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            ev.payload
                .get("receipt")
                .and_then(|r| r.get("gr_id"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
        })
        .collect();
    let (existing_dep_ev_ids, existing_dep_jes) = query_existing_ids_and_jes(
        "books_customer_deposit",
        Some("books.customer_deposit_recorded"),
    )?;
    let existing_dep_ids: BTreeSet<String> = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("books_customer_deposit".to_string()),
            event_type: Some("books.customer_deposit_recorded".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            ev.payload
                .get("deposit_id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
        })
        .collect();

    let default_rev_code = ordered_accounts
        .iter()
        .find(|a| a.account_type == AccountType::Revenue)
        .map(|a| AccountCode::new(&a.code))
        .unwrap_or_else(|| AccountCode::new(accounts::PRODUCT_REVENUE));

    let mut out = Vec::new();
    let mut counts = SubledgerHydrationCounts::default();

    // 1. Vendor 1099 / W-9 Tax Profiles -> `books_vendor_tax_profile`
    for vend in staged.vendors.values() {
        let ev_id = deterministic_event_id("qb-vendor-tax", company.as_str(), &vend.code);
        if existing_vtp.contains(&ev_id) {
            continue;
        }
        let form_type = match vend.form_1099_type {
            Form1099Type::MiscRent => BooksForm1099Type::MiscRent,
            _ => BooksForm1099Type::Nec,
        };
        let tin = vend.tax_id_tin.clone().unwrap_or_default();
        let profile = VendorTaxProfile {
            vendor_id: vend.code.clone(),
            legal_name: vend.name.clone(),
            tin_or_ein: tin.clone(),
            entity_type: infer_vendor_entity_type(vend.legal_entity_type.as_deref(), &vend.name),
            track_1099: vend.track_1099,
            form_1099_type: form_type,
            is_attorney_or_medical: false,
            address: vend.address.as_ref().map(format_postal_address_one_line),
            w9_on_file: !tin.trim().is_empty(),
        };
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "books_vendor_tax_profile",
            &vend.code,
            "books.vendor_tax_profile_upserted",
            serde_json::to_value(&profile)?,
        );
        ev.id = ev_id;
        out.push(ev);
        counts.vendor_tax_profiles += 1;
    }

    // 2. Service Customers -> `books_service_customer`
    for cust in staged.customers.values() {
        let ev_id = deterministic_event_id("qb-service-cust", company.as_str(), &cust.code);
        if existing_sc.contains(&ev_id) {
            continue;
        }
        let sc = ServiceCustomer {
            customer_id: cust.code.clone(),
            name: cust.name.clone(),
            email: cust.email.clone(),
            phone: cust.phone.clone(),
            sms_opt_in: cust.sms_opt_in,
            payment_terms_days: cust.payment_terms_days,
            tax_exempt: cust.tax_exempt,
            exemption_cert_no: cust.exemption_cert_no.clone(),
            default_revenue_account: default_rev_code.clone(),
            default_tax_zone: cust
                .shipping_address
                .as_ref()
                .or(cust.billing_address.as_ref())
                .map(|a| a.state.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty()),
            billing_address: cust.billing_address.clone(),
            properties: Vec::new(),
            active: true,
        };
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "books_service_customer",
            &cust.code,
            "books.service_customer_upserted",
            serde_json::to_value(&sc)?,
        );
        ev.id = ev_id;
        out.push(ev);
        counts.service_customers += 1;
    }

    // 3. AP Bills -> `ap` (`ap.invoice_posted`) + `books_bill` (`books.bill_recorded`)
    let mut source_bill_to_internal: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    for bill in &staged.bills {
        if let Some(ref sid) = bill.source_id {
            source_bill_to_internal
                .insert(sid.clone(), (bill.internal_bill_id.clone(), bill.amount));
        }
        if skipped_duplicate_je_ids.contains(&bill.journal_entry_id) {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &bill
                .date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let ap_ev_id =
            deterministic_event_id("qb-ap-invoice", company.as_str(), &bill.internal_bill_id);
        if !existing_ap.contains(&ap_ev_id) && !existing_ap_inv_jes.contains(&bill.journal_entry_id) {
            let ap_payload = serde_json::json!({
                "invoice_id": bill.internal_bill_id,
                "journal_entry_id": bill.journal_entry_id,
                "kind": InvoiceKind::Standard,
                "posting_date": bill.date,
                "due_date": bill.due_date,
                "counterparty_name": bill.vendor_name,
                "counterparty_tax_id": if bill.vendor_tax_id.is_empty() { &bill.vendor_id } else { &bill.vendor_tax_id },
                "partner_company": null,
                "control_account": bill.ap_account,
                "currency": bill.currency,
                "functional_currency": options.currency,
                "booking_fx_rate": bill.booking_fx_rate.to_string(),
                "grand_total": bill.amount.round_dp(2).to_string(),
                "functional_grand_total": bill.functional_amount.round_dp(2).to_string(),
            });
            let mut ev = EventEnvelope::new(
                company.clone(),
                None,
                &options.actor_id,
                MIGRATION_WRITER_ID,
                "ap",
                &bill.internal_bill_id,
                "ap.invoice_posted",
                ap_payload,
            );
            ev.id = ap_ev_id;
            ev.occurred_at = occurred;
            out.push(ev);
        }

        let bill_ev_id =
            deterministic_event_id("qb-books-bill", company.as_str(), &bill.internal_bill_id);
        if !existing_bills.contains(&bill_ev_id) && !existing_bill_jes.contains(&bill.journal_entry_id) {
            let bill_payload = serde_json::json!({
                "internal_bill_id": bill.internal_bill_id,
                "bill_id": bill.bill_id,
                "vendor_id": bill.vendor_id,
                "vendor_name": bill.vendor_name,
                "printed_reference": bill.printed_reference,
                "date": bill.date,
                "due_date": bill.due_date,
                "receipt_id": bill.receipt_id,
                "offset_account": bill.offset_account,
                "description": bill.description,
                "currency": bill.currency,
                "fx_rate_to_functional": bill.booking_fx_rate.to_string(),
                "amount": bill.amount.round_dp(2).to_string(),
                "functional_amount": bill.functional_amount.round_dp(2).to_string(),
                "journal_entry_id": bill.journal_entry_id,
                "attachment_id": null,
                "lines": bill.lines,
            });
            let mut ev = EventEnvelope::new(
                company.clone(),
                None,
                &options.actor_id,
                MIGRATION_WRITER_ID,
                "books_bill",
                &bill.internal_bill_id,
                "books.bill_recorded",
                bill_payload,
            );
            ev.id = bill_ev_id;
            ev.occurred_at = occurred;
            out.push(ev);
            counts.bills += 1;
        }
    }

    // 4. Linked AP BillPayments -> `ap` (`ap.payment_posted`)
    let mut bill_remaining: BTreeMap<String, Decimal> = source_bill_to_internal
        .values()
        .map(|(id, amt)| (id.clone(), *amt))
        .collect();
    for bp in &staged.bill_payments {
        if skipped_duplicate_je_ids.contains(&bp.journal_entry_id) {
            continue;
        }
        let Some((internal_bill_id, _)) = source_bill_to_internal.get(&bp.target_source_bill_id)
        else {
            continue;
        };
        let rem = bill_remaining
            .entry(internal_bill_id.clone())
            .or_insert(Decimal::ZERO);
        let apply_amt = bp.amount.min(*rem).round_dp(2);
        if apply_amt <= Decimal::ZERO {
            continue;
        }
        *rem -= apply_amt;
        let ev_id =
            deterministic_event_id("qb-ap-payment", company.as_str(), &bp.settlement_id);
        if existing_ap.contains(&ev_id) {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &bp.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let booked_fn = if !bp.amount.is_zero() && apply_amt == bp.amount.round_dp(2) {
            bp.booked_functional_amount
        } else if !bp.amount.is_zero() {
            (bp.booked_functional_amount * apply_amt / bp.amount).round_dp(2)
        } else {
            apply_amt
        };
        let cash_fn = if !bp.amount.is_zero() && apply_amt == bp.amount.round_dp(2) {
            bp.cash_functional_amount
        } else {
            (apply_amt * bp.settlement_fx_rate).round_dp(2)
        };
        let realized_fx = (booked_fn - cash_fn).round_dp(2);
        let payload = serde_json::json!({
            "settlement_id": bp.settlement_id,
            "invoice_id": internal_bill_id,
            "journal_entry_id": bp.journal_entry_id,
            "settlement_date": bp.date,
            "currency": bp.currency,
            "functional_currency": options.currency,
            "amount": apply_amt.to_string(),
            "settlement_fx_rate": bp.settlement_fx_rate.normalize().to_string(),
            "booked_functional_amount": booked_fn.to_string(),
            "cash_functional_amount": cash_fn.to_string(),
            "realized_fx_gain_loss": realized_fx.to_string(),
            "revaluation_delta_cleared": "0",
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "ap",
            internal_bill_id,
            "ap.payment_posted",
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
    }

    // 5. AR Invoices -> `ar` (`ar.invoice_posted`) + `books_invoice` (`books.invoice_recorded`)
    let mut source_inv_to_id: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    for inv in &staged.invoices {
        if let Some(ref sid) = inv.source_id {
            source_inv_to_id.insert(sid.clone(), (inv.invoice_id.clone(), inv.grand_total));
        }
        if skipped_duplicate_je_ids.contains(&inv.journal_entry_id) {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &inv.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let ar_ev_id =
            deterministic_event_id("qb-ar-invoice", company.as_str(), &inv.invoice_id);
        if !existing_ar.contains(&ar_ev_id) && !existing_ar_inv_jes.contains(&inv.journal_entry_id) {
            let ar_payload = serde_json::json!({
                "invoice_id": inv.invoice_id,
                "journal_entry_id": inv.journal_entry_id,
                "kind": InvoiceKind::Standard,
                "posting_date": inv.date,
                "due_date": inv.due_date,
                "counterparty_name": inv.customer_name,
                "counterparty_tax_id": inv.customer_id,
                "partner_company": null,
                "control_account": inv.ar_account,
                "currency": options.currency,
                "functional_currency": options.currency,
                "booking_fx_rate": "1",
                "grand_total": inv.grand_total.round_dp(2).to_string(),
                "functional_grand_total": inv.grand_total.round_dp(2).to_string(),
            });
            let mut ev = EventEnvelope::new(
                company.clone(),
                None,
                &options.actor_id,
                MIGRATION_WRITER_ID,
                "ar",
                &inv.invoice_id,
                "ar.invoice_posted",
                ar_payload,
            );
            ev.id = ar_ev_id;
            ev.occurred_at = occurred;
            out.push(ev);
        }

        let inv_ev_id =
            deterministic_event_id("qb-books-invoice", company.as_str(), &inv.invoice_id);
        if !existing_invs.contains(&inv_ev_id) && !existing_inv_jes.contains(&inv.journal_entry_id) {
            let inv_payload = serde_json::json!({
                "invoice_id": inv.invoice_id,
                "date": inv.date,
                "due_date": inv.due_date,
                "customer_id": inv.customer_id,
                "customer_name": inv.customer_name,
                "estimate_id": null,
                "revenue_account": inv.revenue_account,
                "lines": inv.lines,
                "subtotal": inv.subtotal.round_dp(2).to_string(),
                "tax_amount": inv.tax_amount.round_dp(2).to_string(),
                "tax_note": "",
                "grand_total": inv.grand_total.round_dp(2).to_string(),
                "journal_entry_id": inv.journal_entry_id,
                "customer_po": inv.customer_po,
                "line_details": [],
                "gross_revenue": inv.subtotal.round_dp(2).to_string(),
                "total_deductions": "0.00",
                "ship_to_street": inv.ship_to_street,
                "ship_to_city": inv.ship_to_city,
                "ship_to_state": inv.ship_to_state,
                "ship_to_postal_code": inv.ship_to_postal_code,
                "ship_to_country": inv.ship_to_country,
                "marketplace_facilitator": false,
                "payment_link_url": null,
            });
            let mut ev = EventEnvelope::new(
                company.clone(),
                None,
                &options.actor_id,
                MIGRATION_WRITER_ID,
                "books_invoice",
                &inv.invoice_id,
                "books.invoice_recorded",
                inv_payload,
            );
            ev.id = inv_ev_id;
            ev.occurred_at = occurred;
            out.push(ev);
            counts.invoices += 1;
        }
    }

    // 6. Linked AR Customer Payments -> `ar` (`ar.receipt_posted`)
    let mut inv_remaining: BTreeMap<String, Decimal> = source_inv_to_id
        .values()
        .map(|(id, amt)| (id.clone(), *amt))
        .collect();
    for ip in &staged.invoice_payments {
        if skipped_duplicate_je_ids.contains(&ip.journal_entry_id) {
            continue;
        }
        let Some((invoice_id, _)) = source_inv_to_id.get(&ip.target_source_invoice_id) else {
            continue;
        };
        let rem = inv_remaining
            .entry(invoice_id.clone())
            .or_insert(Decimal::ZERO);
        let apply_amt = ip.amount.min(*rem).round_dp(2);
        if apply_amt <= Decimal::ZERO {
            continue;
        }
        *rem -= apply_amt;
        let ev_id =
            deterministic_event_id("qb-ar-receipt", company.as_str(), &ip.settlement_id);
        if existing_ar.contains(&ev_id) {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &ip.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let payload = serde_json::json!({
            "settlement_id": ip.settlement_id,
            "invoice_id": invoice_id,
            "journal_entry_id": ip.journal_entry_id,
            "settlement_date": ip.date,
            "currency": options.currency,
            "functional_currency": options.currency,
            "amount": apply_amt.to_string(),
            "settlement_fx_rate": "1",
            "booked_functional_amount": apply_amt.to_string(),
            "cash_functional_amount": apply_amt.to_string(),
            "realized_fx_gain_loss": "0",
            "revaluation_delta_cleared": "0",
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "ar",
            invoice_id,
            "ar.receipt_posted",
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
    }

    // 7. AR CreditMemos & AP VendorCredits -> `ar.invoice_posted` / `ap.invoice_posted` (CreditNote)
    for cn in &staged.credit_notes {
        if skipped_duplicate_je_ids.contains(&cn.journal_entry_id) {
            continue;
        }
        let (agg, ev_type, ns, existing_set) = if cn.is_ar {
            ("ar", "ar.invoice_posted", "qb-ar-cn", &existing_ar)
        } else {
            ("ap", "ap.invoice_posted", "qb-ap-cn", &existing_ap)
        };
        let ev_id = deterministic_event_id(ns, company.as_str(), &cn.credit_note_id);
        if existing_set.contains(&ev_id) {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &cn.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let payload = serde_json::json!({
            "invoice_id": cn.credit_note_id,
            "journal_entry_id": cn.journal_entry_id,
            "kind": InvoiceKind::CreditNote,
            "posting_date": cn.date,
            "due_date": cn.date,
            "counterparty_name": cn.counterparty_name,
            "counterparty_tax_id": cn.counterparty_id,
            "partner_company": null,
            "control_account": cn.control_account,
            "currency": options.currency,
            "functional_currency": options.currency,
            "booking_fx_rate": "1",
            "grand_total": cn.amount.round_dp(2).to_string(),
            "functional_grand_total": cn.amount.round_dp(2).to_string(),
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            agg,
            &cn.credit_note_id,
            ev_type,
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
    }

    // 8. Checks -> `books_check` (`books.check_written`)
    let mut emitted_check_ids: BTreeSet<EventId> = BTreeSet::new();
    for chk in &staged.checks {
        if skipped_duplicate_je_ids.contains(&chk.journal_entry_id) {
            continue;
        }
        let ev_id = deterministic_event_id("qb-books-check", company.as_str(), &chk.check_id);
        if existing_checks.contains(&ev_id) || existing_check_jes.contains(&chk.journal_entry_id) {
            continue;
        }
        if !emitted_check_ids.insert(ev_id) {
            return Err(ErpError::Validation(format!(
                "duplicate check event id '{}' for check '{}' (journal '{}')",
                chk.check_id, chk.check_number, chk.journal_entry_id
            )));
        }
        let resolved_applied: Vec<String> = chk
            .applied_bill_ids
            .iter()
            .map(|sid| {
                source_bill_to_internal
                    .get(sid)
                    .map(|(id, _)| id.clone())
                    .unwrap_or_else(|| sid.clone())
            })
            .collect();
        let occurred = Utc.from_utc_datetime(
            &chk.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let payload = serde_json::json!({
            "check_id": chk.check_id,
            "check_number": chk.check_number,
            "bank_account_code": chk.bank_account_code,
            "date": chk.date,
            "payee_vendor_id": chk.payee_vendor_id,
            "payee_name": chk.payee_name,
            "memo": chk.memo,
            "lines": chk.lines,
            "total_amount": chk.total_amount.round_dp(2).to_string(),
            "journal_entry_id": chk.journal_entry_id,
            "applied_bill_ids": resolved_applied,
            "payee_address_lines": [],
            "bank_name": null,
            "micr": null,
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "books_check",
            &chk.check_id,
            "books.check_written",
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
        counts.checks += 1;
    }

    // 9. Portable Open Goods Receipts -> `po` (`po.received`) without reposting GL 2110.
    for rec in &staged.open_receipts {
        if existing_po_gr_ids.contains(&rec.gr_id) {
            continue;
        }
        let ev_id = deterministic_event_id("qb-po-received", company.as_str(), &rec.gr_id);
        let occurred = Utc.from_utc_datetime(
            &rec.receipt_date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let lines_json: Vec<Value> = rec
            .lines
            .iter()
            .map(|l| {
                serde_json::json!({
                    "po_line_no": l.po_line_no,
                    "part_id": l.part_id,
                    "quantity_received": l.quantity_received.normalize().to_string(),
                    "unit": l.unit,
                    "unit_price": l.unit_price.normalize().to_string(),
                    "extended_value": {
                        "amount": l.extended_value.round_dp(2).to_string(),
                        "currency": rec.currency,
                    },
                    "lot_id": null,
                    "wbs_id": null,
                    "storage_location": l.storage_location,
                })
            })
            .collect();
        let line_fn_amounts: Vec<(u32, Decimal)> = rec
            .lines
            .iter()
            .map(|l| (l.po_line_no, l.functional_amount.round_dp(2)))
            .collect();
        let payload = serde_json::json!({
            "receipt": {
                "gr_id": rec.gr_id,
                "po_id": rec.po_id,
                "company": company,
                "plant": rec.plant,
                "vendor_id": rec.vendor_id,
                "receipt_date": rec.receipt_date,
                "currency": rec.currency,
                "delivery_note": rec.delivery_note,
                "journal_entry_id": rec.journal_entry_id,
                "received_by": options.actor_id,
                "lines": lines_json,
            },
            "new_status": "received",
            "fx_rate_to_functional": rec.fx_rate.normalize().to_string(),
            "line_functional_amounts": line_fn_amounts,
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "po",
            &rec.po_id,
            "po.received",
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
        counts.open_receipts += 1;
    }

    // 10. Opening Customer Deposits & Recognitions -> `books_customer_deposit` without reposting GL 2400.
    for dep in &staged.customer_deposits {
        if skipped_duplicate_je_ids.contains(&dep.journal_entry_id) {
            continue;
        }
        let ev_id = deterministic_event_id("qb-customer-deposit", company.as_str(), &dep.deposit_id);
        if existing_dep_ev_ids.contains(&ev_id)
            || existing_dep_ids.contains(&dep.deposit_id)
            || existing_dep_jes.contains(&dep.journal_entry_id)
        {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &dep.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let payload = serde_json::json!({
            "deposit_id": dep.deposit_id,
            "date": dep.date,
            "customer_id": dep.customer_id,
            "customer_name": dep.customer_name,
            "original_amount": dep.original_amount.round_dp(2).to_string(),
            "deposit_account": dep.deposit_account,
            "deferred_revenue_account": dep.deferred_revenue_account,
            "target_revenue_account": dep.target_revenue_account,
            "reference_order_id": dep.reference_order_id,
            "description": dep.description,
            "journal_entry_id": dep.journal_entry_id,
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "books_customer_deposit",
            &dep.deposit_id,
            "books.customer_deposit_recorded",
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
        counts.customer_deposits += 1;
    }
    for rec in &staged.deposit_recognitions {
        if skipped_duplicate_je_ids.contains(&rec.journal_entry_id) {
            continue;
        }
        let ev_id = deterministic_event_id(
            "qb-customer-deposit-rec",
            company.as_str(),
            &format!("{}:{}", rec.deposit_id, rec.recognition_id),
        );
        if existing_dep_ev_ids.contains(&ev_id) {
            continue;
        }
        let occurred = Utc.from_utc_datetime(
            &rec.date
                .and_hms_opt(12, 0, 0)
                .expect("noon is valid time"),
        );
        let payload = serde_json::json!({
            "recognition_id": rec.recognition_id,
            "deposit_id": rec.deposit_id,
            "date": rec.date,
            "amount": rec.amount.round_dp(2).to_string(),
            "offset_account": rec.offset_account,
            "applied_invoice_id": rec.applied_invoice_id,
            "memo": rec.memo,
            "journal_entry_id": rec.journal_entry_id,
        });
        let mut ev = EventEnvelope::new(
            company.clone(),
            None,
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "books_customer_deposit",
            &rec.deposit_id,
            "books.customer_deposit_recognized",
            payload,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        out.push(ev);
    }

    Ok((out, counts))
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

// ============================================================================
// Parsing & Classification Helpers
// ============================================================================

fn split_leading_account_code(raw: &str) -> (Option<&str>, &str) {
    let s = raw.trim();
    if let Some((first_tok, rest)) = s.split_once(|c: char| c.is_whitespace() || c == '·') {
        let tok = first_tok.trim();
        if tok.len() >= 3
            && tok.len() <= 10
            && tok.chars().any(|c| c.is_ascii_digit())
            && tok
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            let rest_name = rest.trim_start_matches(['·', '-', ' ']).trim();
            return (Some(tok), rest_name);
        }
    }
    (None, s)
}

fn is_split_placeholder(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "-split-" | "- split -" | "--split--" | "(split)" | "split" | "multiple"
    )
}

fn is_generic_num(num: &str) -> bool {
    let lower = num.trim().to_ascii_lowercase();
    lower.is_empty()
        || matches!(
            lower.as_str(),
            "ach"
                | "eft"
                | "debit"
                | "dep"
                | "deposit"
                | "auto"
                | "autopay"
                | "auto-draft"
                | "autodraft"
                | "draft"
                | "online"
                | "wire"
                | "card"
                | "cc"
                | "pos"
                | "direct"
                | "dd"
                | "dirdep"
                | "pmt"
                | "payment"
                | "transfer"
                | "xfer"
                | "fee"
                | "interest"
                | "int"
                | "atm"
                | "misc"
                | "n/a"
                | "-"
        )
}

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
        return (AccountType::ContraAsset, Some("contra_asset"), false);
    }
    match raw_type.trim().to_ascii_uppercase().as_str() {
        "BANK" | "CHECKING" | "SAVINGS" | "CASH" => (AccountType::Asset, Some("bank"), false),
        "AR" | "ACCOUNTS RECEIVABLE" | "ACCOUNTS RECEIVABLE (A/R)" => {
            (AccountType::Asset, Some("receivable"), true)
        }
        "OCASSET" | "OTHER CURRENT ASSET" | "OTHER CURRENT ASSETS" => {
            let role = if lower_name.contains("undeposited") {
                Some("undeposited_funds")
            } else if lower_name.contains("inventory")
                || lower_name.contains("work in process")
                || lower_name.contains("raw material")
                || lower_name.contains("finished goods")
            {
                Some("inventory")
            } else {
                Some("current_asset")
            };
            (AccountType::Asset, role, false)
        }
        "FIXASSET" | "FIXED ASSET" | "FIXED ASSETS" => {
            (AccountType::Asset, Some("fixed_asset"), false)
        }
        "OASSET" | "OTHER ASSET" | "OTHER ASSETS" => (AccountType::Asset, Some("other"), false),
        "AP" | "ACCOUNTS PAYABLE" | "ACCOUNTS PAYABLE (A/P)" => {
            (AccountType::Liability, Some("payable"), true)
        }
        "CCARD" | "CREDIT CARD" => (AccountType::Liability, Some("credit_card"), false),
        "OCLIAB" | "OTHER CURRENT LIABILITY" | "OTHER CURRENT LIABILITIES" => {
            let role = if lower_name.contains("line of credit") || lower_name.contains("operating loc") {
                Some("operating_loc")
            } else if lower_name.contains("payroll") || lower_name.contains("withholding") {
                Some("payroll_liability")
            } else if lower_name.contains("tax") {
                Some("tax_payable")
            } else if lower_name.contains("deferred")
                || lower_name.contains("unearned")
                || lower_name.contains("customer deposit")
                || lower_name.contains("customer advance")
                || lower_name.contains("retainer")
            {
                Some("deferred_revenue")
            } else {
                None
            };
            (AccountType::Liability, role, false)
        }
        "LTLIAB" | "LONG TERM LIABILITY" | "LONG TERM LIABILITIES" => {
            let role = if lower_name.contains("line of credit") || lower_name.contains("operating loc") {
                Some("operating_loc")
            } else if lower_name.contains("loan") || lower_name.contains("mortgage") || lower_name.contains("note") {
                Some("term_loan")
            } else {
                None
            };
            (AccountType::Liability, role, false)
        }
        "EQUITY" => (AccountType::Equity, Some("equity"), false),
        "INC" | "EXINC" | "INCOME" | "OTHER INCOME" | "REVENUE" => {
            (AccountType::Revenue, Some("revenue"), false)
        }
        "COGS" | "COST OF GOODS SOLD" => (AccountType::Expense, Some("cogs"), false),
        "EXP" | "EXEXP" | "EXPENSE" | "EXPENSES" | "OTHER EXPENSE" => {
            let role = if lower_name.contains("deprec") {
                Some("depreciation")
            } else if lower_name.contains("interest") && lower_name.contains("mortgage") {
                Some("interest_mortgage")
            } else if lower_name.contains("interest") {
                Some("interest_operating")
            } else if lower_name.contains("fuel") || lower_name.contains("diesel") || lower_name.contains("gasoline") {
                Some("fuel")
            } else if lower_name.contains("payroll") || lower_name.contains("wage") || lower_name.contains("labor") {
                Some("payroll")
            } else {
                Some("expense")
            };
            (AccountType::Expense, role, false)
        }
        _ => infer_account_type_from_name(name),
    }
}

fn infer_account_type_from_name(name: &str) -> (AccountType, Option<&'static str>, bool) {
    let lower = name.to_ascii_lowercase();
    if lower.contains("accum") && lower.contains("deprec") {
        (AccountType::ContraAsset, Some("contra_asset"), false)
    } else if lower.contains("deprec") {
        (AccountType::Expense, Some("depreciation"), false)
    } else if lower.contains("interest")
        && !lower.contains("income")
        && !lower.contains("earned")
        && !lower.contains("payable")
        && !lower.contains("receivable")
    {
        if lower.contains("mortgage") {
            (AccountType::Expense, Some("interest_mortgage"), false)
        } else {
            (AccountType::Expense, Some("interest_operating"), false)
        }
    } else if lower.contains("undeposited") {
        (AccountType::Asset, Some("undeposited_funds"), false)
    } else if (lower.contains("bank") && (lower.contains("fee") || lower.contains("charge") || lower.contains("service")))
        || (lower.contains("cash") && (lower.contains("rent") || lower.contains("discount") || lower.contains("expense")))
    {
        (AccountType::Expense, Some("expense"), false)
    } else if lower.contains("checking") || lower.contains("savings") || lower.contains("bank") || lower.contains("cash") {
        (AccountType::Asset, Some("bank"), false)
    } else if lower.contains("receivable") || lower == "a/r" {
        (AccountType::Asset, Some("receivable"), true)
    } else if lower.contains("inventory") || lower.contains("grain on hand") {
        (AccountType::Asset, Some("inventory"), false)
    } else if (lower.contains("equipment")
        || lower.contains("tractor")
        || lower.contains("machinery")
        || lower.contains("land")
        || lower.contains("building")
        || lower.contains("vehicle"))
        && !lower.contains("rent")
        && !lower.contains("lease")
        && !lower.contains("repair")
        && !lower.contains("maint")
        && !lower.contains("fuel")
        && !lower.contains("insur")
        && !lower.contains("expense")
    {
        (AccountType::Asset, Some("fixed_asset"), false)
    } else if lower.contains("prepaid") {
        (AccountType::Asset, None, false)
    } else if lower.contains("credit card") || lower.contains("visa") || lower.contains("mastercard") || lower.contains("amex") {
        (AccountType::Liability, Some("credit_card"), false)
    } else if lower.contains("accounts payable") || lower == "a/p" {
        (AccountType::Liability, Some("payable"), true)
    } else if lower.contains("payroll liab") || lower.contains("withholding") || lower.contains("payroll tax payable") {
        (AccountType::Liability, Some("payroll_liability"), false)
    } else if lower.contains("tax payable") {
        (AccountType::Liability, Some("tax_payable"), false)
    } else if lower.contains("deferred revenue") || lower.contains("unearned") || lower.contains("customer deposit") {
        (AccountType::Liability, Some("deferred_revenue"), false)
    } else if lower.contains("line of credit") || lower.contains("operating loc") {
        (AccountType::Liability, Some("operating_loc"), false)
    } else if lower.contains("loan") || lower.contains("note payable") || lower.contains("mortgage") {
        (AccountType::Liability, Some("term_loan"), false)
    } else if lower.contains("payable") || lower.contains("liability") {
        (AccountType::Liability, None, false)
    } else if lower.contains("equity") || lower.contains("retained") || lower.contains("capital") || lower.contains("draw") || lower.contains("stock") {
        (AccountType::Equity, Some("equity"), false)
    } else if lower.contains("cogs") || lower.contains("cost of goods") {
        (AccountType::Expense, Some("cogs"), false)
    } else if lower.contains("sales") || lower.contains("revenue") || lower.contains("income") || lower.contains("discount") {
        (AccountType::Revenue, Some("revenue"), false)
    } else if lower.contains("fuel") || lower.contains("diesel") || lower.contains("gasoline") {
        (AccountType::Expense, Some("fuel"), false)
    } else if lower.contains("payroll") || lower.contains("wages") || lower.contains("labor") {
        (AccountType::Expense, Some("payroll"), false)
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

fn resolve_qbo_tx_fx(obj: &Value, functional_currency: Currency) -> Result<(Currency, Decimal), String> {
    let raw_code = obj
        .get("CurrencyRef")
        .and_then(|c| json_str(c, &["value", "code", "name"]))
        .or_else(|| json_str(obj, &["currency", "Currency"]))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(code) = raw_code else {
        return Ok((functional_currency, Decimal::ONE));
    };
    let tx_ccy = Currency::new(code).map_err(|e| format!("invalid currency '{code}': {e}"))?;
    if tx_ccy == functional_currency {
        return Ok((functional_currency, Decimal::ONE));
    }
    let rate = json_decimal(obj, &["ExchangeRate", "exchange_rate", "fx_rate", "FxRate"])
        .ok_or_else(|| {
            format!(
                "foreign currency '{tx_ccy}' (functional '{functional_currency}') requires a positive ExchangeRate"
            )
        })?;
    if rate <= Decimal::ZERO {
        return Err(format!(
            "foreign currency '{tx_ccy}' ExchangeRate ({rate}) must be positive"
        ));
    }
    Ok((tx_ccy, rate))
}

fn resolve_iif_tx_fx(
    currency_str: &str,
    exch_rate_str: &str,
    functional_currency: Currency,
) -> Result<(Currency, Decimal), String> {
    let code = currency_str.trim();
    if code.is_empty() {
        return Ok((functional_currency, Decimal::ONE));
    }
    let tx_ccy = Currency::new(code).map_err(|e| format!("invalid CURRENCY '{code}': {e}"))?;
    if tx_ccy == functional_currency {
        return Ok((functional_currency, Decimal::ONE));
    }
    let raw_rate = exch_rate_str.trim();
    if raw_rate.is_empty() {
        return Err(format!(
            "foreign currency '{tx_ccy}' (functional '{functional_currency}') requires a positive EXCHRATE"
        ));
    }
    let rate = parse_decimal_strict(raw_rate)
        .map_err(|e| format!("invalid EXCHRATE '{raw_rate}': {e}"))?;
    if rate <= Decimal::ZERO {
        return Err(format!(
            "foreign currency '{tx_ccy}' EXCHRATE ({rate}) must be positive"
        ));
    }
    Ok((tx_ccy, rate))
}

fn reconcile_functional_rounding(lines: &mut [JournalLine], functional_currency: Currency) {
    let dp = functional_currency.minor_units();
    let dr_sum: Decimal = lines.iter().map(|l| l.functional_debit).sum();
    let cr_sum: Decimal = lines.iter().map(|l| l.functional_credit).sum();
    let diff = (dr_sum - cr_sum).round_dp(dp);
    if diff.is_zero() {
        return;
    }
    if let Some(target) = lines
        .iter_mut()
        .filter(|l| l.functional_debit > Decimal::ZERO)
        .max_by_key(|l| l.functional_debit)
    {
        let adjusted = (target.functional_debit - diff).round_dp(dp);
        if adjusted > Decimal::ZERO {
            target.functional_debit = adjusted;
        }
    }
}

fn parse_qb_date(raw: &str) -> Result<NaiveDate, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty date".into());
    }
    // Strict ISO `YYYY-MM-DD` (4-digit year in 1900..=2100).
    let dash_parts: Vec<&str> = s.split('-').collect();
    if dash_parts.len() == 3 {
        if dash_parts[0].len() == 4 {
            if let (Ok(yr), Ok(m), Ok(day)) = (
                dash_parts[0].parse::<i32>(),
                dash_parts[1].parse::<u32>(),
                dash_parts[2].parse::<u32>(),
            ) && (1900..=2100).contains(&yr)
                && let Some(d) = NaiveDate::from_ymd_opt(yr, m, day)
            {
                return Ok(d);
            }
            return Err(format!("invalid ISO date '{s}' (year must be 1900..=2100)"));
        }
        if dash_parts[2].len() == 4 || dash_parts[2].len() == 2 {
            if let (Ok(m), Ok(day), Ok(raw_yr)) = (
                dash_parts[0].parse::<u32>(),
                dash_parts[1].parse::<u32>(),
                dash_parts[2].parse::<i32>(),
            ) {
                let yr = if dash_parts[2].len() == 2 {
                    if raw_yr >= 70 { 1900 + raw_yr } else { 2000 + raw_yr }
                } else {
                    raw_yr
                };
                if (1900..=2100).contains(&yr)
                    && let Some(d) = NaiveDate::from_ymd_opt(yr, m, day)
                {
                    return Ok(d);
                }
            }
            return Err(format!("invalid date '{s}' (year must be 1900..=2100)"));
        }
    }
    // QuickBooks US slash dates: `M/D/YYYY` (4-digit year) or `M/D/YY` (2-digit year expanded to 1970..=2069).
    let slash_parts: Vec<&str> = s.split('/').collect();
    if slash_parts.len() == 3 {
        let yr_str = slash_parts[2].trim();
        if (yr_str.len() == 2 || yr_str.len() == 4)
            && let (Ok(m), Ok(day), Ok(raw_yr)) = (
                slash_parts[0].trim().parse::<u32>(),
                slash_parts[1].trim().parse::<u32>(),
                yr_str.parse::<i32>(),
            )
        {
            let full_year = if yr_str.len() == 2 {
                if raw_yr >= 70 { 1900 + raw_yr } else { 2000 + raw_yr }
            } else {
                raw_yr
            };
            if (1900..=2100).contains(&full_year)
                && let Some(d) = NaiveDate::from_ymd_opt(full_year, m, day)
            {
                return Ok(d);
            }
        }
        return Err(format!(
            "invalid slash date '{s}' (expected M/D/YYYY or M/D/YY with year in 1900..=2100)"
        ));
    }
    Err(format!("unrecognized date format '{s}'"))
}

fn is_strict_numeric_check_number(check_number: &str) -> bool {
    let t = check_number.trim();
    !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
}

fn staged_check_id(bank_account: &str, check_number: &str, je_id: &str) -> String {
    let clean_num = check_number.trim();
    if is_strict_numeric_check_number(clean_num) {
        format!("CHK-{bank_account}-{clean_num}")
    } else {
        format!("CHK-{bank_account}-{clean_num}-{je_id}")
    }
}

fn parse_decimal_strict(raw: &str) -> Result<Decimal, String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return Ok(Decimal::ZERO);
    }
    let negative_parens = s.starts_with('(') && s.ends_with(')');
    if negative_parens {
        s = s[1..s.len() - 1].trim();
    }
    let mut sign = "";
    if let Some(rest) = s.strip_prefix('-') {
        sign = "-";
        s = rest.trim_start();
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest.trim_start();
    }
    if let Some(rest) = s.strip_prefix('$') {
        s = rest.trim_start();
    }
    if let Some(rest) = s.strip_prefix('-') {
        if !sign.is_empty() {
            return Err(format!("invalid decimal '{raw}': duplicate sign"));
        }
        sign = "-";
        s = rest.trim_start();
    }
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return Err(format!("invalid decimal '{raw}'"));
    }
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') || f.contains(',') || !f.chars().all(|c| c.is_ascii_digit()) {
                return Err(format!("invalid decimal '{raw}'"));
            }
            (i, Some(f))
        }
        None => (s, None),
    };
    let clean_int = if int_part.contains(',') {
        let mut groups = int_part.split(',');
        let first = groups.next().unwrap_or("");
        if first.is_empty()
            || first.len() > 3
            || !first.chars().all(|c| c.is_ascii_digit())
        {
            return Err(format!(
                "invalid numeric format '{raw}': commas must separate 3-digit thousands groups (use '.' for decimals)"
            ));
        }
        for grp in groups {
            if grp.len() != 3 || !grp.chars().all(|c| c.is_ascii_digit()) {
                return Err(format!(
                    "invalid numeric format '{raw}': commas must separate 3-digit thousands groups (use '.' for decimals)"
                ));
            }
        }
        int_part.replace(',', "")
    } else {
        if !int_part.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("invalid decimal '{raw}'"));
        }
        int_part.to_string()
    };
    let normalized = match frac_part {
        Some(f) => format!("{sign}{clean_int}.{f}"),
        None => format!("{sign}{clean_int}"),
    };
    let mut val =
        Decimal::from_str(&normalized).map_err(|e| format!("invalid decimal '{raw}': {e}"))?;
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

fn extract_bracket_tag(memo: &str, key: &str) -> Option<String> {
    let prefix = format!("[{key}:");
    let start = memo.find(&prefix)? + prefix.len();
    let rest = &memo[start..];
    let end = rest.find(']')?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

fn parse_open_receipts_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    let col_idx = |names: &[&str]| -> Option<usize> {
        headers
            .iter()
            .position(|h| names.iter().any(|n| *h == normalize_csv_col(n)))
    };
    fn get(row: &[String], idx: Option<usize>) -> &str {
        idx.and_then(|i| row.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim()
    }

    let idx_gr = col_idx(&["gr_id"]);
    let idx_po = col_idx(&["po_id"]);
    let idx_plant = col_idx(&["plant", "plant_id"]);
    let idx_vend = col_idx(&["vendor_id"]);
    let idx_date = col_idx(&["receipt_date", "date"]);
    let idx_ccy = col_idx(&["currency"]);
    let idx_fx = col_idx(&["fx_rate"]);
    let idx_clearing = col_idx(&["clearing_amount"]);
    let idx_je = col_idx(&["journal_entry_id"]);
    let idx_note = col_idx(&["delivery_note"]);
    let idx_line_no = col_idx(&["po_line_no"]);
    let idx_part = col_idx(&["part_id"]);
    let idx_unit = col_idx(&["unit"]);
    let idx_qty = col_idx(&["quantity_received", "qty"]);
    let idx_px = col_idx(&["unit_price"]);
    let idx_ext = col_idx(&["extended_value"]);
    let idx_sloc = col_idx(&["storage_location"]);

    let mut grouped: BTreeMap<String, StagedOpenReceipt> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        let row_no = i + 2;
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let gr_id = get(row, idx_gr);
        let po_id = get(row, idx_po);
        if gr_id.is_empty() || po_id.is_empty() {
            staged.errors.push(format!(
                "Open receipts CSV '{file_name}' row {row_no}: gr_id and po_id are required"
            ));
            continue;
        }
        let receipt_date = parse_qb_date(get(row, idx_date)).unwrap_or(options.as_of_date);
        let ccy = match Currency::new(get(row, idx_ccy)) {
            Ok(c) => c,
            Err(_) => options.currency,
        };
        let fx_rate = parse_decimal_opt(get(row, idx_fx))
            .filter(|d| *d > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        let clearing = match parse_decimal_strict(get(row, idx_clearing)) {
            Ok(v) if v >= Decimal::ZERO => v.round_dp(2),
            _ => {
                staged.errors.push(format!(
                    "Open receipts CSV '{file_name}' row {row_no} ({gr_id}): invalid clearing_amount"
                ));
                continue;
            }
        };
        let qty = parse_decimal_opt(get(row, idx_qty))
            .filter(|q| *q > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        let ext = parse_decimal_opt(get(row, idx_ext))
            .filter(|e| *e >= Decimal::ZERO)
            .unwrap_or(clearing)
            .round_dp(2);
        let unit_price = parse_decimal_opt(get(row, idx_px))
            .filter(|p| *p >= Decimal::ZERO)
            .unwrap_or_else(|| if qty > Decimal::ZERO { (ext / qty).round_dp(6) } else { ext });
        let po_line_no: u32 = get(row, idx_line_no).parse().unwrap_or(1);
        let unit: Unit = serde_json::from_value(Value::String(
            if get(row, idx_unit).is_empty() {
                "ea".to_string()
            } else {
                get(row, idx_unit).to_ascii_lowercase()
            },
        ))
        .unwrap_or(Unit::Ea);
        let plant_raw = get(row, idx_plant);
        let plant = PlantId::new(if plant_raw.is_empty() { "MAIN" } else { plant_raw });
        let vend_raw = get(row, idx_vend);
        let vendor_id = VendorId::new(if vend_raw.is_empty() { "VEND-MIGRATED" } else { vend_raw });
        let je_raw = get(row, idx_je);
        let journal_entry_id = if je_raw.is_empty() {
            format!("GR-{gr_id}")
        } else {
            je_raw.to_string()
        };
        let note_raw = get(row, idx_note);
        let sloc_raw = get(row, idx_sloc);
        let entry = grouped
            .entry(gr_id.to_string())
            .or_insert_with(|| StagedOpenReceipt {
                gr_id: gr_id.to_string(),
                po_id: po_id.to_string(),
                plant,
                vendor_id,
                receipt_date,
                currency: ccy,
                fx_rate,
                journal_entry_id,
                delivery_note: (!note_raw.is_empty()).then(|| note_raw.to_string()),
                lines: Vec::new(),
            });
        entry.lines.push(StagedOpenReceiptLine {
            po_line_no,
            part_id: get(row, idx_part).to_string(),
            unit,
            quantity_received: qty,
            unit_price,
            extended_value: ext,
            functional_amount: clearing,
            storage_location: (!sloc_raw.is_empty()).then(|| sloc_raw.to_string()),
        });
    }
    staged.open_receipts.extend(grouped.into_values());
}

fn parse_open_deposits_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    staged: &mut StagedMigration,
) {
    let col_idx = |names: &[&str]| -> Option<usize> {
        headers
            .iter()
            .position(|h| names.iter().any(|n| *h == normalize_csv_col(n)))
    };
    fn get(row: &[String], idx: Option<usize>) -> &str {
        idx.and_then(|i| row.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim()
    }

    let idx_id = col_idx(&["deposit_id"]);
    let idx_date = col_idx(&["date"]);
    let idx_cid = col_idx(&["customer_id"]);
    let idx_cname = col_idx(&["customer_name"]);
    let idx_rem = col_idx(&["remaining_amount"]);
    let idx_orig = col_idx(&["original_amount", "amount"]);
    let idx_cash = col_idx(&["deposit_account"]);
    let idx_def = col_idx(&["deferred_revenue_account"]);
    let idx_rev = col_idx(&["target_revenue_account"]);
    let idx_order = col_idx(&["reference_order_id", "order_ref"]);
    let idx_desc = col_idx(&["description", "memo"]);
    let idx_je = col_idx(&["journal_entry_id"]);

    for (i, row) in rows.iter().enumerate() {
        let row_no = i + 2;
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let dep_id = get(row, idx_id);
        let cname = get(row, idx_cname);
        if dep_id.is_empty() || cname.is_empty() {
            staged.errors.push(format!(
                "Open deposits CSV '{file_name}' row {row_no}: deposit_id and customer_name are required"
            ));
            continue;
        }
        let Ok(date) = parse_qb_date(get(row, idx_date)) else {
            staged.errors.push(format!(
                "Open deposits CSV '{file_name}' row {row_no} ({dep_id}): invalid date '{}'",
                get(row, idx_date)
            ));
            continue;
        };
        let amt = parse_decimal_opt(get(row, idx_rem))
            .or_else(|| parse_decimal_opt(get(row, idx_orig)))
            .map(|d| d.round_dp(2));
        let Some(amount) = amt.filter(|a| *a > Decimal::ZERO) else {
            continue;
        };
        let cid_raw = get(row, idx_cid);
        let customer_id = if !cid_raw.is_empty() {
            cid_raw.to_string()
        } else {
            staged
                .find_customer_by_name(cname)
                .map(|c| c.code.clone())
                .unwrap_or_else(|| slug_id("CUST", cname))
        };
        let cash_raw = get(row, idx_cash);
        let def_raw = get(row, idx_def);
        let rev_raw = get(row, idx_rev);
        let ord_raw = get(row, idx_order);
        let desc_raw = get(row, idx_desc);
        let je_raw = get(row, idx_je);
        staged.customer_deposits.push(StagedCustomerDeposit {
            deposit_id: dep_id.to_string(),
            date,
            customer_id,
            customer_name: cname.to_string(),
            original_amount: amount,
            deposit_account: AccountCode::new(if cash_raw.is_empty() {
                accounts::CASH
            } else {
                cash_raw
            }),
            deferred_revenue_account: AccountCode::new(if def_raw.is_empty() {
                accounts::DEFERRED_REVENUE
            } else {
                def_raw
            }),
            target_revenue_account: (!rev_raw.is_empty()).then(|| AccountCode::new(rev_raw)),
            reference_order_id: (!ord_raw.is_empty()).then(|| ord_raw.to_string()),
            description: if desc_raw.is_empty() {
                format!("Opening customer deposit {dep_id} — {cname}")
            } else {
                desc_raw.to_string()
            },
            journal_entry_id: if je_raw.is_empty() {
                format!("DEP-{dep_id}")
            } else {
                je_raw.to_string()
            },
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn hydrate_iif_customer_deposits(
    journals: &[JournalEntry],
    invoices: &[StagedInvoice],
    customers: &BTreeMap<String, CustomerRecord>,
    customer_deposits: &mut Vec<StagedCustomerDeposit>,
    deposit_recognitions: &mut Vec<StagedDepositRecognition>,
    deferred_codes: &BTreeSet<String>,
    skipped_duplicate_je_ids: &BTreeSet<String>,
) {
    if deferred_codes.is_empty() {
        return;
    }

    // Reconcile journal_entry_ids for deposits loaded from `.open-deposits.csv` against imported IIF journals.
    let staged_je_ids: BTreeSet<String> = journals.iter().map(|j| j.id.clone()).collect();
    let mut covered_je_ids: BTreeSet<String> = BTreeSet::new();
    for dep in customer_deposits.iter_mut() {
        if staged_je_ids.contains(&dep.journal_entry_id) {
            covered_je_ids.insert(dep.journal_entry_id.clone());
            continue;
        }
        let target_acct = dep.deferred_revenue_account.as_str();
        let target_amt = dep.original_amount.round_dp(2);
        let target_cust = dep.customer_name.trim().to_ascii_lowercase();
        if let Some(matched) = journals.iter().find(|je| {
            !covered_je_ids.contains(&je.id)
                && je.posting_date == dep.date
                && je.lines.iter().any(|l| {
                    l.account.as_str() == target_acct
                        && (l.functional_credit - l.functional_debit).round_dp(2) >= target_amt
                })
                && (je.reference.to_ascii_lowercase().contains(&dep.deposit_id.to_ascii_lowercase())
                    || je.lines.iter().any(|l| {
                        l.dimensions
                            .as_ref()
                            .and_then(|d| d.custom.get("payee"))
                            .is_some_and(|p| p.trim().to_ascii_lowercase() == target_cust)
                            || l.memo.to_ascii_lowercase().contains(&target_cust)
                    }))
        }) {
            dep.journal_entry_id = matched.id.clone();
            covered_je_ids.insert(matched.id.clone());
        }
    }

    // If companion `.open-deposits.csv` already provided explicit opening deposits, skip raw GL heuristics.
    if !customer_deposits.is_empty() {
        return;
    }

    // Hydrate named customer deposits (and any same-batch recognitions) directly from raw IIF/GL journals.
    let mut ordered_indices: Vec<usize> = (0..journals.len()).collect();
    ordered_indices.sort_by(|&a, &b| {
        journals[a]
            .posting_date
            .cmp(&journals[b].posting_date)
            .then_with(|| journals[a].id.cmp(&journals[b].id))
    });

    let find_cust = |name: &str| -> Option<&CustomerRecord> {
        let norm = normalize_key(name);
        if norm.is_empty() {
            return None;
        }
        customers.values().find(|c| normalize_key(&c.name) == norm)
    };

    let mut open_remaining: Vec<Decimal> = Vec::new();
    let mut used_dep_ids: BTreeSet<String> = BTreeSet::new();
    for idx in ordered_indices {
        let je = &journals[idx];
        if skipped_duplicate_je_ids.contains(&je.id) || covered_je_ids.contains(&je.id) {
            continue;
        }
        let mut cr_lines: Vec<(AccountCode, Decimal, String)> = Vec::new();
        let mut dr_lines: Vec<(AccountCode, Decimal, String)> = Vec::new();
        for l in &je.lines {
            if !deferred_codes.contains(l.account.as_str()) {
                continue;
            }
            let net_cr = (l.functional_credit - l.functional_debit).round_dp(2);
            let payee = l
                .dimensions
                .as_ref()
                .and_then(|d| d.custom.get("payee"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    je.lines.iter().find_map(|other| {
                        other
                            .dimensions
                            .as_ref()
                            .and_then(|d| d.custom.get("payee"))
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                    })
                })
                .unwrap_or_default();
            if net_cr > Decimal::ZERO {
                cr_lines.push((l.account.clone(), net_cr, payee));
            } else if net_cr < Decimal::ZERO {
                dr_lines.push((l.account.clone(), -net_cr, payee));
            }
        }
        if cr_lines.is_empty() && dr_lines.is_empty() {
            continue;
        }

        let cash_acct = je
            .lines
            .iter()
            .find(|l| l.functional_debit > Decimal::ZERO && !deferred_codes.contains(l.account.as_str()))
            .map(|l| l.account.clone())
            .unwrap_or_else(|| AccountCode::new(accounts::CASH));
        let offset_credit_acct = je
            .lines
            .iter()
            .find(|l| l.functional_credit > Decimal::ZERO && !deferred_codes.contains(l.account.as_str()))
            .map(|l| l.account.clone())
            .unwrap_or_else(|| AccountCode::new(accounts::PRODUCT_REVENUE));

        for (line_idx, (def_acct, amt, payee)) in cr_lines.into_iter().enumerate() {
            if payee.is_empty() {
                continue;
            }
            let customer = find_cust(&payee);
            let customer_id = customer
                .map(|c| c.code.clone())
                .unwrap_or_else(|| slug_id("CUST", &payee));
            let customer_name = customer
                .map(|c| c.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| payee.clone());
            let base_id = if line_idx == 0 {
                format!("DEP-{}", je.id)
            } else {
                format!("DEP-{}-{}", je.id, line_idx + 1)
            };
            let mut dep_id = base_id.clone();
            let mut suffix = 2usize;
            while !used_dep_ids.insert(dep_id.clone()) {
                dep_id = format!("{base_id}-{suffix}");
                suffix += 1;
            }
            let memo = je
                .lines
                .iter()
                .find_map(|l| (!l.memo.trim().is_empty()).then(|| l.memo.trim().to_string()))
                .unwrap_or_else(|| format!("Customer deposit {dep_id} — {customer_name}"));
            customer_deposits.push(StagedCustomerDeposit {
                deposit_id: dep_id,
                date: je.posting_date,
                customer_id,
                customer_name,
                original_amount: amt,
                deposit_account: cash_acct.clone(),
                deferred_revenue_account: def_acct,
                target_revenue_account: None,
                reference_order_id: None,
                description: memo,
                journal_entry_id: je.id.clone(),
            });
            open_remaining.push(amt);
        }

        for (line_idx, (def_acct, mut dr_amt, payee)) in dr_lines.into_iter().enumerate() {
            let payee_lc = payee.to_ascii_lowercase();
            let matched_inv = invoices
                .iter()
                .find(|inv| inv.journal_entry_id == je.id)
                .map(|inv| inv.invoice_id.clone());
            for (dep_idx, dep) in customer_deposits.iter().enumerate() {
                if dr_amt <= Decimal::ZERO {
                    break;
                }
                if dep.date > je.posting_date || dep.deferred_revenue_account != def_acct {
                    continue;
                }
                if !payee_lc.is_empty()
                    && dep.customer_name.trim().to_ascii_lowercase() != payee_lc
                {
                    continue;
                }
                let avail = open_remaining[dep_idx];
                if avail <= Decimal::ZERO {
                    continue;
                }
                let take = dr_amt.min(avail).round_dp(2);
                open_remaining[dep_idx] = (avail - take).round_dp(2);
                dr_amt = (dr_amt - take).round_dp(2);
                deposit_recognitions.push(StagedDepositRecognition {
                    recognition_id: format!("REC-{}-{}-{}", je.id, line_idx + 1, dep_idx + 1),
                    deposit_id: dep.deposit_id.clone(),
                    date: je.posting_date,
                    amount: take,
                    offset_account: offset_credit_acct.clone(),
                    applied_invoice_id: matched_inv.clone(),
                    memo: je.reference.clone(),
                    journal_entry_id: je.id.clone(),
                });
            }
        }
    }
}

fn parse_stock_layers_csv(
    file_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    options: &QuickBooksImportOptions,
    staged: &mut StagedMigration,
) {
    let col_idx = |names: &[&str]| -> Option<usize> {
        headers
            .iter()
            .position(|h| names.iter().any(|n| h == n))
    };
    fn get(row: &[String], idx: Option<usize>) -> &str {
        idx.and_then(|i| row.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim()
    }

    let idx_layer_id = col_idx(&["layer_id", "layer id"]);
    let idx_part = col_idx(&["part_id", "part id"]);
    let idx_sku = col_idx(&["sku"]);
    let idx_name = col_idx(&["name", "description"]);
    let idx_plant = col_idx(&["plant", "plant_id", "plant id"]);
    let idx_loc = col_idx(&["storage_location", "storage location", "location"]);
    let idx_lot = col_idx(&["lot_id", "lot id", "lot"]);
    let idx_serial = col_idx(&["serial_no", "serial no", "serial"]);
    let idx_date = col_idx(&["received_date", "received date", "date"]);
    let idx_unit = col_idx(&["unit", "base_unit", "uom"]);
    let idx_qty = col_idx(&["remaining_qty", "remaining qty", "qty", "quantity"]);
    let idx_cost = col_idx(&["unit_cost", "unit cost"]);
    let idx_val = col_idx(&["remaining_value", "remaining value", "value", "total_value"]);
    let idx_val_method = col_idx(&["valuation_method", "valuation method"]);
    let idx_class = col_idx(&["inventory_class", "inventory class"]);
    let idx_sell = col_idx(&["default_sell_price", "default sell price", "sell_price"]);
    let idx_rev_acct = col_idx(&["revenue_account", "revenue account"]);
    let idx_cogs_acct = col_idx(&["cogs_account", "cogs account"]);
    let idx_inv_acct = col_idx(&["inventory_account", "inventory account"]);

    for (idx, row) in rows.iter().enumerate() {
        let row_no = idx + 2;
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let explicit_layer_id = {
            let l = get(row, idx_layer_id);
            (!l.is_empty()).then(|| l.to_string())
        };
        let raw_part_id = get(row, idx_part).to_string();
        if raw_part_id.is_empty() {
            staged.errors.push(format!(
                "Stock layers CSV '{file_name}' row {row_no}: missing part_id"
            ));
            continue;
        }
        let sku = {
            let s = get(row, idx_sku);
            if s.is_empty() { raw_part_id.clone() } else { s.to_string() }
        };
        let name = {
            let n = get(row, idx_name);
            if n.is_empty() { raw_part_id.clone() } else { n.to_string() }
        };
        // Crosswalk layer part_id against already-staged IIF INVITEM records by exact id,
        // IIF-prefixed ITEM-<id>, or SKU on an IIF stub — never by description/name alone so
        // distinct SKUs sharing a shop description never collapse into one part.
        let part_id = if staged.items.contains_key(&raw_part_id) {
            raw_part_id.clone()
        } else {
            let prefixed_id = format!("ITEM-{raw_part_id}");
            let mut candidates: Vec<String> = staged
                .items
                .iter()
                .filter(|(k, it)| {
                    k.eq_ignore_ascii_case(&prefixed_id)
                        || (k.starts_with("ITEM-")
                            && (it.sku.eq_ignore_ascii_case(&raw_part_id)
                                || (!sku.is_empty() && it.sku.eq_ignore_ascii_case(&sku))))
                })
                .map(|(k, _)| k.clone())
                .collect();
            candidates.sort();
            candidates.dedup();
            if candidates.len() == 1 {
                candidates.remove(0)
            } else if candidates.len() > 1 {
                staged.errors.push(format!(
                    "Stock layers CSV '{file_name}' row {row_no}: part_id '{raw_part_id}' ambiguously matches multiple catalog items ({}); supply the canonical item ID",
                    candidates.join(", ")
                ));
                continue;
            } else {
                raw_part_id.clone()
            }
        };
        let plant_raw = get(row, idx_plant);
        let plant = PlantId::new(if plant_raw.is_empty() { "MAIN" } else { plant_raw });
        let loc_raw = get(row, idx_loc);
        let storage_location =
            StorageLocation::new(if loc_raw.is_empty() { "MAIN" } else { loc_raw });
        let lot_id = {
            let l = get(row, idx_lot);
            (!l.is_empty()).then(|| LotId::new(l))
        };
        let serial_no = {
            let s = get(row, idx_serial);
            (!s.is_empty()).then(|| SerialNo::new(s))
        };
        let date_raw = get(row, idx_date);
        let received_date = if date_raw.is_empty() {
            options.as_of_date
        } else if let Ok(d) = parse_qb_date(date_raw) {
            d
        } else {
            staged.errors.push(format!(
                "Stock layers CSV '{file_name}' row {row_no}: invalid received_date '{date_raw}'"
            ));
            continue;
        };
        let unit_raw = get(row, idx_unit);
        let unit: Unit = if unit_raw.is_empty() {
            Unit::Ea
        } else {
            match serde_json::from_value(serde_json::json!(unit_raw.to_ascii_lowercase())) {
                Ok(u) => u,
                Err(_) => {
                    staged.errors.push(format!(
                        "Stock layers CSV '{file_name}' row {row_no}: unsupported unit '{unit_raw}'"
                    ));
                    continue;
                }
            }
        };
        let qty_raw = get(row, idx_qty);
        let Some(remaining_qty) = parse_decimal_opt(qty_raw).filter(|q| *q >= Decimal::ZERO) else {
            staged.errors.push(format!(
                "Stock layers CSV '{file_name}' row {row_no}: remaining_qty must be non-negative (got '{qty_raw}')"
            ));
            continue;
        };
        let cost_opt = parse_decimal_opt(get(row, idx_cost));
        let val_opt = parse_decimal_opt(get(row, idx_val));
        let (unit_cost, remaining_value) = if remaining_qty.is_zero() {
            let v = val_opt.unwrap_or(Decimal::ZERO);
            if !v.is_zero() {
                staged.errors.push(format!(
                    "Stock layers CSV '{file_name}' row {row_no}: remaining_value must be 0 when remaining_qty is 0 (got '{v}')"
                ));
                continue;
            }
            let c = cost_opt
                .filter(|c| *c >= Decimal::ZERO)
                .map(|c| c.round_dp(6))
                .unwrap_or(Decimal::ZERO);
            (c, Decimal::ZERO)
        } else {
            let minor = options.currency.minor_units();
            let tol = Decimal::new(1, minor);
            match (cost_opt, val_opt) {
                (Some(c), Some(v)) if c >= Decimal::ZERO && v >= Decimal::ZERO => {
                    let expected_v = (c * remaining_qty).round_dp(minor);
                    let rounded_v = v.round_dp(minor);
                    if (expected_v - rounded_v).abs() > tol {
                        staged.errors.push(format!(
                            "Stock layers CSV '{file_name}' row {row_no}: remaining_qty ({remaining_qty}) * unit_cost ({c}) = {expected_v} contradicts remaining_value ({rounded_v}); supply consistent values or omit one to derive it"
                        ));
                        continue;
                    }
                    (c.round_dp(6), rounded_v)
                }
                (Some(c), None) if c >= Decimal::ZERO => (
                    c.round_dp(6),
                    (c * remaining_qty).round_dp(minor),
                ),
                (None, Some(v)) if v >= Decimal::ZERO => (
                    (v / remaining_qty).round_dp(6),
                    v.round_dp(minor),
                ),
                _ => {
                    staged.errors.push(format!(
                        "Stock layers CSV '{file_name}' row {row_no}: provide non-negative unit_cost or remaining_value"
                    ));
                    continue;
                }
            }
        };
        let valuation_method = match get(row, idx_val_method).to_ascii_lowercase().as_str() {
            "moving_average" => ValuationMethod::MovingAverage,
            "standard_cost" => ValuationMethod::StandardCost {
                standard_unit_cost: unit_cost,
            },
            _ => ValuationMethod::Fifo,
        };
        let inventory_class = match get(row, idx_class).to_ascii_lowercase().as_str() {
            "wip" => InventoryClass::Wip,
            "finished_goods" => InventoryClass::FinishedGoods,
            _ => InventoryClass::Raw,
        };
        let default_sell_price = parse_decimal_opt(get(row, idx_sell))
            .filter(|p| *p >= Decimal::ZERO)
            .map(|p| p.round_dp(options.currency.minor_units()))
            .unwrap_or(Decimal::ZERO);
        let rev_acct = {
            let s = get(row, idx_rev_acct);
            (!s.is_empty()).then(|| AccountCode::new(s))
        };
        let cogs_acct = {
            let s = get(row, idx_cogs_acct);
            (!s.is_empty()).then(|| AccountCode::new(s))
        };
        let inv_acct = {
            let s = get(row, idx_inv_acct);
            (!s.is_empty()).then(|| AccountCode::new(s))
        };

        staged
            .items
            .entry(part_id.clone())
            .and_modify(|it| {
                if it.name == part_id && name != part_id {
                    it.name = name.clone();
                    it.description = name.clone();
                }
                if it.sku == part_id && sku != part_id {
                    it.sku = sku.clone();
                }
                if it.default_sell_price.is_zero() && default_sell_price > Decimal::ZERO {
                    it.default_sell_price = default_sell_price;
                }
                if it.standard_unit_cost_6dp.is_zero() && unit_cost > Decimal::ZERO {
                    it.standard_unit_cost_6dp = unit_cost;
                }
                if it.revenue_account.is_none() && rev_acct.is_some() {
                    it.revenue_account = rev_acct.clone();
                }
                if it.cogs_account.is_none() && cogs_acct.is_some() {
                    it.cogs_account = cogs_acct.clone();
                }
                if it.inventory_account.is_none() && inv_acct.is_some() {
                    it.inventory_account = inv_acct.clone();
                }
            })
            .or_insert_with(|| ItemRecord {
            id: PartId::new(&part_id),
            company: options.company.clone(),
            sku: sku.clone(),
            name: name.clone(),
            description: name.clone(),
            kind: ItemKind::Purchased,
            base_unit: unit,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: unit_cost,
            default_sell_price,
            revenue_account: rev_acct,
            cogs_account: cogs_acct,
            inventory_account: inv_acct,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some(match valuation_method {
                ValuationMethod::Fifo => "fifo".to_string(),
                ValuationMethod::MovingAverage => "moving_average".to_string(),
                ValuationMethod::StandardCost { .. } => "standard_cost".to_string(),
            }),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        });

        if remaining_qty.is_zero() {
            continue;
        }

        staged.stock_layers.push(StagedStockLayer {
            explicit_layer_id,
            part_id,
            sku,
            plant,
            storage_location,
            lot_id,
            serial_no,
            received_date,
            unit,
            remaining_qty,
            unit_cost,
            remaining_value,
            valuation_method,
            inventory_class,
        });
    }
}

fn build_stock_layer_envelopes(
    layers: &[StagedStockLayer],
    options: &QuickBooksImportOptions,
    post_opening_gl: bool,
) -> ErpResult<(Vec<EventEnvelope>, Vec<(JournalEntry, EventEnvelope)>)> {
    if layers.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut sorted: Vec<StagedStockLayer> = layers.to_vec();
    sorted.sort_by(|a, b| {
        (
            a.explicit_layer_id.as_deref().unwrap_or(""),
            a.part_id.as_str(),
            a.plant.as_str(),
            a.storage_location.as_str(),
            a.lot_id.as_ref().map(LotId::as_str).unwrap_or(""),
            a.serial_no.as_ref().map(SerialNo::as_str).unwrap_or(""),
            a.received_date,
            a.unit_cost,
            a.remaining_qty,
            a.remaining_value,
        )
            .cmp(&(
                b.explicit_layer_id.as_deref().unwrap_or(""),
                b.part_id.as_str(),
                b.plant.as_str(),
                b.storage_location.as_str(),
                b.lot_id.as_ref().map(LotId::as_str).unwrap_or(""),
                b.serial_no.as_ref().map(SerialNo::as_str).unwrap_or(""),
                b.received_date,
                b.unit_cost,
                b.remaining_qty,
                b.remaining_value,
            ))
    });

    let mut gl_by_date: BTreeMap<NaiveDate, BTreeMap<&'static str, Decimal>> = BTreeMap::new();
    let mut date_je_ev_ids: BTreeMap<NaiveDate, EventId> = BTreeMap::new();
    if post_opening_gl {
        for layer in &sorted {
            let inv_acct = match layer.inventory_class {
                InventoryClass::Raw => accounts::INVENTORY_RAW,
                InventoryClass::Wip => accounts::INVENTORY_WIP,
                InventoryClass::FinishedGoods => accounts::INVENTORY_FG,
            };
            *gl_by_date
                .entry(layer.received_date)
                .or_default()
                .entry(inv_acct)
                .or_insert(Decimal::ZERO) += layer.remaining_value;
        }
        for (&date, acct_map) in &gl_by_date {
            let total: Decimal = acct_map.values().copied().sum::<Decimal>().round_dp(2);
            if total > Decimal::ZERO {
                let je_id = format!("MIG-OPEN-STOCK-{date}");
                date_je_ev_ids.insert(
                    date,
                    deterministic_event_id("qb-open-stock-je", options.company.as_str(), &je_id),
                );
            }
        }
    }

    let mut layer_envelopes = Vec::with_capacity(sorted.len());
    let mut first_layer_ev_by_date: BTreeMap<NaiveDate, EventId> = BTreeMap::new();
    let mut nat_occ: BTreeMap<(String, String, String, String, String, NaiveDate), usize> =
        BTreeMap::new();
    let mut used_layer_ids: BTreeSet<String> = BTreeSet::new();
    let mut explicit_seen: BTreeSet<String> = BTreeSet::new();

    for (sorted_idx, layer) in sorted.iter().enumerate() {
        let (unique_key, layer_id) = if let Some(ref explicit_id) = layer.explicit_layer_id {
            if !explicit_seen.insert(explicit_id.clone()) {
                return Err(ErpError::Validation(format!(
                    "Duplicate explicit layer_id '{explicit_id}' in stock layers CSV; every inventory layer must have a unique layer_id"
                )));
            }
            used_layer_ids.insert(explicit_id.clone());
            (format!("id:{explicit_id}"), explicit_id.clone())
        } else {
            let lot = layer
                .lot_id
                .as_ref()
                .map(LotId::as_str)
                .unwrap_or("")
                .to_string();
            let serial = layer
                .serial_no
                .as_ref()
                .map(SerialNo::as_str)
                .unwrap_or("")
                .to_string();
            let nat_key = (
                layer.part_id.clone(),
                layer.plant.as_str().to_string(),
                layer.storage_location.as_str().to_string(),
                lot.clone(),
                serial.clone(),
                layer.received_date,
            );
            let occ = nat_occ.entry(nat_key).or_insert(0);
            *occ += 1;
            let occ_n = *occ;
            let sanitize_token = |raw: &str| -> String {
                raw.chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
                    .collect()
            };
            let mut qualifiers: Vec<String> = Vec::new();
            if !layer.plant.as_str().eq_ignore_ascii_case("MAIN") {
                qualifiers.push(sanitize_token(layer.plant.as_str()));
            }
            if !layer.storage_location.as_str().eq_ignore_ascii_case("MAIN") {
                qualifiers.push(sanitize_token(layer.storage_location.as_str()));
            }
            if !lot.is_empty() {
                qualifiers.push(format!("LOT-{}", sanitize_token(&lot)));
            }
            if !serial.is_empty() {
                qualifiers.push(format!("SN-{}", sanitize_token(&serial)));
            }
            let qual_suffix = if qualifiers.is_empty() {
                String::new()
            } else {
                format!("-{}", qualifiers.join("-"))
            };
            let mut seq = occ_n;
            let gen_id = loop {
                let candidate = format!(
                    "MIG-{}-{}{qual_suffix}-{seq:03}",
                    layer.part_id, layer.received_date
                );
                if used_layer_ids.insert(candidate.clone()) {
                    break candidate;
                }
                seq += 1;
            };
            (
                format!(
                    "nat:{}:{}:{}:{}:{}:{}:{occ_n}",
                    layer.part_id,
                    layer.plant.as_str(),
                    layer.storage_location.as_str(),
                    lot,
                    serial,
                    layer.received_date
                ),
                gen_id,
            )
        };
        let ev_id = deterministic_event_id("qb-stock-layer", options.company.as_str(), &unique_key);
        first_layer_ev_by_date
            .entry(layer.received_date)
            .or_insert(ev_id);
        let occurred = Utc.from_utc_datetime(
            &layer
                .received_date
                .and_hms_milli_opt(12, 0, 0, (sorted_idx as u32) % 1000)
                .expect("valid timestamp"),
        );
        let stock_key = StockKey::new(
            options.company.clone(),
            layer.plant.clone(),
            layer.storage_location.clone(),
            PartId::new(&layer.part_id),
            StockBucket::Unrestricted,
            layer.lot_id.clone(),
            layer.serial_no.clone(),
        );
        let payload = StockEventPayload {
            movement_type: MovementType::OpeningStock,
            sap_code: "561".to_string(),
            part_id: PartId::new(&layer.part_id),
            posting_date: layer.received_date,
            reference: format!("Opening stock layer · {}", layer.sku),
            base_unit: layer.unit,
            base_qty: layer.remaining_qty,
            tx_qty: Qty::new(layer.remaining_qty, layer.unit),
            currency: options.currency,
            valuation_method: layer.valuation_method,
            inventory_class: layer.inventory_class,
            total_value: layer.remaining_value,
            variance_account: None,
            variance_amount: None,
            source_key: None,
            dest_key: Some(stock_key.clone()),
            lot_id: layer.lot_id.clone(),
            serial_no: layer.serial_no.clone(),
            order_id: None,
            wbs_id: None,
            partner_company: None,
            wip_delta: Decimal::ZERO,
            layer_deltas: vec![LayerDelta {
                stock_key,
                layer_id,
                received_at: occurred,
                source_event_id: ev_id,
                unit_cost: layer.unit_cost,
                qty_delta: layer.remaining_qty,
                value_delta: layer.remaining_value,
                currency: options.currency,
                base_unit: layer.unit,
                inventory_class: layer.inventory_class,
                valuation_method: layer.valuation_method,
            }],
            reservation_deltas: Vec::new(),
            journal_event_id: date_je_ev_ids.get(&layer.received_date).copied(),
            paired_event_id: None,
            reason: Some("Migrated opening FIFO stock layer".to_string()),
        };
        let mut ev = EventEnvelope::new(
            options.company.clone(),
            Some(layer.plant.clone()),
            &options.actor_id,
            MIGRATION_WRITER_ID,
            "stock",
            format!(
                "{}:{}:{}",
                layer.plant.as_str(),
                layer.storage_location.as_str(),
                layer.part_id
            ),
            "stock.received",
            serde_json::to_value(&payload)?,
        );
        ev.id = ev_id;
        ev.occurred_at = occurred;
        layer_envelopes.push(ev);
    }

    let mut gl_journals = Vec::new();
    if post_opening_gl {
        for (date, acct_map) in gl_by_date {
            let total: Decimal = acct_map.values().copied().sum::<Decimal>().round_dp(2);
            if total <= Decimal::ZERO {
                continue;
            }
            let mut je_lines = Vec::new();
            for (acct, amt) in acct_map {
                let rounded = amt.round_dp(2);
                if rounded > Decimal::ZERO {
                    je_lines.push(JournalLine::debit(
                        acct,
                        rounded,
                        options.currency,
                        "Migrated opening inventory layers",
                    ));
                }
            }
            je_lines.push(JournalLine::credit(
                accounts::COMMON_STOCK,
                total,
                options.currency,
                "Migrated opening inventory offset",
            ));
            let je_id = format!("MIG-OPEN-STOCK-{date}");
            let je = JournalEntry {
                id: je_id.clone(),
                company: options.company.clone(),
                posting_date: date,
                document_date: date,
                period: FiscalPeriod::from_date(date),
                reference: format!("OPEN: Migrated opening stock layers ({date})"),
                source_event_id: first_layer_ev_by_date.get(&date).copied(),
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: options.actor_id.clone(),
            };
            je.validate_balanced()?;
            let mut je_ev = EventEnvelope::new(
                options.company.clone(),
                None,
                &options.actor_id,
                MIGRATION_WRITER_ID,
                "journal",
                je_id.clone(),
                "journal.posted",
                serde_json::to_value(&je)?,
            );
            je_ev.id = date_je_ev_ids[&date];
            je_ev.occurred_at = Utc.from_utc_datetime(
                &date.and_hms_opt(12, 0, 0).expect("noon is valid time"),
            );
            gl_journals.push((je, je_ev));
        }
    }

    Ok((layer_envelopes, gl_journals))
}

fn parse_terms_days_opt(raw: &str) -> Option<u16> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("receipt") || lower.contains("cod") || lower == "cash" {
        return Some(0);
    }
    // Prefer the number immediately following "net" (handles "2% 10 Net 30" cleanly).
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    for pair in tokens.windows(2) {
        if pair[0] == "net"
            && let Ok(days) = pair[1].parse::<u16>()
        {
            return Some(days);
        }
    }
    for tok in tokens.iter().rev() {
        if let Ok(days) = tok.parse::<u16>() {
            return Some(days);
        }
    }
    None
}

fn parse_terms_days(raw: &str) -> u16 {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return 0;
    }
    parse_terms_days_opt(&lower).unwrap_or(30)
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
    use std::sync::Arc;

    use super::*;
    use bomcad_books::{BooksWorkspace, load_accounts_catalog};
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
        let db = Arc::new(TenantDb::open_in_memory().expect("tenant db"));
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
                    ("1200".to_string(), Decimal::from_str("97000.00").unwrap()),
                    ("1500".to_string(), Decimal::from_str("240000.00").unwrap()),
                    ("2100".to_string(), Decimal::from_str("-18450.75").unwrap()),
                    ("2310".to_string(), Decimal::from_str("-65000.00").unwrap()),
                    ("3000".to_string(), Decimal::from_str("-300000.00").unwrap()),
                    ("4010".to_string(), Decimal::from_str("-97000.00").unwrap()),
                    ("6110".to_string(), Decimal::from_str("18450.75").unwrap()),
                    ("6400".to_string(), Decimal::from_str("3240.50").unwrap()),
                ]),
            }),
            business_profile: None,
        };

        // 1. Dry-run preview must NOT persist anything.
        let dry = QuickBooksImporter::import_payload(SAMPLE_FARM_IIF, &db, &opts).expect("dry run");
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
        let committed = QuickBooksImporter::import_payload(SAMPLE_FARM_IIF, &db, &opts).expect("commit");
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
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new("VOSS"),
            books_dir.path().join("attachments"),
            None,
        )
        .expect("open the imported books");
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
        let second =
            QuickBooksImporter::import_payload(SAMPLE_FARM_IIF, &db, &opts).expect("idempotent re-commit");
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
        let report = QuickBooksImporter::import_files_map(&files, &db, &opts)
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

    #[test]
    fn gl_csv_handles_blank_num_generic_ach_account_normal_signs_split_and_hierarchy() {
        let qbd_gl_csv = "\
Callahan Creek Grain & Cattle LLC
General Ledger
January through December 2026

,Type,Date,Num,Name,Memo,Split,Amount,Balance
1100 · Pinnacle Operating Checking,,,,,,,,
,Check,04/05/2026,,Custer Public Power,Center pivot electric,6300 · Farm Utilities,-842.15,99157.85
,Check,04/05/2026,ACH,Farm Credit Services,LOC interest auto-draft,6215 · Interest - Operating LOC,-1250.00,97907.85
,Check,04/05/2026,ACH,Pinnacle Bank,Monthly wire fee,6290 · Bank Charges,-35.00,97872.85
,Deposit,04/10/2026,,Cargill Grain,Corn wire transfer,4010 · Grain Sales,48500.00,146372.85
Total 1100 · Pinnacle Operating Checking,,,,,,,46372.85,146372.85
2100 · Accounts Payable,,,,,,,,
,Bill,03/15/2026,INV-8821,Frontier Co-op,Spring inputs,-SPLIT-,50500.00,50500.00
Total 2100 · Accounts Payable,,,,,,,50500.00,50500.00
2050 · Ag Visa Credit Card,,,,,,,,
,Credit Card Charge,04/08/2026,,Dr. Pat Miller DVM,Spring herd vaccines,6310 · Veterinary,1450.00,1450.00
Total 2050 · Ag Visa Credit Card,,,,,,,1450.00,1450.00
4010 · Grain Sales,,,,,,,,
,Deposit,04/10/2026,,Cargill Grain,Corn wire transfer,1100 · Pinnacle Operating Checking,48500.00,48500.00
Total 4010 · Grain Sales,,,,,,,48500.00,48500.00
6100 · Crop Inputs,,,,,,,,
  6110 · Chemicals,,,,,,,,
,Bill,03/15/2026,INV-8821,Frontier Co-op,Atrazine & Roundup,2100 · Accounts Payable,9500.00,9500.00
  Total 6110 · Chemicals,,,,,,,9500.00,9500.00
  6170 · Fertilizer,,,,,,,,
,Bill,03/15/2026,INV-8821,Frontier Co-op,Anhydrous ammonia,2100 · Accounts Payable,22600.00,22600.00
  Total 6170 · Fertilizer,,,,,,,22600.00,22600.00
  6260 · Seed,,,,,,,,
,Bill,03/15/2026,INV-8821,Frontier Co-op,DKC hybrid corn seed,2100 · Accounts Payable,18400.00,18400.00
  Total 6260 · Seed,,,,,,,18400.00,18400.00
Total 6100 · Crop Inputs,,,,,,,50500.00,50500.00
6215 · Interest - Operating LOC,,,,,,,,
,Check,04/05/2026,ACH,Farm Credit Services,LOC interest auto-draft,1100 · Pinnacle Operating Checking,1250.00,1250.00
Total 6215 · Interest - Operating LOC,,,,,,,1250.00,1250.00
6290 · Bank Charges,,,,,,,,
,Check,04/05/2026,ACH,Pinnacle Bank,Monthly wire fee,1100 · Pinnacle Operating Checking,35.00,35.00
Total 6290 · Bank Charges,,,,,,,35.00,35.00
6300 · Farm Utilities,,,,,,,,
,Check,04/05/2026,,Custer Public Power,Center pivot electric,1100 · Pinnacle Operating Checking,842.15,842.15
Total 6300 · Farm Utilities,,,,,,,842.15,842.15
6310 · Veterinary,,,,,,,,
,Credit Card Charge,04/08/2026,,Dr. Pat Miller DVM,Spring herd vaccines,2050 · Ag Visa Credit Card,1450.00,1450.00
Total 6310 · Veterinary,,,,,,,1450.00,1450.00
TOTAL,,,,,,,0.00,
";

        let db = TenantDb::open_in_memory().expect("db");
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("CALLAHAN"),
            format: QuickBooksFormat::Csv,
            commit: true,
            ..Default::default()
        };
        let report = QuickBooksImporter::import_payload(qbd_gl_csv, &db, &opts).expect("qbd gl");
        assert!(report.balanced, "errors={:?}", report.errors);
        assert!(report.committed);
        // 6 distinct transactions (including 2 separate same-day ACH drafts!)
        assert_eq!(report.journals_persisted, 6);
        assert_eq!(
            report.trial_balance_debits,
            Decimal::from_str("102577.15").unwrap()
        );
        assert_eq!(report.trial_balance_debits, report.trial_balance_credits);
        // QuickBooks uses `-SPLIT-` as a marker for multiple accounts.
        assert!(
            !report
                .trial_balance_lines
                .iter()
                .any(|l| l.account_name.to_ascii_lowercase().contains("split")),
            "must never create a bogus -SPLIT- account: {:?}",
            report.trial_balance_lines
        );
        // Parent:Child hierarchy preserved in MasterStore (`6100 -> 6110/6170/6260`).
        db.with_reader(|conn| {
            let chem = MasterStore::get_account(conn, "CALLAHAN", "6110")?.expect("6110");
            assert_eq!(chem.parent_code, Some(AccountCode::new("6100")));
            let fert = MasterStore::get_account(conn, "CALLAHAN", "6170")?.expect("6170");
            assert_eq!(fert.parent_code, Some(AccountCode::new("6100")));
            let seed = MasterStore::get_account(conn, "CALLAHAN", "6260")?.expect("6260");
            assert_eq!(seed.parent_code, Some(AccountCode::new("6100")));
            Ok(())
        })
        .expect("hierarchy verification");

        // Also verify chronological blank-Num flat CSV using signed negative Credit on Revenue.
        let signed_gl = "\
Date,Type,Num,Name,Account,Memo,Amount
05/01/2026,Deposit,,,1100 Checking,Corn load 1,10000.00
05/01/2026,Deposit,,,4010 Grain Sales,Corn load 1,-10000.00
05/01/2026,Deposit,,,1100 Checking,Corn load 2,7500.00
05/01/2026,Deposit,,,4010 Grain Sales,Corn load 2,-7500.00
";
        let db2 = TenantDb::open_in_memory().expect("db2");
        let rep2 = QuickBooksImporter::import_payload(signed_gl, &db2, &opts).expect("signed gl");
        assert!(rep2.balanced, "errors={:?}", rep2.errors);
        assert!(rep2.committed);
        assert_eq!(rep2.journals_persisted, 2);
        assert_eq!(rep2.trial_balance_debits, Decimal::from_str("17500.00").unwrap());
    }

    #[test]
    fn qbo_json_parses_all_banking_entities_discounts_warnings_and_hydrates_tenant_books() {
        let qbo_json = r#"{
            "Account": [
                { "Id": "1", "AcctNum": "1100", "Name": "Operating Checking", "AccountType": "Bank", "Active": true },
                { "Id": "2", "AcctNum": "1120", "Name": "Undeposited Funds", "AccountType": "Other Current Asset", "AccountSubType": "UndepositedFunds", "Active": true },
                { "Id": "3", "AcctNum": "1200", "Name": "Accounts Receivable", "AccountType": "Accounts Receivable", "Active": true },
                { "Id": "4", "AcctNum": "2050", "Name": "Ag Visa Credit Card", "AccountType": "Credit Card", "Active": true },
                { "Id": "5", "AcctNum": "2100", "Name": "Accounts Payable", "AccountType": "Accounts Payable", "Active": true },
                { "Id": "6", "AcctNum": "2200", "Name": "Sales Tax Payable", "AccountType": "Other Current Liability", "Active": true },
                { "Id": "7", "AcctNum": "4010", "Name": "Grain Sales", "AccountType": "Income", "Active": true },
                { "Id": "8", "AcctNum": "4090", "Name": "Sales Discounts", "AccountType": "Income", "Active": true },
                { "Id": "9", "AcctNum": "6100", "Name": "Crop Inputs", "AccountType": "Expense", "Active": true },
                { "Id": "10", "AcctNum": "6110", "Name": "Chemicals", "AccountType": "Expense", "SubAccount": true, "ParentRef": { "value": "9", "name": "Crop Inputs" }, "Active": true },
                { "Id": "11", "AcctNum": "6310", "Name": "Veterinary", "AccountType": "Expense", "Active": true },
                { "Id": "12", "AcctNum": "6400", "Name": "Fuel & Diesel", "AccountType": "Expense", "Active": true },
                { "Id": "13", "AcctNum": "1110", "Name": "Farm Savings", "AccountType": "Bank", "Active": true }
            ],
            "Customer": [
                { "Id": "100", "DisplayName": "Cargill Grain Elevator", "PrimaryEmailAddr": { "Address": "grain@cargill.example" }, "SalesTermRef": { "name": "Net 15" } }
            ],
            "Vendor": [
                { "Id": "200", "DisplayName": "Dr. Pat Miller DVM", "Vendor1099": true, "TaxIdentifier": "47-1122334" },
                { "Id": "201", "DisplayName": "Frontier Co-op", "Vendor1099": false }
            ],
            "Invoice": [
                {
                    "Id": "INV1",
                    "DocNumber": "INV-2026-01",
                    "TxnDate": "2026-03-01",
                    "DueDate": "2026-03-16",
                    "CustomerRef": { "value": "100", "name": "Cargill Grain Elevator" },
                    "TotalAmt": 9500.00,
                    "Line": [
                        { "Amount": 10000.00, "DetailType": "SalesItemLineDetail", "Description": "Corn delivery", "SalesItemLineDetail": { "AccountRef": { "value": "7", "name": "Grain Sales" } } },
                        { "Amount": 10000.00, "DetailType": "SubTotalLineDetail" },
                        { "Amount": 500.00, "DetailType": "DiscountLineDetail", "Description": "Early pay discount", "DiscountLineDetail": { "DiscountAccountRef": { "value": "8", "name": "Sales Discounts" } } }
                    ]
                }
            ],
            "Payment": [
                {
                    "Id": "PMT1",
                    "PaymentRefNum": "CHK-881",
                    "TxnDate": "2026-03-10",
                    "TotalAmt": 6000.00,
                    "CustomerRef": { "value": "100", "name": "Cargill Grain Elevator" },
                    "DepositToAccountRef": { "value": "2", "name": "Undeposited Funds" },
                    "Line": [
                        { "Amount": 6000.00, "LinkedTxn": [ { "TxnId": "INV1", "TxnType": "Invoice" } ] }
                    ]
                }
            ],
            "Deposit": [
                {
                    "Id": "DEP1",
                    "DocNumber": "DEP-01",
                    "TxnDate": "2026-03-11",
                    "TotalAmt": 6000.00,
                    "DepositToAccountRef": { "value": "1", "name": "Operating Checking" },
                    "Line": [
                        { "Amount": 6000.00, "Description": "Bank deposit of Cargill check", "LinkedTxn": [ { "TxnId": "PMT1", "TxnType": "Payment" } ] }
                    ]
                }
            ],
            "Bill": [
                {
                    "Id": "BILL1",
                    "DocNumber": "FC-900",
                    "TxnDate": "2026-03-05",
                    "DueDate": "2026-04-04",
                    "VendorRef": { "value": "201", "name": "Frontier Co-op" },
                    "TotalAmt": 4000.00,
                    "Line": [
                        { "Amount": 4000.00, "Description": "Herbicide", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "10", "name": "Crop Inputs:Chemicals" } } }
                    ]
                }
            ],
            "BillPayment": [
                {
                    "Id": "BP1",
                    "DocNumber": "1051",
                    "TxnDate": "2026-03-20",
                    "TotalAmt": 2500.00,
                    "PayType": "Check",
                    "VendorRef": { "value": "201", "name": "Frontier Co-op" },
                    "CheckPayment": { "BankAccountRef": { "value": "1", "name": "Operating Checking" } },
                    "Line": [
                        { "Amount": 2500.00, "LinkedTxn": [ { "TxnId": "BILL1", "TxnType": "Bill" } ] }
                    ]
                }
            ],
            "Purchase": [
                {
                    "Id": "PUR1",
                    "DocNumber": "1052",
                    "TxnDate": "2026-03-22",
                    "PaymentType": "Check",
                    "AccountRef": { "value": "1", "name": "Operating Checking" },
                    "EntityRef": { "value": "200", "name": "Dr. Pat Miller DVM", "type": "Vendor" },
                    "TotalAmt": 850.00,
                    "Line": [
                        { "Amount": 850.00, "Description": "Spring herd vaccines", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "11", "name": "Veterinary" } } }
                    ]
                },
                {
                    "Id": "PUR2",
                    "DocNumber": "VISA-44",
                    "TxnDate": "2026-03-24",
                    "PaymentType": "CreditCard",
                    "AccountRef": { "value": "4", "name": "Ag Visa Credit Card" },
                    "TotalAmt": 420.00,
                    "Line": [
                        { "Amount": 420.00, "Description": "Diesel fill-up", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "12", "name": "Fuel & Diesel" } } }
                    ]
                },
                {
                    "Id": "PUR3",
                    "DocNumber": "VISA-CR-1",
                    "TxnDate": "2026-03-25",
                    "PaymentType": "CreditCard",
                    "Credit": true,
                    "AccountRef": { "value": "4", "name": "Ag Visa Credit Card" },
                    "TotalAmt": 20.00,
                    "Line": [
                        { "Amount": 20.00, "Description": "Pump rebate", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "12", "name": "Fuel & Diesel" } } }
                    ]
                }
            ],
            "SalesReceipt": [
                {
                    "Id": "SR1",
                    "DocNumber": "SR-10",
                    "TxnDate": "2026-03-26",
                    "TotalAmt": 450.00,
                    "DepositToAccountRef": { "value": "1", "name": "Operating Checking" },
                    "Line": [
                        { "Amount": 500.00, "DetailType": "SalesItemLineDetail", "Description": "Local hay bale sale", "SalesItemLineDetail": { "AccountRef": { "value": "7", "name": "Grain Sales" } } },
                        { "Amount": 50.00, "DetailType": "DiscountLineDetail", "Description": "Cash discount", "DiscountLineDetail": { "DiscountAccountRef": { "value": "8", "name": "Sales Discounts" } } }
                    ]
                }
            ],
            "CreditMemo": [
                {
                    "Id": "CM1",
                    "DocNumber": "CM-1",
                    "TxnDate": "2026-03-27",
                    "CustomerRef": { "value": "100", "name": "Cargill Grain Elevator" },
                    "TotalAmt": 300.00,
                    "Line": [
                        { "Amount": 300.00, "DetailType": "SalesItemLineDetail", "Description": "Moisture dockage adjustment", "SalesItemLineDetail": { "AccountRef": { "value": "7", "name": "Grain Sales" } } }
                    ]
                }
            ],
            "VendorCredit": [
                {
                    "Id": "VC1",
                    "DocNumber": "VC-1",
                    "TxnDate": "2026-03-28",
                    "VendorRef": { "value": "201", "name": "Frontier Co-op" },
                    "TotalAmt": 200.00,
                    "Line": [
                        { "Amount": 200.00, "Description": "Returned unopened jug", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "10", "name": "Crop Inputs:Chemicals" } } }
                    ]
                }
            ],
            "RefundReceipt": [
                {
                    "Id": "RR1",
                    "DocNumber": "RR-1",
                    "TxnDate": "2026-03-29",
                    "DepositToAccountRef": { "value": "1", "name": "Operating Checking" },
                    "TotalAmt": 50.00,
                    "Line": [
                        { "Amount": 50.00, "DetailType": "SalesItemLineDetail", "Description": "Damaged hay refund", "SalesItemLineDetail": { "AccountRef": { "value": "7", "name": "Grain Sales" } } }
                    ]
                }
            ],
            "Transfer": [
                {
                    "Id": "TR1",
                    "TxnDate": "2026-03-30",
                    "Amount": 1000.00,
                    "FromAccountRef": { "value": "1", "name": "Operating Checking" },
                    "ToAccountRef": { "value": "13", "name": "Farm Savings" },
                    "PrivateNote": "Move reserve cash to savings"
                }
            ],
            "Estimate": [
                { "Id": "EST-1", "TotalAmt": 1500.00 }
            ]
        }"#;

        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).expect("tenant db"));
        let attachments_dir = dir.path().join("attachments");
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("CALLAHAN"),
            format: QuickBooksFormat::QboJson,
            commit: true,
            ..Default::default()
        };

        let report = QuickBooksImporter::import_payload(qbo_json, &db, &opts).expect("qbo full import");

        assert!(report.balanced, "errors={:?}", report.errors);
        assert!(report.committed);
        assert_eq!(report.journals_persisted, 13);
        assert_eq!(report.invoices_hydrated, 1);
        assert_eq!(report.bills_hydrated, 1);
        assert_eq!(report.checks_hydrated, 2);
        assert_eq!(report.vendor_tax_profiles_hydrated, 2);
        assert_eq!(report.service_customers_hydrated, 1);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("Estimate")),
            "unrecognized/non-posting QBO entities MUST emit explicit warning: {:?}",
            report.warnings
        );
        // Open the company's books and verify live subledgers + GL tie-out!
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&db),
            CompanyCode::new("CALLAHAN"),
            attachments_dir.clone(),
            None,
        )
        .expect("open tenant books");

        let catalog = load_accounts_catalog(&ws).expect("catalog");
        assert_eq!(
            catalog
                .get(&AccountCode::new("6110"))
                .and_then(|a| a.parent_code.as_ref()),
            Some(&AccountCode::new("6100"))
        );

        let as_of = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let inv_rep = bomcad_books::list_customer_invoices(&ws, as_of).expect("ar invoices");
        // Invoice $9,500 - Payment $6,000 - CreditMemo $300 = $3,200 open AR!
        assert_eq!(inv_rep.gl_ar_balance, Decimal::from_str("3200.00").unwrap());
        assert_eq!(inv_rep.total_open_invoices, Decimal::from_str("3200.00").unwrap());
        assert!(inv_rep.reconciles_to_gl, "AR subledger must tie out to GL 1200");

        let bill_rep = bomcad_books::list_vendor_bills(&ws, as_of).expect("ap bills");
        // Bill $4,000 - BillPayment $2,500 - VendorCredit $200 = $1,300 open AP!
        assert_eq!(bill_rep.gl_ap_balance, Decimal::from_str("1300.00").unwrap());
        assert_eq!(bill_rep.total_open_bills, Decimal::from_str("1300.00").unwrap());
        assert!(bill_rep.reconciles_to_gl, "AP subledger must tie out to GL 2100");

        let checks = bomcad_books::list_checks(&ws).expect("checks");
        assert_eq!(checks.len(), 2);

        let vtps = bomcad_books::list_vendor_tax_profiles(&ws).expect("vendor tax profiles");
        assert_eq!(vtps.len(), 2);
        let vet = vtps
            .iter()
            .find(|v| v.legal_name == "Dr. Pat Miller DVM")
            .expect("vet profile");
        assert!(vet.track_1099);
        assert_eq!(vet.tin_or_ein, "47-1122334");

        let custs = bomcad_books::list_service_customers(&ws).expect("service customers");
        assert_eq!(custs.len(), 1);

        // Verify Checking (1100) and Ag Visa (2050) balances reflect cash/banking/CC transactions!
        let engine = bomcad_books::build_finance_engine(&ws).expect("engine");
        let tb = engine
            .trial_balance(ws.store(), ws.company(), as_of)
            .expect("tb");
        // Checking: +6000 Dep - 2500 BP - 850 Check + 450 SR - 50 RR - 1000 Transfer = +2050.00
        assert_eq!(
            tb.account_debit_minus_credit("1100"),
            Decimal::from_str("2050.00").unwrap()
        );
        // Ag Visa (2050): -420 charge + 20 credit = -400.00 (credit balance $400.00)
        assert_eq!(
            tb.account_debit_minus_credit("2050"),
            Decimal::from_str("-400.00").unwrap()
        );
        // Undeposited Funds (1120): +6000 Payment - 6000 Deposit = 0.00
        assert_eq!(tb.account_debit_minus_credit("1120"), Decimal::ZERO);

        // Re-commit is 100% idempotent (0 duplicate journals or subledger events).
        let second = QuickBooksImporter::import_payload(qbo_json, &db, &opts).expect("idempotent re-commit");
        assert!(second.committed);
        assert_eq!(second.journals_persisted, 0);
        assert_eq!(second.invoices_hydrated, 0);
        assert_eq!(second.bills_hydrated, 0);
        assert_eq!(second.checks_hydrated, 0);
    }

    #[test]
    fn zip_unpack_and_base64_import_work_and_block_path_traversal() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            zw.start_file("__MACOSX/._coa.csv", opts).unwrap();
            zw.write_all(b"junk").unwrap();
            zw.start_file("export/coa.csv", opts).unwrap();
            zw.write_all(
                b"Account Number,Account Name,Type,Active\n1100,Operating Checking,Bank,true\n4010,Grain Sales,Income,true\n",
            )
            .unwrap();
            zw.start_file("export/gl.csv", opts).unwrap();
            zw.write_all(
                b"Date,Num,Account,Memo,Debit,Credit\n04/12/2026,,1100,Wire,5000.00,\n04/12/2026,,4010,Wire,,5000.00\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }
        let zip_bytes = buf.into_inner();
        let extracted = QuickBooksImporter::unpack_zip_bytes(&zip_bytes).expect("unpack");
        assert_eq!(extracted.len(), 2);
        assert!(extracted.contains_key("coa.csv"));
        assert!(extracted.contains_key("gl.csv"));

        let b64 = base64::engine::general_purpose::STANDARD.encode(&zip_bytes);
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).expect("db"));
        let opts = QuickBooksImportOptions {
            company: CompanyCode::new("ZIPCO"),
            commit: true,
            ..Default::default()
        };
        let uploaded = QuickBooksImporter::unpack_zip_base64(&b64).expect("decode the uploaded zip");
        assert_eq!(uploaded, extracted);
        let report =
            QuickBooksImporter::import_files_map(&uploaded, &db, &opts).expect("zip base64 import");
        assert!(report.balanced, "errors={:?}", report.errors);
        assert!(report.committed);
        assert_eq!(report.accounts_persisted, 2);
        assert_eq!(report.journals_persisted, 1);

        // Path-traversal zip entry must fail closed.
        let mut evil_buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut evil_buf);
            zw.start_file("../escape.csv", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"x").unwrap();
            zw.finish().unwrap();
        }
        assert!(QuickBooksImporter::unpack_zip_bytes(&evil_buf.into_inner()).is_err());
    }
}
