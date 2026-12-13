use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    FiscalPeriod, JournalEntry, JournalLine, accounts,
};
use bomcad_finance::{AccountDef, ChartOfAccounts, FinanceEngine, PostedJournal};

use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, fmt_money_2, round_ccy,
};
use crate::vault::BooksWorkspace;

/// Extended small-business account codes built cleanly alongside `bomcad_erp_core::accounts`.
pub mod small_biz_accounts {
    pub const CHECKING: &str = bomcad_erp_core::accounts::CASH; // 1100
    pub const SAVINGS: &str = "1110";
    pub const PROCESSOR_CLEARING: &str = "1150";
    pub const CREDIT_CARD: &str = "2050";
    pub const OPENING_EQUITY: &str = bomcad_erp_core::accounts::COMMON_STOCK; // 3000
    pub const OWNERS_DRAW: &str = "3300";
    pub const SERVICE_REVENUE: &str = "4300";
    pub const PROCESSOR_FEES: &str = "6200";
    pub const BANK_FEES: &str = "6210";
    pub const RENT_EXPENSE: &str = "6300";
    pub const SOFTWARE_EXPENSE: &str = "6310";
    pub const OFFICE_SHOP_SUPPLIES: &str = "6320";
    pub const SHIPPING_FREIGHT: &str = "6330";
    pub const MARKETING_EXPENSE: &str = "6340";
    pub const UTILITIES_INSURANCE: &str = "6350";
    pub const CONTRACTORS_EXPENSE: &str = "6360";
    pub const MEALS_TRAVEL: &str = "6370";
}

/// Functional role of an account in owner-facing small-business workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRole {
    Bank,
    CreditCard,
    ProcessorClearing,
    Receivable,
    Inventory,
    Payable,
    ReceiptClearing,
    TaxPayable,
    Equity,
    Revenue,
    Cogs,
    Expense,
    Other,
}

impl AccountRole {
    pub fn is_cash_like(self) -> bool {
        matches!(self, Self::Bank)
    }

    pub fn is_reconcilable(self) -> bool {
        matches!(self, Self::Bank | Self::CreditCard)
    }
}

/// Persisted small-business account descriptor with active/inactive state and live GL balance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksAccount {
    pub code: AccountCode,
    pub name: String,
    pub account_type: AccountType,
    pub role: AccountRole,
    pub active: bool,
    pub is_system: bool,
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

/// Returns the default small-business account catalog extending `ChartOfAccounts::standard()`.
pub fn default_books_accounts() -> BTreeMap<AccountCode, BooksAccount> {
    let mut map = BTreeMap::new();
    let std_coa = ChartOfAccounts::standard();
    for def in std_coa.all() {
        let role = infer_standard_role(def.code.as_str(), def.account_type);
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
                is_system: true,
                tax_line_hint: None,
                balance: Decimal::ZERO,
            },
        );
    }

    let extras: &[(&str, &str, AccountType, AccountRole, Option<&str>)] = &[
        (small_biz_accounts::SAVINGS, "Business Savings", AccountType::Asset, AccountRole::Bank, None),
        (small_biz_accounts::PROCESSOR_CLEARING, "Payment Processor Clearing", AccountType::Asset, AccountRole::ProcessorClearing, None),
        (small_biz_accounts::CREDIT_CARD, "Business Credit Card", AccountType::Liability, AccountRole::CreditCard, None),
        (small_biz_accounts::OWNERS_DRAW, "Owner's Draw", AccountType::Equity, AccountRole::Equity, None),
        (small_biz_accounts::SERVICE_REVENUE, "Service Revenue", AccountType::Revenue, AccountRole::Revenue, Some("Schedule C Line 1")),
        (small_biz_accounts::PROCESSOR_FEES, "Payment Processing Fees", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 10")),
        (small_biz_accounts::BANK_FEES, "Bank Service Fees", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 27a")),
        (small_biz_accounts::RENT_EXPENSE, "Rent & Facilities", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 20b")),
        (small_biz_accounts::SOFTWARE_EXPENSE, "Software & Subscriptions", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 18")),
        (small_biz_accounts::OFFICE_SHOP_SUPPLIES, "Office & Shop Supplies", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 22")),
        (small_biz_accounts::SHIPPING_FREIGHT, "Shipping & Freight", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 27a")),
        (small_biz_accounts::MARKETING_EXPENSE, "Marketing & Advertising", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 8")),
        (small_biz_accounts::UTILITIES_INSURANCE, "Utilities & Insurance", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 15/25")),
        (small_biz_accounts::CONTRACTORS_EXPENSE, "Contractors & Professional Services", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 11/17")),
        (small_biz_accounts::MEALS_TRAVEL, "Meals & Travel", AccountType::Expense, AccountRole::Expense, Some("Schedule C Line 24")),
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
                tax_line_hint: hint.map(ToOwned::to_owned),
                balance: Decimal::ZERO,
            },
        );
    }
    map
}

fn infer_standard_role(code: &str, account_type: AccountType) -> AccountRole {
    match code {
        accounts::CASH => AccountRole::Bank,
        accounts::ACCOUNTS_RECEIVABLE | accounts::INTERCOMPANY_RECEIVABLE => AccountRole::Receivable,
        accounts::INVENTORY_RAW
        | accounts::INVENTORY_WIP
        | accounts::INVENTORY_FG
        | accounts::INVENTORY_Q_STOCK
        | accounts::INVENTORY_QUARANTINE
        | accounts::INTERCOMPANY_IN_TRANSIT => AccountRole::Inventory,
        accounts::ACCOUNTS_PAYABLE | accounts::INTERCOMPANY_PAYABLE => AccountRole::Payable,
        accounts::GR_IR_CLEARING => AccountRole::ReceiptClearing,
        accounts::TAX_PAYABLE | accounts::WITHHOLDING_TAX_PAYABLE => AccountRole::TaxPayable,
        accounts::COGS | accounts::INTERCOMPANY_COGS | accounts::INTERCOMPANY_SELLER_COGS => {
            AccountRole::Cogs
        }
        _ => match account_type {
            AccountType::Equity => AccountRole::Equity,
            AccountType::Revenue => AccountRole::Revenue,
            AccountType::Expense => AccountRole::Expense,
            _ => AccountRole::Other,
        },
    }
}

/// Replays custom account events (`books.account_*`) from the workspace's SQLite event store.
pub fn load_accounts_catalog(ws: &BooksWorkspace) -> ErpResult<BTreeMap<AccountCode, BooksAccount>> {
    let mut accounts_map = default_books_accounts();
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
            _ => {}
        }
    }
    Ok(accounts_map)
}

/// Builds a canonical `FinanceEngine` populated with the vault's persisted Chart of Accounts.
pub fn build_finance_engine(ws: &BooksWorkspace) -> ErpResult<FinanceEngine> {
    let catalog = load_accounts_catalog(ws)?;
    let mut coa = ChartOfAccounts::standard();
    for acct in catalog.values() {
        coa.register(AccountDef::new(
            acct.code.clone(),
            acct.name.clone(),
            acct.account_type,
        ));
    }
    Ok(FinanceEngine::with_coa(BOOKS_WRITER_ID, coa))
}

/// Lists all accounts with their live natural-sign GL balance as of `as_of`.
pub fn list_accounts(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<Vec<BooksAccount>> {
    let mut catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let tb = engine.trial_balance(ws.store(), ws.company(), as_of)?;
    for line in tb.lines {
        if let Some(acct) = catalog.get_mut(&line.account) {
            acct.balance = match acct.account_type {
                AccountType::Asset | AccountType::Expense | AccountType::ContraAsset => {
                    line.total_debit - line.total_credit
                }
                AccountType::Liability
                | AccountType::Equity
                | AccountType::Revenue
                | AccountType::Clearing => line.total_credit - line.total_debit,
            };
        }
    }
    Ok(catalog.into_values().collect())
}

/// Adds a custom account/category persisted in `server.sqlite`.
pub fn create_account(ws: &BooksWorkspace, req: CreateAccountRequest) -> ErpResult<BooksAccount> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.accounts.create")?;
    let code_str = req.code.trim();
    let name_str = req.name.trim();
    if code_str.is_empty() || name_str.is_empty() {
        return Err(ErpError::Validation(
            "account code and name must not be empty".into(),
        ));
    }
    let catalog = load_accounts_catalog(ws)?;
    let code = AccountCode::from(code_str);
    if catalog.contains_key(&code) {
        return Err(ErpError::Validation(format!(
            "account '{code_str}' already exists"
        )));
    }
    let payload = AccountCreatedEvent {
        code: code.clone(),
        name: name_str.to_string(),
        account_type: req.account_type,
        role: req.role,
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
    ws.store().append(&[ev])?;
    Ok(BooksAccount {
        code,
        name: name_str.to_string(),
        account_type: req.account_type,
        role: req.role,
        active: true,
        is_system: false,
        tax_line_hint: req.tax_line_hint,
        balance: Decimal::ZERO,
    })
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
    Ok(acct.clone())
}

/// Activates or deactivates a non-system account. Deactivated accounts remain valid for historical
/// replays and reports, while new manual postings check `require_active_account`.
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
    if acct.is_system && !req.active {
        return Err(ErpError::Validation(format!(
            "cannot deactivate core system account '{code_str}' ({})",
            acct.name
        )));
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
    Ok(acct.clone())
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
    engine.post_journal(ws.store(), &actor, entry)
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
