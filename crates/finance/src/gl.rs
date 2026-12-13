use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, AccountType, Actor, Authorizer, Checkpoint, CompanyCode, Currency,
    ErpError, ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod,
    JournalEntry, PeriodStatus, Permission,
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
        }
    }

    pub fn intercompany(mut self) -> Self {
        self.is_intercompany = true;
        self
    }
}

/// Industrial Chart of Accounts covering all canonical `bomcad_erp_core::accounts` codes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartOfAccounts {
    accounts: BTreeMap<AccountCode, AccountDef>,
}

impl Default for ChartOfAccounts {
    fn default() -> Self {
        Self::standard()
    }
}

impl ChartOfAccounts {
    /// Returns the canonical industrial Chart of Accounts covering every code in
    /// `bomcad_erp_core::accounts`.
    pub fn standard() -> Self {
        let mut coa = Self {
            accounts: BTreeMap::new(),
        };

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
        coa.register(AccountDef::new(accounts::SPARE_PARTS_REVENUE, "Spare Parts Revenue", AccountType::Revenue));
        coa.register(AccountDef::new(accounts::SERVICE_REVENUE, "Service Revenue", AccountType::Revenue));
        coa.register(AccountDef::new(accounts::TIPS_REVENUE, "Tips Revenue", AccountType::Revenue));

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
        self.accounts.insert(def.code.clone(), def);
    }

    pub fn get(&self, code: &AccountCode) -> Option<&AccountDef> {
        self.accounts.get(code)
    }

    pub fn contains(&self, code: &AccountCode) -> bool {
        self.accounts.contains_key(code)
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

    /// Resolves account type from registered COA, falling back to industrial numbering prefix.
    pub fn classify(&self, code: &AccountCode) -> AccountType {
        if let Some(def) = self.accounts.get(code) {
            return def.account_type;
        }
        match code.as_str().chars().next() {
            Some('1') => AccountType::Asset,
            Some('2') => AccountType::Liability,
            Some('3') => AccountType::Equity,
            Some('4') => AccountType::Revenue,
            _ => AccountType::Expense,
        }
    }

    pub fn name_or_code(&self, code: &AccountCode) -> String {
        self.accounts
            .get(code)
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
/// `1340`, or `1390`) that may only be posted by `LedgerService` stock movements.
pub fn is_inventory_control_account(code: &AccountCode) -> bool {
    INVENTORY_CONTROL_ACCOUNTS.contains(&code.as_str())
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

/// Universal Journal FI/CO Engine operating over any [`EventStore`].
#[derive(Debug, Clone)]
pub struct FinanceEngine {
    pub writer_id: String,
    pub coa: ChartOfAccounts,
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
        }
    }

    pub fn with_coa(writer_id: impl Into<String>, coa: ChartOfAccounts) -> Self {
        Self {
            writer_id: writer_id.into(),
            coa,
        }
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
            match ev.event_type.as_str() {
                "period.reopened" => {
                    status = serde_json::from_value::<PeriodTransitionPayload>(ev.payload)
                        .map(|p| p.status)
                        .unwrap_or(PeriodStatus::Open);
                }
                "period.opened" if status != PeriodStatus::Closed => status = PeriodStatus::Open,
                "period.soft_closed" if status != PeriodStatus::Closed => {
                    status = PeriodStatus::SoftClosed;
                }
                "period.closed" => status = PeriodStatus::Closed,
                _ if status != PeriodStatus::Closed => {
                    if let Ok(p) = serde_json::from_value::<PeriodTransitionPayload>(ev.payload) {
                        status = p.status;
                    }
                }
                _ => {}
            }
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
        .with_occurred_at(period_end_utc(period)?);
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
        .with_occurred_at(period_end_utc(period)?);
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
        Authorizer::check(actor, Permission::ClosePeriod, company, None)?;
        let current = self.period_status(store, company, period)?;
        if current == PeriodStatus::Closed {
            return Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: period.key(),
            });
        }

        let cutoff_date = period_end_date(period)?;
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
        .with_occurred_at(period_end_utc(period)?);

        let appended = store.append(&[close_ev])?;
        let persisted_close = appended.into_iter().next().ok_or_else(|| {
            ErpError::Storage("failed to persist period.closed event".to_string())
        })?;

        let all_company_events = store.query(&EventFilter {
            company: Some(company.clone()),
            ..Default::default()
        })?;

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
            persisted_close.id,
            persisted_close.occurred_at,
            all_company_events.len() as u64,
            state_json,
        );
        store.save_checkpoint(&checkpoint)?;
        Ok(checkpoint)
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
        .with_occurred_at(period_end_utc(period)?);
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
        self.reverse_journal_event(store, actor, orig_ev, entry_id, date, reason)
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
        if existing.len() == 1 {
            let orig_ev = existing.into_iter().next().unwrap();
            return self.reverse_journal_event(store, actor, orig_ev, entry_id, date, None);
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
        match authorized.len() {
            0 => Err(first_auth_err.unwrap_or_else(|| {
                ErpError::NotFound(format!("journal entry '{entry_id}' not found"))
            })),
            1 => {
                let orig_ev = authorized.into_iter().next().unwrap();
                self.reverse_journal_event(store, actor, orig_ev, entry_id, date, None)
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

    fn reverse_journal_event(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        orig_ev: EventEnvelope,
        entry_id: &str,
        date: NaiveDate,
        reason: Option<&str>,
    ) -> ErpResult<PostedJournal> {
        let orig_entry: JournalEntry = serde_json::from_value(orig_ev.payload.clone())?;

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
        if orig_entry.period.period == 13
            && date.year() == orig_entry.period.year
            && date.month() == 12
        {
            reversal.period = orig_entry.period;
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

        let rev_event_id = rev_ev.id;
        store.append(&[rev_ev])?;
        Ok(PostedJournal {
            event_id: rev_event_id,
            entry: reversal,
        })
    }

    pub(crate) fn validate_period_writable(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        period: FiscalPeriod,
    ) -> ErpResult<()> {
        match self.period_status(store, company, period)? {
            PeriodStatus::Open => Ok(()),
            PeriodStatus::SoftClosed => {
                if actor.has_permission(Permission::ClosePeriod) {
                    Ok(())
                } else {
                    Err(ErpError::ClosedPeriod {
                        company: company.to_string(),
                        period: period.key(),
                    })
                }
            }
            PeriodStatus::Closed => Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: period.key(),
            }),
        }
    }

    /// Validates period writability for an entry with declared `entry_period` and `posting_date`:
    /// - Period 13 adjustments (validated as December dates) check `YYYY-13` writability even when
    ///   regular December period `YYYY-12` is already closed.
    /// - Regular Period 12 postings also verify that year-end adjustment period `YYYY-13` is still
    ///   writable so closing `YYYY-13` locks the year-end checkpoint against retroactive December entries.
    pub fn validate_entry_period_writable(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        company: &CompanyCode,
        entry_period: FiscalPeriod,
        posting_date: NaiveDate,
    ) -> ErpResult<()> {
        self.validate_period_writable(store, actor, company, entry_period)?;
        let date_period = FiscalPeriod::from_date(posting_date);
        if entry_period.period == 13
            && entry_period.year == date_period.year
            && date_period.period == 12
        {
            return Ok(());
        }
        if date_period != entry_period {
            self.validate_period_writable(store, actor, company, date_period)?;
        }
        if entry_period.period == 12 {
            let p13 = FiscalPeriod::new(entry_period.year, 13)?;
            self.validate_period_writable(store, actor, company, p13)?;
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

        // Enforce that entry.period matches posting_date (allowing period 13 only for December).
        let date_period = FiscalPeriod::from_date(entry.posting_date);
        let period_matches = entry.period == date_period
            || (entry.period.period == 13
                && entry.period.year == date_period.year
                && date_period.period == 12);
        if !period_matches {
            return Err(ErpError::Validation(format!(
                "journal entry '{}' period ({}) does not match posting_date {} (expected {} or {:04}-13 for December adjustments)",
                entry.id, entry.period, entry.posting_date, date_period, date_period.year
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

    /// Returns the set of original journal entry IDs that have been reversed via canonical
    /// `journal.reversed` events on or before `as_of`.
    pub(crate) fn reversed_entry_ids_as_of(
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

/// Computes the calendar last day of a [`FiscalPeriod`], validating year and period bounds.
pub fn period_end_date(period: FiscalPeriod) -> ErpResult<NaiveDate> {
    if !(1..=13).contains(&period.period) {
        return Err(ErpError::Validation(format!(
            "fiscal period must be 1..=13, got {}",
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

pub(crate) fn period_end_utc(period: FiscalPeriod) -> ErpResult<DateTime<Utc>> {
    Ok(period_end_date(period)?
        .and_hms_opt(23, 59, 59)
        .expect("23:59:59 is always valid")
        .and_utc())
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
    fn rt_p1_reverse_journal_persists_reason_and_preserves_period_13_december() {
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
    fn wave2_payroll_posts_employer_tax_to_2230_not_2200() {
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
    fn wave2_audited_period_reopen_rbac_and_reclose() {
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
    fn wave2_multiline_ap_grain_ar_credit_refund_and_combined_bs() {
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
                    },
                    SubledgerDistributionLine {
                        account: AccountCode::from(accounts::FUEL_OIL_EXPENSE),
                        is_debit: true,
                        amount: dec("2500.00"),
                        memo: "Off-road diesel".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("soybeans")),
                        part_id: None,
                        lot_id: None,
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
                    },
                    SubledgerDistributionLine {
                        account: AccountCode::from(accounts::SHIPPING_FREIGHT_EXPENSE),
                        is_debit: true,
                        amount: dec("7020.00"),
                        memo: "Drying, storage, checkoff & hauling deductions".into(),
                        dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                        part_id: None,
                        lot_id: None,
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
}
