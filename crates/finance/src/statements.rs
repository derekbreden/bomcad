use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, CompanyCode, Currency, ErpError, ErpResult, EventStore,
    WbsId,
};

use crate::gl::{
    resolve_functional_currency, sap_alpha_strip, ChartOfAccounts, FinanceEngine, NormalBalance,
};

/// Single account row in a Trial Balance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialBalanceLine {
    pub account: AccountCode,
    pub name: String,
    pub account_type: AccountType,
    pub normal_balance: NormalBalance,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_credit: Decimal,
}

/// Entity Trial Balance as of a cutoff date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialBalance {
    pub company: CompanyCode,
    pub as_of: NaiveDate,
    pub functional_currency: Currency,
    pub lines: Vec<TrialBalanceLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_credits: Decimal,
    pub is_balanced: bool,
}

impl TrialBalance {
    pub fn account_debit_minus_credit(&self, code: &str) -> Decimal {
        if let Some(line) = self.lines.iter().find(|l| l.account.as_str() == code) {
            return line.total_debit - line.total_credit;
        }
        let target = sap_alpha_strip(code);
        self.lines
            .iter()
            .filter(|l| sap_alpha_strip(l.account.as_str()) == target)
            .map(|l| l.total_debit - l.total_credit)
            .sum()
    }
}

/// Period Income Statement (P&L) in the entity's functional currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomeStatement {
    pub company: CompanyCode,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub functional_currency: Currency,

    // Revenue
    #[serde(with = "rust_decimal::serde::str")]
    pub product_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub eto_project_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub spare_parts_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub other_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub external_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_revenue: Decimal,

    // COGS & Gross Margin
    #[serde(with = "rust_decimal::serde::str")]
    pub cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub intercompany_cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_margin: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_margin_pct: Option<Decimal>,

    // Manufacturing / Costing Variances
    #[serde(with = "rust_decimal::serde::str")]
    pub purchase_price_variance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub mfg_usage_variance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_cycle_variance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub direct_labor_applied: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_overhead_applied: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_variances: Decimal,

    // Operating Expenses
    #[serde(with = "rust_decimal::serde::str")]
    pub payroll_expense: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub other_opex: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_opex: Decimal,

    // FX Gain / (Loss): positive = gain, negative = loss
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_realized_gain_loss: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_unrealized_gain_loss: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_fx_gain_loss: Decimal,

    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,

    /// Signed P&L balances per account (Revenue = `Cr - Dr`, Expense = `Dr - Cr`).
    pub account_balances: BTreeMap<AccountCode, Decimal>,

    /// Explicit reporting section per P&L account (`"revenue" | "cogs" | "variance" | "opex" | "fx"`),
    /// guaranteeing UI vertical sums ALWAYS equal the section totals to `$0.00`.
    #[serde(default)]
    pub account_sections: BTreeMap<AccountCode, String>,
}

/// Entity Balance Sheet as of a cutoff date asserting `total_assets == total_liabilities + total_equity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceSheet {
    pub company: CompanyCode,
    pub as_of: NaiveDate,
    pub functional_currency: Currency,
    /// Asset & ContraAsset accounts signed as `Dr - Cr`.
    pub assets: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    /// Liability & Clearing accounts signed as `Cr - Dr`.
    pub liabilities: BTreeMap<AccountCode, Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    /// Posted Equity accounts (`3000`, `3100`, `3200`, ...) signed as `Cr - Dr`.
    pub equity_accounts: BTreeMap<AccountCode, Decimal>,
    /// Cumulative unclosed Net Income (`Revenue - Expense`) through `as_of`.
    #[serde(with = "rust_decimal::serde::str")]
    pub current_period_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_equity: Decimal,
    pub is_balanced: bool,
}

impl BalanceSheet {
    pub fn asset(&self, code: &str) -> Decimal {
        if let Some(v) = self.assets.get(&AccountCode::from(code)) {
            return *v;
        }
        let target = sap_alpha_strip(code);
        self.assets
            .iter()
            .filter(|(k, _)| sap_alpha_strip(k.as_str()) == target)
            .map(|(_, v)| *v)
            .sum()
    }

    pub fn liability(&self, code: &str) -> Decimal {
        if let Some(v) = self.liabilities.get(&AccountCode::from(code)) {
            return *v;
        }
        let target = sap_alpha_strip(code);
        self.liabilities
            .iter()
            .filter(|(k, _)| sap_alpha_strip(k.as_str()) == target)
            .map(|(_, v)| *v)
            .sum()
    }

    pub fn equity(&self, code: &str) -> Decimal {
        if let Some(v) = self.equity_accounts.get(&AccountCode::from(code)) {
            return *v;
        }
        let target = sap_alpha_strip(code);
        self.equity_accounts
            .iter()
            .filter(|(k, _)| sap_alpha_strip(k.as_str()) == target)
            .map(|(_, v)| *v)
            .sum()
    }

    fn empty(company: CompanyCode, as_of: NaiveDate, functional_currency: Currency) -> Self {
        Self {
            company,
            as_of,
            functional_currency,
            assets: BTreeMap::new(),
            total_assets: Decimal::ZERO,
            liabilities: BTreeMap::new(),
            total_liabilities: Decimal::ZERO,
            equity_accounts: BTreeMap::new(),
            current_period_net_income: Decimal::ZERO,
            total_equity: Decimal::ZERO,
            is_balanced: true,
        }
    }
}

/// Indirect-method Cash Flow Statement reconciling Ending Cash to GL Cash (`1100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashFlowStatement {
    pub company: CompanyCode,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub functional_currency: Currency,

    // Operating Activities
    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_receivables: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_inventory: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_tax_receivable: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_payables: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_tax_and_other_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operating_cash_flow: Decimal,

    // Investing Activities
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_other_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub investing_cash_flow: Decimal,

    // Financing Activities
    #[serde(with = "rust_decimal::serde::str")]
    pub change_in_equity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub financing_cash_flow: Decimal,

    // Cash Reconciliation
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_change_in_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_ending_cash: Decimal,
    pub reconciles_to_gl: bool,
}

/// Engineer-to-Order (ETO) project profitability and inventory commitment report per WBS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WbsProjectMargin {
    pub company: CompanyCode,
    pub wbs_id: WbsId,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub direct_project_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_recognized_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub q_stock_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_project_inventory: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_margin: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_margin_pct: Option<Decimal>,
    pub journal_line_count: usize,
}

pub(crate) fn is_receivable_account(code: &str) -> bool {
    matches!(
        sap_alpha_strip(code),
        accounts::ACCOUNTS_RECEIVABLE | accounts::INTERCOMPANY_RECEIVABLE
    )
}

pub(crate) fn is_inventory_account(code: &str) -> bool {
    matches!(
        sap_alpha_strip(code),
        accounts::INVENTORY_RAW
            | accounts::INVENTORY_WIP
            | accounts::INVENTORY_FG
            | accounts::INVENTORY_Q_STOCK
            | accounts::INVENTORY_QUARANTINE
            | accounts::INTERCOMPANY_IN_TRANSIT
            | accounts::INTERCOMPANY_INVENTORY_PROFIT_ELIM
    )
}

pub(crate) fn is_payable_account(code: &str) -> bool {
    matches!(
        sap_alpha_strip(code),
        accounts::ACCOUNTS_PAYABLE | accounts::GR_IR_CLEARING | accounts::INTERCOMPANY_PAYABLE
    )
}

fn fsv_matches(coa: &ChartOfAccounts, code: &AccountCode, targets: &[&str]) -> bool {
    coa.fsv_node(code)
        .is_some_and(|n| targets.iter().any(|t| n.trim().eq_ignore_ascii_case(t)))
}

fn is_cash_account_with_coa(coa: &ChartOfAccounts, code: &AccountCode) -> bool {
    sap_alpha_strip(code.as_str()) == accounts::CASH || fsv_matches(coa, code, &["cash"])
}

fn is_receivable_account_with_coa(coa: &ChartOfAccounts, code: &AccountCode) -> bool {
    is_receivable_account(code.as_str())
        || fsv_matches(coa, code, &["ar", "receivable", "ic_ar"])
}

fn is_inventory_account_with_coa(coa: &ChartOfAccounts, code: &AccountCode) -> bool {
    is_inventory_account(code.as_str())
        || fsv_matches(coa, code, &["inventory", "ic_inv_elim"])
}

fn is_tax_receivable_with_coa(coa: &ChartOfAccounts, code: &AccountCode) -> bool {
    sap_alpha_strip(code.as_str()) == accounts::INPUT_VAT_RECEIVABLE
        || fsv_matches(coa, code, &["vat_in", "input_vat"])
}

fn is_payable_account_with_coa(coa: &ChartOfAccounts, code: &AccountCode) -> bool {
    is_payable_account(code.as_str())
        || fsv_matches(coa, code, &["ap", "payable", "gr_ir", "wrx", "ic_ap"])
}

pub fn build_income_statement_from_accounts(
    company: CompanyCode,
    from: NaiveDate,
    to: NaiveDate,
    functional_currency: Currency,
    coa: &ChartOfAccounts,
    account_balances: BTreeMap<AccountCode, Decimal>,
) -> IncomeStatement {
    let mut product_revenue = Decimal::ZERO;
    let mut eto_project_revenue = Decimal::ZERO;
    let mut spare_parts_revenue = Decimal::ZERO;
    let mut other_revenue = Decimal::ZERO;
    let mut intercompany_revenue = Decimal::ZERO;

    let mut cogs = Decimal::ZERO;
    let mut intercompany_cogs = Decimal::ZERO;

    let mut purchase_price_variance = Decimal::ZERO;
    let mut mfg_usage_variance = Decimal::ZERO;
    let mut scrap_cycle_variance = Decimal::ZERO;
    let mut direct_labor_applied = Decimal::ZERO;
    let mut machine_overhead_applied = Decimal::ZERO;

    let mut payroll_expense = Decimal::ZERO;
    let mut other_opex = Decimal::ZERO;

    let mut fx_realized_expense = Decimal::ZERO;
    let mut fx_unrealized_expense = Decimal::ZERO;
    let mut account_sections: BTreeMap<AccountCode, String> = BTreeMap::new();

    for (code, bal) in &account_balances {
        let stripped = sap_alpha_strip(code.as_str());
        let fsv = coa.fsv_node(code).map(|s| s.trim().to_ascii_lowercase());
        let is_ic = coa.get(code).is_some_and(|d| d.is_intercompany);
        match coa.classify(code) {
            AccountType::Revenue => {
                account_sections.insert(code.clone(), "revenue".to_string());
                match fsv.as_deref() {
                    Some("product_revenue" | "sales" | "revenue_product") => {
                        product_revenue += *bal;
                    }
                    Some("eto_revenue" | "project_revenue") => eto_project_revenue += *bal,
                    Some("spare_parts_revenue") => spare_parts_revenue += *bal,
                    Some("intercompany_revenue" | "ic_rev" | "ic_revenue") => {
                        intercompany_revenue += *bal;
                    }
                    Some("other_revenue") => other_revenue += *bal,
                    _ => match stripped {
                        accounts::PRODUCT_REVENUE => product_revenue += *bal,
                        accounts::ETO_PROJECT_REVENUE => eto_project_revenue += *bal,
                        accounts::SPARE_PARTS_REVENUE => spare_parts_revenue += *bal,
                        accounts::INTERCOMPANY_REVENUE => intercompany_revenue += *bal,
                        _ if is_ic => intercompany_revenue += *bal,
                        _ => other_revenue += *bal,
                    },
                }
            }
            AccountType::Expense => {
                // Evaluate explicit `fsv_section` / `fsv_node` FIRST so industry COA profiles
                // (e.g. ag_farm `6100 Car & Truck`, `6110 Chemicals`) never collide with legacy
                // industrial FX/payroll code numbers.
                let section: &'static str = match fsv.as_deref() {
                    Some("cogs" | "cost_of_sales" | "subcontract_cogs") => {
                        cogs += *bal;
                        "cogs"
                    }
                    Some("intercompany_cogs" | "ic_cogs") => {
                        intercompany_cogs += *bal;
                        "cogs"
                    }
                    Some("ppv" | "purchase_price_variance") => {
                        purchase_price_variance += *bal;
                        "variance"
                    }
                    Some("mfg_usage_variance") => {
                        mfg_usage_variance += *bal;
                        "variance"
                    }
                    Some("scrap_variance" | "variance") => {
                        scrap_cycle_variance += *bal;
                        "variance"
                    }
                    Some("direct_labor" | "cost_absorption") => {
                        direct_labor_applied += *bal;
                        "variance"
                    }
                    Some("machine_overhead") => {
                        machine_overhead_applied += *bal;
                        "variance"
                    }
                    Some("payroll" | "salaries") => {
                        payroll_expense += *bal;
                        "opex"
                    }
                    Some("fx_realized") => {
                        fx_realized_expense += *bal;
                        "fx"
                    }
                    Some("fx_unrealized") => {
                        fx_unrealized_expense += *bal;
                        "fx"
                    }
                    Some("fx") => {
                        if stripped == accounts::FX_UNREALIZED_GAIN_LOSS {
                            fx_unrealized_expense += *bal;
                        } else {
                            fx_realized_expense += *bal;
                        }
                        "fx"
                    }
                    Some(
                        "opex"
                        | "expense"
                        | "depreciation"
                        | "interest"
                        | "interest_mortgage"
                        | "interest_operating"
                        | "fuel"
                        | "contractors_1099"
                        | "rd"
                        | "rd_expense",
                    ) => {
                        other_opex += *bal;
                        "opex"
                    }
                    _ => match stripped {
                        accounts::COGS | accounts::SUBCONTRACT_COGS => {
                            cogs += *bal;
                            "cogs"
                        }
                        accounts::INTERCOMPANY_COGS | accounts::INTERCOMPANY_SELLER_COGS => {
                            intercompany_cogs += *bal;
                            "cogs"
                        }
                        accounts::PURCHASE_PRICE_VARIANCE => {
                            purchase_price_variance += *bal;
                            "variance"
                        }
                        accounts::MFG_USAGE_VARIANCE => {
                            mfg_usage_variance += *bal;
                            "variance"
                        }
                        accounts::SCRAP_CYCLE_VARIANCE => {
                            scrap_cycle_variance += *bal;
                            "variance"
                        }
                        accounts::DIRECT_LABOR_APPLIED => {
                            direct_labor_applied += *bal;
                            "variance"
                        }
                        accounts::MACHINE_OVERHEAD_APPLIED => {
                            machine_overhead_applied += *bal;
                            "variance"
                        }
                        accounts::PAYROLL_EXPENSE => {
                            payroll_expense += *bal;
                            "opex"
                        }
                        accounts::FX_REALIZED_GAIN_LOSS => {
                            fx_realized_expense += *bal;
                            "fx"
                        }
                        accounts::FX_UNREALIZED_GAIN_LOSS => {
                            fx_unrealized_expense += *bal;
                            "fx"
                        }
                        _ if is_ic => {
                            intercompany_cogs += *bal;
                            "cogs"
                        }
                        _ => {
                            other_opex += *bal;
                            "opex"
                        }
                    },
                };
                account_sections.insert(code.clone(), section.to_string());
            }
            _ => {}
        }
    }

    let external_revenue = product_revenue + eto_project_revenue + spare_parts_revenue + other_revenue;
    let total_revenue = external_revenue + intercompany_revenue;
    let total_cogs = cogs + intercompany_cogs;
    let gross_margin = total_revenue - total_cogs;
    let gross_margin_pct = if total_revenue.is_zero() {
        None
    } else {
        Some(
            (gross_margin / total_revenue * Decimal::from(100))
                .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
        )
    };

    let total_variances = purchase_price_variance
        + mfg_usage_variance
        + scrap_cycle_variance
        + direct_labor_applied
        + machine_overhead_applied;
    let total_opex = payroll_expense + other_opex;

    // Expense debit = loss, credit = gain -> flip sign so positive means FX gain.
    let fx_realized_gain_loss = -fx_realized_expense;
    let fx_unrealized_gain_loss = -fx_unrealized_expense;
    let total_fx_gain_loss = fx_realized_gain_loss + fx_unrealized_gain_loss;

    let net_income = gross_margin - total_variances - total_opex + total_fx_gain_loss;

    IncomeStatement {
        company,
        from,
        to,
        functional_currency,
        product_revenue,
        eto_project_revenue,
        spare_parts_revenue,
        other_revenue,
        external_revenue,
        intercompany_revenue,
        total_revenue,
        cogs,
        intercompany_cogs,
        total_cogs,
        gross_margin,
        gross_margin_pct,
        purchase_price_variance,
        mfg_usage_variance,
        scrap_cycle_variance,
        direct_labor_applied,
        machine_overhead_applied,
        total_variances,
        payroll_expense,
        other_opex,
        total_opex,
        fx_realized_gain_loss,
        fx_unrealized_gain_loss,
        total_fx_gain_loss,
        net_income,
        account_balances,
        account_sections,
    }
}

impl FinanceEngine {
    /// Generates the entity Trial Balance for leading ledger `"0L"` as of `as_of`, verifying
    /// `total_debits == total_credits`. Parallel ledgers (e.g., `"2L"` US GAAP) are excluded so
    /// `"0L"` IFRS balances are never double-counted.
    pub fn trial_balance(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<TrialBalance> {
        self.trial_balance_for_ledger(store, company, as_of, "0L")
    }

    /// Generates the entity Trial Balance strictly for `ledger` (`RLDNR`, e.g. `"0L"` or `"2L"`)
    /// as of `as_of`, verifying `total_debits == total_credits`.
    pub fn trial_balance_for_ledger(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
        ledger: &str,
    ) -> ErpResult<TrialBalance> {
        let entries = self.load_journal_entries_for_ledger(store, company, ledger)?;
        let filtered: Vec<_> = entries
            .into_iter()
            .filter(|e| e.posting_date <= as_of)
            .collect();
        let functional_currency = if filtered.is_empty() {
            let all = self.load_journal_entries(store, company)?;
            resolve_functional_currency(company, &all)?
        } else {
            resolve_functional_currency(company, &filtered)?
        };

        let mut sums: BTreeMap<AccountCode, (Decimal, Decimal)> = BTreeMap::new();
        for entry in &filtered {
            for line in &entry.lines {
                let acc = sums.entry(line.account.clone()).or_default();
                acc.0 += line.functional_debit;
                acc.1 += line.functional_credit;
            }
        }

        let mut lines = Vec::with_capacity(sums.len());
        let mut total_debits = Decimal::ZERO;
        let mut total_credits = Decimal::ZERO;
        let mut total_net_debits = Decimal::ZERO;
        let mut total_net_credits = Decimal::ZERO;

        for (account, (dr, cr)) in sums {
            let account_type = self.coa.classify(&account);
            let normal_balance = NormalBalance::for_account_type(account_type);
            let (net_debit, net_credit) = if dr >= cr {
                (dr - cr, Decimal::ZERO)
            } else {
                (Decimal::ZERO, cr - dr)
            };
            total_debits += dr;
            total_credits += cr;
            total_net_debits += net_debit;
            total_net_credits += net_credit;

            lines.push(TrialBalanceLine {
                name: self.coa.name_or_code(&account),
                account,
                account_type,
                normal_balance,
                total_debit: dr,
                total_credit: cr,
                net_debit,
                net_credit,
            });
        }

        if total_debits != total_credits || total_net_debits != total_net_credits {
            return Err(ErpError::UnbalancedJournal {
                entry_id: format!("trial-balance-{company}-{ledger}-{as_of}"),
                debits: total_debits.to_string(),
                credits: total_credits.to_string(),
                currency: functional_currency.to_string(),
            });
        }

        Ok(TrialBalance {
            company: company.clone(),
            as_of,
            functional_currency,
            lines,
            total_debits,
            total_credits,
            total_net_debits,
            total_net_credits,
            is_balanced: true,
        })
    }

    /// Generates the period Income Statement (P&L) for `[from, to]` on leading ledger `"0L"`.
    pub fn income_statement(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        from: NaiveDate,
        to: NaiveDate,
    ) -> ErpResult<IncomeStatement> {
        self.income_statement_for_ledger(store, company, from, to, "0L")
    }

    /// Generates the period Income Statement (P&L) for `[from, to]` strictly for `ledger` (`RLDNR`).
    pub fn income_statement_for_ledger(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        from: NaiveDate,
        to: NaiveDate,
        ledger: &str,
    ) -> ErpResult<IncomeStatement> {
        if to < from {
            return Err(ErpError::Validation(format!(
                "income statement end date {to} precedes start date {from}"
            )));
        }
        let entries = self.load_journal_entries_for_ledger(store, company, ledger)?;
        let functional_currency = if entries.is_empty() {
            let all = self.load_journal_entries(store, company)?;
            resolve_functional_currency(company, &all)?
        } else {
            resolve_functional_currency(company, &entries)?
        };

        let mut account_balances: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        for entry in &entries {
            if entry.posting_date < from || entry.posting_date > to {
                continue;
            }
            for line in &entry.lines {
                match self.coa.classify(&line.account) {
                    AccountType::Revenue => {
                        *account_balances
                            .entry(line.account.clone())
                            .or_insert(Decimal::ZERO) +=
                            line.functional_credit - line.functional_debit;
                    }
                    AccountType::Expense => {
                        *account_balances
                            .entry(line.account.clone())
                            .or_insert(Decimal::ZERO) +=
                            line.functional_debit - line.functional_credit;
                    }
                    _ => {}
                }
            }
        }

        Ok(build_income_statement_from_accounts(
            company.clone(),
            from,
            to,
            functional_currency,
            &self.coa,
            account_balances,
        ))
    }

    /// Generates the Balance Sheet for leading ledger `"0L"` as of `as_of`, asserting
    /// `total_assets == total_liabilities + total_equity` (including unclosed current-period Net Income).
    pub fn balance_sheet(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> ErpResult<BalanceSheet> {
        self.balance_sheet_for_ledger(store, company, as_of, "0L")
    }

    /// Generates the Balance Sheet strictly for `ledger` (`RLDNR`) as of `as_of`, asserting
    /// `total_assets == total_liabilities + total_equity`.
    pub fn balance_sheet_for_ledger(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        as_of: NaiveDate,
        ledger: &str,
    ) -> ErpResult<BalanceSheet> {
        let tb = self.trial_balance_for_ledger(store, company, as_of, ledger)?;
        let mut assets = BTreeMap::new();
        let mut liabilities = BTreeMap::new();
        let mut equity_accounts = BTreeMap::new();

        let mut total_assets = Decimal::ZERO;
        let mut total_liabilities = Decimal::ZERO;
        let mut posted_equity = Decimal::ZERO;
        let mut cumulative_revenue = Decimal::ZERO;
        let mut cumulative_expense = Decimal::ZERO;

        for line in &tb.lines {
            match line.account_type {
                AccountType::Asset | AccountType::ContraAsset => {
                    let bal = line.total_debit - line.total_credit;
                    if !bal.is_zero() {
                        assets.insert(line.account.clone(), bal);
                    }
                    total_assets += bal;
                }
                AccountType::Liability | AccountType::Clearing => {
                    let bal = line.total_credit - line.total_debit;
                    if !bal.is_zero() {
                        liabilities.insert(line.account.clone(), bal);
                    }
                    total_liabilities += bal;
                }
                AccountType::Equity => {
                    let bal = line.total_credit - line.total_debit;
                    if !bal.is_zero() {
                        equity_accounts.insert(line.account.clone(), bal);
                    }
                    posted_equity += bal;
                }
                AccountType::Revenue => {
                    cumulative_revenue += line.total_credit - line.total_debit;
                }
                AccountType::Expense => {
                    cumulative_expense += line.total_debit - line.total_credit;
                }
            }
        }

        let current_period_net_income = cumulative_revenue - cumulative_expense;
        let total_equity = posted_equity + current_period_net_income;

        if total_assets != total_liabilities + total_equity {
            return Err(ErpError::Validation(format!(
                "balance sheet out of balance for '{company}' ({ledger}) on {as_of}: assets ({total_assets}) != liabilities ({total_liabilities}) + equity ({total_equity})"
            )));
        }

        Ok(BalanceSheet {
            company: company.clone(),
            as_of,
            functional_currency: tb.functional_currency,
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

    /// Generates an indirect-method Cash Flow Statement for `[from, to]` on leading ledger `"0L"`,
    /// reconciling Ending Cash to the GL Cash (`1100`) balance as of `to`.
    pub fn cash_flow_statement(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        from: NaiveDate,
        to: NaiveDate,
    ) -> ErpResult<CashFlowStatement> {
        self.cash_flow_statement_for_ledger(store, company, from, to, "0L")
    }

    /// Generates an indirect-method Cash Flow Statement for `[from, to]` strictly for `ledger`.
    pub fn cash_flow_statement_for_ledger(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        from: NaiveDate,
        to: NaiveDate,
        ledger: &str,
    ) -> ErpResult<CashFlowStatement> {
        if to < from {
            return Err(ErpError::Validation(format!(
                "cash flow statement end date {to} precedes start date {from}"
            )));
        }

        let end_bs = self.balance_sheet_for_ledger(store, company, to, ledger)?;
        let beg_bs = match from.pred_opt() {
            Some(prev_day) => self.balance_sheet_for_ledger(store, company, prev_day, ledger)?,
            None => BalanceSheet::empty(company.clone(), from, end_bs.functional_currency),
        };
        let is = self.income_statement_for_ledger(store, company, from, to, ledger)?;

        let coa = &self.coa;
        let sum_assets_matching = |bs: &BalanceSheet, pred: &dyn Fn(&AccountCode) -> bool| -> Decimal {
            bs.assets
                .iter()
                .filter(|(k, _)| pred(k))
                .map(|(_, v)| *v)
                .sum()
        };
        let sum_liab_matching = |bs: &BalanceSheet, pred: &dyn Fn(&AccountCode) -> bool| -> Decimal {
            bs.liabilities
                .iter()
                .filter(|(k, _)| pred(k))
                .map(|(_, v)| *v)
                .sum()
        };

        let is_cash = |c: &AccountCode| is_cash_account_with_coa(coa, c);
        let is_rec = |c: &AccountCode| is_receivable_account_with_coa(coa, c);
        let is_inv = |c: &AccountCode| is_inventory_account_with_coa(coa, c);
        let is_tax_rec = |c: &AccountCode| is_tax_receivable_with_coa(coa, c);
        let is_other_asset = |c: &AccountCode| {
            !is_cash(c) && !is_rec(c) && !is_inv(c) && !is_tax_rec(c)
        };
        let is_pay = |c: &AccountCode| is_payable_account_with_coa(coa, c);
        let is_other_liab = |c: &AccountCode| !is_pay(c);

        // Increase in asset = cash outflow (-); increase in liability = cash inflow (+).
        let change_in_receivables =
            -(sum_assets_matching(&end_bs, &is_rec) - sum_assets_matching(&beg_bs, &is_rec));
        let change_in_inventory =
            -(sum_assets_matching(&end_bs, &is_inv) - sum_assets_matching(&beg_bs, &is_inv));
        let change_in_tax_receivable = -(sum_assets_matching(&end_bs, &is_tax_rec)
            - sum_assets_matching(&beg_bs, &is_tax_rec));
        let change_in_payables =
            sum_liab_matching(&end_bs, &is_pay) - sum_liab_matching(&beg_bs, &is_pay);
        let change_in_tax_and_other_liabilities = sum_liab_matching(&end_bs, &is_other_liab)
            - sum_liab_matching(&beg_bs, &is_other_liab);

        let operating_cash_flow = is.net_income
            + change_in_receivables
            + change_in_inventory
            + change_in_tax_receivable
            + change_in_payables
            + change_in_tax_and_other_liabilities;

        let change_in_other_assets = -(sum_assets_matching(&end_bs, &is_other_asset)
            - sum_assets_matching(&beg_bs, &is_other_asset));
        let investing_cash_flow = change_in_other_assets;

        let beg_posted_eq: Decimal = beg_bs.equity_accounts.values().copied().sum();
        let end_posted_eq: Decimal = end_bs.equity_accounts.values().copied().sum();
        let change_in_equity = end_posted_eq - beg_posted_eq;
        let financing_cash_flow = change_in_equity;

        let beginning_cash = sum_assets_matching(&beg_bs, &is_cash);
        let gl_ending_cash = sum_assets_matching(&end_bs, &is_cash);
        let net_change_in_cash = operating_cash_flow + investing_cash_flow + financing_cash_flow;
        let ending_cash = beginning_cash + net_change_in_cash;

        if ending_cash != gl_ending_cash {
            return Err(ErpError::Validation(format!(
                "cash flow statement ending cash ({ending_cash}) does not reconcile to GL Cash ({gl_ending_cash})"
            )));
        }

        Ok(CashFlowStatement {
            company: company.clone(),
            from,
            to,
            functional_currency: end_bs.functional_currency,
            net_income: is.net_income,
            change_in_receivables,
            change_in_inventory,
            change_in_tax_receivable,
            change_in_payables,
            change_in_tax_and_other_liabilities,
            operating_cash_flow,
            change_in_other_assets,
            investing_cash_flow,
            change_in_equity,
            financing_cash_flow,
            beginning_cash,
            net_change_in_cash,
            ending_cash,
            gl_ending_cash,
            reconciles_to_gl: true,
        })
    }

    /// Computes actual project revenue, Q-stock (`1330`), WIP (`1310`), COGS/direct expenses,
    /// gross margin, and margin % for a specific WBS element on leading ledger `"0L"`.
    pub fn wbs_project_margin(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        wbs_id: &WbsId,
    ) -> ErpResult<WbsProjectMargin> {
        self.wbs_project_margin_for_ledger(store, company, wbs_id, "0L")
    }

    /// Computes actual project revenue, Q-stock (`1330`), WIP (`1310`), COGS/direct expenses,
    /// gross margin, and margin % for a specific WBS element strictly for `ledger`.
    pub fn wbs_project_margin_for_ledger(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        wbs_id: &WbsId,
        ledger: &str,
    ) -> ErpResult<WbsProjectMargin> {
        let entries = self.load_journal_entries_for_ledger(store, company, ledger)?;
        let functional_currency = if entries.is_empty() {
            let all = self.load_journal_entries(store, company)?;
            resolve_functional_currency(company, &all)?
        } else {
            resolve_functional_currency(company, &entries)?
        };

        let mut actual_revenue = Decimal::ZERO;
        let mut cogs = Decimal::ZERO;
        let mut direct_project_expenses = Decimal::ZERO;
        let mut q_stock_balance = Decimal::ZERO;
        let mut wip_balance = Decimal::ZERO;
        let mut journal_line_count = 0usize;

        for entry in &entries {
            for line in &entry.lines {
                if line.wbs.as_ref() != Some(wbs_id) {
                    continue;
                }
                journal_line_count += 1;
                let stripped = sap_alpha_strip(line.account.as_str());
                match self.coa.classify(&line.account) {
                    AccountType::Revenue => {
                        actual_revenue += line.functional_credit - line.functional_debit;
                    }
                    AccountType::Expense => match stripped {
                        accounts::COGS
                        | accounts::INTERCOMPANY_COGS
                        | accounts::INTERCOMPANY_SELLER_COGS => {
                            cogs += line.functional_debit - line.functional_credit;
                        }
                        _ if fsv_matches(
                            &self.coa,
                            &line.account,
                            &["cogs", "cost_of_sales", "ic_cogs"],
                        ) =>
                        {
                            cogs += line.functional_debit - line.functional_credit;
                        }
                        _ => {
                            direct_project_expenses +=
                                line.functional_debit - line.functional_credit;
                        }
                    },
                    AccountType::Asset | AccountType::ContraAsset => match stripped {
                        accounts::INVENTORY_Q_STOCK => {
                            q_stock_balance += line.functional_debit - line.functional_credit;
                        }
                        accounts::INVENTORY_WIP => {
                            wip_balance += line.functional_debit - line.functional_credit;
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        }

        let total_recognized_cost = cogs + direct_project_expenses;
        let total_project_inventory = q_stock_balance + wip_balance;
        let gross_margin = actual_revenue - total_recognized_cost;
        let gross_margin_pct = if actual_revenue.is_zero() {
            None
        } else {
            Some(
                (gross_margin / actual_revenue * Decimal::from(100))
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
            )
        };

        Ok(WbsProjectMargin {
            company: company.clone(),
            wbs_id: wbs_id.clone(),
            functional_currency,
            actual_revenue,
            cogs,
            direct_project_expenses,
            total_recognized_cost,
            q_stock_balance,
            wip_balance,
            total_project_inventory,
            gross_margin,
            gross_margin_pct,
            journal_line_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gl::AccountDef;

    fn d(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    #[test]
    fn fsv_section_takes_precedence_over_legacy_6100_6110_fx_codes_and_vertical_sums_match() {
        let mut coa = ChartOfAccounts::empty();
        coa.register(
            AccountDef::new("4120", "Grain & Crop Sales", AccountType::Revenue)
                .with_fsv_section("revenue"),
        );
        coa.register(
            AccountDef::new("5000", "Cost of Livestock Bought for Resale", AccountType::Expense)
                .with_fsv_section("cogs"),
        );
        coa.register(
            AccountDef::new("6100", "Car & Truck Expenses", AccountType::Expense)
                .with_fsv_section("expense"),
        );
        coa.register(
            AccountDef::new("6110", "Chemicals & Crop Protection", AccountType::Expense)
                .with_fsv_section("expense"),
        );
        coa.register(
            AccountDef::new("6220", "Labor Hired", AccountType::Expense)
                .with_fsv_section("payroll"),
        );

        let mut bals = BTreeMap::new();
        bals.insert(AccountCode::from("4120"), d("250000.00"));
        bals.insert(AccountCode::from("5000"), d("40000.00"));
        bals.insert(AccountCode::from("6100"), d("8500.00"));
        bals.insert(AccountCode::from("6110"), d("42000.00"));
        bals.insert(AccountCode::from("6220"), d("35000.00"));

        let is = build_income_statement_from_accounts(
            CompanyCode::new("CALLAHAN"),
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            Currency::USD,
            &coa,
            bals,
        );

        assert_eq!(is.total_revenue, d("250000.00"));
        assert_eq!(is.total_cogs, d("40000.00"));
        assert_eq!(is.total_fx_gain_loss, d("0"));
        assert_eq!(is.payroll_expense, d("35000.00"));
        assert_eq!(is.other_opex, d("50500.00"));
        assert_eq!(is.total_opex, d("85500.00"));
        assert_eq!(is.net_income, d("124500.00"));

        // Verify C12 vertical-sum invariant: rows grouped by `account_sections` match section totals to $0.00.
        assert_eq!(is.account_sections.get(&AccountCode::from("6100")).map(String::as_str), Some("opex"));
        assert_eq!(is.account_sections.get(&AccountCode::from("6110")).map(String::as_str), Some("opex"));
        assert_eq!(is.account_sections.get(&AccountCode::from("6220")).map(String::as_str), Some("opex"));
        let opex_sum: Decimal = is
            .account_balances
            .iter()
            .filter(|(k, _)| is.account_sections.get(*k).map(String::as_str) == Some("opex"))
            .map(|(_, v)| *v)
            .sum();
        assert_eq!(opex_sum, is.total_opex);
    }
}
