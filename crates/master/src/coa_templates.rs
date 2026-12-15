use bomcad_erp_core::{AccountCode, AccountType, CompanyCode, ErpError, ErpResult, accounts};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::types::{BusinessProfile, default_true};

/// Persisted Chart-of-Accounts entry stored in `master_accounts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterAccount {
    pub code: AccountCode,
    pub company: CompanyCode,
    pub name: String,
    pub account_type: AccountType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_code: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_line_hint: Option<String>,
    #[serde(default)]
    pub is_control: bool,
    #[serde(default = "default_true")]
    pub is_active: bool,
    pub updated_at: DateTime<Utc>,
}

/// Input payload for creating, renaming, re-nesting, or updating a Chart-of-Accounts entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertAccountInput {
    pub code: AccountCode,
    pub company: CompanyCode,
    pub name: String,
    pub account_type: AccountType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_code: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_line_hint: Option<String>,
    #[serde(default)]
    pub is_control: bool,
    #[serde(default = "default_true")]
    pub is_active: bool,
}

/// Industry COA template row seeded into `master_accounts` for a company profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CoaTemplateAccount {
    pub code: &'static str,
    pub name: &'static str,
    pub account_type: AccountType,
    pub parent_code: Option<&'static str>,
    pub role: Option<&'static str>,
    pub tax_line_hint: Option<&'static str>,
    pub is_control: bool,
}

const fn acct(
    code: &'static str,
    name: &'static str,
    account_type: AccountType,
    parent_code: Option<&'static str>,
    role: Option<&'static str>,
    tax_line_hint: Option<&'static str>,
    is_control: bool,
) -> CoaTemplateAccount {
    CoaTemplateAccount {
        code,
        name,
        account_type,
        parent_code,
        role,
        tax_line_hint,
        is_control,
    }
}

/// Canonical snake_case database representation of [`AccountType`].
pub const fn account_type_to_str(account_type: AccountType) -> &'static str {
    match account_type {
        AccountType::Asset => "asset",
        AccountType::Liability => "liability",
        AccountType::Equity => "equity",
        AccountType::Revenue => "revenue",
        AccountType::Expense => "expense",
        AccountType::ContraAsset => "contra_asset",
        AccountType::Clearing => "clearing",
    }
}

/// Parses a snake_case [`AccountType`] stored in `master_accounts`.
pub fn account_type_from_str(s: &str) -> ErpResult<AccountType> {
    match s.trim().to_ascii_lowercase().as_str() {
        "asset" => Ok(AccountType::Asset),
        "liability" => Ok(AccountType::Liability),
        "equity" => Ok(AccountType::Equity),
        "revenue" => Ok(AccountType::Revenue),
        "expense" => Ok(AccountType::Expense),
        "contra_asset" => Ok(AccountType::ContraAsset),
        "clearing" => Ok(AccountType::Clearing),
        other => Err(ErpError::Validation(format!(
            "unknown account_type '{other}'"
        ))),
    }
}

/// Returns the curated Chart of Accounts template for the given [`BusinessProfile`].
///
/// Only non-zero-balance control accounts resist deactivation; every unused account can be
/// deactivated, renamed, or nested under `parent_code`.
pub fn coa_template_for_profile(profile: BusinessProfile) -> Vec<CoaTemplateAccount> {
    match profile {
        BusinessProfile::AgFarm => ag_farm_template(),
        BusinessProfile::LocalService => local_service_template(),
        BusinessProfile::SmbGeneral => smb_general_template(),
        BusinessProfile::HardwareD2c => hardware_d2c_template(),
        BusinessProfile::CncJobShop => cnc_job_shop_template(),
        BusinessProfile::EnterpriseMfg => enterprise_mfg_template(),
    }
}

/// Single-source-of-truth lookup for an account definition within a [`BusinessProfile`] template.
pub fn template_account_for_profile(
    profile: BusinessProfile,
    code: &str,
) -> Option<CoaTemplateAccount> {
    let trimmed = code.trim();
    coa_template_for_profile(profile)
        .into_iter()
        .find(|row| row.code == trimmed)
}

/// Single-source-of-truth lookup for an `ag_farm` template account by GL code.
pub fn ag_farm_template_account(code: &str) -> Option<CoaTemplateAccount> {
    template_account_for_profile(BusinessProfile::AgFarm, code)
}

/// Single-source-of-truth IRS Schedule F / Form 4797 line hint for an `ag_farm` GL code.
/// Every farm report, CPA ZIP export, and PcMars importer MUST read from this lookup rather than
/// maintaining hardcoded duplicate account tables.
pub fn ag_farm_schedule_f_line_hint(code: &str) -> Option<&'static str> {
    ag_farm_template_account(code).and_then(|row| row.tax_line_hint)
}

/// IRS Schedule F + Form 4797 agricultural & farm Chart of Accounts (zero SAP intercompany clutter).
fn ag_farm_template() -> Vec<CoaTemplateAccount> {
    use AccountType::*;
    vec![
        // Assets
        acct("1000", "Farm Assets", Asset, None, None, None, false),
        acct(accounts::CASH, "Farm Checking", Asset, Some("1000"), Some("bank"), None, false),
        acct("1110", "Farm Savings", Asset, Some(accounts::CASH), Some("bank"), None, false),
        acct(accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", Asset, Some(accounts::CASH), Some("undeposited_funds"), None, false),
        acct(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", Asset, Some("1000"), Some("receivable"), None, true),
        acct("1350", "Grain & Crop Inventory", Asset, Some("1000"), Some("inventory"), None, false),
        acct("1360", "Feeder Livestock Held for Resale", Asset, Some("1000"), Some("inventory"), Some("Schedule F Line 1b (cost basis on resale)"), false),
        acct("1370", "Prepaid Farm Supplies & Seed", Asset, Some("1000"), Some("other"), None, false),
        acct("1500", "Farm Machinery & Equipment", Asset, Some("1000"), Some("fixed_asset"), None, false),
        acct("1510", "Barns, Grain Bins & Improvements", Asset, Some("1500"), Some("fixed_asset"), None, false),
        acct("1520", "Purchased Breeding Livestock", Asset, Some("1500"), Some("fixed_asset"), Some("Form 4797 / MACRS 5-Yr Breeding"), false),
        acct("1530", "Farmland", Asset, Some("1500"), Some("fixed_asset"), None, false),
        acct("1590", "Accumulated Depreciation — Farm", ContraAsset, Some("1500"), Some("contra_asset"), Some("Schedule F Line 14"), false),
        acct(accounts::COOP_RETAINED_EQUITY, "Co-op Retained Equity Investment", Asset, Some("1000"), Some("other"), Some("Form 1099-PATR Retained Patronage Equity"), false),
        // Liabilities
        acct("2000", "Farm Liabilities", Liability, None, None, None, false),
        acct("2050", "Farm Credit Card", Liability, Some("2000"), Some("credit_card"), None, false),
        acct(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", Liability, Some("2000"), Some("payable"), None, true),
        acct(accounts::TAX_PAYABLE, "Payroll & Sales Taxes Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE, "Employer Payroll Tax Payable", Liability, Some("2000"), Some("tax_payable"), Some("Form 943 / Form 940"), false),
        acct(accounts::DEFERRED_REVENUE, "Deferred Revenue & Customer Prepayments", Liability, Some("2000"), Some("deferred_revenue"), None, false),
        acct("2500", "Farm Loans & Credit Lines", Liability, Some("2000"), Some("loan"), None, false),
        acct("2510", "Farm Credit Operating LOC", Liability, Some("2500"), Some("operating_loc"), None, false),
        acct("2520", "Combine & Machinery Term Loan", Liability, Some("2500"), Some("term_loan"), None, false),
        acct("2530", "Farmland Mortgage Payable", Liability, Some("2500"), Some("term_loan"), None, false),
        // Equity
        acct(accounts::COMMON_STOCK, "Owner's Farm Capital", Equity, None, Some("equity"), None, false),
        acct(accounts::RETAINED_EARNINGS, "Retained Earnings", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        acct("3300", "Owner's Draw / Family Living", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        // Farm Revenue (Schedule F Part I + Form 4797)
        acct(accounts::PRODUCT_REVENUE, "Farm Revenue", Revenue, None, Some("revenue"), None, false),
        acct("4110", "Livestock & Produce Bought for Resale", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 1a"), false),
        acct("4120", "Grain & Crop Sales", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 2"), false),
        acct("4125", "Raised Market Cattle & Livestock Sales", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 2"), false),
        acct(accounts::COOP_PATRONAGE_DIVIDENDS, "Cooperative Distributions", Revenue, Some(accounts::PRODUCT_REVENUE), Some("patronage_income"), Some("Schedule F Line 3a"), false),
        acct("4140", "Agricultural Program Payments (USDA/ARC/PLC)", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 4a"), false),
        acct(accounts::CCC_COMMODITY_LOANS, "CCC Commodity Loans (IRC Sec. 77)", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 5a"), false),
        acct("4160", "Crop Insurance & Disaster Proceeds", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 6a"), false),
        acct("4170", "Custom Hire (Machine Work) Income", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 7"), false),
        acct("4180", "Other Farm Income", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule F Line 8"), false),
        acct("4900", "Breeding Livestock Sales", Revenue, Some(accounts::PRODUCT_REVENUE), Some("form_4797_sec_1231"), Some("Form 4797 Part I"), false),
        acct(accounts::FORM_4797_SEC_1231_GAIN_LOSS, "Form 4797 Part I — Sec. 1231 Capital Gain / (Loss)", Revenue, Some(accounts::PRODUCT_REVENUE), Some("form_4797_sec_1231"), Some("Form 4797 Part I"), false),
        acct(accounts::FORM_4797_SEC_1245_RECAPTURE, "Form 4797 Part III — Sec. 1245 Ordinary Recapture", Revenue, Some(accounts::PRODUCT_REVENUE), Some("form_4797_sec_1245"), Some("Form 4797 Part III"), false),
        // Cost of Resale Livestock
        acct(accounts::COGS, "Cost of Livestock Bought for Resale", Expense, None, Some("cogs"), Some("Schedule F Line 1b"), false),
        // Farm Expenses (Schedule F Part II Lines 10-32)
        acct("6000", "Farm Operating Expenses", Expense, None, Some("expense"), None, false),
        acct("6100", "Car & Truck Expenses", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 10"), false),
        acct("6110", "Chemicals & Crop Protection", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 11"), false),
        acct("6120", "Conservation Expenses", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 12"), false),
        acct("6130", "Custom Hire (Machine Work)", Expense, Some("6000"), Some("contractors_1099"), Some("Schedule F Line 13"), false),
        acct("6140", "Depreciation & Section 179", Expense, Some("6000"), Some("depreciation"), Some("Schedule F Line 14"), false),
        acct("6150", "Employee Benefit Programs", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 15"), false),
        acct("6160", "Feed Purchased", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 16"), false),
        acct("6170", "Fertilizers & Lime", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 17"), false),
        acct("6180", "Freight & Trucking", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 18"), false),
        acct("6190", "Gasoline, Diesel & Oil", Expense, Some("6000"), Some("fuel"), Some("Schedule F Line 19"), false),
        acct("6200", "Farm & Crop Insurance", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 20"), false),
        acct("6210", "Interest — Farm Mortgage", Expense, Some("6000"), Some("interest_mortgage"), Some("Schedule F Line 21a"), false),
        acct("6215", "Interest — Operating LOC & Machinery Loans", Expense, Some("6000"), Some("interest_operating"), Some("Schedule F Line 21b"), false),
        acct("6220", "Labor Hired", Expense, Some("6000"), Some("payroll"), Some("Schedule F Line 22"), false),
        acct("6230", "Pension & Profit-Sharing Plans", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 23"), false),
        acct("6240", "Rent — Vehicles, Machinery & Equipment", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 24a"), false),
        acct("6245", "Cash Rent — Farmland & Pasture", Expense, Some("6000"), Some("contractors_1099"), Some("Schedule F Line 24b"), false),
        acct("6250", "Repairs & Maintenance", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 25"), false),
        acct("6260", "Seeds & Plants", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 26"), false),
        acct("6270", "Storage & Warehousing", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 27"), false),
        acct("6280", "Farm Supplies", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 28"), false),
        acct("6290", "Property & Farm Taxes", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 29"), false),
        acct("6300", "Farm Utilities", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 30"), false),
        acct("6310", "Veterinary, Breeding & Medicine", Expense, Some("6000"), Some("contractors_1099"), Some("Schedule F Line 31"), false),
        acct("6320", "Commodity Checkoff Fees", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 32"), false),
        acct("6325", "Grain Drying & Conditioning", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 32"), false),
        acct("6329", "Other Farm Expenses", Expense, Some("6000"), Some("expense"), Some("Schedule F Line 32"), false),
    ]
}

/// Schedule C local service Chart of Accounts (lawn care, landscaping, snow removal, field trades).
/// Zero manufacturing, inventory, GR/IR, or SAP intercompany clutter.
fn local_service_template() -> Vec<CoaTemplateAccount> {
    use AccountType::*;
    vec![
        // Assets
        acct("1000", "Assets", Asset, None, None, None, false),
        acct(accounts::CASH, "Business Checking", Asset, Some("1000"), Some("bank"), None, false),
        acct("1110", "Business Savings", Asset, Some(accounts::CASH), Some("bank"), None, false),
        acct(accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", Asset, Some(accounts::CASH), Some("undeposited_funds"), None, false),
        acct("1150", "Card & Payment Processor Clearing", Asset, Some(accounts::CASH), Some("processor_clearing"), None, false),
        acct(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", Asset, Some("1000"), Some("receivable"), None, true),
        acct("1500", "Mower & Truck Equipment", Asset, Some("1000"), Some("fixed_asset"), None, false),
        acct("1590", "Accumulated Depreciation", ContraAsset, Some("1500"), Some("contra_asset"), Some("Schedule C Line 13"), false),
        // Liabilities
        acct("2000", "Liabilities", Liability, None, None, None, false),
        acct("2050", "Business Credit Card", Liability, Some("2000"), Some("credit_card"), None, false),
        acct(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", Liability, Some("2000"), Some("payable"), None, true),
        acct(accounts::TAX_PAYABLE, "Sales Tax Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct("2230", "Payroll Taxes Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct("2250", "Crew Tips Payable", Liability, Some("2000"), Some("payroll_liability"), None, false),
        acct(accounts::DEFERRED_REVENUE, "Unearned / Prepaid Seasonal Revenue", Liability, Some("2000"), Some("deferred_revenue"), Some("Prepaid Seasonal Packs & Retainers"), false),
        acct("2500", "Equipment Loan", Liability, Some("2000"), Some("term_loan"), None, false),
        // Equity
        acct(accounts::COMMON_STOCK, "Owner's Equity", Equity, None, Some("equity"), None, false),
        acct(accounts::RETAINED_EARNINGS, "Retained Earnings", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        acct("3300", "Owner's Draw", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        // Service Revenue
        acct(accounts::PRODUCT_REVENUE, "Service Revenue", Revenue, None, Some("revenue"), Some("Schedule C Line 1"), false),
        acct("4010", "Lawn Mowing", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule C Line 1"), false),
        acct("4020", "Mulch & Landscaping", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule C Line 1"), false),
        acct("4030", "Snow Removal", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule C Line 1"), false),
        acct("4040", "Seasonal Cleanups & Misc Services", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule C Line 1"), false),
        // Direct Job Costs
        acct(accounts::COGS, "Job Materials & Direct Costs", Expense, None, Some("cogs"), Some("Schedule C Line 4"), false),
        acct("5010", "Mulch, Seed, Salt & Job Materials", Expense, Some(accounts::COGS), Some("cogs"), Some("Schedule C Part III"), false),
        acct("5020", "Subcontractors", Expense, Some(accounts::COGS), Some("contractors_1099"), Some("Schedule C Line 11"), false),
        acct(accounts::PAYROLL_EXPENSE, "Crew Wages & Payroll", Expense, Some(accounts::COGS), Some("payroll"), Some("Schedule C Line 26"), false),
        // Operating Expenses
        acct("6000", "Operating Expenses", Expense, None, Some("expense"), None, false),
        acct("6200", "Payment Processing Fees", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 10"), false),
        acct("6210", "Bank Service Fees", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 27a"), false),
        acct("6300", "Shop & Yard Rent", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 20b"), false),
        acct("6310", "Software & Dispatch Apps", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 18"), false),
        acct("6320", "Small Tools & Supplies", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 22"), false),
        acct("6340", "Advertising & Yard Signs", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 8"), false),
        acct("6350", "Insurance (Liability & Commercial Auto)", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 15"), false),
        acct("6360", "Dump & Yard Waste Disposal Fees", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 27a"), false),
        acct("6400", "Fuel", Expense, Some("6000"), Some("fuel"), Some("Schedule C Line 9"), false),
        acct("6410", "Mower & Truck Repairs", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 21"), false),
        acct("6420", "Equipment Loan Interest", Expense, Some("6000"), Some("interest_operating"), Some("Schedule C Line 16b"), false),
        acct("6430", "Depreciation Expense", Expense, Some("6000"), Some("depreciation"), Some("Schedule C Line 13"), false),
        acct("6440", "Licenses, Permits & Taxes", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 23"), false),
    ]
}

/// Clean general small-business Chart of Accounts (Schedule C / Form 1120-S / Form 1065).
fn smb_general_template() -> Vec<CoaTemplateAccount> {
    use AccountType::*;
    vec![
        // Assets
        acct("1000", "Assets", Asset, None, None, None, false),
        acct(accounts::CASH, "Business Checking", Asset, Some("1000"), Some("bank"), None, false),
        acct("1110", "Business Savings", Asset, Some(accounts::CASH), Some("bank"), None, false),
        acct("1120", "Undeposited Funds", Asset, Some(accounts::CASH), Some("clearing"), None, false),
        acct("1150", "Payment Processor Clearing", Asset, Some(accounts::CASH), Some("processor_clearing"), None, false),
        acct(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", Asset, Some("1000"), Some("receivable"), None, true),
        acct("1400", "Prepaid Expenses", Asset, Some("1000"), Some("other"), None, false),
        acct("1500", "Furniture, Computers & Equipment", Asset, Some("1000"), Some("fixed_asset"), None, false),
        acct("1590", "Accumulated Depreciation", ContraAsset, Some("1500"), Some("contra_asset"), Some("Schedule C Line 13 / 1120-S Line 14"), false),
        // Liabilities
        acct("2000", "Liabilities", Liability, None, None, None, false),
        acct("2050", "Business Credit Card", Liability, Some("2000"), Some("credit_card"), None, false),
        acct(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", Liability, Some("2000"), Some("payable"), None, true),
        acct(accounts::TAX_PAYABLE, "Sales Tax Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct("2230", "Payroll Taxes Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct(accounts::DEFERRED_REVENUE, "Customer Deposits & Deferred Revenue", Liability, Some("2000"), Some("deferred_revenue"), None, false),
        acct("2500", "Business Term Loans", Liability, Some("2000"), Some("term_loan"), None, false),
        // Equity
        acct(accounts::COMMON_STOCK, "Owner's Equity / Common Stock", Equity, None, Some("equity"), None, false),
        acct(accounts::RETAINED_EARNINGS, "Retained Earnings", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        acct("3300", "Owner's Draw / Distributions", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        // Revenue
        acct(accounts::PRODUCT_REVENUE, "Sales & Product Revenue", Revenue, None, Some("revenue"), Some("Schedule C Line 1 / 1120-S Line 1a"), false),
        acct("4300", "Service & Consulting Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule C Line 1 / 1120-S Line 1a"), false),
        acct("4900", "Other Business Income", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Schedule C Line 6 / 1120-S Line 5"), false),
        // COGS & Payroll
        acct(accounts::COGS, "Cost of Goods Sold", Expense, None, Some("cogs"), Some("Schedule C Line 4 / 1120-S Line 2"), false),
        acct(accounts::PAYROLL_EXPENSE, "Wages & Payroll Expense", Expense, Some(accounts::COGS), Some("payroll"), Some("Schedule C Line 26 / 1120-S Line 8"), false),
        // Operating Expenses
        acct("6000", "Operating Expenses", Expense, None, Some("expense"), None, false),
        acct("6200", "Payment Processing Fees", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 10"), false),
        acct("6210", "Bank Service Fees", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 27a"), false),
        acct("6300", "Rent & Facilities", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 20b / 1120-S Line 11"), false),
        acct("6310", "Software & Subscriptions", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 18"), false),
        acct("6320", "Office Supplies", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 22"), false),
        acct("6330", "Shipping & Postage", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 27a"), false),
        acct("6340", "Marketing & Advertising", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 8 / 1120-S Line 16"), false),
        acct("6350", "Insurance & Utilities", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 15/25"), false),
        acct("6360", "Contractors & Professional Services", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 11/17"), false),
        acct("6370", "Meals & Travel", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 24"), false),
        acct("6420", "Interest Expense", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 16b / 1120-S Line 13"), false),
        acct("6430", "Depreciation Expense", Expense, Some("6000"), Some("expense"), Some("Schedule C Line 13 / 1120-S Line 14"), false),
    ]
}

/// Hardware startup / D2C / Kickstarter Chart of Accounts.
fn hardware_d2c_template() -> Vec<CoaTemplateAccount> {
    use AccountType::*;
    vec![
        // Assets
        acct("1000", "Assets", Asset, None, None, None, false),
        acct(accounts::CASH, "Operating Checking", Asset, Some("1000"), Some("bank"), None, false),
        acct("1110", "Treasury Savings", Asset, Some(accounts::CASH), Some("bank"), None, false),
        acct(accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", Asset, Some(accounts::CASH), Some("undeposited_funds"), None, false),
        acct("1150", "Stripe & Processor Clearing", Asset, Some(accounts::CASH), Some("processor_clearing"), None, false),
        acct(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", Asset, Some("1000"), Some("receivable"), None, true),
        acct("1050", "Inventory", Asset, Some("1000"), Some("inventory"), None, false),
        acct(accounts::INVENTORY_RAW, "Raw Material & Component Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_WIP, "Work-in-Process Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_FG, "Finished Goods Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_QUARANTINE, "Quarantine & RMA Return Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct("1500", "Tooling, Molds & Lab Equipment", Asset, Some("1000"), Some("fixed_asset"), None, false),
        acct("1590", "Accumulated Depreciation", ContraAsset, Some("1500"), Some("contra_asset"), Some("Form 4562 / MACRS"), false),
        // Liabilities
        acct("2000", "Liabilities", Liability, None, None, None, false),
        acct("2050", "Corporate Credit Card", Liability, Some("2000"), Some("credit_card"), None, false),
        acct(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", Liability, Some("2000"), Some("payable"), None, true),
        acct(accounts::GR_IR_CLEARING, "GR/IR Receipt Clearing", Clearing, Some("2000"), Some("receipt_clearing"), None, true),
        acct(accounts::TAX_PAYABLE, "Sales Tax Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct("2230", "Employer Payroll Tax Payable", Liability, Some("2000"), Some("tax_payable"), Some("Form 941 / 940"), false),
        acct(accounts::DEFERRED_REVENUE, "Deferred Revenue — Kickstarter & Pre-Orders", Liability, Some("2000"), Some("deferred_revenue"), Some("ASC 606 Deferred Pre-Order Revenue"), false),
        acct("2500", "Equipment & Inventory Financing", Liability, Some("2000"), Some("term_loan"), None, false),
        // Equity
        acct(accounts::COMMON_STOCK, "Common Stock & Paid-In Capital", Equity, None, Some("equity"), None, false),
        acct(accounts::RETAINED_EARNINGS, "Retained Earnings", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        // Revenue
        acct(accounts::PRODUCT_REVENUE, "Hardware Product Revenue", Revenue, None, Some("revenue"), Some("Form 1120 Line 1a"), false),
        acct(accounts::SPARE_PARTS_REVENUE, "Accessories & Spare Parts Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Form 1120 Line 1a"), false),
        acct("4300", "Shipping & Extended Warranty Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Form 1120 Line 1a"), false),
        // COGS
        acct(accounts::COGS, "Cost of Goods Sold", Expense, None, Some("cogs"), Some("Form 1120 Line 2 / Form 1125-A"), false),
        acct("5030", "Landed Cost, Duties & Tariffs", Expense, Some(accounts::COGS), Some("cogs"), Some("Form 1125-A Line 5 (IRC Sec. 263A)"), false),
        acct("5040", "Fulfillment & Outbound Shipping", Expense, Some(accounts::COGS), Some("cogs"), Some("Form 1120 Line 26"), false),
        acct(accounts::PURCHASE_PRICE_VARIANCE, "Purchase Price Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::SCRAP_CYCLE_VARIANCE, "Scrap, RMA & Warranty Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::PAYROLL_EXPENSE, "Payroll Expense", Expense, Some(accounts::COGS), Some("payroll"), Some("Form 1120 Line 13"), false),
        acct(accounts::WARRANTY_RMA_EXPENSE, "Warranty & RMA Replacement Expense", Expense, Some(accounts::COGS), Some("cogs"), Some("Form 1120 Line 26"), false),
        // Operating Expenses
        acct("6000", "Operating Expenses", Expense, None, Some("expense"), None, false),
        acct("6200", "Stripe & Payment Processing Fees", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 26"), false),
        acct("6210", "Bank & Wire Fees", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 26"), false),
        acct("6300", "Lab & Warehouse Rent", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 16"), false),
        acct("6310", "CAD, Cloud & SaaS Subscriptions", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 26"), false),
        acct("6320", "Prototyping & Lab Supplies", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 26"), false),
        acct("6340", "Launch Marketing & Paid Acquisition", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 22"), false),
        acct("6350", "Product Liability Insurance & Utilities", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 26"), false),
        acct("6360", "Certification (FCC/UL/CE) & Legal", Expense, Some("6000"), Some("expense"), Some("Form 1120 Line 26"), false),
        acct("6430", "Tooling & Equipment Depreciation", Expense, Some("6000"), Some("depreciation"), Some("Form 1120 Line 20"), false),
        acct("6500", "Research & Development (IRC Sec. 174)", Expense, Some("6000"), Some("expense"), Some("IRC Section 174 / Form 6765 R&D"), false),
    ]
}

/// Precision CNC machine shop / job shop Chart of Accounts.
fn cnc_job_shop_template() -> Vec<CoaTemplateAccount> {
    use AccountType::*;
    vec![
        // Assets
        acct("1000", "Assets", Asset, None, None, None, false),
        acct(accounts::CASH, "Shop Checking", Asset, Some("1000"), Some("bank"), None, false),
        acct("1110", "Shop Savings", Asset, Some(accounts::CASH), Some("bank"), None, false),
        acct(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", Asset, Some("1000"), Some("receivable"), None, true),
        acct("1050", "Inventory", Asset, Some("1000"), Some("inventory"), None, false),
        acct(accounts::INVENTORY_RAW, "Raw Bar Stock & Plate Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_WIP, "Work-in-Process Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_AT_SUBCONTRACTOR, "Inventory at Subcontractor (Outside Processing)", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_FG, "Finished Machined Parts Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct("1500", "Shop Machinery & CNC Equipment", Asset, Some("1000"), Some("fixed_asset"), None, false),
        acct("1510", "CMM & Inspection Metrology Equipment", Asset, Some("1500"), Some("fixed_asset"), None, false),
        acct("1590", "Accumulated Depreciation — Machinery", ContraAsset, Some("1500"), Some("contra_asset"), Some("Form 4562 / MACRS 7-Yr Machinery"), false),
        // Liabilities
        acct("2000", "Liabilities", Liability, None, None, None, false),
        acct("2050", "Shop Credit Card", Liability, Some("2000"), Some("credit_card"), None, false),
        acct(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", Liability, Some("2000"), Some("payable"), None, true),
        acct(accounts::GR_IR_CLEARING, "GR/IR Receipt Clearing", Clearing, Some("2000"), Some("receipt_clearing"), None, true),
        acct(accounts::TAX_PAYABLE, "Sales Tax Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct("2230", "Payroll Taxes Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct(accounts::DEFERRED_REVENUE, "Customer Deposits", Liability, Some("2000"), Some("deferred_revenue"), None, false),
        acct("2500", "CNC Machinery Loans", Liability, Some("2000"), Some("term_loan"), None, false),
        // Equity
        acct(accounts::COMMON_STOCK, "Owner's Equity / Common Stock", Equity, None, Some("equity"), None, false),
        acct(accounts::RETAINED_EARNINGS, "Retained Earnings", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        acct("3300", "Owner's Distributions", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        // Revenue
        acct(accounts::PRODUCT_REVENUE, "Machined Parts Revenue", Revenue, None, Some("revenue"), Some("Form 1120-S Line 1a"), false),
        acct("4300", "Setup, Programming & NRE Service Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Form 1120-S Line 1a"), false),
        acct("4310", "Expedite & Prototype Rush Fees", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), Some("Form 1120-S Line 1a"), false),
        // COGS & Job Costing
        acct(accounts::COGS, "Cost of Goods Sold — Materials", Expense, None, Some("cogs"), Some("Form 1125-A Line 2"), false),
        acct("5020", "Outside Processing & Subcontracting", Expense, Some(accounts::COGS), Some("cogs"), Some("Form 1125-A Line 5 (Anodize/Heat Treat/Plating)"), false),
        acct(accounts::PURCHASE_PRICE_VARIANCE, "Purchase Price Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::MFG_USAGE_VARIANCE, "Manufacturing Usage Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::SCRAP_CYCLE_VARIANCE, "Scrap & Remake Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::DIRECT_LABOR_APPLIED, "Direct Labor Applied", Expense, Some(accounts::COGS), Some("cost_absorption"), None, false),
        acct(accounts::MACHINE_OVERHEAD_APPLIED, "Machine Overhead Applied", Expense, Some(accounts::COGS), Some("cost_absorption"), None, false),
        acct(accounts::PAYROLL_EXPENSE, "Machinist & Shop Payroll", Expense, Some(accounts::COGS), Some("payroll"), Some("Form 1125-A Line 3"), false),
        // Shop & Operating Overhead
        acct("6000", "Shop Overhead & Operating Expenses", Expense, None, Some("expense"), None, false),
        acct("6300", "Shop Lease & Facilities", Expense, Some("6000"), Some("expense"), Some("Form 1120-S Line 11"), false),
        acct("6310", "CAM/CAD & Shop ERP Software", Expense, Some("6000"), Some("expense"), Some("Form 1120-S Line 19"), false),
        acct("6330", "Freight & Packaging", Expense, Some("6000"), Some("expense"), Some("Form 1120-S Line 19"), false),
        acct("6350", "Shop Insurance & 3-Phase Power", Expense, Some("6000"), Some("expense"), Some("Form 1120-S Line 19"), false),
        acct("6410", "Tooling, Endmills & Carbide Inserts", Expense, Some("6000"), Some("expense"), Some("Form 1125-A Line 5"), false),
        acct("6420", "Coolant, Cutting Oil & Shop Consumables", Expense, Some("6000"), Some("expense"), Some("Form 1125-A Line 5"), false),
        acct("6430", "Machine Calibration & Maintenance", Expense, Some("6000"), Some("expense"), Some("Form 1120-S Line 9"), false),
        acct("6440", "Machinery Interest Expense", Expense, Some("6000"), Some("interest_operating"), Some("Form 1120-S Line 13"), false),
        acct("6450", "Machinery Depreciation Expense", Expense, Some("6000"), Some("depreciation"), Some("Form 1120-S Line 14"), false),
    ]
}

/// Full canonical SAP-grade multi-entity manufacturing Chart of Accounts.
/// Includes every canonical `bomcad_erp_core::accounts` code including intercompany and FX accounts.
fn enterprise_mfg_template() -> Vec<CoaTemplateAccount> {
    use AccountType::*;
    vec![
        // Assets (1xxx)
        acct("1000", "Assets", Asset, None, None, None, false),
        acct(accounts::CASH, "Cash and Cash Equivalents", Asset, Some("1000"), Some("bank"), None, false),
        acct(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", Asset, Some("1000"), Some("receivable"), None, true),
        acct(accounts::INTERCOMPANY_RECEIVABLE, "Intercompany Receivable", Asset, Some("1000"), Some("intercompany_receivable"), None, true),
        acct("1050", "Inventory", Asset, Some("1000"), Some("inventory"), None, false),
        acct(accounts::INVENTORY_RAW, "Raw Material Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_WIP, "Work-in-Process Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_AT_SUBCONTRACTOR, "Inventory at Subcontractor (MSLB O)", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_FG, "Finished Goods Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_Q_STOCK, "Project Q-Stock Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INVENTORY_QUARANTINE, "Quarantine Inventory", Asset, Some("1050"), Some("inventory"), None, true),
        acct(accounts::INTERCOMPANY_IN_TRANSIT, "Intercompany Inventory In-Transit", Asset, Some("1050"), Some("intercompany_inventory"), None, true),
        acct(accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM, "Intercompany Unrealized Inventory Profit Elimination", ContraAsset, Some("1050"), Some("intercompany_elim"), None, false),
        acct(accounts::INPUT_VAT_RECEIVABLE, "Input VAT / Tax Receivable", Asset, Some("1000"), Some("tax_receivable"), None, false),
        acct("1500", "Property, Plant & Equipment", Asset, Some("1000"), Some("fixed_asset"), None, false),
        acct("1590", "Accumulated Depreciation", ContraAsset, Some("1500"), Some("contra_asset"), None, false),
        // Liabilities & Clearing (2xxx)
        acct("2000", "Liabilities", Liability, None, None, None, false),
        acct(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", Liability, Some("2000"), Some("payable"), None, true),
        acct(accounts::GR_IR_CLEARING, "GR/IR Clearing", Clearing, Some("2000"), Some("receipt_clearing"), None, true),
        acct(accounts::TAX_PAYABLE, "Sales Tax / Output VAT Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct(accounts::WITHHOLDING_TAX_PAYABLE, "Withholding Tax Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct("2230", "Employer Payroll Taxes Payable", Liability, Some("2000"), Some("tax_payable"), None, false),
        acct(accounts::INTERCOMPANY_PAYABLE, "Intercompany Payable", Liability, Some("2000"), Some("intercompany_payable"), None, true),
        acct(accounts::DEFERRED_REVENUE, "Deferred Revenue", Liability, Some("2000"), Some("deferred_revenue"), None, false),
        acct("2500", "Long-Term Debt", Liability, Some("2000"), Some("term_loan"), None, false),
        // Equity (3xxx)
        acct(accounts::COMMON_STOCK, "Common Stock", Equity, None, Some("equity"), None, false),
        acct(accounts::RETAINED_EARNINGS, "Retained Earnings", Equity, Some(accounts::COMMON_STOCK), Some("equity"), None, false),
        acct(accounts::CTA_FX_TRANSLATION, "Cumulative Translation Adjustment (CTA)", Equity, Some(accounts::COMMON_STOCK), Some("fx_equity"), Some("ASC 830 / IAS 21"), false),
        // Revenue (4xxx)
        acct(accounts::PRODUCT_REVENUE, "Product Revenue", Revenue, None, Some("revenue"), None, false),
        acct(accounts::INTERCOMPANY_REVENUE, "Intercompany Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("intercompany_revenue"), None, false),
        acct(accounts::ETO_PROJECT_REVENUE, "ETO Project Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), None, false),
        acct(accounts::SPARE_PARTS_REVENUE, "Spare Parts Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), None, false),
        acct("4300", "Field Service & Engineering Revenue", Revenue, Some(accounts::PRODUCT_REVENUE), Some("revenue"), None, false),
        // COGS & Manufacturing Costing (5xxx)
        acct(accounts::COGS, "Cost of Goods Sold", Expense, None, Some("cogs"), None, false),
        acct("5020", "Subcontracting & Outside Processing", Expense, Some(accounts::COGS), Some("cogs"), None, false),
        acct(accounts::INTERCOMPANY_COGS, "Intercompany Cost of Goods Sold", Expense, Some(accounts::COGS), Some("intercompany_cogs"), None, false),
        acct(accounts::INTERCOMPANY_SELLER_COGS, "Intercompany Seller Cost of Goods Shipped", Expense, Some(accounts::COGS), Some("intercompany_cogs"), None, false),
        acct(accounts::PURCHASE_PRICE_VARIANCE, "Purchase Price Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::MFG_USAGE_VARIANCE, "Manufacturing Usage Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::SCRAP_CYCLE_VARIANCE, "Scrap and Cycle-Count Variance", Expense, Some(accounts::COGS), Some("variance"), None, false),
        acct(accounts::DIRECT_LABOR_APPLIED, "Direct Labor Applied", Expense, Some(accounts::COGS), Some("cost_absorption"), None, false),
        acct(accounts::MACHINE_OVERHEAD_APPLIED, "Machine Overhead Applied", Expense, Some(accounts::COGS), Some("cost_absorption"), None, false),
        acct(accounts::PAYROLL_EXPENSE, "Payroll Expense", Expense, Some(accounts::COGS), Some("payroll"), None, false),
        // Operating & FX Expenses (6xxx)
        acct("6000", "Operating & Financial Expenses", Expense, None, Some("expense"), None, false),
        acct("6150", "Shop Supplies & MRO", Expense, Some("6000"), Some("expense"), None, false),
        acct(accounts::FX_REALIZED_GAIN_LOSS, "FX Realized Gain / (Loss)", Expense, Some("6000"), Some("fx_realized"), Some("ASC 830 / IAS 21"), false),
        acct(accounts::FX_UNREALIZED_GAIN_LOSS, "FX Unrealized Gain / (Loss)", Expense, Some("6000"), Some("fx_unrealized"), Some("ASC 830 / IAS 21"), false),
        acct("6300", "Facilities & SG&A", Expense, Some("6000"), Some("expense"), None, false),
        acct("6430", "Depreciation Expense", Expense, Some("6000"), Some("depreciation"), None, false),
    ]
}
