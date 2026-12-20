use std::collections::BTreeMap;

use chrono::NaiveDate;
use rusqlite::OptionalExtension;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, CompanyBranding, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, accounts,
};
use bomcad_finance::{AccountDef, ChartOfAccounts, FinanceEngine, NormalBalance, PostedJournal};
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore, UpsertAccountInput};

use crate::pdf::company_branding_from_workspace;
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, fmt_money_2, round_ccy,
};
use crate::workspace::BooksWorkspace;

/// Extended small-business account codes built cleanly alongside `bomcad_erp_core::accounts`.
pub mod small_biz_accounts {
    pub const CHECKING: &str = bomcad_erp_core::accounts::CASH; // 1100
    pub const SAVINGS: &str = "1110";
    pub const UNDEPOSITED_FUNDS: &str = bomcad_erp_core::accounts::UNDEPOSITED_FUNDS; // 1120
    pub const PROCESSOR_CLEARING: &str = bomcad_erp_core::accounts::PROCESSOR_CLEARING; // 1150
    pub const PREPAID_EXPENSES: &str = bomcad_erp_core::accounts::PREPAID_EXPENSES; // 1400
    pub const FIXED_ASSETS: &str = bomcad_erp_core::accounts::FIXED_ASSETS; // 1500
    pub const ACCUMULATED_DEPRECIATION: &str = bomcad_erp_core::accounts::ACCUMULATED_DEPRECIATION; // 1590
    pub const CREDIT_CARD: &str = bomcad_erp_core::accounts::CREDIT_CARD; // 2050
    pub const EMPLOYER_PAYROLL_TAX_PAYABLE: &str =
        bomcad_erp_core::accounts::EMPLOYER_PAYROLL_TAX_PAYABLE; // 2230
    pub const CREW_TIPS_PAYABLE: &str = bomcad_erp_core::accounts::CREW_TIPS_PAYABLE; // 2250
    pub const OPERATING_LOC: &str = bomcad_erp_core::accounts::OPERATING_LOC; // 2310
    pub const DEFERRED_REVENUE: &str = bomcad_erp_core::accounts::DEFERRED_REVENUE; // 2400
    pub const LOANS_PAYABLE: &str = bomcad_erp_core::accounts::LOANS_PAYABLE; // 2500
    pub const OPENING_EQUITY: &str = bomcad_erp_core::accounts::COMMON_STOCK; // 3000
    pub const OWNERS_DRAW: &str = bomcad_erp_core::accounts::OWNERS_DRAW; // 3300
    pub const SERVICE_REVENUE: &str = bomcad_erp_core::accounts::SERVICE_REVENUE; // 4300
    pub const TIPS_REVENUE: &str = bomcad_erp_core::accounts::TIPS_REVENUE; // 4350
    pub const SUBCONTRACT_COGS: &str = bomcad_erp_core::accounts::SUBCONTRACT_COGS; // 5020
    pub const PROCESSOR_FEES: &str = bomcad_erp_core::accounts::PAYMENT_PROCESSING_FEES; // 6200
    pub const BANK_FEES: &str = bomcad_erp_core::accounts::BANK_FEES; // 6210
    pub const RENT_EXPENSE: &str = bomcad_erp_core::accounts::RENT_LEASE_EXPENSE; // 6300
    pub const SOFTWARE_EXPENSE: &str = bomcad_erp_core::accounts::SOFTWARE_SAAS_EXPENSE; // 6310
    pub const OFFICE_SHOP_SUPPLIES: &str = bomcad_erp_core::accounts::OFFICE_SHOP_SUPPLIES; // 6320
    pub const SHIPPING_FREIGHT: &str = bomcad_erp_core::accounts::SHIPPING_FREIGHT_EXPENSE; // 6330
    pub const MARKETING_EXPENSE: &str = "6340";
    pub const UTILITIES_INSURANCE: &str = "6350";
    pub const CONTRACTORS_EXPENSE: &str = "6360";
    pub const MEALS_TRAVEL: &str = "6370";
    pub const COOP_RETAINED_EQUITY: &str = bomcad_erp_core::accounts::COOP_RETAINED_EQUITY; // 1820
    pub const COOP_PATRONAGE_DIVIDENDS: &str = bomcad_erp_core::accounts::COOP_PATRONAGE_DIVIDENDS; // 4130
    pub const CCC_COMMODITY_LOANS: &str = bomcad_erp_core::accounts::CCC_COMMODITY_LOANS; // 4150
    pub const FORM_4797_SEC_1231_GAIN_LOSS: &str =
        bomcad_erp_core::accounts::FORM_4797_SEC_1231_GAIN_LOSS; // 4910
    pub const FORM_4797_SEC_1245_RECAPTURE: &str =
        bomcad_erp_core::accounts::FORM_4797_SEC_1245_RECAPTURE; // 4920
    pub const WARRANTY_RMA_EXPENSE: &str = bomcad_erp_core::accounts::WARRANTY_RMA_EXPENSE; // 5620
    pub const FUEL_OIL_EXPENSE: &str = bomcad_erp_core::accounts::FUEL_OIL_EXPENSE; // 6400
    pub const DEPRECIATION_EXPENSE: &str = bomcad_erp_core::accounts::DEPRECIATION_EXPENSE; // 6520
    pub const INTEREST_EXPENSE: &str = bomcad_erp_core::accounts::INTEREST_EXPENSE; // 6550
}

/// Functional & semantic role of an account in owner-facing small-business and industry workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRole {
    Bank,
    UndepositedFunds,
    CreditCard,
    OperatingLoc,
    ProcessorClearing,
    Receivable,
    #[serde(alias = "other_current_asset", alias = "prepaid")]
    CurrentAsset,
    Inventory,
    SubcontractorInventory,
    FixedAsset,
    ContraAsset,
    Payable,
    ReceiptClearing,
    TaxPayable,
    PayrollLiability,
    DeferredRevenue,
    #[serde(alias = "loan", alias = "term_loan")]
    LoanPayable,
    Equity,
    Revenue,
    PatronageIncome,
    Form4797Sec1231,
    Form4797Sec1245,
    Cogs,
    WarrantyRma,
    Variance,
    CostAbsorption,
    Payroll,
    Expense,
    Depreciation,
    #[serde(alias = "interest_operating", alias = "interest")]
    LoanInterest,
    #[serde(alias = "interest_mortgage")]
    MortgageInterest,
    Fuel,
    Contractors1099,
    FxRealized,
    FxUnrealized,
    Other,
}

impl AccountRole {
    pub fn is_cash_like(self) -> bool {
        matches!(self, Self::Bank)
    }

    /// Reconcilable accounts included in bank/card/LOC statements, month-end close, and CPA recon PDFs.
    pub fn is_reconcilable(self) -> bool {
        matches!(self, Self::Bank | Self::CreditCard | Self::OperatingLoc)
    }

    /// Constructive-receipt / constructive-payment settlement accounts for Cash-Basis P&L
    /// (IRS Pub. 225: expenses paid via Operating Line of Credit count in the year drawn/paid).
    pub fn is_settlement_like(self) -> bool {
        matches!(
            self,
            Self::Bank
                | Self::UndepositedFunds
                | Self::ProcessorClearing
                | Self::CreditCard
                | Self::OperatingLoc
        )
    }

    /// True for all expense / COGS / depreciation / interest / fuel / payroll / FX roles (T10).
    pub fn is_expense_like(self) -> bool {
        matches!(
            self,
            Self::Expense
                | Self::Cogs
                | Self::WarrantyRma
                | Self::Variance
                | Self::CostAbsorption
                | Self::Payroll
                | Self::Depreciation
                | Self::LoanInterest
                | Self::MortgageInterest
                | Self::Fuel
                | Self::Contractors1099
                | Self::FxRealized
                | Self::FxUnrealized
        )
    }

    /// True for all revenue / gain roles (`Revenue`, `PatronageIncome`, Form 4797 §1231/§1245).
    pub fn is_revenue_like(self) -> bool {
        matches!(
            self,
            Self::Revenue | Self::PatronageIncome | Self::Form4797Sec1231 | Self::Form4797Sec1245
        )
    }

    /// True for inventory asset roles including subcontractor O-stock (`1315`).
    pub fn is_inventory_like(self) -> bool {
        matches!(self, Self::Inventory | Self::SubcontractorInventory)
    }

    /// Maps a [`bomcad_master::MasterAccount::role`] string into a canonical [`AccountRole`].
    pub fn from_master_role(role: Option<&str>, code: &str, account_type: AccountType) -> Self {
        Self::from_master_role_named(role, code, "", account_type)
    }

    /// Maps a [`bomcad_master::MasterAccount::role`] string into a canonical [`AccountRole`],
    /// using the account name so migrated non-FX accounts on `6100`/`6110` are not misclassified.
    pub fn from_master_role_named(
        role: Option<&str>,
        code: &str,
        name: &str,
        account_type: AccountType,
    ) -> Self {
        let Some(raw) = role.map(str::trim).filter(|s| !s.is_empty()) else {
            return infer_standard_role(code, name, account_type);
        };
        match raw.to_ascii_lowercase().as_str() {
            "bank" => Self::Bank,
            "undeposited_funds" => Self::UndepositedFunds,
            "credit_card" => Self::CreditCard,
            "operating_loc" => Self::OperatingLoc,
            "processor_clearing" => Self::ProcessorClearing,
            "receivable" | "intercompany_receivable" => Self::Receivable,
            "current_asset" | "other_current_asset" | "prepaid" => Self::CurrentAsset,
            "subcontractor_inventory" => Self::SubcontractorInventory,
            "inventory" | "intercompany_inventory" => {
                if code == accounts::INVENTORY_AT_SUBCONTRACTOR {
                    Self::SubcontractorInventory
                } else {
                    Self::Inventory
                }
            }
            "fixed_asset" => Self::FixedAsset,
            "contra_asset" | "intercompany_elim" => Self::ContraAsset,
            "payable" | "intercompany_payable" => Self::Payable,
            "receipt_clearing" => Self::ReceiptClearing,
            "clearing" => {
                if code == accounts::UNDEPOSITED_FUNDS {
                    Self::UndepositedFunds
                } else {
                    Self::ReceiptClearing
                }
            }
            "tax_payable" => Self::TaxPayable,
            "payroll_liability" => Self::PayrollLiability,
            "deferred_revenue" => Self::DeferredRevenue,
            "loan" | "term_loan" | "loan_payable" => Self::LoanPayable,
            "equity" | "fx_equity" => Self::Equity,
            "patronage_income" => Self::PatronageIncome,
            "form_4797_sec_1231" => Self::Form4797Sec1231,
            "form_4797_sec_1245" => Self::Form4797Sec1245,
            "revenue" | "intercompany_revenue" => {
                let lower = name.to_ascii_lowercase();
                match code {
                    accounts::COOP_PATRONAGE_DIVIDENDS
                        if lower.is_empty()
                            || lower.contains("patronage")
                            || lower.contains("coop")
                            || lower.contains("co-op")
                            || lower.contains("dividend") =>
                    {
                        Self::PatronageIncome
                    }
                    accounts::FORM_4797_SEC_1231_GAIN_LOSS
                        if lower.is_empty()
                            || lower.contains("4797")
                            || lower.contains("1231")
                            || lower.contains("dispos")
                            || lower.contains("breeding")
                            || lower.contains("cull")
                            || lower.contains("gain")
                            || lower.contains("loss")
                            || lower.contains("sale of") =>
                    {
                        Self::Form4797Sec1231
                    }
                    accounts::FORM_4797_SEC_1245_RECAPTURE
                        if lower.is_empty()
                            || lower.contains("4797")
                            || lower.contains("1245")
                            || lower.contains("recapture")
                            || lower.contains("dispos")
                            || lower.contains("gain")
                            || lower.contains("loss") =>
                    {
                        Self::Form4797Sec1245
                    }
                    _ => Self::Revenue,
                }
            }
            "warranty_rma" => Self::WarrantyRma,
            "cogs" | "intercompany_cogs" => {
                if code == accounts::WARRANTY_RMA_EXPENSE {
                    Self::WarrantyRma
                } else {
                    Self::Cogs
                }
            }
            "variance" => Self::Variance,
            "cost_absorption" => Self::CostAbsorption,
            "payroll" => Self::Payroll,
            "depreciation" => Self::Depreciation,
            "interest_operating" | "loan_interest" | "interest" => Self::LoanInterest,
            "interest_mortgage" | "mortgage_interest" => Self::MortgageInterest,
            "fuel" => Self::Fuel,
            "contractors_1099" => Self::Contractors1099,
            "fx_realized" => Self::FxRealized,
            "fx_unrealized" => Self::FxUnrealized,
            "expense" => Self::Expense,
            "other" => Self::Other,
            _ => infer_standard_role(code, name, account_type),
        }
    }

    /// Canonical snake_case role token persisted into `master_accounts.role`.
    pub fn to_master_role_str(self) -> &'static str {
        match self {
            Self::Bank => "bank",
            Self::UndepositedFunds => "undeposited_funds",
            Self::CreditCard => "credit_card",
            Self::OperatingLoc => "operating_loc",
            Self::ProcessorClearing => "processor_clearing",
            Self::Receivable => "receivable",
            Self::CurrentAsset => "current_asset",
            Self::Inventory => "inventory",
            Self::SubcontractorInventory => "subcontractor_inventory",
            Self::FixedAsset => "fixed_asset",
            Self::ContraAsset => "contra_asset",
            Self::Payable => "payable",
            Self::ReceiptClearing => "receipt_clearing",
            Self::TaxPayable => "tax_payable",
            Self::PayrollLiability => "payroll_liability",
            Self::DeferredRevenue => "deferred_revenue",
            Self::LoanPayable => "term_loan",
            Self::Equity => "equity",
            Self::Revenue => "revenue",
            Self::PatronageIncome => "patronage_income",
            Self::Form4797Sec1231 => "form_4797_sec_1231",
            Self::Form4797Sec1245 => "form_4797_sec_1245",
            Self::Cogs => "cogs",
            Self::WarrantyRma => "warranty_rma",
            Self::Variance => "variance",
            Self::CostAbsorption => "cost_absorption",
            Self::Payroll => "payroll",
            Self::Expense => "expense",
            Self::Depreciation => "depreciation",
            Self::LoanInterest => "interest_operating",
            Self::MortgageInterest => "interest_mortgage",
            Self::Fuel => "fuel",
            Self::Contractors1099 => "contractors_1099",
            Self::FxRealized => "fx_realized",
            Self::FxUnrealized => "fx_unrealized",
            Self::Other => "other",
        }
    }

    /// Explicit Financial Statement Version tag passed to `bomcad_finance::AccountDef::with_fsv_section`
    /// so `IncomeStatement.account_sections` matches UI P&L totals to `$0.00` without code collisions.
    pub fn to_fsv_section(self, account_type: AccountType, code: &str) -> &'static str {
        match account_type {
            AccountType::Revenue => match code {
                accounts::PRODUCT_REVENUE => "product_revenue",
                accounts::ETO_PROJECT_REVENUE => "eto_revenue",
                accounts::SPARE_PARTS_REVENUE => "spare_parts_revenue",
                accounts::INTERCOMPANY_REVENUE => "intercompany_revenue",
                _ => "other_revenue",
            },
            AccountType::Expense => match self {
                Self::Cogs | Self::WarrantyRma => {
                    if matches!(
                        code,
                        accounts::INTERCOMPANY_COGS | accounts::INTERCOMPANY_SELLER_COGS
                    ) {
                        "intercompany_cogs"
                    } else {
                        "cogs"
                    }
                }
                Self::Variance => match code {
                    accounts::PURCHASE_PRICE_VARIANCE => "ppv",
                    accounts::MFG_USAGE_VARIANCE => "mfg_usage_variance",
                    _ => "scrap_variance",
                },
                Self::CostAbsorption => {
                    if code == accounts::MACHINE_OVERHEAD_APPLIED {
                        "machine_overhead"
                    } else {
                        "direct_labor"
                    }
                }
                Self::Payroll => "payroll",
                Self::Depreciation => "depreciation",
                Self::MortgageInterest => "interest_mortgage",
                Self::LoanInterest => "interest_operating",
                Self::Fuel => "fuel",
                Self::Contractors1099 => "contractors_1099",
                Self::FxRealized => "fx_realized",
                Self::FxUnrealized => "fx_unrealized",
                _ => "opex",
            },
            _ => self.to_master_role_str(),
        }
    }
}

/// Persisted small-business account descriptor with active/inactive state, optional parent
/// hierarchy (`parent_code`), and live GL balance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksAccount {
    pub code: AccountCode,
    pub name: String,
    pub account_type: AccountType,
    pub role: AccountRole,
    pub active: bool,
    pub is_system: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_code: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_line_hint: Option<String>,
    /// Natural-sign balance as of query date (Assets/Expenses: Dr-Cr; Liab/Eq/Rev: Cr-Dr).
    #[serde(with = "rust_decimal::serde::str")]
    pub balance: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountCreatedEvent {
    code: AccountCode,
    name: String,
    account_type: AccountType,
    role: AccountRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_code: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tax_line_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountRenamedEvent {
    code: AccountCode,
    new_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountDeactivatedEvent {
    code: AccountCode,
    active: bool,
}

fn de_double_option_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountUpdatedEvent {
    code: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<AccountRole>,
    #[serde(
        default,
        deserialize_with = "de_double_option_string",
        skip_serializing_if = "Option::is_none"
    )]
    tax_line_hint: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "de_double_option_string",
        skip_serializing_if = "Option::is_none"
    )]
    parent_code: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<bool>,
}

/// Request to add a custom small-business account or expense category.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAccountRequest {
    pub code: String,
    pub name: String,
    pub account_type: AccountType,
    pub role: AccountRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_line_hint: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v2 account creation request supporting optional `parent_code` hierarchy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAccountV2Request {
    pub code: String,
    pub name: String,
    pub account_type: AccountType,
    pub role: AccountRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_line_hint: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<CreateAccountRequest> for CreateAccountV2Request {
    fn from(r: CreateAccountRequest) -> Self {
        Self {
            code: r.code,
            name: r.name,
            account_type: r.account_type,
            role: r.role,
            parent_code: None,
            tax_line_hint: r.tax_line_hint,
            sign_off: r.sign_off,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenameAccountRequest {
    pub code: String,
    pub new_name: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeactivateAccountRequest {
    pub code: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to update an account's name, semantic role, Schedule F / Schedule C `tax_line_hint`,
/// `parent_code` hierarchy, or active flag in both EventStore and `MasterStore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateAccountRequest {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<AccountRole>,
    #[serde(
        default,
        deserialize_with = "de_double_option_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub tax_line_hint: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "de_double_option_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_code: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to update company legal identity, tax ID/EIN, postal address, and document branding.
/// Persists to EventStore (`books_branding`) and syncs onto `MasterStore::CompanyRecord` so IRS
/// 1099-IRIS exports and PDFs read them immediately.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateCompanyBrandingRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_name: Option<String>,
    #[serde(
        default,
        alias = "tin",
        alias = "ein",
        alias = "payer_tin",
        skip_serializing_if = "Option::is_none"
    )]
    pub tax_id: Option<String>,
    #[serde(
        default,
        alias = "address",
        alias = "address_line1",
        skip_serializing_if = "Option::is_none"
    )]
    pub street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(
        default,
        alias = "zip",
        alias = "zip_code",
        skip_serializing_if = "Option::is_none"
    )]
    pub postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_iso2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remit_to_note: Option<String>,
    #[serde(default, alias = "logo_base64", skip_serializing_if = "Option::is_none")]
    pub logo_png_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_barcode: Option<bool>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Single account line in an opening balance sheet entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpeningBalanceLine {
    pub account: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    /// Optional explicit side: `"debit"` or `"credit"`. Defaults to the account's natural balance side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
}

/// Request to post an idempotent opening balance entry (never touches revenue/expense).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpeningBalanceRequest {
    pub entry_id: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub memo: String,
    pub lines: Vec<OpeningBalanceLine>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to record an internal transfer (e.g. Checking -> Savings or Checking -> Credit Card payment).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferRequest {
    pub transfer_id: String,
    pub date: NaiveDate,
    /// Account credited (money leaves, e.g. `1100` Checking).
    pub from_account: String,
    /// Account debited (money enters bank `1110`, or reduces liability `2050` Credit Card).
    pub to_account: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn is_core_control_account(code: &str) -> bool {
    matches!(
        code,
        accounts::CASH
            | accounts::ACCOUNTS_RECEIVABLE
            | accounts::ACCOUNTS_PAYABLE
            | accounts::GR_IR_CLEARING
            | accounts::TAX_PAYABLE
            | accounts::WITHHOLDING_TAX_PAYABLE
            | accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
            | accounts::COMMON_STOCK
            | accounts::RETAINED_EARNINGS
            | accounts::PRODUCT_REVENUE
            | accounts::COGS
    )
}

/// Returns the default small-business account catalog extending `ChartOfAccounts::standard()`.
pub fn default_books_accounts() -> BTreeMap<AccountCode, BooksAccount> {
    let mut map = BTreeMap::new();
    let std_coa = ChartOfAccounts::standard();
    for def in std_coa.all() {
        let role = infer_standard_role(def.code.as_str(), &def.name, def.account_type);
        let name = match def.code.as_str() {
            accounts::CASH => "Checking".to_string(),
            accounts::COMMON_STOCK => "Opening Balance Equity".to_string(),
            accounts::GR_IR_CLEARING => "Receipt Clearing (GR/IR)".to_string(),
            accounts::TAX_PAYABLE => "Sales Tax Payable".to_string(),
            _ => def.name.clone(),
        };
        map.insert(
            def.code.clone(),
            BooksAccount {
                code: def.code.clone(),
                name,
                account_type: def.account_type,
                role,
                active: true,
                is_system: is_core_control_account(def.code.as_str()),
                parent_code: None,
                tax_line_hint: None,
                balance: Decimal::ZERO,
            },
        );
    }

    let extras: &[(&str, &str, AccountType, AccountRole, Option<&str>)] = &[
        (small_biz_accounts::SAVINGS, "Business Savings", AccountType::Asset, AccountRole::Bank, None),
        (small_biz_accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", AccountType::Asset, AccountRole::UndepositedFunds, None),
        (small_biz_accounts::PROCESSOR_CLEARING, "Payment Processor Clearing", AccountType::Asset, AccountRole::ProcessorClearing, None),
        (small_biz_accounts::COOP_RETAINED_EQUITY, "Co-op Retained Equity Investment", AccountType::Asset, AccountRole::Other, Some("Form 1099-PATR Retained Equity")),
        (small_biz_accounts::CREDIT_CARD, "Business Credit Card", AccountType::Liability, AccountRole::CreditCard, None),
        (small_biz_accounts::OPERATING_LOC, "Operating Line of Credit", AccountType::Liability, AccountRole::OperatingLoc, Some("Balance Sheet Revolving Operating LOC")),
        (small_biz_accounts::DEFERRED_REVENUE, "Customer Deposits & Deferred Revenue", AccountType::Liability, AccountRole::DeferredRevenue, Some("Unearned Customer Deposits")),
        (small_biz_accounts::LOANS_PAYABLE, "Notes & Loans Payable", AccountType::Liability, AccountRole::LoanPayable, Some("Balance Sheet Term Debt")),
        (small_biz_accounts::OWNERS_DRAW, "Owner's Draw", AccountType::Equity, AccountRole::Equity, None),
        (small_biz_accounts::COOP_PATRONAGE_DIVIDENDS, "Cooperative Distributions", AccountType::Revenue, AccountRole::PatronageIncome, Some("Schedule F Line 3a")),
        (small_biz_accounts::CCC_COMMODITY_LOANS, "CCC Commodity Loans (IRC Sec. 77)", AccountType::Revenue, AccountRole::Revenue, Some("Schedule F Line 5a")),
        (small_biz_accounts::SERVICE_REVENUE, "Service Revenue", AccountType::Revenue, AccountRole::Revenue, Some("Schedule C Line 1")),
        (small_biz_accounts::TIPS_REVENUE, "Tips Revenue", AccountType::Revenue, AccountRole::Revenue, Some("Schedule C Line 1")),
        (small_biz_accounts::FORM_4797_SEC_1231_GAIN_LOSS, "Form 4797 Part I — Sec. 1231 Capital Gain / (Loss)", AccountType::Revenue, AccountRole::Form4797Sec1231, Some("Form 4797 Part I")),
        (small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE, "Form 4797 Part III — Sec. 1245 Ordinary Recapture", AccountType::Revenue, AccountRole::Form4797Sec1245, Some("Form 4797 Part III")),
        (small_biz_accounts::WARRANTY_RMA_EXPENSE, "Warranty & RMA Replacement Expense", AccountType::Expense, AccountRole::WarrantyRma, Some("Warranty / RMA Replacements")),
        (small_biz_accounts::PROCESSOR_FEES, "Payment Processing Fees", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 10")),
        (small_biz_accounts::BANK_FEES, "Bank Service Fees", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 27a")),
        (small_biz_accounts::RENT_EXPENSE, "Rent & Facilities", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 20b")),
        (small_biz_accounts::SOFTWARE_EXPENSE, "Software & Subscriptions", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 18")),
        (small_biz_accounts::OFFICE_SHOP_SUPPLIES, "Office & Shop Supplies", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 22")),
        (small_biz_accounts::SHIPPING_FREIGHT, "Shipping & Freight", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 27a")),
        (small_biz_accounts::MARKETING_EXPENSE, "Marketing & Advertising", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 8")),
        (small_biz_accounts::UTILITIES_INSURANCE, "Utilities & Insurance", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 15/25")),
        (small_biz_accounts::CONTRACTORS_EXPENSE, "Contractors & Professional Services", AccountType::Expense, AccountRole::Contractors1099, Some("Schedule C Line 11/17")),
        (small_biz_accounts::MEALS_TRAVEL, "Meals & Travel", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 24")),
        (small_biz_accounts::FUEL_OIL_EXPENSE, "Fuel & Oil", AccountType::Expense, AccountRole::Fuel, Some("Schedule F Line 19")),
        (small_biz_accounts::DEPRECIATION_EXPENSE, "Depreciation Expense", AccountType::Expense, AccountRole::Depreciation, Some("Form 4562 / Line 13")),
        (small_biz_accounts::INTEREST_EXPENSE, "Interest Expense", AccountType::Expense, AccountRole::LoanInterest, Some("Schedule C Line 16 / Schedule F Line 21")),
    ];

    for &(code, name, acct_type, role, hint) in extras {
        let ac = AccountCode::from(code);
        map.insert(
            ac.clone(),
            BooksAccount {
                code: ac,
                name: name.to_string(),
                account_type: acct_type,
                role,
                active: true,
                is_system: false,
                parent_code: None,
                tax_line_hint: hint.map(ToOwned::to_owned),
                balance: Decimal::ZERO,
            },
        );
    }
    map
}

fn infer_standard_role(code: &str, name: &str, account_type: AccountType) -> AccountRole {
    let lower = name.trim().to_ascii_lowercase();
    let is_fx_name =
        lower.is_empty() || lower.contains("fx") || lower.contains("foreign exchange") || lower.contains("currency");
    let is_prepaid_or_current_name = lower.contains("prepaid")
        || lower.contains("insurance")
        || lower.contains("short-term")
        || lower.contains("short term");
    let is_depr_name = lower.is_empty() || lower.contains("deprec") || lower.contains("amort");
    match code {
        accounts::CASH => AccountRole::Bank,
        accounts::UNDEPOSITED_FUNDS => AccountRole::UndepositedFunds,
        accounts::PROCESSOR_CLEARING => AccountRole::ProcessorClearing,
        accounts::CREDIT_CARD => AccountRole::CreditCard,
        accounts::OPERATING_LOC => AccountRole::OperatingLoc,
        accounts::DEFERRED_REVENUE => AccountRole::DeferredRevenue,
        accounts::LOANS_PAYABLE => AccountRole::LoanPayable,
        accounts::FIXED_ASSETS => {
            if is_prepaid_or_current_name {
                AccountRole::CurrentAsset
            } else {
                AccountRole::FixedAsset
            }
        }
        accounts::ACCUMULATED_DEPRECIATION => AccountRole::ContraAsset,
        accounts::ACCOUNTS_RECEIVABLE | accounts::INTERCOMPANY_RECEIVABLE => AccountRole::Receivable,
        accounts::INVENTORY_AT_SUBCONTRACTOR => AccountRole::SubcontractorInventory,
        accounts::INVENTORY_RAW
        | accounts::INVENTORY_WIP
        | accounts::INVENTORY_FG
        | accounts::INVENTORY_Q_STOCK
        | accounts::INVENTORY_QUARANTINE
        | accounts::INTERCOMPANY_IN_TRANSIT => {
            if is_prepaid_or_current_name {
                AccountRole::CurrentAsset
            } else {
                AccountRole::Inventory
            }
        }
        accounts::ACCOUNTS_PAYABLE | accounts::INTERCOMPANY_PAYABLE => AccountRole::Payable,
        accounts::GR_IR_CLEARING => AccountRole::ReceiptClearing,
        accounts::TAX_PAYABLE
        | accounts::WITHHOLDING_TAX_PAYABLE
        | accounts::EMPLOYER_PAYROLL_TAX_PAYABLE => AccountRole::TaxPayable,
        accounts::CREW_TIPS_PAYABLE => AccountRole::PayrollLiability,
        accounts::COOP_PATRONAGE_DIVIDENDS => {
            if lower.is_empty()
                || lower.contains("patronage")
                || lower.contains("coop")
                || lower.contains("co-op")
                || lower.contains("dividend")
            {
                AccountRole::PatronageIncome
            } else {
                AccountRole::Revenue
            }
        }
        accounts::FORM_4797_SEC_1231_GAIN_LOSS => {
            if lower.is_empty()
                || lower.contains("4797")
                || lower.contains("1231")
                || lower.contains("dispos")
                || lower.contains("breeding")
                || lower.contains("cull")
                || lower.contains("gain")
                || lower.contains("loss")
                || lower.contains("sale of")
            {
                AccountRole::Form4797Sec1231
            } else {
                AccountRole::Revenue
            }
        }
        accounts::FORM_4797_SEC_1245_RECAPTURE => {
            if lower.is_empty()
                || lower.contains("4797")
                || lower.contains("1245")
                || lower.contains("recapture")
                || lower.contains("dispos")
                || lower.contains("gain")
                || lower.contains("loss")
            {
                AccountRole::Form4797Sec1245
            } else {
                AccountRole::Revenue
            }
        }
        accounts::WARRANTY_RMA_EXPENSE => AccountRole::WarrantyRma,
        accounts::COGS
        | accounts::SUBCONTRACT_COGS
        | accounts::INTERCOMPANY_COGS
        | accounts::INTERCOMPANY_SELLER_COGS => AccountRole::Cogs,
        accounts::PURCHASE_PRICE_VARIANCE
        | accounts::MFG_USAGE_VARIANCE
        | accounts::SCRAP_CYCLE_VARIANCE => AccountRole::Variance,
        accounts::DIRECT_LABOR_APPLIED | accounts::MACHINE_OVERHEAD_APPLIED => {
            AccountRole::CostAbsorption
        }
        accounts::PAYROLL_EXPENSE => AccountRole::Payroll,
        accounts::FX_REALIZED_GAIN_LOSS | "6910" => {
            if is_fx_name {
                AccountRole::FxRealized
            } else {
                AccountRole::Expense
            }
        }
        accounts::FX_UNREALIZED_GAIN_LOSS | "6920" => {
            if is_fx_name {
                AccountRole::FxUnrealized
            } else {
                AccountRole::Expense
            }
        }
        accounts::OUTSIDE_SERVICES_EXPENSE => AccountRole::Contractors1099,
        accounts::FUEL_OIL_EXPENSE => AccountRole::Fuel,
        accounts::DEPRECIATION_EXPENSE => {
            if is_depr_name {
                AccountRole::Depreciation
            } else {
                AccountRole::Expense
            }
        }
        accounts::INTEREST_EXPENSE => AccountRole::LoanInterest,
        _ => match account_type {
            AccountType::Equity => AccountRole::Equity,
            AccountType::Revenue => AccountRole::Revenue,
            AccountType::Expense => AccountRole::Expense,
            AccountType::ContraAsset => AccountRole::ContraAsset,
            _ => AccountRole::Other,
        },
    }
}

/// Resolves the canonical active account code for a semantic [`AccountRole`] inside `catalog`,
/// preferring `fallback_code` when it already carries `role`, otherwise picking the profile's
/// active role-tagged account (e.g. `6140` on `ag_farm` vs `6520` on `Standalone`).
pub fn resolve_account_in_catalog(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    role: AccountRole,
    fallback_code: &str,
) -> AccountCode {
    let fb = AccountCode::from(fallback_code.trim());
    if let Some(a) = catalog.get(&fb)
        && a.active
        && a.role == role
    {
        return a.code.clone();
    }
    if let Some(a) = catalog.values().find(|a| a.active && a.role == role) {
        return a.code.clone();
    }
    if role == AccountRole::MortgageInterest
        && let Some(a) = catalog
            .values()
            .find(|a| a.active && a.role == AccountRole::LoanInterest)
    {
        return a.code.clone();
    }
    if let Some(a) = catalog.get(&fb)
        && a.active
    {
        return a.code.clone();
    }
    fb
}

/// Loads the workspace's Chart of Accounts and resolves the active account code for `role`
/// (falling back to `fallback_code` when no account carries that role).
pub fn resolve_account_by_role(
    ws: &BooksWorkspace,
    role: AccountRole,
    fallback_code: &str,
) -> ErpResult<AccountCode> {
    let catalog = load_accounts_catalog(ws)?;
    Ok(resolve_account_in_catalog(&catalog, role, fallback_code))
}

/// Replays custom account events (`books.account_*`) from the workspace's SQLite event store.
///
/// When mounted on a v2 [`bomcad_platform_db::TenantDb`] whose `master_accounts` table is
/// populated (`ProfileOwned`), loads the tenant's canonical profile COA directly without
/// silently overlaying `default_books_accounts()` (preventing cross-industry code collisions).
pub fn load_accounts_catalog(ws: &BooksWorkspace) -> ErpResult<BTreeMap<AccountCode, BooksAccount>> {
    let master_rows = ws.store().with_reader(|conn| {
        let has_accounts: bool = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'master_accounts' LIMIT 1",
                [],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !has_accounts {
            return Ok(Vec::new());
        }
        MasterStore::list_accounts(conn, ws.company().as_str(), true)
    })?;
    let mut accounts_map: BTreeMap<AccountCode, BooksAccount> = if master_rows.is_empty() {
        default_books_accounts()
    } else {
        master_rows
            .into_iter()
            .map(|row| {
                let role = AccountRole::from_master_role_named(
                    row.role.as_deref(),
                    row.code.as_str(),
                    &row.name,
                    row.account_type,
                );
                let account = BooksAccount {
                    code: row.code.clone(),
                    name: row.name,
                    account_type: row.account_type,
                    role,
                    active: row.is_active,
                    is_system: row.is_control,
                    parent_code: row.parent_code,
                    tax_line_hint: row.tax_line_hint,
                    balance: Decimal::ZERO,
                };
                (row.code, account)
            })
            .collect()
    };

    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_account".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    for ev in events {
        match ev.event_type.as_str() {
            "books.account_created" => {
                let p: AccountCreatedEvent = serde_json::from_value(ev.payload)?;
                accounts_map.insert(
                    p.code.clone(),
                    BooksAccount {
                        code: p.code,
                        name: p.name,
                        account_type: p.account_type,
                        role: p.role,
                        active: true,
                        is_system: false,
                        parent_code: p.parent_code,
                        tax_line_hint: p.tax_line_hint,
                        balance: Decimal::ZERO,
                    },
                );
            }
            "books.account_renamed" => {
                let p: AccountRenamedEvent = serde_json::from_value(ev.payload)?;
                if let Some(a) = accounts_map.get_mut(&p.code) {
                    a.name = p.new_name;
                }
            }
            "books.account_status_changed" => {
                let p: AccountDeactivatedEvent = serde_json::from_value(ev.payload)?;
                if let Some(a) = accounts_map.get_mut(&p.code) {
                    a.active = p.active;
                }
            }
            "books.account_updated" => {
                let p: AccountUpdatedEvent = serde_json::from_value(ev.payload)?;
                if let Some(a) = accounts_map.get_mut(&p.code) {
                    if let Some(name) = p.name {
                        a.name = name;
                    }
                    if let Some(role) = p.role {
                        a.role = role;
                    }
                    if let Some(hint) = p.tax_line_hint {
                        a.tax_line_hint = hint;
                    }
                    if let Some(parent) = p.parent_code {
                        a.parent_code = parent.map(AccountCode::new);
                    }
                    if let Some(active) = p.active {
                        a.active = active;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(accounts_map)
}

fn sync_account_to_master_store(ws: &BooksWorkspace, acct: &BooksAccount) -> ErpResult<()> {
    let input = account_input(ws, acct);
    ws.store().with_writer_tx(|tx| {
        MasterStore::upsert_account(tx, &input)?;
        Ok(())
    })
}

pub(crate) fn account_input(ws: &BooksWorkspace, acct: &BooksAccount) -> UpsertAccountInput {
    UpsertAccountInput {
        code: acct.code.clone(),
        company: ws.company().clone(),
        name: acct.name.clone(),
        account_type: acct.account_type,
        parent_code: acct.parent_code.clone(),
        role: Some(acct.role.to_master_role_str().to_string()),
        tax_line_hint: acct.tax_line_hint.clone(),
        is_control: acct.is_system,
        is_active: acct.active,
    }
}

/// Builds a canonical `FinanceEngine` populated with the company's Chart of Accounts
/// and explicit `AccountDef.fsv_section` tags so `IncomeStatement.account_sections` matches
/// UI P&L vertical sums to `$0.00`.
pub fn build_finance_engine(ws: &BooksWorkspace) -> ErpResult<FinanceEngine> {
    let catalog = load_accounts_catalog(ws)?;
    let mut coa = ChartOfAccounts::standard();
    for acct in catalog.values() {
        let mut def = AccountDef::new(acct.code.clone(), acct.name.clone(), acct.account_type)
            .with_fsv_section(acct.role.to_fsv_section(acct.account_type, acct.code.as_str()));
        if matches!(
            acct.code.as_str(),
            accounts::INTERCOMPANY_RECEIVABLE
                | accounts::INTERCOMPANY_PAYABLE
                | accounts::INTERCOMPANY_IN_TRANSIT
                | accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                | accounts::INTERCOMPANY_REVENUE
                | accounts::INTERCOMPANY_COGS
                | accounts::INTERCOMPANY_SELLER_COGS
        ) {
            def = def.intercompany();
        }
        coa.register(def);
    }
    Ok(FinanceEngine::with_coa(BOOKS_WRITER_ID, coa))
}

pub(crate) fn register_entries(ws: &BooksWorkspace) -> ErpResult<Vec<JournalEntry>> {
    FinanceEngine::new(BOOKS_WRITER_ID)
        .load_journal_entries_for_ledger(ws.store(), ws.company(), "0L")
}

pub(crate) fn register_delta(account_type: AccountType, line: &JournalLine) -> Decimal {
    match NormalBalance::for_account_type(account_type) {
        NormalBalance::Debit => line.functional_debit - line.functional_credit,
        NormalBalance::Credit => line.functional_credit - line.functional_debit,
    }
}

/// Each balance is the closing amount of its register. A fiscal trial balance
/// moves earlier income into retained earnings without a register posting.
pub fn list_accounts(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<Vec<BooksAccount>> {
    let mut catalog = load_accounts_catalog(ws)?;
    for entry in register_entries(ws)? {
        if entry.posting_date > as_of {
            break;
        }
        for line in entry.lines {
            if let Some(account) = catalog.get_mut(&line.account) {
                account.balance += register_delta(account.account_type, &line);
            }
        }
    }
    for account in catalog.values_mut() {
        account.balance = round_ccy(account.balance, ws.currency());
    }
    Ok(catalog.into_values().collect())
}

/// Adds a custom account/category (with optional `parent_code` hierarchy) to the company's chart.
pub fn create_account(
    ws: &BooksWorkspace,
    req: impl Into<CreateAccountV2Request>,
) -> ErpResult<BooksAccount> {
    let (created, event) = prepare_account(ws, req.into())?;
    ws.store().append(&[event])?;
    sync_account_to_master_store(ws, &created)?;
    Ok(created)
}

pub(crate) fn prepare_account(
    ws: &BooksWorkspace,
    req: CreateAccountV2Request,
) -> ErpResult<(BooksAccount, EventEnvelope)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.accounts.create")?;
    prepare_account_by(ws, &actor, req)
}

/// Stages a new account for `actor`, whom the caller has already authorized.
pub(crate) fn prepare_account_by(
    ws: &BooksWorkspace,
    actor: &bomcad_erp_core::Actor,
    req: CreateAccountV2Request,
) -> ErpResult<(BooksAccount, EventEnvelope)> {
    let code_str = req.code.trim();
    let name_str = req.name.trim();
    if code_str.is_empty() || name_str.is_empty() {
        return Err(ErpError::Validation(
            "account code and name must not be empty".into(),
        ));
    }
    let catalog = load_accounts_catalog(ws)?;
    let code = AccountCode::from(code_str);
    if let Some(existing) = catalog.get(&code) {
        let created_events = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_account".to_string()),
            aggregate_id: Some(code_str.to_string()),
            event_type: Some("books.account_created".to_string()),
            ..Default::default()
        })?;
        let engine = build_finance_engine(ws)?;
        let entries = engine.load_journal_entries(ws.store(), ws.company())?;
        let has_postings = entries
            .iter()
            .any(|e| e.lines.iter().any(|l| l.account == code));
        let can_customize_unused_template = !existing.is_system
            && created_events.is_empty()
            && !has_postings
            && existing.account_type == req.account_type;
        if !can_customize_unused_template {
            return Err(ErpError::Validation(format!(
                "account '{code_str}' already exists"
            )));
        }
    }

    let parent_code = match req.parent_code.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p_str) => {
            if p_str == code_str {
                return Err(ErpError::Validation(format!(
                    "account '{code_str}' cannot be its own parent_code"
                )));
            }
            let p_code = AccountCode::from(p_str);
            if !catalog.contains_key(&p_code) {
                return Err(ErpError::NotFound(format!(
                    "parent account '{p_str}' not found"
                )));
            }
            Some(p_code)
        }
        None => None,
    };

    let payload = AccountCreatedEvent {
        code: code.clone(),
        name: name_str.to_string(),
        account_type: req.account_type,
        role: req.role,
        parent_code: parent_code.clone(),
        tax_line_hint: req.tax_line_hint.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_account",
        code_str,
        "books.account_created",
        serde_json::to_value(&payload)?,
    );
    let created = BooksAccount {
        code,
        name: name_str.to_string(),
        account_type: req.account_type,
        role: req.role,
        active: true,
        is_system: false,
        parent_code,
        tax_line_hint: req.tax_line_hint,
        balance: Decimal::ZERO,
    };
    Ok((created, ev))
}

/// Renames an existing account while preserving all historical journal entries.
pub fn rename_account(ws: &BooksWorkspace, req: RenameAccountRequest) -> ErpResult<BooksAccount> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.accounts.rename")?;
    let code_str = req.code.trim();
    let new_name = req.new_name.trim();
    if new_name.is_empty() {
        return Err(ErpError::Validation("new_name must not be empty".into()));
    }
    let mut catalog = load_accounts_catalog(ws)?;
    let code = AccountCode::from(code_str);
    let acct = catalog
        .get_mut(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{code_str}' not found")))?;
    let payload = AccountRenamedEvent {
        code: code.clone(),
        new_name: new_name.to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_account",
        code_str,
        "books.account_renamed",
        serde_json::to_value(&payload)?,
    );
    ws.store().append(&[ev])?;
    acct.name = new_name.to_string();
    sync_account_to_master_store(ws, acct)?;
    Ok(acct.clone())
}

/// Activates or deactivates any account. Any zero-balance unused account (including industrial/SAP
/// control accounts) may be deactivated so small businesses are never locked into unused enterprise
/// accounts; accounts carrying an active Balance Sheet balance must be cleared to `0.00` first.
pub fn set_account_active(
    ws: &BooksWorkspace,
    req: DeactivateAccountRequest,
) -> ErpResult<BooksAccount> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.accounts.deactivate")?;
    let code_str = req.code.trim();
    let mut catalog = load_accounts_catalog(ws)?;
    let code = AccountCode::from(code_str);
    let acct = catalog
        .get_mut(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{code_str}' not found")))?;
    if !req.active {
        let engine = build_finance_engine(ws)?;
        let tb = engine.trial_balance(ws.store(), ws.company(), NaiveDate::MAX)?;
        let bal = tb.account_debit_minus_credit(code_str);
        let is_balance_sheet = !matches!(acct.account_type, AccountType::Revenue | AccountType::Expense);
        if !bal.is_zero() && (acct.is_system || is_balance_sheet) {
            return Err(ErpError::Validation(format!(
                "cannot deactivate account '{code_str}' ({}) while it carries a non-zero balance ({})",
                acct.name,
                fmt_money_2(bal.abs())
            )));
        }
    }
    let payload = AccountDeactivatedEvent {
        code: code.clone(),
        active: req.active,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_account",
        code_str,
        "books.account_status_changed",
        serde_json::to_value(&payload)?,
    );
    ws.store().append(&[ev])?;
    acct.active = req.active;
    sync_account_to_master_store(ws, acct)?;
    Ok(acct.clone())
}

/// Updates an existing account's name, semantic role, Schedule F / Schedule C `tax_line_hint`,
/// `parent_code` hierarchy, and/or active status in EventStore AND syncs to `MasterStore`.
pub fn update_account(ws: &BooksWorkspace, req: UpdateAccountRequest) -> ErpResult<BooksAccount> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.accounts.update")?;
    let code_str = req.code.trim();
    if code_str.is_empty() {
        return Err(ErpError::Validation("account code must not be empty".into()));
    }
    let mut catalog = load_accounts_catalog(ws)?;
    let code = AccountCode::from(code_str);
    if !catalog.contains_key(&code) {
        return Err(ErpError::NotFound(format!("account '{code_str}' not found")));
    }

    let next_name = match req.name {
        Some(ref raw) => {
            let t = raw.trim();
            if t.is_empty() {
                return Err(ErpError::Validation("account name must not be empty".into()));
            }
            Some(t.to_string())
        }
        None => None,
    };

    let next_hint: Option<Option<String>> = req.tax_line_hint.map(|opt| {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });

    let next_parent: Option<Option<String>> = match req.parent_code {
        Some(opt) => match opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(p_str) => {
                if p_str == code_str {
                    return Err(ErpError::Validation(format!(
                        "account '{code_str}' cannot be its own parent_code"
                    )));
                }
                let p_code = AccountCode::from(p_str);
                if !catalog.contains_key(&p_code) {
                    return Err(ErpError::NotFound(format!(
                        "parent account '{p_str}' not found"
                    )));
                }
                Some(Some(p_str.to_string()))
            }
            None => Some(None),
        },
        None => None,
    };

    if let Some(false) = req.active {
        let acct_ref = &catalog[&code];
        let engine = build_finance_engine(ws)?;
        let tb = engine.trial_balance(ws.store(), ws.company(), NaiveDate::MAX)?;
        let bal = tb.account_debit_minus_credit(code_str);
        let is_balance_sheet = !matches!(
            acct_ref.account_type,
            AccountType::Revenue | AccountType::Expense
        );
        if !bal.is_zero() && (acct_ref.is_system || is_balance_sheet) {
            return Err(ErpError::Validation(format!(
                "cannot deactivate account '{code_str}' ({}) while it carries a non-zero balance ({})",
                acct_ref.name,
                fmt_money_2(bal.abs())
            )));
        }
    }

    let payload = AccountUpdatedEvent {
        code: code.clone(),
        name: next_name.clone(),
        role: req.role,
        tax_line_hint: next_hint.clone(),
        parent_code: next_parent.clone(),
        active: req.active,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_account",
        code_str,
        "books.account_updated",
        serde_json::to_value(&payload)?,
    );
    ws.store().append(&[ev])?;

    let acct = catalog
        .get_mut(&code)
        .expect("verified account existence above");
    if let Some(name) = next_name {
        acct.name = name;
    }
    if let Some(role) = req.role {
        acct.role = role;
    }
    if let Some(hint) = next_hint {
        acct.tax_line_hint = hint;
    }
    if let Some(parent) = next_parent {
        acct.parent_code = parent.map(AccountCode::new);
    }
    if let Some(active) = req.active {
        acct.active = active;
    }
    sync_account_to_master_store(ws, acct)?;
    Ok(acct.clone())
}

/// Returns the workspace's active company identity, TIN/EIN, postal address, and branding.
pub fn get_company_branding(ws: &BooksWorkspace) -> CompanyBranding {
    let mut branding = company_branding_from_workspace(ws);
    if let Ok(Some(stored)) = ws
        .store()
        .with_reader(|conn| MasterStore::get::<CompanyRecord>(conn, ws.company().as_str()))
    {
        let c = stored.data;
        if branding.phone.trim().is_empty()
            && let Some(p) = c.phone
        {
            branding.phone = p;
        }
        if branding.email.trim().is_empty()
            && let Some(e) = c.email
        {
            branding.email = e;
        }
        if branding.website.trim().is_empty()
            && let Some(w) = c.website
        {
            branding.website = w;
        }
        if branding.remit_to_note.trim().is_empty()
            && let Some(r) = c.remit_to_note
        {
            branding.remit_to_note = r;
        }
        if branding.logo_png_base64.is_none() {
            branding.logo_png_base64 = c.logo_base64;
        }
        if !branding.show_barcode {
            branding.show_barcode = c.show_barcode;
        }
    }
    branding
}

/// Updates company legal name, tax ID/EIN, postal address, and document branding (`books.company.branding.set`).
/// Persists to EventStore AND syncs to `MasterStore::CompanyRecord` so `payer_from_workspace` in
/// 1099-IRIS and all PDFs read the updated values immediately.
pub fn update_company_branding(
    ws: &BooksWorkspace,
    req: UpdateCompanyBrandingRequest,
) -> ErpResult<CompanyBranding> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.company.branding.set")?;

    let mut branding = get_company_branding(ws);
    if let Some(v) = req.legal_name {
        let t = v.trim();
        if !t.is_empty() {
            branding.legal_name = t.to_string();
        }
    }
    if let Some(v) = req.tax_id {
        branding.tax_id = v.trim().to_string();
    }
    if let Some(v) = req.street {
        branding.street = v.trim().to_string();
    }
    if let Some(v) = req.city {
        branding.city = v.trim().to_string();
    }
    if let Some(v) = req.state {
        let t = v.trim();
        branding.state = if t.len() == 2 {
            t.to_ascii_uppercase()
        } else {
            t.to_string()
        };
    }
    if let Some(v) = req.postal_code {
        branding.postal_code = v.trim().to_string();
    }
    if let Some(v) = req.country_iso2 {
        let t = v.trim();
        branding.country_iso2 = if t.is_empty() {
            "US".to_string()
        } else {
            t.to_ascii_uppercase()
        };
    }
    if branding.country_iso2.trim().is_empty() {
        branding.country_iso2 = "US".to_string();
    }
    if let Some(v) = req.phone {
        branding.phone = v.trim().to_string();
    }
    if let Some(v) = req.email {
        branding.email = v.trim().to_string();
    }
    if let Some(v) = req.website {
        branding.website = v.trim().to_string();
    }
    if let Some(v) = req.remit_to_note {
        branding.remit_to_note = v.trim().to_string();
    }
    if let Some(v) = req.logo_png_base64 {
        let t = v.trim();
        branding.logo_png_base64 = if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        };
    }
    if let Some(v) = req.show_barcode {
        branding.show_barcode = v;
    }

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_branding",
        ws.company().as_str(),
        "books.branding_updated",
        serde_json::to_value(&branding)?,
    );
    ws.store().append(&[ev])?;

    let opt_str = |s: &str| {
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    };

    ws.store().with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        if let Some(existing) = MasterStore::get::<CompanyRecord>(tx, ws.company().as_str())? {
            let mut rec = existing.data;
            if !branding.legal_name.trim().is_empty() {
                rec.legal_name = branding.legal_name.clone();
            }
            rec.tax_id = branding.tax_id.clone();
            rec.street = branding.street.clone();
            rec.city = branding.city.clone();
            rec.state = branding.state.clone();
            rec.postal_code = branding.postal_code.clone();
            rec.country_iso2 = branding.country_iso2.clone();
            rec.phone = opt_str(&branding.phone);
            rec.email = opt_str(&branding.email);
            rec.website = opt_str(&branding.website);
            rec.remit_to_note = opt_str(&branding.remit_to_note);
            rec.logo_base64 = branding.logo_png_base64.clone();
            rec.show_barcode = branding.show_barcode;
            MasterStore::update(tx, &rec, existing.version)?;
        } else {
            let rec = CompanyRecord {
                company_code: ws.company().clone(),
                legal_name: if branding.legal_name.trim().is_empty() {
                    ws.company_details().legal_name.clone()
                } else {
                    branding.legal_name.clone()
                },
                business_profile: ws.business_profile().unwrap_or(BusinessProfile::SmbGeneral),
                base_currency: ws.currency(),
                fiscal_year_start_month: ws.company_details().fiscal_year_start_month,
                tax_id: branding.tax_id.clone(),
                street: branding.street.clone(),
                city: branding.city.clone(),
                state: branding.state.clone(),
                postal_code: branding.postal_code.clone(),
                country_iso2: branding.country_iso2.clone(),
                phone: opt_str(&branding.phone),
                email: opt_str(&branding.email),
                website: opt_str(&branding.website),
                remit_to_note: opt_str(&branding.remit_to_note),
                logo_base64: branding.logo_png_base64.clone(),
                show_barcode: branding.show_barcode,
                multi_entity_group_id: None,
            };
            MasterStore::create(tx, &rec)?;
        }
        Ok(())
    })?;

    Ok(branding)
}

pub fn require_active_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code_str: &str,
) -> ErpResult<BooksAccount> {
    let code = AccountCode::from(code_str.trim());
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("unknown account '{code_str}'")))?;
    if !acct.active {
        return Err(ErpError::Validation(format!(
            "account '{}' ({}) is deactivated and cannot receive new postings",
            acct.code.as_str(),
            acct.name
        )));
    }
    Ok(acct.clone())
}

/// Records balanced opening balances (assets/liabilities/equity only — never touches income/expense).
/// Idempotent by `entry_id`.
pub fn record_opening_balances(
    ws: &BooksWorkspace,
    req: OpeningBalanceRequest,
) -> ErpResult<PostedJournal> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.opening.record")?;
    let entry_id = req.entry_id.trim();
    if entry_id.is_empty() {
        return Err(ErpError::Validation("entry_id must not be empty".into()));
    }
    if req.lines.len() < 2 {
        return Err(ErpError::Validation(
            "opening balance requires at least two lines".into(),
        ));
    }

    let je_id = format!("OPEN-{entry_id}");
    if let Some(existing) = find_existing_journal(ws, &je_id)? {
        return Ok(existing);
    }

    let catalog = load_accounts_catalog(ws)?;
    let ccy = ws.currency();
    let memo = if req.memo.trim().is_empty() {
        "Opening balance".to_string()
    } else {
        req.memo.trim().to_string()
    };

    let mut journal_lines = Vec::with_capacity(req.lines.len());
    for l in &req.lines {
        let acct = require_active_account(&catalog, &l.account)?;
        if matches!(acct.account_type, AccountType::Revenue | AccountType::Expense) {
            return Err(ErpError::Validation(format!(
                "opening balance cannot post to P&L account '{}' ({}); use Balance Sheet accounts only",
                acct.code.as_str(),
                acct.name
            )));
        }
        let amt = round_ccy(l.amount, ccy);
        if amt <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "opening balance amount for '{}' must be positive",
                acct.code.as_str()
            )));
        }
        let is_debit = match l.side.as_deref().map(str::trim) {
            Some("debit") | Some("DEBIT") | Some("dr") => true,
            Some("credit") | Some("CREDIT") | Some("cr") => false,
            None | Some("") => matches!(acct.account_type, AccountType::Asset),
            Some(other) => {
                return Err(ErpError::Validation(format!(
                    "invalid side '{other}': expected 'debit' or 'credit'"
                )));
            }
        };
        let line_memo = format!("{memo} — {}", acct.name);
        journal_lines.push(if is_debit {
            JournalLine::debit(acct.code, amt, ccy, line_memo)
        } else {
            JournalLine::credit(acct.code, amt, ccy, line_memo)
        });
    }

    let entry = JournalEntry {
        id: je_id,
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("OPEN:{entry_id}"),
        source_event_id: None,
        reverses_entry_id: None,
        lines: journal_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;
    let opening_meta = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_opening",
        entry_id,
        "books.opening_recorded",
        serde_json::json!({
            "entry_id": entry_id,
            "journal_entry_id": posted.entry.id,
            "date": req.date,
        }),
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[je_ev, opening_meta])?;
    Ok(posted)
}

/// Records an internal bank transfer or credit-card payment from bank (`Dr to_account / Cr from_account`).
/// Never touches Revenue or Expense. Idempotent by `transfer_id`.
pub fn record_transfer(ws: &BooksWorkspace, req: TransferRequest) -> ErpResult<PostedJournal> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.transfer.record")?;
    let tid = req.transfer_id.trim();
    if tid.is_empty() {
        return Err(ErpError::Validation("transfer_id must not be empty".into()));
    }
    let je_id = format!("XFER-{tid}");
    if let Some(existing) = find_existing_journal(ws, &je_id)? {
        return Ok(existing);
    }

    let catalog = load_accounts_catalog(ws)?;
    let from = require_active_account(&catalog, &req.from_account)?;
    let to = require_active_account(&catalog, &req.to_account)?;
    if from.code == to.code {
        return Err(ErpError::Validation(
            "transfer from_account and to_account must differ".into(),
        ));
    }
    if matches!(from.account_type, AccountType::Revenue | AccountType::Expense)
        || matches!(to.account_type, AccountType::Revenue | AccountType::Expense)
    {
        return Err(ErpError::Validation(
            "internal transfers may only move balances between Balance Sheet accounts (never P&L)"
                .into(),
        ));
    }

    let ccy = ws.currency();
    let amt = round_ccy(req.amount, ccy);
    if amt <= Decimal::ZERO {
        return Err(ErpError::Validation("transfer amount must be positive".into()));
    }
    let memo = if req.memo.trim().is_empty() {
        format!("Transfer {} → {} ({})", from.name, to.name, fmt_money_2(amt))
    } else {
        req.memo.trim().to_string()
    };

    let entry = JournalEntry {
        id: je_id,
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: tid.to_string(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(to.code, amt, ccy, memo.clone()),
            JournalLine::credit(from.code, amt, ccy, memo),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    engine.post_journal(ws.store(), &actor, entry)
}

/// Checks if a canonical `journal.posted` event with `je_id` already exists for idempotency.
pub fn find_existing_journal(ws: &BooksWorkspace, je_id: &str) -> ErpResult<Option<PostedJournal>> {
    let existing = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        aggregate_id: Some(je_id.to_string()),
        event_type: Some("journal.posted".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = existing.into_iter().next() {
        let entry: JournalEntry = serde_json::from_value(ev.payload)?;
        return Ok(Some(PostedJournal {
            event_id: ev.id,
            entry,
        }));
    }
    let _ = date_to_utc;
    Ok(None)
}
