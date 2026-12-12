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
        coa.register(AccountDef::new(accounts::ACCOUNTS_RECEIVABLE, "Accounts Receivable", AccountType::Asset));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_RECEIVABLE, "Intercompany Receivable", AccountType::Asset)
                .intercompany(),
        );
        coa.register(AccountDef::new(accounts::INVENTORY_RAW, "Raw Material Inventory", AccountType::Asset));
        coa.register(AccountDef::new(accounts::INVENTORY_WIP, "Work-in-Process Inventory", AccountType::Asset));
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
        coa.register(AccountDef::new(accounts::INPUT_VAT_RECEIVABLE, "Input VAT / Tax Receivable", AccountType::Asset));

        // Liabilities & Clearing (2xxx)
        coa.register(AccountDef::new(accounts::ACCOUNTS_PAYABLE, "Accounts Payable", AccountType::Liability));
        coa.register(AccountDef::new(accounts::GR_IR_CLEARING, "GR/IR Clearing", AccountType::Clearing));
        coa.register(AccountDef::new(accounts::TAX_PAYABLE, "Sales Tax / Output VAT Payable", AccountType::Liability));
        coa.register(AccountDef::new(
            accounts::WITHHOLDING_TAX_PAYABLE,
            "Withholding Tax Payable",
            AccountType::Liability,
        ));
        coa.register(
            AccountDef::new(accounts::INTERCOMPANY_PAYABLE, "Intercompany Payable", AccountType::Liability)
                .intercompany(),
        );
        coa.register(AccountDef::new(accounts::DEFERRED_REVENUE, "Deferred Revenue", AccountType::Liability));

        // Equity (3xxx)
        coa.register(AccountDef::new(accounts::COMMON_STOCK, "Common Stock", AccountType::Equity));
        coa.register(AccountDef::new(accounts::RETAINED_EARNINGS, "Retained Earnings", AccountType::Equity));
        coa.register(AccountDef::new(
            accounts::CTA_FX_TRANSLATION,
            "Cumulative Translation Adjustment (CTA)",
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

        // Expenses / Costing / FX (5xxx - 6xxx)
        coa.register(AccountDef::new(accounts::COGS, "Cost of Goods Sold", AccountType::Expense));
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
            if status == PeriodStatus::Closed {
                break;
            }
            match ev.event_type.as_str() {
                "period.opened" => status = PeriodStatus::Open,
                "period.soft_closed" => status = PeriodStatus::SoftClosed,
                "period.closed" => status = PeriodStatus::Closed,
                _ => {
                    if let Ok(p) = serde_json::from_value::<PeriodTransitionPayload>(ev.payload) {
                        status = p.status;
                    }
                }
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
        self.reverse_journal_event(store, actor, orig_ev, entry_id, date)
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
            return self.reverse_journal_event(store, actor, orig_ev, entry_id, date);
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
                self.reverse_journal_event(store, actor, orig_ev, entry_id, date)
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
    pub(crate) fn validate_entry_period_writable(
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
