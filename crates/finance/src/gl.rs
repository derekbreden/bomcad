use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, Actor, Authorizer, Checkpoint, CompanyCode, Currency,
    ErpError, ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod,
    JournalEntry, PeriodStatus, Permission, PlantId,
};

/// Normal balance side of a General Ledger account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NormalBalance {
    Debit,
    Credit,
}

impl NormalBalance {
    pub fn for_account_type(account_type: AccountType) -> Self {
        match account_type {
            AccountType::Asset | AccountType::Expense => Self::Debit,
            AccountType::Liability
            | AccountType::Equity
            | AccountType::Revenue
            | AccountType::ContraAsset
            | AccountType::Clearing => Self::Credit,
        }
    }
}

/// Definition of a single General Ledger account in the Chart of Accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDef {
    pub code: AccountCode,
    pub name: String,
    pub account_type: AccountType,
    pub normal_balance: NormalBalance,
    pub is_intercompany: bool,
    /// Optional explicit Financial Statement Version / reporting section tag (e.g., `"revenue"`,
    /// `"cogs"`, `"variance"`, `"opex"`, `"expense"`, `"payroll"`, `"fx_realized"`, `"fx_unrealized"`).
    /// Evaluated BEFORE legacy string-code rules in Income Statement classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fsv_section: Option<String>,
}

impl AccountDef {
    pub fn new(
        code: impl Into<AccountCode>,
        name: impl Into<String>,
        account_type: AccountType,
    ) -> Self {
        Self {
            code: code.into(),
            name: name.into(),
            account_type,
            normal_balance: NormalBalance::for_account_type(account_type),
            is_intercompany: false,
            fsv_section: None,
        }
    }

    pub fn intercompany(mut self) -> Self {
        self.is_intercompany = true;
        self
    }

    pub fn with_fsv_section(mut self, section: impl Into<String>) -> Self {
        let s = section.into();
        if !s.trim().is_empty() {
            self.fsv_section = Some(s);
        }
        self
    }
}

/// Strips SAP `ALPHA` leading zeros from purely numeric strings (e.g., `"0000113100"` -> `"113100"`),
/// preserving `"0"` for all-zero strings and leaving alphanumeric codes untouched.
pub fn sap_alpha_strip(code: &str) -> &str {
    let trimmed = code.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let stripped = trimmed.trim_start_matches('0');
        if stripped.is_empty() {
            "0"
        } else {
            stripped
        }
    } else {
        trimmed
    }
}

/// Pads purely numeric SAP codes with leading zeros up to `width` (e.g., `10` for `RACCT`/`SAKNR`),
/// leaving alphanumeric codes and strings already at least `width` bytes long untouched.
pub fn sap_alpha_pad(code: &str, width: usize) -> String {
    let trimmed = code.trim();
    if !trimmed.is_empty()
        && trimmed.len() < width
        && trimmed.bytes().all(|b| b.is_ascii_digit())
    {
        format!("{:0>width$}", trimmed, width = width)
    } else {
        trimmed.to_string()
    }
}

/// Returns the effective SAP ledger (`RLDNR`) for a [`JournalEntry`], normalizing empty strings
/// to leading ledger `"0L"`.
pub fn effective_ledger(entry: &JournalEntry) -> &str {
    let raw = entry.ledger().trim();
    if raw.is_empty() {
        "0L"
    } else {
        raw
    }
}

/// SAP `SKA1`/`SKAT` G/L Account Master input record for [`ChartOfAccounts::register_sap_ska1`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapSka1Account {
    /// Chart of Accounts (`KTOPL`, e.g., `"YCOA"`, `"INT"`).
    #[serde(default)]
    pub ktopl: String,
    /// G/L Account Number (`SAKNR`, e.g., `"0000113100"`, `"0000001550"`, or `"1550"`).
    pub saknr: String,
    /// Account Group (`KTOKS`, e.g., `"ASST"`, `"LIAB"`, `"EQTY"`, `"REV"`, `"EXP"`, `"FIN"`, `"MAT"`).
    #[serde(default)]
    pub ktoks: String,
    /// Balance Sheet Account indicator (`XBILK`: `"X"` = Balance Sheet).
    #[serde(default)]
    pub xbilk: String,
    /// P&L Statement Account Type (`GVTYP`: non-empty e.g., `"X"` or `"01"` = P&L).
    #[serde(default)]
    pub gvtyp: String,
    /// Account description (`SKAT.TXT20` / `SKAT.TXT50`).
    #[serde(default)]
    pub description: String,
    /// Optional Financial Statement Version / reporting bucket tag (e.g., `"cash"`, `"ar"`,
    /// `"inventory"`, `"ap"`, `"gr_ir"`, `"revenue"`, `"cogs"`, `"opex"`, `"fx_realized"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fsv_node: Option<String>,
    /// Optional explicit [`AccountType`] override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_type: Option<AccountType>,
    /// Marks this G/L account as an intercompany reconciliation/trading-partner account.
    #[serde(default)]
    pub is_intercompany: bool,
}

impl SapSka1Account {
    /// Infers [`AccountType`] from explicit override, FSV node, `KTOKS`, `XBILK`/`GVTYP`,
    /// and first non-zero digit fallback.
    pub fn resolve_account_type(&self) -> AccountType {
        if let Some(explicit) = self.account_type {
            return explicit;
        }
        if let Some(node) = self.fsv_node.as_deref() {
            let n = node.trim().to_ascii_lowercase();
            match n.as_str() {
                "contra_asset" | "accum_depr" | "accumulated_depreciation" | "ic_inv_elim" => {
                    return AccountType::ContraAsset;
                }
                "clearing" | "gr_ir" | "wrx" => return AccountType::Clearing,
                "asset" | "cash" | "ar" | "receivable" | "inventory" | "fixed_asset" | "ic_ar"
                | "prepaid" | "vat_in" => return AccountType::Asset,
                "liability" | "ap" | "payable" | "tax_payable" | "ic_ap" | "deferred_revenue"
                | "loan" => return AccountType::Liability,
                "equity" | "cta" | "retained_earnings" | "common_stock" => {
                    return AccountType::Equity;
                }
                "revenue" | "product_revenue" | "eto_revenue" | "spare_parts_revenue"
                | "ic_rev" | "ic_revenue" | "intercompany_revenue" | "sales" => {
                    return AccountType::Revenue;
                }
                "expense" | "cogs" | "cost_of_sales" | "subcontract_cogs" | "ic_cogs"
                | "intercompany_cogs" | "opex" | "rd" | "rd_expense" | "payroll" | "ppv"
                | "mfg_usage_variance" | "scrap_variance" | "fx_realized" | "fx_unrealized"
                | "depreciation" => return AccountType::Expense,
                _ => {}
            }
        }

        let ktoks = self.ktoks.trim().to_ascii_uppercase();
        if !ktoks.is_empty() {
            match ktoks.as_str() {
                "CONT" | "ACDP" | "CONTRA" => return AccountType::ContraAsset,
                "CLR" | "CLRG" | "GRIR" | "WRX" | "CLEARING" => return AccountType::Clearing,
                "ASST" | "ASSET" | "ASSETS" | "ANL" | "ANLA" | "FIN" | "BANK" | "LIQU"
                | "MAT" | "INV" | "DEBI" | "AR" | "CAST" | "RAST" | "FA" | "FIXA" => {
                    return AccountType::Asset;
                }
                "LIAB" | "LIABILITY" | "LIABILITIES" | "KRED" | "AP" | "TAX" | "VEND" | "DEBT"
                | "PROV" => return AccountType::Liability,
                "EQTY" | "EQU" | "EQUI" | "EQUITY" | "CAP" | "CAPI" | "RESERVE" => {
                    return AccountType::Equity;
                }
                "REV" | "REVN" | "REVENUE" | "ERL" | "ERLO" | "SALE" | "SALES" | "INC" => {
                    return AccountType::Revenue;
                }
                "EXP" | "EXPN" | "EXPENSE" | "AUF" | "AUFW" | "COST" | "COGS" | "OPEX" => {
                    return AccountType::Expense;
                }
                _ => {}
            }
        }

        let is_bs = self.xbilk.trim().eq_ignore_ascii_case("X")
            || self.xbilk.trim() == "1"
            || self.xbilk.trim().eq_ignore_ascii_case("TRUE");
        let is_pl = !self.gvtyp.trim().is_empty()
            && !self.gvtyp.trim().eq_ignore_ascii_case("N")
            && !self.gvtyp.trim().eq_ignore_ascii_case("FALSE")
            && self.gvtyp.trim() != "0";
        let stripped = sap_alpha_strip(&self.saknr);
        let first_nz = stripped.trim_start_matches('0').chars().next();
        let desc = self.description.to_ascii_lowercase();

        if is_bs && !is_pl {
            if stripped == accounts::ACCUMULATED_DEPRECIATION
                || stripped == accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                || (desc.contains("accum") && desc.contains("depr"))
            {
                return AccountType::ContraAsset;
            }
            if stripped == accounts::GR_IR_CLEARING
                || desc.contains("gr/ir")
                || desc.contains("wrx")
            {
                return AccountType::Clearing;
            }
            return match first_nz {
                Some('1') => AccountType::Asset,
                Some('2') => AccountType::Liability,
                Some('3') => AccountType::Equity,
                _ => {
                    if desc.contains("equity")
                        || desc.contains("capital")
                        || desc.contains("retained")
                    {
                        AccountType::Equity
                    } else if desc.contains("payable")
                        || desc.contains("liability")
                        || desc.contains("accrual")
                    {
                        AccountType::Liability
                    } else {
                        AccountType::Asset
                    }
                }
            };
        }

        if is_pl && !is_bs {
            return match first_nz {
                Some('4') => AccountType::Revenue,
                Some('5') | Some('6') | Some('7') | Some('8') | Some('9') => AccountType::Expense,
                _ => {
                    if desc.contains("revenue") || desc.contains("sales") {
                        AccountType::Revenue
                    } else {
                        AccountType::Expense
                    }
                }
            };
        }

        classify_by_first_nonzero_digit(&self.saknr)
    }
}

fn classify_by_first_nonzero_digit(code: &str) -> AccountType {
    match code.trim().trim_start_matches('0').chars().next() {
        Some('1') => AccountType::Asset,
        Some('2') => AccountType::Liability,
        Some('3') => AccountType::Equity,
        Some('4') => AccountType::Revenue,
        _ => AccountType::Expense,
    }
}

/// Industrial Chart of Accounts covering all canonical `bomcad_erp_core::accounts` codes
/// plus dynamic SAP `SKA1`/`SKAT` accounts with `ALPHA` leading-zero normalization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartOfAccounts {
    accounts: BTreeMap<AccountCode, AccountDef>,
    /// Optional Financial Statement Version / reporting bucket tags keyed by canonical account code.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fsv_nodes: BTreeMap<AccountCode, String>,
    /// Transient `ALPHA`-stripped lookup index (`"113100"` -> canonical registered `AccountCode`).
    #[serde(skip)]
    alpha_index: BTreeMap<String, AccountCode>,
}

impl Default for ChartOfAccounts {
    fn default() -> Self {
        Self::standard()
    }
}

impl ChartOfAccounts {
    /// Returns an empty Chart of Accounts with no registered codes.
    pub fn empty() -> Self {
        Self {
            accounts: BTreeMap::new(),
            fsv_nodes: BTreeMap::new(),
            alpha_index: BTreeMap::new(),
        }
    }

    /// Resolves the Realized FX Gain/Loss account without colliding with a migrated company's
    /// existing non-FX account numbered `6100` (e.g., `6100 Parts Expense` or `6100 Wages`).
    pub fn resolve_fx_realized_account(&self) -> AccountCode {
        let is_fx_name = |name: &str| {
            let l = name.to_ascii_lowercase();
            l.contains("fx") || l.contains("foreign exchange") || l.contains("currency")
        };
        if let Some((code, _)) = self.accounts.iter().find(|(_, a)| {
            let l = a.name.to_ascii_lowercase();
            is_fx_name(&a.name) && l.contains("realized") && !l.contains("unrealized")
        }) {
            return code.clone();
        }
        let default_code = AccountCode::from(accounts::FX_REALIZED_GAIN_LOSS);
        match self.accounts.get(&default_code) {
            None => default_code,
            Some(a) if is_fx_name(&a.name) => default_code,
            Some(_) => AccountCode::from("6910"),
        }
    }

    /// Resolves the Unrealized FX Gain/Loss account without colliding with a non-FX `6110` account.
    pub fn resolve_fx_unrealized_account(&self) -> AccountCode {
        let is_fx_name = |name: &str| {
            let l = name.to_ascii_lowercase();
            l.contains("fx") || l.contains("foreign exchange") || l.contains("currency")
        };
        if let Some((code, _)) = self.accounts.iter().find(|(_, a)| {
            let l = a.name.to_ascii_lowercase();
            is_fx_name(&a.name) && l.contains("unrealized")
        }) {
            return code.clone();
        }
        let default_code = AccountCode::from(accounts::FX_UNREALIZED_GAIN_LOSS);
        match self.accounts.get(&default_code) {
            None => default_code,
            Some(a) if is_fx_name(&a.name) => default_code,
            Some(_) => AccountCode::from("6920"),
        }
    }

    /// Returns the canonical industrial Chart of Accounts covering every code in
    /// `bomcad_erp_core::accounts`.
    pub fn standard() -> Self {
        let mut coa = Self::empty();

        // Assets (1xxx)
        coa.register(AccountDef::new(accounts::CASH, "Cash and Cash Equivalents", AccountType::Asset));
        coa.register(AccountDef::new(accounts::UNDEPOSITED_FUNDS, "Undeposited Funds", AccountType::Asset));
        coa.register(AccountDef::new(accounts::PROCESSOR_CLEARING, "Payment Processor Clearing", AccountType::Asset));
        coa.register(AccountDef::new(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", AccountType::Asset));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_RECEIVABLE, "Intercompany Receivable", AccountType::Asset)
                .intercompany(),
        );
        coa.register(AccountDef::new(accounts::INVENTORY_RAW, "Raw Material Inventory", AccountType::Asset));
        coa.register(AccountDef::new(accounts::INVENTORY_WIP, "Work-in-Process Inventory", AccountType::Asset));
        coa.register(AccountDef::new(
            accounts::INVENTORY_AT_SUBCONTRACTOR,
            "Inventory at Subcontractor",
            AccountType::Asset,
        ));
        coa.register(AccountDef::new(accounts::INVENTORY_FG, "Finished Goods Inventory", AccountType::Asset));
        coa.register(AccountDef::new(accounts::INVENTORY_Q_STOCK, "Project Q-Stock Inventory", AccountType::Asset));
        coa.register(AccountDef::new(accounts::INVENTORY_QUARANTINE, "Quarantine Inventory", AccountType::Asset));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_IN_TRANSIT, "Intercompany Inventory In-Transit", AccountType::Asset)
                .intercompany(),
        );
        coa.register(
            AccountDef::new(
                accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM,
                "Intercompany Unrealized Inventory Profit Elimination",
                AccountType::ContraAsset,
            )
            .intercompany(),
        );
        coa.register(AccountDef::new(accounts::PREPAID_EXPENSES, "Prepaid Expenses", AccountType::Asset));
        coa.register(AccountDef::new(accounts::INPUT_VAT_RECEIVABLE, "Input VAT / Tax Receivable", AccountType::Asset));
        coa.register(AccountDef::new(accounts::FIXED_ASSETS, "Fixed Assets", AccountType::Asset));
        coa.register(AccountDef::new(
            accounts::ACCUMULATED_DEPRECIATION,
            "Accumulated Depreciation",
            AccountType::ContraAsset,
        ));
        coa.register(AccountDef::new(
            accounts::COOP_RETAINED_EQUITY,
            "Co-op Retained Equity Investment",
            AccountType::Asset,
        ));

        // Liabilities & Clearing (2xxx)
        coa.register(AccountDef::new(accounts::CREDIT_CARD, "Credit Cards Payable", AccountType::Liability));
        coa.register(AccountDef::new(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", AccountType::Liability));
        coa.register(AccountDef::new(accounts::GR_IR_CLEARING, "GR/IR Clearing", AccountType::Clearing));
        coa.register(AccountDef::new(accounts::TAX_PAYABLE, "Sales Tax / Output VAT Payable", AccountType::Liability));
        coa.register(AccountDef::new(
            accounts::WITHHOLDING_TAX_PAYABLE,
            "Withholding Tax Payable",
            AccountType::Liability,
        ));
        coa.register(AccountDef::new(
            accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
            "Employer Payroll Tax Payable",
            AccountType::Liability,
        ));
        coa.register(AccountDef::new(
            accounts::CREW_TIPS_PAYABLE,
            "Crew Tips Payable",
            AccountType::Liability,
        ));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_PAYABLE, "Intercompany Payable", AccountType::Liability)
                .intercompany(),
        );
        coa.register(AccountDef::new(
            accounts::OPERATING_LOC,
            "Operating Line of Credit",
            AccountType::Liability,
        ));
        coa.register(AccountDef::new(accounts::DEFERRED_REVENUE, "Deferred Revenue", AccountType::Liability));
        coa.register(AccountDef::new(accounts::LOANS_PAYABLE, "Loans Payable", AccountType::Liability));

        // Equity (3xxx)
        coa.register(AccountDef::new(accounts::COMMON_STOCK, "Common Stock", AccountType::Equity));
        coa.register(AccountDef::new(accounts::RETAINED_EARNINGS, "Retained Earnings", AccountType::Equity));
        coa.register(AccountDef::new(
            accounts::CTA_FX_TRANSLATION,
            "Cumulative Translation Adjustment (CTA)",
            AccountType::Equity,
        ));
        coa.register(AccountDef::new(
            accounts::OWNERS_DRAW,
            "Owner's Draw / Distributions",
            AccountType::Equity,
        ));

        // Revenue (4xxx)
        coa.register(AccountDef::new(accounts::PRODUCT_REVENUE, "Product Revenue", AccountType::Revenue));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_REVENUE, "Intercompany Revenue", AccountType::Revenue)
                .intercompany(),
        );
        coa.register(AccountDef::new(accounts::ETO_PROJECT_REVENUE, "ETO Project Revenue", AccountType::Revenue));
        coa.register(AccountDef::new(
            accounts::COOP_PATRONAGE_DIVIDENDS,
            "Cooperative Distributions / Patronage Dividends",
            AccountType::Revenue,
        ));
        coa.register(AccountDef::new(
            accounts::CCC_COMMODITY_LOANS,
            "CCC Commodity Loans (IRC Sec. 77)",
            AccountType::Revenue,
        ));
        coa.register(AccountDef::new(accounts::SPARE_PARTS_REVENUE, "Spare Parts Revenue", AccountType::Revenue));
        coa.register(AccountDef::new(accounts::SERVICE_REVENUE, "Service Revenue", AccountType::Revenue));
        coa.register(AccountDef::new(accounts::TIPS_REVENUE, "Tips Revenue", AccountType::Revenue));
        coa.register(AccountDef::new(
            accounts::FORM_4797_SEC_1231_GAIN_LOSS,
            "Form 4797 Part I Sec. 1231 Gain / (Loss)",
            AccountType::Revenue,
        ));
        coa.register(AccountDef::new(
            accounts::FORM_4797_SEC_1245_RECAPTURE,
            "Form 4797 Part III Sec. 1245 Ordinary Recapture",
            AccountType::Revenue,
        ));

        // Expenses / Costing / FX (5xxx - 6xxx)
        coa.register(AccountDef::new(accounts::COGS, "Cost of Goods Sold", AccountType::Expense));
        coa.register(AccountDef::new(
            accounts::SUBCONTRACT_COGS,
            "Subcontract & Outside Processing COGS",
            AccountType::Expense,
        ));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_COGS, "Intercompany Cost of Goods Sold", AccountType::Expense)
                .intercompany(),
        );
        coa.register(
            AccountDef::new(
                accounts::INTERCOMPANY_SELLER_COGS,
                "Intercompany Seller Cost of Goods Shipped",
                AccountType::Expense,
            )
            .intercompany(),
        );
        coa.register(AccountDef::new(
            accounts::PURCHASE_PRICE_VARIANCE,
            "Purchase Price Variance",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::MFG_USAGE_VARIANCE,
            "Manufacturing Usage Variance",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::SCRAP_CYCLE_VARIANCE,
            "Scrap and Cycle-Count Variance",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::DIRECT_LABOR_APPLIED,
            "Direct Labor Applied",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::MACHINE_OVERHEAD_APPLIED,
            "Machine Overhead Applied",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(accounts::PAYROLL_EXPENSE, "Payroll Expense", AccountType::Expense));
        coa.register(AccountDef::new(
            accounts::WARRANTY_RMA_EXPENSE,
            "Warranty & RMA Replacement Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::FX_REALIZED_GAIN_LOSS,
            "FX Realized Gain / (Loss)",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::FX_UNREALIZED_GAIN_LOSS,
            "FX Unrealized Gain / (Loss)",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::PAYMENT_PROCESSING_FEES,
            "Payment Processing Fees",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(accounts::BANK_FEES, "Bank Service Fees", AccountType::Expense));
        coa.register(AccountDef::new(
            accounts::RENT_LEASE_EXPENSE,
            "Rent & Lease Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::SOFTWARE_SAAS_EXPENSE,
            "Software & SaaS Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::OFFICE_SHOP_SUPPLIES,
            "Office & Shop Supplies",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::SHIPPING_FREIGHT_EXPENSE,
            "Shipping & Freight Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::INSURANCE_EXPENSE,
            "Insurance Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::UTILITIES_EXPENSE,
            "Utilities Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::OUTSIDE_SERVICES_EXPENSE,
            "Outside Services Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::REPAIRS_MAINTENANCE_EXPENSE,
            "Repairs & Maintenance Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::FUEL_OIL_EXPENSE,
            "Fuel & Oil Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::DEPRECIATION_EXPENSE,
            "Depreciation Expense",
            AccountType::Expense,
        ));
        coa.register(AccountDef::new(
            accounts::INTEREST_EXPENSE,
            "Interest Expense",
            AccountType::Expense,
        ));

        coa
    }

    pub fn register(&mut self, def: AccountDef) {
        let stripped = sap_alpha_strip(def.code.as_str()).to_string();
        if !stripped.is_empty() {
            self.alpha_index.insert(stripped, def.code.clone());
        }
        if let Some(sec) = def.fsv_section.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            self.fsv_nodes.insert(def.code.clone(), sec.to_string());
        }
        self.accounts.insert(def.code.clone(), def);
    }

    /// Registers a Financial Statement Version / reporting bucket tag for `code` (e.g., `"cash"`,
    /// `"cogs"`, `"gr_ir"`, `"ic_rev"`).
    pub fn set_fsv_node(&mut self, code: impl Into<AccountCode>, node: impl Into<String>) {
        let code = code.into();
        let node = node.into();
        if !node.trim().is_empty() {
            if let Some(def) = self.accounts.get_mut(&code) {
                def.fsv_section = Some(node.clone());
            }
            self.fsv_nodes.insert(code, node);
        }
    }

    /// Resolves the Financial Statement Version / reporting bucket tag for `code` (checking exact
    /// code and `ALPHA`-normalized equivalents, including `AccountDef.fsv_section`).
    pub fn fsv_node(&self, code: &AccountCode) -> Option<&str> {
        if let Some(def) = self.accounts.get(code)
            && let Some(sec) = def.fsv_section.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            return Some(sec);
        }
        if let Some(node) = self.fsv_nodes.get(code) {
            return Some(node.as_str());
        }
        if let Some(canon) = self.resolve_canonical_code(code) {
            if let Some(def) = self.accounts.get(canon)
                && let Some(sec) = def
                    .fsv_section
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(sec);
            }
            return self.fsv_nodes.get(canon).map(|s| s.as_str());
        }
        None
    }

    /// Registers SAP `SKA1`/`SKAT` accounts using `KTOKS`/`XBILK`/`GVTYP` classification,
    /// preserving exact `SAKNR` codes and supporting `ALPHA` leading-zero-stripped lookups.
    pub fn register_sap_ska1(&mut self, rows: &[SapSka1Account]) {
        for row in rows {
            let trimmed = row.saknr.trim();
            if trimmed.is_empty() {
                continue;
            }
            let account_type = row.resolve_account_type();
            let stripped = sap_alpha_strip(trimmed);
            let name = if row.description.trim().is_empty() {
                format!("Account {stripped}")
            } else {
                row.description.trim().to_string()
            };
            let mut def = AccountDef::new(trimmed, name, account_type);
            if row.is_intercompany
                || matches!(
                    stripped,
                    accounts::INTERCOMPANY_RECEIVABLE
                        | accounts::INTERCOMPANY_PAYABLE
                        | accounts::INTERCOMPANY_REVENUE
                        | accounts::INTERCOMPANY_COGS
                        | accounts::INTERCOMPANY_SELLER_COGS
                        | accounts::INTERCOMPANY_IN_TRANSIT
                        | accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
                )
            {
                def = def.intercompany();
            }
            if let Some(node) = row.fsv_node.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                def = def.with_fsv_section(node);
            }
            self.register(def);
        }
    }

    fn resolve_canonical_code(&self, code: &AccountCode) -> Option<&AccountCode> {
        if let Some((k, _)) = self.accounts.get_key_value(code) {
            return Some(k);
        }
        let stripped = sap_alpha_strip(code.as_str());
        if let Some(canon) = self.alpha_index.get(stripped)
            && self.accounts.contains_key(canon)
        {
            return Some(canon);
        }
        let stripped_code = AccountCode::from(stripped);
        if let Some((k, _)) = self.accounts.get_key_value(&stripped_code) {
            return Some(k);
        }
        let padded10 = AccountCode::new(sap_alpha_pad(stripped, 10));
        if let Some((k, _)) = self.accounts.get_key_value(&padded10) {
            return Some(k);
        }
        // Handle deserialized ChartOfAccounts (where transient alpha_index is empty) with
        // non-10-digit zero-padded keys.
        if self.alpha_index.is_empty() {
            for k in self.accounts.keys() {
                if sap_alpha_strip(k.as_str()) == stripped {
                    return Some(k);
                }
            }
        }
        None
    }

    pub fn get(&self, code: &AccountCode) -> Option<&AccountDef> {
        if let Some(def) = self.accounts.get(code) {
            return Some(def);
        }
        self.resolve_canonical_code(code)
            .and_then(|k| self.accounts.get(k))
    }

    pub fn contains(&self, code: &AccountCode) -> bool {
        self.accounts.contains_key(code) || self.resolve_canonical_code(code).is_some()
    }

    pub fn all(&self) -> impl Iterator<Item = &AccountDef> {
        self.accounts.values()
    }

    pub fn len(&self) -> usize {
        self.accounts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    /// Resolves account type from registered COA (checking exact code and `ALPHA`
    /// leading-zero-stripped equivalents), falling back to the first non-zero digit prefix.
    pub fn classify(&self, code: &AccountCode) -> AccountType {
        if let Some(def) = self.get(code) {
            return def.account_type;
        }
        classify_by_first_nonzero_digit(code.as_str())
    }

    pub fn name_or_code(&self, code: &AccountCode) -> String {
        self.get(code)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| format!("Account {}", code.as_str()))
    }
}

/// Canonical inventory GL control accounts (`1300..1390`) owned exclusively by `bomcad-ledger`.
pub const INVENTORY_CONTROL_ACCOUNTS: &[&str] = &[
    accounts::INVENTORY_RAW,
    accounts::INVENTORY_WIP,
    accounts::INVENTORY_FG,
    accounts::INVENTORY_Q_STOCK,
    accounts::INVENTORY_QUARANTINE,
    accounts::INTERCOMPANY_IN_TRANSIT,
];

/// Returns `true` when `code` is an inventory control account (`1300`, `1310`, `1320`, `1330`,
/// `1340`, or `1390`) — including `ALPHA` zero-padded forms — that may only be posted by
/// `LedgerService` stock movements.
pub fn is_inventory_control_account(code: &AccountCode) -> bool {
    INVENTORY_CONTROL_ACCOUNTS.contains(&sap_alpha_strip(code.as_str()))
}

/// Result of posting or reversing a Universal Journal entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostedJournal {
    pub event_id: EventId,
    pub entry: JournalEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PeriodTransitionPayload {
    pub period: FiscalPeriod,
    pub status: PeriodStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
}

/// Audit result returned when an authorized Admin/Accountant reopens a closed period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodReopenResult {
    pub company: CompanyCode,
    pub period: FiscalPeriod,
    pub previous_status: PeriodStatus,
    pub status: PeriodStatus,
    pub reason: String,
    pub reopened_by: String,
    pub event_id: EventId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PeriodCloseCheckpointState {
    pub period: FiscalPeriod,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credits: Decimal,
    pub account_balances: BTreeMap<String, String>,
}

/// Fiscal-year variant controlling period mapping and maximum special adjustment periods.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FiscalYearVariant {
    /// Standard calendar year: 12 regular periods + 1 year-end adjustment period (`1..=13`).
    #[default]
    Standard13,
    /// SAP `K4` calendar-year variant: 12 regular periods + 4 special audit periods (`13..=16`).
    SapK4,
    /// Custom SAP `T009`/`T009B` non-calendar fiscal year variant (e.g., `V3` Apr–Mar with
    /// `month_shift = -3, special_periods = 4`, or `V9` Oct–Sep with `month_shift = +3`).
    CustomT009 {
        variant_code: String,
        /// Month shift applied to calendar month (`cal_month + month_shift`):
        /// e.g. `-3` for April–March (`V3`), `+3` for October–September (`V9`).
        month_shift: i32,
        /// Number of special adjustment periods (`0..=4`, mapping to `13..=12+special_periods`).
        special_periods: u8,
    },
}

impl FiscalYearVariant {
    /// Convenience constructor for SAP `V3` (April–March fiscal year, 4 special periods).
    pub fn sap_v3() -> Self {
        Self::CustomT009 {
            variant_code: "V3".to_string(),
            month_shift: -3,
            special_periods: 4,
        }
    }

    /// Constructs a [`FiscalYearVariant`] from an SAP `T009` variant code, month shift, and special
    /// period count (`K4` -> `SapK4`, `V3` -> Apr–Mar, etc.).
    pub fn from_t009_code(variant_code: &str, month_shift: i32, special_periods: u8) -> Self {
        let code = variant_code.trim().to_ascii_uppercase();
        if code == "K4" && month_shift == 0 {
            return Self::SapK4;
        }
        Self::CustomT009 {
            variant_code: if code.is_empty() { "CUSTOM".to_string() } else { code },
            month_shift: month_shift.clamp(-11, 11),
            special_periods: special_periods.min(4),
        }
    }

    pub fn max_special_period(&self) -> u8 {
        match self {
            Self::Standard13 => 13,
            Self::SapK4 => 16,
            Self::CustomT009 {
                special_periods, ..
            } => 12u8.saturating_add((*special_periods).min(4)),
        }
    }

    /// Maps a calendar [`NaiveDate`] to its fiscal `(year, period)` under this variant.
    pub fn period_for_date(&self, date: NaiveDate) -> FiscalPeriod {
        match self {
            Self::Standard13 | Self::SapK4 => FiscalPeriod::from_date(date),
            Self::CustomT009 { month_shift, .. } => {
                let shift = (*month_shift).clamp(-11, 11);
                let shifted = date.month() as i32 + shift;
                let (year, period) = if shifted <= 0 {
                    (date.year() - 1, (shifted + 12) as u8)
                } else if shifted > 12 {
                    (date.year() + 1, (shifted - 12) as u8)
                } else {
                    (date.year(), shifted as u8)
                };
                FiscalPeriod { year, period }
            }
        }
    }

    /// Computes the calendar last day of `period` under this fiscal-year variant.
    pub fn period_end_date(&self, period: FiscalPeriod) -> ErpResult<NaiveDate> {
        let max_p = self.max_special_period();
        if !(1..=max_p).contains(&period.period) {
            return Err(ErpError::Validation(format!(
                "fiscal period must be 1..={max_p} for {self:?}, got {}",
                period.period
            )));
        }
        let reg_period = period.period.min(12) as i32;
        let shift = match self {
            Self::Standard13 | Self::SapK4 => 0,
            Self::CustomT009 { month_shift, .. } => (*month_shift).clamp(-11, 11),
        };
        let raw_cal_month = reg_period - shift;
        let (cal_year, cal_month) = if raw_cal_month > 12 {
            (period.year + 1, (raw_cal_month - 12) as u32)
        } else if raw_cal_month <= 0 {
            (period.year - 1, (raw_cal_month + 12) as u32)
        } else {
            (period.year, raw_cal_month as u32)
        };
        if cal_month == 12 {
            return NaiveDate::from_ymd_opt(cal_year, 12, 31).ok_or_else(|| {
                ErpError::Validation(format!(
                    "fiscal period {period} is outside valid calendar date range"
                ))
            });
        }
        NaiveDate::from_ymd_opt(cal_year, cal_month + 1, 1)
            .and_then(|d| d.pred_opt())
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "fiscal period {period} is outside valid calendar date range"
                ))
            })
    }

    pub(crate) fn period_end_utc(&self, period: FiscalPeriod) -> ErpResult<DateTime<Utc>> {
        Ok(self
            .period_end_date(period)?
            .and_hms_opt(23, 59, 59)
            .expect("23:59:59 is always valid")
            .and_utc())
    }
}

/// Universal Journal FI/CO Engine operating over any [`EventStore`].
#[derive(Debug, Clone)]
pub struct FinanceEngine {
    pub writer_id: String,
    pub coa: ChartOfAccounts,
    fiscal_year_variant: FiscalYearVariant,
}

impl Default for FinanceEngine {
    fn default() -> Self {
        Self::new("finance-engine")
    }
}

impl FinanceEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            coa: ChartOfAccounts::standard(),
            fiscal_year_variant: FiscalYearVariant::Standard13,
        }
    }

    pub fn with_coa(writer_id: impl Into<String>, coa: ChartOfAccounts) -> Self {
        Self {
            writer_id: writer_id.into(),
            coa,
            fiscal_year_variant: FiscalYearVariant::Standard13,
        }
    }

    /// Constructs a [`FinanceEngine`] seeded with [`ChartOfAccounts::standard`] overlaid with
    /// caller-provided master COA [`AccountDef`] records.
    pub fn from_master_coa(
        writer_id: impl Into<String>,
        accounts: impl IntoIterator<Item = AccountDef>,
    ) -> Self {
        let mut coa = ChartOfAccounts::standard();
        for def in accounts {
            coa.register(def);
        }
        Self::with_coa(writer_id, coa)
    }

    /// Registers SAP `SKA1`/`SKAT` accounts into this engine's Chart of Accounts.
    pub fn register_sap_accounts(&mut self, rows: &[SapSka1Account]) -> &mut Self {
        self.coa.register_sap_ska1(rows);
        self
    }

    /// Builder variant of [`FinanceEngine::register_sap_accounts`].
    pub fn with_sap_accounts(mut self, rows: &[SapSka1Account]) -> Self {
        self.coa.register_sap_ska1(rows);
        self
    }

    /// Configures the fiscal-year variant (e.g., [`FiscalYearVariant::SapK4`] for special audit
    /// periods `13..=16`).
    pub fn with_fiscal_year_variant(mut self, variant: FiscalYearVariant) -> Self {
        self.fiscal_year_variant = variant;
        self
    }

    /// Enables SAP `K4` special audit periods `13..=16` for December audit postings and close checks.
    pub fn enable_sap_k4_special_periods(self) -> Self {
        self.with_fiscal_year_variant(FiscalYearVariant::SapK4)
    }

    pub fn fiscal_year_variant(&self) -> FiscalYearVariant {
        self.fiscal_year_variant.clone()
    }

    pub fn max_special_period(&self) -> u8 {
        self.fiscal_year_variant.max_special_period()
    }

    /// Maps a calendar posting date to its [`FiscalPeriod`] under this engine's [`FiscalYearVariant`].
    pub fn period_for_date(&self, date: NaiveDate) -> FiscalPeriod {
        self.fiscal_year_variant.period_for_date(date)
    }

    /// Constructs a validated [`FiscalPeriod`] honoring this engine's [`FiscalYearVariant`]
    /// (`1..=13` for `Standard13`, `1..=16` for `SapK4`).
    pub fn make_fiscal_period(&self, year: i32, period: u8) -> ErpResult<FiscalPeriod> {
        let max_p = self.max_special_period();
        if !(1..=max_p).contains(&period) {
            return Err(ErpError::Validation(format!(
                "fiscal period must be 1..={max_p} for {:?}, got {period}",
                self.fiscal_year_variant
            )));
        }
        Ok(FiscalPeriod { year, period })
    }

    pub fn coa(&self) -> &ChartOfAccounts {
        &self.coa
    }

    pub fn coa_mut(&mut self) -> &mut ChartOfAccounts {
        &mut self.coa
    }

    /// Returns the effective [`PeriodStatus`] for `(company, period)`.
    /// Periods with no prior transition events default to [`PeriodStatus::Open`].
    pub fn period_status(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<PeriodStatus> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("period".to_string()),
            aggregate_id: Some(period.key()),
            ..Default::default()
        })?;

        let mut status = PeriodStatus::Open;
        for ev in events {
            let requested = match ev.event_type.as_str() {
                "period.reopened" | "period.opened" => PeriodStatus::Open,
                "period.soft_closed" => PeriodStatus::SoftClosed,
                "period.closed" => PeriodStatus::Closed,
                _ => match serde_json::from_value::<PeriodTransitionPayload>(ev.payload) {
                    Ok(p) => p.status,
                    Err(_) => continue,
                },
            };
            status = status.transition(requested, ev.event_type == "period.reopened");
        }
        Ok(status)
    }

    /// Explicitly opens a fiscal period (or reopens a soft-closed period).
    /// Hard-closed periods cannot be reopened.
    pub fn open_period(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<PeriodStatus> {
        Authorizer::check(actor, Permission::ClosePeriod, company, None)?;
        let current = self.period_status(store, company, period)?;
        if current == PeriodStatus::Closed {
            return Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: period.key(),
            });
        }
        let payload = serde_json::to_value(PeriodTransitionPayload {
            period,
            status: PeriodStatus::Open,
            reason: None,
            actor_id: Some(actor.id.clone()),
        })?;
        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "period",
            period.key(),
            "period.opened",
            payload,
        )
        .with_occurred_at(self.fiscal_year_variant.period_end_utc(period)?);
        store.append(&[ev])?;
        Ok(PeriodStatus::Open)
    }

    /// Transitions an open period to `SoftClosed`. During `SoftClosed`, only actors with
    /// [`Permission::ClosePeriod`] may post closing adjustments (e.g., FX revaluation).
    pub fn soft_close_period(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<PeriodStatus> {
        Authorizer::check(actor, Permission::ClosePeriod, company, None)?;
        let current = self.period_status(store, company, period)?;
        if current == PeriodStatus::Closed {
            return Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: period.key(),
            });
        }
        let payload = serde_json::to_value(PeriodTransitionPayload {
            period,
            status: PeriodStatus::SoftClosed,
            reason: None,
            actor_id: Some(actor.id.clone()),
        })?;
        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "period",
            period.key(),
            "period.soft_closed",
            payload,
        )
        .with_occurred_at(self.fiscal_year_variant.period_end_utc(period)?);
        store.append(&[ev])?;
        Ok(PeriodStatus::SoftClosed)
    }

    /// Hard-closes a fiscal period, locks it against all further postings, and persists
    /// a cryptographically hashed [`Checkpoint`] snapshot to the [`EventStore`].
    pub fn close_period(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<Checkpoint> {
        let (event, checkpoint) = self.prepare_close(store, actor, company, period)?;
        store.commit_close(event, &checkpoint)?;
        Ok(checkpoint)
    }

    /// Prepare both records from the same books as the caller's reconciliation and statements.
    pub fn prepare_close(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<(EventEnvelope, Checkpoint)> {
        Authorizer::check(actor, Permission::ClosePeriod, company, None)?;
        let event_count = store.query(&EventFilter {
            company: Some(company.clone()),
            ..Default::default()
        })?.len() as u64;
        let current = self.period_status(store, company, period)?;
        if current == PeriodStatus::Closed {
            return Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: period.key(),
            });
        }

        let cutoff_date = self.fiscal_year_variant.period_end_date(period)?;
        let tb = self.trial_balance(store, company, cutoff_date)?;
        if tb.total_debits != tb.total_credits {
            return Err(ErpError::UnbalancedJournal {
                entry_id: format!("close-{company}-{}", period.key()),
                debits: tb.total_debits.to_string(),
                credits: tb.total_credits.to_string(),
                currency: tb.functional_currency.to_string(),
            });
        }

        let close_payload = serde_json::to_value(PeriodTransitionPayload {
            period,
            status: PeriodStatus::Closed,
            reason: None,
            actor_id: Some(actor.id.clone()),
        })?;
        let close_ev = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "period",
            period.key(),
            "period.closed",
            close_payload,
        )
        .with_occurred_at(self.fiscal_year_variant.period_end_utc(period)?);

        let account_balances = tb
            .lines
            .iter()
            .map(|l| {
                let net = l.total_debit - l.total_credit;
                (l.account.as_str().to_string(), net.to_string())
            })
            .collect();

        let state_json = serde_json::to_value(PeriodCloseCheckpointState {
            period,
            functional_currency: tb.functional_currency,
            total_debits: tb.total_debits,
            total_credits: tb.total_credits,
            account_balances,
        })?;

        let checkpoint = Checkpoint::new(
            company.clone(),
            period,
            close_ev.id,
            close_ev.occurred_at,
            event_count + 1,
            state_json,
        );
        Ok((close_ev, checkpoint))
    }

    /// Audited reopen of a previously closed or soft-closed fiscal period for CPA/year-end
    /// adjusting entries. Requires `Permission::ClosePeriod` (`Admin` or `Accountant`) and a
    /// non-empty audit `reason`, emitting a durable `period.reopened` event.
    pub fn reopen_period(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
        reason: &str,
    ) -> ErpResult<PeriodReopenResult> {
        Authorizer::check(actor, Permission::ClosePeriod, company, None)?;
        let clean_reason = reason.trim();
        if clean_reason.is_empty() {
            return Err(ErpError::Validation(
                "reopening a fiscal period requires a non-empty audit reason".into(),
            ));
        }
        let previous_status = self.period_status(store, company, period)?;
        if previous_status == PeriodStatus::Open {
            return Err(ErpError::Validation(format!(
                "fiscal period {} for company '{}' is already open",
                period.key(),
                company
            )));
        }

        let payload = serde_json::to_value(PeriodTransitionPayload {
            period,
            status: PeriodStatus::Open,
            reason: Some(clean_reason.to_string()),
            actor_id: Some(actor.id.clone()),
        })?;
        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "period",
            period.key(),
            "period.reopened",
            payload,
        )
        .with_occurred_at(self.fiscal_year_variant.period_end_utc(period)?);
        let event_id = ev.id;
        store.append(&[ev])?;

        Ok(PeriodReopenResult {
            company: company.clone(),
            period,
            previous_status,
            status: PeriodStatus::Open,
            reason: clean_reason.to_string(),
            reopened_by: actor.id.clone(),
            event_id,
        })
    }

    /// Validates RBAC (`Permission::PostJournal`), checks fiscal period status, validates COA
    /// accounts & exact double-entry balance, and appends `journal.posted` to `EventStore`.
    pub fn post_journal(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
    ) -> ErpResult<PostedJournal> {
        Authorizer::check(actor, Permission::PostJournal, &entry.company, None)?;
        self.post_journal_checked(store, actor, entry, vec![])
    }

    /// Strict manual-journal posting entry point (`FB01` / `FB50` / `/api/events`):
    /// - Enforces `Permission::PostJournal` RBAC
    /// - Rejects any caller-supplied `source_event_id`
    /// - Overwrites `posted_by` with the authenticated `actor.id`
    /// - Rejects direct manual postings to inventory control accounts (`1300`..`1390`)
    /// - Enforces currency minor-unit decimal scale on every transaction and functional amount.
    pub fn post_manual_journal(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        mut entry: JournalEntry,
    ) -> ErpResult<PostedJournal> {
        Authorizer::check(actor, Permission::PostJournal, &entry.company, None)?;
        if entry.source_event_id.is_some() {
            return Err(ErpError::Validation(format!(
                "manual journal entry '{}' cannot set source_event_id; source-linked journals must be generated by their owning domain engine",
                entry.id
            )));
        }
        entry.posted_by = actor.id.clone();

        for (idx, line) in entry.lines.iter_mut().enumerate() {
            if is_inventory_control_account(&line.account) {
                return Err(ErpError::Validation(format!(
                    "line {} cannot post manually to inventory control account '{}'; use LedgerService stock movements so MATDOC subledger and ACDOCA GL remain reconciled",
                    idx + 1,
                    line.account.as_str()
                )));
            }
            let tx_dp = line.currency.minor_units();
            if line.debit.normalize().scale() > tx_dp || line.credit.normalize().scale() > tx_dp {
                return Err(ErpError::Validation(format!(
                    "line {} amount decimal precision exceeds {} minor units ({tx_dp})",
                    idx + 1,
                    line.currency
                )));
            }
            if line.debit.scale() > tx_dp {
                line.debit = line.debit.round_dp(tx_dp);
            }
            if line.credit.scale() > tx_dp {
                line.credit = line.credit.round_dp(tx_dp);
            }

            let fn_dp = line.functional_currency.minor_units();
            if line.functional_debit.normalize().scale() > fn_dp
                || line.functional_credit.normalize().scale() > fn_dp
            {
                return Err(ErpError::Validation(format!(
                    "line {} functional amount decimal precision exceeds {} minor units ({fn_dp})",
                    idx + 1,
                    line.functional_currency
                )));
            }
            if line.functional_debit.scale() > fn_dp {
                line.functional_debit = line.functional_debit.round_dp(fn_dp);
            }
            if line.functional_credit.scale() > fn_dp {
                line.functional_credit = line.functional_credit.round_dp(fn_dp);
            }
        }

        self.post_journal_checked(store, actor, entry, vec![])
    }

    /// Validates RBAC (`Permission::PostJournal`), fiscal period writability, COA accounts, and
    /// double-entry balance in memory, returning the staged `PostedJournal` and `journal.posted`
    /// envelope without appending to `store` (enabling atomic multi-event commits).
    pub fn prepare_journal(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
    ) -> ErpResult<(PostedJournal, EventEnvelope)> {
        Authorizer::check(actor, Permission::PostJournal, &entry.company, None)?;
        let (posted, mut batch) = self.prepare_journal_checked(store, actor, entry, vec![])?;
        let env = batch
            .pop()
            .ok_or_else(|| ErpError::Storage("missing staged journal.posted envelope".into()))?;
        Ok((posted, env))
    }

    /// Stages the journal a stock writer posts with its stock event at `plant`: the entry names
    /// that event as its source and moves an inventory account. Whoever may post stock there may
    /// post it, as may whoever may post journals.
    pub fn prepare_stock_journal(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
        plant: &PlantId,
    ) -> ErpResult<(PostedJournal, EventEnvelope)> {
        Authorizer::check_any(
            actor,
            &[Permission::PostStock, Permission::PostJournal],
            &entry.company,
            Some(plant),
        )?;
        if entry.source_event_id.is_none()
            || !entry.lines.iter().any(|line| is_inventory_control_account(&line.account))
        {
            return Err(ErpError::Validation(format!(
                "journal entry '{}' is not a stock movement's journal",
                entry.id
            )));
        }
        let (posted, mut batch) = self.prepare_journal_checked(store, actor, entry, vec![])?;
        let env = batch
            .pop()
            .ok_or_else(|| ErpError::Storage("missing staged journal.posted envelope".into()))?;
        Ok((posted, env))
    }

    /// Internal helper used by subledgers / payroll / FX after domain-specific permission checks,
    /// validating and building the `journal.posted` + companion envelopes without appending.
    pub(crate) fn prepare_journal_checked(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
        companion_events: Vec<EventEnvelope>,
    ) -> ErpResult<(PostedJournal, Vec<EventEnvelope>)> {
        self.validate_entry_for_posting(store, &entry, false)?;
        self.validate_entry_period_writable(
            store,
            actor,
            &entry.company,
            entry.period,
            entry.posting_date,
        )?;

        let je_ev = EventEnvelope::new(
            entry.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "journal",
            &entry.id,
            "journal.posted",
            serde_json::to_value(&entry)?,
        )
        .with_occurred_at(date_to_utc(entry.posting_date));

        let je_event_id = je_ev.id;
        let mut batch = Vec::with_capacity(1 + companion_events.len());
        batch.push(je_ev);
        for mut ev in companion_events {
            if ev.causation_id.is_none() {
                ev.causation_id = Some(je_event_id);
            }
            batch.push(ev);
        }

        Ok((
            PostedJournal {
                event_id: je_event_id,
                entry,
            },
            batch,
        ))
    }

    /// Internal helper used by subledgers / payroll / FX after domain-specific permission checks,
    /// appending the `journal.posted` event together with companion subledger events atomically.
    pub(crate) fn post_journal_checked(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry: JournalEntry,
        companion_events: Vec<EventEnvelope>,
    ) -> ErpResult<PostedJournal> {
        let (posted, batch) =
            self.prepare_journal_checked(store, actor, entry, companion_events)?;
        store.append(&batch)?;
        Ok(posted)
    }

    /// Posts an exact balanced reversal of a previously posted journal entry in `company` on `date`.
    pub fn reverse_journal_for_company(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        entry_id: &str,
        date: NaiveDate,
    ) -> ErpResult<PostedJournal> {
        self.reverse_journal_for_company_with_reason(store, actor, company, entry_id, date, None)
    }

    /// Posts an exact balanced reversal of a previously posted journal entry in `company` on `date`,
    /// optionally recording `reason` persistently on the reversal reference and line memos.
    pub fn reverse_journal_for_company_with_reason(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        entry_id: &str,
        date: NaiveDate,
        reason: Option<&str>,
    ) -> ErpResult<PostedJournal> {
        let id = format!("REV-{entry_id}");
        let version = store.query(&EventFilter {
            aggregate_type: Some("journal".into()),
            aggregate_id: Some(id.clone()),
            ..Default::default()
        })?.len() as u64;
        let (posted, event) =
            self.prepare_journal_reversal(store, actor, company, entry_id, date, reason)?;
        store.append_expected("journal", &id, version, &[event])?;
        Ok(posted)
    }

    /// Validate a reversal for a caller that commits the journal with its source records.
    pub fn prepare_journal_reversal(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        entry_id: &str,
        date: NaiveDate,
        reason: Option<&str>,
    ) -> ErpResult<(PostedJournal, EventEnvelope)> {
        let existing = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            aggregate_id: Some(entry_id.to_string()),
            event_type: Some("journal.posted".to_string()),
            ..Default::default()
        })?;
        let orig_ev = existing.into_iter().next().ok_or_else(|| {
            ErpError::NotFound(format!(
                "journal entry '{entry_id}' not found for company '{company}'"
            ))
        })?;
        self.prepare_reversal_event(store, actor, orig_ev, entry_id, date, reason)
    }

    /// Posts an exact balanced reversal of a previously posted journal entry on `date`.
    ///
    /// When the same `entry_id` exists in multiple companies, only matches authorized for `actor`
    /// are considered; if multiple authorized companies match, returns a validation error requiring
    /// [`FinanceEngine::reverse_journal_for_company`] so reversals never hijack another entity.
    pub fn reverse_journal(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        entry_id: &str,
        date: NaiveDate,
    ) -> ErpResult<PostedJournal> {
        let existing = store.query(&EventFilter {
            aggregate_type: Some("journal".to_string()),
            aggregate_id: Some(entry_id.to_string()),
            event_type: Some("journal.posted".to_string()),
            ..Default::default()
        })?;
        if existing.is_empty() {
            return Err(ErpError::NotFound(format!(
                "journal entry '{entry_id}' not found"
            )));
        }
        if let [orig_ev] = existing.as_slice() {
            return self.reverse_journal_for_company(store, actor, &orig_ev.company, entry_id, date);
        }

        // Multiple companies hold `entry_id`: narrow to companies this actor is authorized to post in.
        let mut authorized = Vec::new();
        let mut first_auth_err: Option<ErpError> = None;
        for ev in existing {
            match Authorizer::check(actor, Permission::PostJournal, &ev.company, None) {
                Ok(()) => authorized.push(ev),
                Err(e) => {
                    if first_auth_err.is_none() {
                        first_auth_err = Some(e);
                    }
                }
            }
        }
        match authorized.as_slice() {
            [] => Err(first_auth_err.unwrap_or_else(|| {
                ErpError::NotFound(format!("journal entry '{entry_id}' not found"))
            })),
            [orig_ev] => {
                self.reverse_journal_for_company(store, actor, &orig_ev.company, entry_id, date)
            }
            _ => {
                let companies: Vec<String> = authorized
                    .iter()
                    .map(|e| e.company.to_string())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                Err(ErpError::Validation(format!(
                    "ambiguous journal entry id '{entry_id}' exists in multiple companies ({}); call reverse_journal_for_company with an explicit CompanyCode",
                    companies.join(", ")
                )))
            }
        }
    }

    fn prepare_reversal_event(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        orig_ev: EventEnvelope,
        entry_id: &str,
        date: NaiveDate,
        reason: Option<&str>,
    ) -> ErpResult<(PostedJournal, EventEnvelope)> {
        let orig_entry: JournalEntry = serde_json::from_value(orig_ev.payload)?;

        Authorizer::check(actor, Permission::PostJournal, &orig_entry.company, None)?;

        // Reject reversing stock/source-linked journal entries directly through FinanceEngine so
        // MATDOC and ACDOCA remain atomic (callers must use LedgerService::reverse_movement).
        if let Some(src_id) = orig_entry.source_event_id {
            return Err(ErpError::Validation(format!(
                "journal entry '{entry_id}' is linked to source event '{src_id}' and cannot be reversed via FinanceEngine::reverse_journal; use LedgerService::reverse_movement to keep MATDOC and ACDOCA atomic"
            )));
        }

        // Reject backdating a reversal before the original journal entry's posting date,
        // which would create negative historical balances / inventory.
        if date < orig_entry.posting_date {
            return Err(ErpError::Validation(format!(
                "cannot backdate reversal of journal entry '{entry_id}' to {date} before original posting date {}",
                orig_entry.posting_date
            )));
        }

        // Prevent double-reversal of the same journal entry.
        let prior_reversals = store.query(&EventFilter {
            company: Some(orig_entry.company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })?;
        for rev_ev in prior_reversals {
            if rev_ev.reverses == Some(orig_ev.id) {
                return Err(ErpError::Validation(format!(
                    "journal entry '{entry_id}' has already been reversed"
                )));
            }
        }

        // Guard AP/AR subledger and FX revaluation integrity: before reversing an AP/AR invoice,
        // credit note, or fx.revalued journal, verify no dependent unreversed settlements,
        // credit-note applications, or subsequent revaluations would be orphaned or double-cleared.
        self.ensure_subledger_invoice_reversible(store, &orig_entry.company, entry_id, date)?;

        let reversal_id = format!("REV-{entry_id}");
        let mut reversal = orig_entry.reversal(reversal_id, date, &actor.id);
        if let Some(clean_reason) = reason.map(str::trim).filter(|s| !s.is_empty()) {
            reversal.reference = format!("{} | {clean_reason}", reversal.reference);
            for line in &mut reversal.lines {
                if line.memo.trim().is_empty() {
                    line.memo = format!("REVERSAL: {clean_reason}");
                } else {
                    line.memo = format!("{} ({clean_reason})", line.memo);
                }
            }
        }
        let rev_date_period = self.fiscal_year_variant.period_for_date(date);
        if (13..=self.max_special_period()).contains(&orig_entry.period.period)
            && rev_date_period.year == orig_entry.period.year
            && rev_date_period.period == 12
        {
            reversal.period = orig_entry.period;
        } else {
            reversal.period = rev_date_period;
        }

        self.validate_entry_for_posting(store, &reversal, true)?;
        self.validate_entry_period_writable(
            store,
            actor,
            &reversal.company,
            reversal.period,
            reversal.posting_date,
        )?;

        let rev_ev = EventEnvelope::new(
            reversal.company.clone(),
            None,
            &actor.id,
            &self.writer_id,
            "journal",
            &reversal.id,
            "journal.reversed",
            serde_json::to_value(&reversal)?,
        )
        .with_reverses(orig_ev.id)
        .with_occurred_at(date_to_utc(reversal.posting_date));

        let posted = PostedJournal {
            event_id: rev_ev.id,
            entry: reversal,
        };
        Ok((posted, rev_ev))
    }

    pub(crate) fn validate_period_writable(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<()> {
        let status = self.period_status(store, company, period)?;
        if status.writable(actor.has_permission(Permission::ClosePeriod)) {
            Ok(())
        } else {
            Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: period.key(),
            })
        }
    }

    /// Validates period writability for an entry with declared `entry_period` and `posting_date`:
    /// - Special adjustment periods (`13`, or `13..=16` under SAP `K4`, validated as December dates)
    ///   check `YYYY-PP` writability even when regular December period `YYYY-12` is already closed.
    /// - Regular Period 12 postings also verify that configured year-end special periods are still
    ///   writable so closing them locks the year-end checkpoint against retroactive December entries.
    pub fn validate_entry_period_writable(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        entry_period: FiscalPeriod,
        posting_date: NaiveDate,
    ) -> ErpResult<()> {
        let max_p = self.max_special_period();
        if !(1..=max_p).contains(&entry_period.period) {
            return Err(ErpError::Validation(format!(
                "fiscal period must be 1..={max_p}, got {}",
                entry_period.period
            )));
        }
        self.validate_period_writable(store, actor, company, entry_period)?;
        let date_period = self.fiscal_year_variant.period_for_date(posting_date);
        if (13..=max_p).contains(&entry_period.period)
            && entry_period.year == date_period.year
            && date_period.period == 12
        {
            return Ok(());
        }
        if date_period != entry_period {
            self.validate_period_writable(store, actor, company, date_period)?;
        }
        if entry_period.period == 12 {
            for sp in 13..=max_p {
                let special = FiscalPeriod {
                    year: entry_period.year,
                    period: sp,
                };
                self.validate_period_writable(store, actor, company, special)?;
            }
        }
        Ok(())
    }

    pub(crate) fn validate_entry_for_posting(
        &self,
        store: &dyn EventStore,
        entry: &JournalEntry,
        allow_reversal: bool,
    ) -> ErpResult<()> {
        if entry.id.trim().is_empty() {
            return Err(ErpError::Validation(
                "journal entry id must not be empty".to_string(),
            ));
        }
        if !allow_reversal && entry.reverses_entry_id.is_some() {
            return Err(ErpError::Validation(format!(
                "journal entry '{}' cannot set reverses_entry_id on manual posting; use FinanceEngine::reverse_journal",
                entry.id
            )));
        }

        // Enforce that entry.period matches posting_date (allowing special periods 13..=max_p for period 12).
        let max_p = self.max_special_period();
        let date_period = self.fiscal_year_variant.period_for_date(entry.posting_date);
        let period_matches = entry.period == date_period
            || ((13..=max_p).contains(&entry.period.period)
                && entry.period.year == date_period.year
                && date_period.period == 12);
        if !period_matches {
            return Err(ErpError::Validation(format!(
                "journal entry '{}' period ({}) does not match posting_date {} (expected {} or {:04}-13..={:02} for December adjustments)",
                entry.id, entry.period, entry.posting_date, date_period, date_period.year, max_p
            )));
        }

        entry.validate_balanced()?;

        // Ensure every line references a known account, shares one functional currency, and has
        // consistent tx vs functional amounts when tx currency == functional currency.
        let entry_fn_ccy = entry.lines[0].functional_currency;
        for line in &entry.lines {
            if !self.coa.contains(&line.account) {
                return Err(ErpError::Validation(format!(
                    "unknown GL account '{}' in journal entry '{}'",
                    line.account.as_str(),
                    entry.id
                )));
            }
            if line.functional_currency != entry_fn_ccy {
                return Err(ErpError::CurrencyMismatch {
                    expected: entry_fn_ccy,
                    actual: line.functional_currency,
                });
            }
            if line.currency == line.functional_currency
                && (line.debit != line.functional_debit || line.credit != line.functional_credit)
            {
                return Err(ErpError::Validation(format!(
                    "journal entry '{}' line '{}' has currency == functional_currency ({}) but debit/credit ({}/{}) != functional ({}/{})",
                    entry.id,
                    line.account.as_str(),
                    line.currency,
                    line.debit,
                    line.credit,
                    line.functional_debit,
                    line.functional_credit,
                )));
            }
            let tx_dp = line.currency.minor_units();
            if line.debit.normalize().scale() > tx_dp || line.credit.normalize().scale() > tx_dp {
                return Err(ErpError::Validation(format!(
                    "journal entry '{}' line '{}' tx amount precision exceeds {} minor units ({tx_dp})",
                    entry.id,
                    line.account.as_str(),
                    line.currency
                )));
            }
            let fn_dp = line.functional_currency.minor_units();
            if line.functional_debit.normalize().scale() > fn_dp
                || line.functional_credit.normalize().scale() > fn_dp
            {
                return Err(ErpError::Validation(format!(
                    "journal entry '{}' line '{}' functional amount precision exceeds {} minor units ({fn_dp})",
                    entry.id,
                    line.account.as_str(),
                    line.functional_currency
                )));
            }
        }

        // Enforce company-wide functional currency consistency against existing posted entries.
        let existing_entries = self.load_journal_entries(store, &entry.company)?;
        if let Some(existing_fn_ccy) = existing_entries
            .iter()
            .flat_map(|e| e.lines.iter())
            .next()
            .map(|l| l.functional_currency)
            && existing_fn_ccy != entry_fn_ccy
        {
            return Err(ErpError::CurrencyMismatch {
                expected: existing_fn_ccy,
                actual: entry_fn_ccy,
            });
        }

        // Prevent duplicate posting with the exact same entry ID within the same company.
        let dup = store.query(&EventFilter {
            company: Some(entry.company.clone()),
            aggregate_type: Some("journal".to_string()),
            aggregate_id: Some(entry.id.clone()),
            ..Default::default()
        })?;
        if dup
            .iter()
            .any(|e| e.event_type == "journal.posted" || e.event_type == "journal.reversed")
        {
            return Err(ErpError::Validation(format!(
                "duplicate journal entry id '{}' for company '{}'",
                entry.id, entry.company
            )));
        }
        Ok(())
    }

    /// Loads all posted and reversed [`JournalEntry`] documents for `company` in chronological order.
    pub fn load_journal_entries(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
    ) -> ErpResult<Vec<JournalEntry>> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            ..Default::default()
        })?;
        let mut entries = Vec::new();
        for ev in events {
            if ev.event_type == "journal.posted" || ev.event_type == "journal.reversed" {
                let entry: JournalEntry = serde_json::from_value(ev.payload)?;
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| a.posting_date.cmp(&b.posting_date).then(a.id.cmp(&b.id)));
        Ok(entries)
    }

    /// Loads all posted and reversed [`JournalEntry`] documents for `(company, ledger)` in
    /// chronological order (`effective_ledger(entry) == ledger`).
    /// Legacy untagged entries automatically belong to leading ledger `"0L"`.
    pub fn load_journal_entries_for_ledger(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        ledger: &str,
    ) -> ErpResult<Vec<JournalEntry>> {
        let target = {
            let trimmed = ledger.trim();
            if trimmed.is_empty() { "0L" } else { trimmed }
        };
        let entries = self.load_journal_entries(store, company)?;
        Ok(entries
            .into_iter()
            .filter(|e| effective_ledger(e) == target)
            .collect())
    }

    /// Returns the set of original journal entry IDs that have been reversed via canonical
    /// `journal.reversed` events on or before `as_of`.
    pub fn reversed_entry_ids_as_of(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<BTreeSet<String>> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })?;
        let mut reversed = BTreeSet::new();
        for ev in events {
            let entry: JournalEntry = serde_json::from_value(ev.payload)?;
            if entry.posting_date <= as_of
                && let Some(orig_id) = entry.reverses_entry_id
            {
                reversed.insert(orig_id);
            }
        }
        Ok(reversed)
    }

    /// Returns a map from original journal entry ID to the earliest reversal `posting_date`
    /// recorded via canonical `journal.reversed` events for `company`.
    pub(crate) fn reversed_entry_dates(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
    ) -> ErpResult<BTreeMap<String, NaiveDate>> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })?;
        let mut dates: BTreeMap<String, NaiveDate> = BTreeMap::new();
        for ev in events {
            let entry: JournalEntry = serde_json::from_value(ev.payload)?;
            if let Some(orig_id) = entry.reverses_entry_id {
                dates
                    .entry(orig_id)
                    .and_modify(|d| {
                        if entry.posting_date < *d {
                            *d = entry.posting_date;
                        }
                    })
                    .or_insert(entry.posting_date);
            }
        }
        Ok(dates)
    }
}

pub(crate) fn date_to_utc(date: NaiveDate) -> DateTime<Utc> {
    date.and_hms_opt(12, 0, 0)
        .expect("12:00:00 is always valid")
        .and_utc()
}

/// Computes the calendar last day of a [`FiscalPeriod`], validating year and period bounds (`1..=13`).
pub fn period_end_date(period: FiscalPeriod) -> ErpResult<NaiveDate> {
    period_end_date_with_max(period, 13)
}

/// Computes the calendar last day of a [`FiscalPeriod`] allowing special periods up to `max_period`
/// (e.g., `16` for SAP `K4` special audit periods `13..=16`, which all map to December 31).
pub fn period_end_date_with_max(period: FiscalPeriod, max_period: u8) -> ErpResult<NaiveDate> {
    if !(1..=max_period).contains(&period.period) {
        return Err(ErpError::Validation(format!(
            "fiscal period must be 1..={max_period}, got {}",
            period.period
        )));
    }
    let month = period.period.min(12) as u32;
    if month == 12 {
        return NaiveDate::from_ymd_opt(period.year, 12, 31).ok_or_else(|| {
            ErpError::Validation(format!(
                "fiscal period {} is outside valid calendar date range",
                period
            ))
        });
    }
    NaiveDate::from_ymd_opt(period.year, month + 1, 1)
        .and_then(|d| d.pred_opt())
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "fiscal period {} is outside valid calendar date range",
                period
            ))
        })
}

/// Infers a company's functional currency from its journal entries (defaulting to USD if empty),
/// validating consistency across all posted lines.
pub(crate) fn resolve_functional_currency(
    company: &CompanyCode,
    entries: &[JournalEntry],
) -> ErpResult<Currency> {
    let mut found: Option<Currency> = None;
    for entry in entries {
        for line in &entry.lines {
            match found {
                None => found = Some(line.functional_currency),
                Some(c) if c == line.functional_currency => {}
                Some(expected) => {
                    return Err(ErpError::CurrencyMismatch {
                        expected,
                        actual: line.functional_currency,
                    });
                }
            }
        }
    }
    let _ = company;
    Ok(found.unwrap_or(Currency::USD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{InMemoryEventStore, JournalLine};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().expect("valid decimal")
    }

    #[test]
    fn reverse_journal_persists_reason_and_preserves_period_13_december() {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("fin-ctrl");
        let us01 = CompanyCode::new("US01");
        let engine = FinanceEngine::new("test-fin");

        // Close regular December period 2026-12 while keeping adjustment period 2026-13 open.
        engine
            .close_period(&store, &admin, &us01, FiscalPeriod::new(2026, 12).unwrap())
            .expect("close 2026-12");

        // Post a Period-13 December adjustment entry on 2026-12-31.
        let p13 = FiscalPeriod::new(2026, 13).unwrap();
        let entry = JournalEntry {
            id: "JE-P13-ADJ-01".into(),
            company: us01.clone(),
            posting_date: d(2026, 12, 31),
            document_date: d(2026, 12, 31),
            period: p13,
            reference: "AUDIT-ADJ-2026".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(
                    accounts::PAYROLL_EXPENSE,
                    dec("1500.00"),
                    Currency::USD,
                    "Year-end bonus accrual",
                ),
                JournalLine::credit(
                    accounts::ACCOUNTS_PAYABLE,
                    dec("1500.00"),
                    Currency::USD,
                    "Accrued liability",
                ),
            ],
        };
        engine.post_journal(&store, &admin, entry).expect("post P13 entry");

        // Regular 2026-12 is blocked, while 2026-13 is writable via public validate_entry_period_writable.
        assert!(
            engine
                .validate_entry_period_writable(
                    &store,
                    &admin,
                    &us01,
                    FiscalPeriod::new(2026, 12).unwrap(),
                    d(2026, 12, 31),
                )
                .is_err()
        );
        engine
            .validate_entry_period_writable(&store, &admin, &us01, p13, d(2026, 12, 31))
            .expect("P13 must remain writable");

        // Reverse in December (preserving Period 13) with explicit audit reason persisted to store.
        let rev = engine
            .reverse_journal_for_company_with_reason(
                &store,
                &admin,
                &us01,
                "JE-P13-ADJ-01",
                d(2026, 12, 31),
                Some("Auditor requested reclassification"),
            )
            .expect("P13 December reversal must succeed");
        assert_eq!(rev.entry.period, p13);
        assert!(rev.entry.reference.contains("Auditor requested reclassification"));
        assert!(
            rev.entry
                .lines
                .iter()
                .all(|l| l.memo.contains("Auditor requested reclassification"))
        );

        let reloaded = engine.load_journal_entries(&store, &us01).unwrap();
        let persisted_rev = reloaded
            .iter()
            .find(|e| e.id == "REV-JE-P13-ADJ-01")
            .expect("persisted reversal");
        assert!(persisted_rev.reference.contains("Auditor requested reclassification"));
    }

    #[test]
    fn payroll_posts_employer_tax_to_2230_not_2200() {
        use crate::payroll::{PayrollBatch, PayrollCostCenterLine};
        use bomcad_erp_core::CostCenter;

        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("owner");
        let co = CompanyCode::new("VOSS-FARM");
        let engine = FinanceEngine::new("test-pr");

        let batch = PayrollBatch {
            batch_id: "PR-2230-01".into(),
            company: co.clone(),
            pay_period_start: d(2026, 3, 1),
            pay_period_end: d(2026, 3, 15),
            posting_date: d(2026, 3, 15),
            currency: Currency::USD,
            net_clearing_account: None,
            lines: vec![PayrollCostCenterLine {
                cost_center: CostCenter::new("CC-FARM"),
                wbs: None,
                gross_wages: dec("4000.00"),
                employer_taxes: dec("306.00"),
                employee_withholdings: dec("900.00"),
                net_pay: dec("3100.00"),
            }],
        };

        let res = engine.import_payroll_batch(&store, &admin, &batch).unwrap();
        assert_eq!(res.totals.total_employer_taxes, dec("306.00"));

        let bs = engine.balance_sheet(&store, &co, d(2026, 3, 31)).unwrap();
        assert!(bs.is_balanced);
        assert_eq!(bs.liability(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE), dec("306.00"));
        assert_eq!(bs.liability(accounts::WITHHOLDING_TAX_PAYABLE), dec("900.00"));
        assert_eq!(bs.liability(accounts::TAX_PAYABLE), dec("0.00"));
    }

    #[test]
    fn audited_period_reopen_rbac_and_reclose() {
        use bomcad_erp_core::Role;

        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("owner");
        let buyer = Actor {
            id: "buyer-1".into(),
            display_name: "Buyer".into(),
            roles: vec![Role::Buyer],
            allowed_companies: vec![CompanyCode::new("VOSS")],
            allowed_plants: vec![],
        };
        let cpa = Actor {
            id: "cpa-1".into(),
            display_name: "CPA".into(),
            roles: vec![Role::Accountant],
            allowed_companies: vec![CompanyCode::new("VOSS")],
            allowed_plants: vec![],
        };
        let co = CompanyCode::new("VOSS");
        let engine = FinanceEngine::new("test-reopen");
        let dec26 = FiscalPeriod::new(2026, 12).unwrap();

        engine.close_period(&store, &admin, &co, dec26).unwrap();
        assert_eq!(engine.period_status(&store, &co, dec26).unwrap(), PeriodStatus::Closed);

        // Unauthorized role & empty reason both rejected.
        assert!(engine.reopen_period(&store, &buyer, &co, dec26, "CPA adj").is_err());
        assert!(engine.reopen_period(&store, &cpa, &co, dec26, "   ").is_err());

        // CPA reopens with audit reason -> period becomes Open and accepts adjusting entry!
        let reopened = engine
            .reopen_period(&store, &cpa, &co, dec26, "Year-end MACRS depreciation adjustment")
            .unwrap();
        assert_eq!(reopened.previous_status, PeriodStatus::Closed);
        assert_eq!(reopened.status, PeriodStatus::Open);
        assert_eq!(engine.period_status(&store, &co, dec26).unwrap(), PeriodStatus::Open);

        let adj = JournalEntry {
            id: "JE-DEPR-2026".into(),
            company: co.clone(),
            posting_date: d(2026, 12, 31),
            document_date: d(2026, 12, 31),
            period: dec26,
            reference: "CPA-DEPR".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: cpa.id.clone(),
            lines: vec![
                JournalLine::debit(
                    accounts::DEPRECIATION_EXPENSE,
                    dec("12000.00"),
                    Currency::USD,
                    "2026 Tractor MACRS depreciation",
                ),
                JournalLine::credit(
                    accounts::ACCUMULATED_DEPRECIATION,
                    dec("12000.00"),
                    Currency::USD,
                    "Accumulated depreciation",
                ),
            ],
        };
        engine.post_manual_journal(&store, &cpa, adj).unwrap();

        // Re-close after adjustment -> locked again.
        engine.close_period(&store, &cpa, &co, dec26).unwrap();
        assert_eq!(engine.period_status(&store, &co, dec26).unwrap(), PeriodStatus::Closed);
    }

    #[test]
    fn multiline_ap_grain_ar_credit_refund_and_combined_bs() {
        use crate::consolidation::combine_balance_sheets;
        use crate::subledger::{ArCreditRefundRequest, SubledgerDistributionLine};
        use bomcad_erp_core::{
            DimensionTags, FxTable, InvoiceKind, PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine,
            Unit,
        };

        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("owner");
        let farm = CompanyCode::new("VOSS-FARM");
        let land = CompanyCode::new("VOSS-LAND");
        let engine = FinanceEngine::new("test-v2");

        let party = |name: &str, tid: &str| PartyTaxInfo {
            legal_name: name.into(),
            tax_id: tid.into(),
            country_iso2: "US".into(),
            postal_code: String::new(),
            state: "NE".into(),
            city: String::new(),
            street: String::new(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        };

        // 1. Multi-line AP bill with dimensions
        let bill_inv = TaxInvoice {
            invoice_id: "BILL-MULTI-1".into(),
            company: farm.clone(),
            series: "BILL".into(),
            folio: "9001".into(),
            kind: InvoiceKind::Standard,
            issue_datetime: date_to_utc(d(2026, 4, 1)),
            due_date: d(2026, 5, 1),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            seller: party("Nutrien Ag", "V-NUTRIEN"),
            buyer: party("Voss Farm LLC", "11-1111111"),
            payment_terms: "Net 30".into(),
            payment_method: "AP".into(),
            payment_form: "transfer".into(),
            buyer_reference: None,
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new(""),
                description: "Seed + Diesel".into(),
                quantity: Decimal::ONE,
                unit: Unit::Ea,
                unit_price: dec("14500.00"),
                line_total: dec("14500.00"),
                commodity_code: None,
                tax_category: "EXEMPT".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: dec("14500.00"),
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: dec("14500.00"),
            reference_po: None,
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        engine
            .post_ap_invoice_with_lines(
                &store,
                &admin,
                &bill_inv,
                Currency::USD,
                vec![
                    SubledgerDistributionLine {
                        account: AccountCode::from(accounts::OFFICE_SHOP_SUPPLIES),
                        is_debit: true,
                        amount: dec("12000.00"),
                        memo: "Seed corn".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        part_id: None,
                        lot_id: None,
                        functional_amount: None,
                    },
                    SubledgerDistributionLine {
                        account: AccountCode::from(accounts::FUEL_OIL_EXPENSE),
                        is_debit: true,
                        amount: dec("2500.00"),
                        memo: "Off-road diesel".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("soybeans")),
                        part_id: None,
                        lot_id: None,
                        functional_amount: None,
                    },
                ],
            )
            .unwrap();

        // 2. Cargill grain settlement AR invoice: $81,000 gross corn - $7,020 drying/checkoff = $73,980 AR!
        let grain_inv = TaxInvoice {
            invoice_id: "CARGILL-01".into(),
            company: farm.clone(),
            series: "INV".into(),
            folio: "CARGILL-01".into(),
            kind: InvoiceKind::Standard,
            issue_datetime: date_to_utc(d(2026, 10, 15)),
            due_date: d(2026, 10, 25),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            seller: party("Voss Farm LLC", "11-1111111"),
            buyer: party("Cargill Grain", "C-CARGILL"),
            payment_terms: "Net 10".into(),
            payment_method: "AR".into(),
            payment_form: "check".into(),
            buyer_reference: None,
            export_code: None,
            lines: vec![],
            subtotal: dec("73980.00"),
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: dec("73980.00"),
            reference_po: None,
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        engine
            .post_ar_invoice_with_lines(
                &store,
                &admin,
                &grain_inv,
                Currency::USD,
                vec![
                    SubledgerDistributionLine {
                        account: AccountCode::from(accounts::PRODUCT_REVENUE),
                        is_debit: false,
                        amount: dec("81000.00"),
                        memo: "18,000 bu #2 Yellow Corn @ $4.50".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        part_id: None,
                        lot_id: None,
                        functional_amount: None,
                    },
                    SubledgerDistributionLine {
                        account: AccountCode::from(accounts::SHIPPING_FREIGHT_EXPENSE),
                        is_debit: true,
                        amount: dec("7020.00"),
                        memo: "Drying, storage, checkoff & hauling deductions".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        part_id: None,
                        lot_id: None,
                        functional_amount: None,
                    },
                ],
            )
            .unwrap();
        let farm_is = engine
            .income_statement(&store, &farm, d(2026, 1, 1), d(2026, 12, 31))
            .unwrap();
        assert_eq!(farm_is.product_revenue, dec("81000.00"));
        assert_eq!(farm_is.other_opex, dec("21520.00")); // 12000 + 2500 + 7020

        // 3. Direct AR credit note + cash refund clears open AR item and reconciles GL 1200!
        let mut crn = grain_inv.clone();
        crn.invoice_id = "CRN-REFUND-1".into();
        crn.kind = InvoiceKind::CreditNote;
        crn.subtotal = dec("500.00");
        crn.grand_total = dec("500.00");
        engine
            .post_ar_invoice(&store, &admin, &crn, Currency::USD, Some(AccountCode::from(accounts::SERVICE_REVENUE)))
            .unwrap();
        let refunded = engine
            .post_ar_credit_refund(
                &store,
                &admin,
                &ArCreditRefundRequest {
                    refund_id: "REF-1".into(),
                    company: farm.clone(),
                    credit_note_id: "CRN-REFUND-1".into(),
                    refund_date: d(2026, 10, 20),
                    amount: dec("500.00"),
                    currency: Currency::USD,
                    cash_account: Some(AccountCode::from(accounts::CASH)),
                    reference: "Refund check".into(),
                },
            )
            .unwrap();
        assert_eq!(refunded.remaining_open_amount, dec("0.00"));
        let ar_open = engine.open_ar_items(&store, &farm, d(2026, 12, 31)).unwrap();
        let ar_sum: Decimal = ar_open.iter().map(|i| i.open_amount).sum();
        let farm_bs = engine.balance_sheet(&store, &farm, d(2026, 12, 31)).unwrap();
        assert_eq!(ar_sum, farm_bs.asset(accounts::ACCOUNTS_RECEIVABLE));
        assert_eq!(ar_sum, dec("73980.00"));

        // 4. Multi-LLC Combined Balance Sheet (Voss Farm + Voss Land) with IC elimination!
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-FARM-IC".into(),
                    company: farm.clone(),
                    posting_date: d(2026, 6, 1),
                    document_date: d(2026, 6, 1),
                    period: FiscalPeriod::new(2026, 6).unwrap(),
                    reference: "LAND-RENT".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    posted_by: admin.id.clone(),
                    lines: vec![
                        JournalLine::debit(accounts::RENT_LEASE_EXPENSE, dec("25000.00"), Currency::USD, "Land rent"),
                        JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec("25000.00"), Currency::USD, "Owed to Voss Land"),
                    ],
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-LAND-SEED".into(),
                    company: land.clone(),
                    posting_date: d(2026, 6, 1),
                    document_date: d(2026, 6, 1),
                    period: FiscalPeriod::new(2026, 6).unwrap(),
                    reference: "LAND-INIT".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    posted_by: admin.id.clone(),
                    lines: vec![
                        JournalLine::debit(accounts::FIXED_ASSETS, dec("800000.00"), Currency::USD, "320 acres farmland"),
                        JournalLine::credit(accounts::LOANS_PAYABLE, dec("300000.00"), Currency::USD, "Farm Credit mortgage"),
                        JournalLine::credit(accounts::COMMON_STOCK, dec("500000.00"), Currency::USD, "Member equity"),
                    ],
                },
            )
            .unwrap();
        engine
            .post_journal(
                &store,
                &admin,
                JournalEntry {
                    id: "JE-LAND-IC".into(),
                    company: land.clone(),
                    posting_date: d(2026, 6, 1),
                    document_date: d(2026, 6, 1),
                    period: FiscalPeriod::new(2026, 6).unwrap(),
                    reference: "LAND-RENT-REC".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    posted_by: admin.id.clone(),
                    lines: vec![
                        JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec("25000.00"), Currency::USD, "Rent due from Voss Farm"),
                        JournalLine::credit(accounts::SERVICE_REVENUE, dec("25000.00"), Currency::USD, "Cash rent income"),
                    ],
                },
            )
            .unwrap();

        let fx = FxTable::new();
        let combined = engine
            .combine_entities_balance_sheet(
                &store,
                &[farm.clone(), land.clone()],
                d(2026, 12, 31),
                Currency::USD,
                &fx,
            )
            .unwrap();
        assert!(combined.is_balanced);
        assert_eq!(combined.balance_difference, dec("0.00"));
        assert_eq!(combined.intercompany_arap_eliminated, dec("25000.00"));
        assert!(!combined.assets.contains_key(&AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE)));
        assert!(!combined.liabilities.contains_key(&AccountCode::from(accounts::INTERCOMPANY_PAYABLE)));
        assert_eq!(combined.assets.get(&AccountCode::from(accounts::FIXED_ASSETS)), Some(&dec("800000.00")));
        assert_eq!(combined.liabilities.get(&AccountCode::from(accounts::LOANS_PAYABLE)), Some(&dec("300000.00")));

        // Verify standalone combine_balance_sheets produces identical result (multi-vault path)
        let bs1 = engine.balance_sheet(&store, &farm, d(2026, 12, 31)).unwrap();
        let bs2 = engine.balance_sheet(&store, &land, d(2026, 12, 31)).unwrap();
        let combined_standalone =
            combine_balance_sheets(&[bs1, bs2], d(2026, 12, 31), Currency::USD, &fx).unwrap();
        assert_eq!(combined, combined_standalone);
    }

    #[test]
    fn custom_t009_v3_apr_to_mar_period_mapping_and_special_periods() {
        let v3 = FiscalYearVariant::sap_v3();
        assert_eq!(v3.max_special_period(), 16);
        // April 2026 -> FY 2026 Period 01
        assert_eq!(v3.period_for_date(d(2026, 4, 15)), FiscalPeriod { year: 2026, period: 1 });
        // December 2026 -> FY 2026 Period 09
        assert_eq!(v3.period_for_date(d(2026, 12, 31)), FiscalPeriod { year: 2026, period: 9 });
        // January 2027 -> FY 2026 Period 10
        assert_eq!(v3.period_for_date(d(2027, 1, 15)), FiscalPeriod { year: 2026, period: 10 });
        // March 2027 -> FY 2026 Period 12
        assert_eq!(v3.period_for_date(d(2027, 3, 31)), FiscalPeriod { year: 2026, period: 12 });
        assert_eq!(v3.period_end_date(FiscalPeriod { year: 2026, period: 1 }).unwrap(), d(2026, 4, 30));
        assert_eq!(v3.period_end_date(FiscalPeriod { year: 2026, period: 12 }).unwrap(), d(2027, 3, 31));
        assert_eq!(v3.period_end_date(FiscalPeriod { year: 2026, period: 16 }).unwrap(), d(2027, 3, 31));

        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("ctrl");
        let co = CompanyCode::new("JP01");
        let engine = FinanceEngine::new("v3-fin").with_fiscal_year_variant(v3);

        // Posting on March 31, 2027 into FY 2026 special period 14 succeeds!
        let p14 = engine.make_fiscal_period(2026, 14).unwrap();
        let je = JournalEntry {
            id: "JE-V3-P14".into(),
            company: co.clone(),
            posting_date: d(2027, 3, 31),
            document_date: d(2027, 3, 31),
            period: p14,
            reference: "V3-AUDIT".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: admin.id.clone(),
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("100.00"), Currency::USD, "V3 audit"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("100.00"), Currency::USD, "V3 audit"),
            ],
        };
        engine.post_journal(&store, &admin, je).expect("post V3 period 14");
    }
}
