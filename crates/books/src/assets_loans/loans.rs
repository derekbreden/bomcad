//! Term loans, operating lines of credit, amortization schedules, and loan payments.

use super::*;

// ============================================================================
// 2. Loan & Operating LOC Amortization Subledger
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoanKind {
    TermLoan,
    OperatingLoc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentFrequency {
    #[default]
    Monthly,
    Quarterly,
    SemiAnnual,
    Annual,
}

impl PaymentFrequency {
    pub fn periods_per_year(self) -> u32 {
        match self {
            Self::Monthly => 12,
            Self::Quarterly => 4,
            Self::SemiAnnual => 2,
            Self::Annual => 1,
        }
    }

    pub fn months_per_period(self) -> u32 {
        12 / self.periods_per_year()
    }
}


/// Request to register a Term Loan (`2500`) or Operating Line of Credit (`2310`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterLoanRequest {
    pub loan_id: String,
    pub loan_kind: LoanKind,
    pub lender_name: String,
    /// Optional explicit liability account (defaults to `2500` for `TermLoan`, `2310` for `OperatingLoc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liability_account: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub original_principal: Decimal,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub credit_limit: Option<Decimal>,
    /// Annual Percentage Rate in percentage points (e.g. `7.25` for 7.25% APR).
    #[serde(alias = "apr", deserialize_with = "de_decimal_flex")]
    pub apr_percent: Decimal,
    pub origination_date: NaiveDate,
    pub maturity_date: NaiveDate,
    #[serde(default)]
    pub payment_frequency: PaymentFrequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_periods: Option<u32>,
    /// Optional proceeds account (e.g. `1100` Bank or `1500` Fixed Assets) to post an origination
    /// financing journal (`Dr proceeds_account / Cr liability_account`) automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proceeds_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    /// Explicit mortgage classification (`Some(true)` routes interest to `MortgageInterest`,
    /// `Some(false)` routes to `LoanInterest`, `None` infers from liability account and metadata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_mortgage: Option<bool>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Live loan / operating LOC subledger record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanRecord {
    pub loan_id: String,
    pub loan_kind: LoanKind,
    pub lender_name: String,
    pub liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_principal: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub apr_percent: Decimal,
    pub origination_date: NaiveDate,
    pub maturity_date: NaiveDate,
    pub payment_frequency: PaymentFrequency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_periods: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_principal_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_drawn: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_principal_paid: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_interest_paid: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub accrued_unpaid_interest: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origination_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_mortgage: Option<bool>,
    pub notes: String,
    pub status: String,
}

/// Request to record an Operating LOC / credit line draw (`Dr 1100 Bank / Cr 2310 Operating LOC`),
/// tagged as financing so Cash-Basis P&L never counts borrowed cash as income.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLoanDrawRequest {
    pub draw_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default = "default_checking_acct")]
    pub deposit_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanDrawRecord {
    pub draw_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub deposit_account: AccountCode,
    pub liability_account: AccountCode,
    pub journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub resulting_principal_balance: Decimal,
    pub memo: String,
}

/// Request to record a loan or Operating LOC payment splitting Principal (`Dr 2500/2310`) and
/// Interest (`Dr 6550 Interest Expense`) against `Cr 1100 Bank` in one balanced journal entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLoanPaymentRequest {
    pub payment_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    /// Optional total payment amount (used to auto-split principal & interest when explicit
    /// `principal_amount`/`interest_amount` are omitted).
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub total_payment: Option<Decimal>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub principal_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "crate::types::de_opt_decimal_flex")]
    pub interest_amount: Option<Decimal>,
    /// When auto-splitting `total_payment`, if `true` calculates Actual/365 accrued interest from
    /// last activity date instead of standard `APR / periods_per_year`.
    #[serde(default)]
    pub use_actual_365_interest: bool,
    #[serde(default = "default_checking_acct")]
    pub pay_from_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanPaymentRecord {
    pub payment_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_amount: Decimal,
    pub liability_account: AccountCode,
    pub pay_from_account: AccountCode,
    pub journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_principal_balance: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkbook: Option<CheckbookSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_actual_365_interest: Option<bool>,
    pub memo: String,
}

/// One row of a level-payment loan amortization schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmortizationRow {
    pub period_number: u32,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scheduled_payment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_interest: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct LoanRegisteredPayload {
    pub(super) loan_id: String,
    pub(super) loan_kind: LoanKind,
    pub(super) lender_name: String,
    pub(super) liability_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub(super) original_principal: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub(super) credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub(super) apr_percent: Decimal,
    pub(super) origination_date: NaiveDate,
    pub(super) maturity_date: NaiveDate,
    pub(super) payment_frequency: PaymentFrequency,
    pub(super) term_periods: Option<u32>,
    pub(super) origination_journal_id: Option<String>,
    pub(super) enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) is_mortgage: Option<bool>,
    pub(super) notes: String,
}

/// Registers a Term Loan (`2500`) or Operating Line of Credit (`2310`) in the books (idempotent by `loan_id`).
pub fn register_loan(ws: &BooksWorkspace, req: RegisterLoanRequest) -> ErpResult<LoanRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.register")?;
    let lid = req.loan_id.trim();
    if lid.is_empty() {
        return Err(ErpError::Validation("loan_id must not be empty".into()));
    }
    if req.lender_name.trim().is_empty() {
        return Err(ErpError::Validation("lender_name must not be empty".into()));
    }
    if req.maturity_date < req.origination_date {
        return Err(ErpError::Validation(
            "maturity_date cannot precede origination_date".into(),
        ));
    }

    let ccy = ws.currency();
    let original_principal = round_ccy(req.original_principal, ccy);
    let req_credit_limit = req.credit_limit.map(|v| round_ccy(v, ccy));
    if let Some(existing) = list_loans(ws)?.into_iter().find(|l| l.loan_id == lid) {
        let liab_mismatch = req
            .liability_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|code| code != existing.liability_account.as_str());
        let mortgage_mismatch = req
            .is_mortgage
            .is_some_and(|m| existing.is_mortgage.unwrap_or(false) != m);
        if existing.original_principal != original_principal
            || existing.apr_percent != req.apr_percent
            || existing.origination_date != req.origination_date
            || existing.maturity_date != req.maturity_date
            || existing.loan_kind != req.loan_kind
            || existing.lender_name != req.lender_name.trim()
            || existing.payment_frequency != req.payment_frequency
            || existing.term_periods != req.term_periods
            || existing.credit_limit != req_credit_limit
            || liab_mismatch
            || mortgage_mismatch
        {
            return Err(ErpError::Validation(format!(
                "loan_id '{lid}' already exists with different terms (principal {}, APR {}%, {:?}, {}..{}); use a new loan_id",
                existing.original_principal,
                existing.apr_percent,
                existing.payment_frequency,
                existing.origination_date,
                existing.maturity_date
            )));
        }
        return Ok(existing);
    }
    if original_principal < Decimal::ZERO {
        return Err(ErpError::Validation(
            "original_principal cannot be negative".into(),
        ));
    }
    if req.loan_kind == LoanKind::TermLoan && original_principal <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "TermLoan requires positive original_principal".into(),
        ));
    }
    if req.apr_percent < Decimal::ZERO {
        return Err(ErpError::Validation("apr_percent cannot be negative".into()));
    }
    let credit_limit = req.credit_limit.map(|v| round_ccy(v, ccy));
    if let Some(limit) = credit_limit {
        if limit < original_principal {
            return Err(ErpError::Validation(format!(
                "credit_limit ({limit}) cannot be less than original_principal ({original_principal})"
            )));
        }
    }

    let resolved_liab_code = if let Some(explicit) = req
        .liability_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match explicit {
            accounts::LOANS_PAYABLE => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::LoanPayable,
                accounts::LOANS_PAYABLE,
                "Notes & Loans Payable",
                AccountType::Liability,
                Some("Balance Sheet Term Debt"),
            )?,
            accounts::OPERATING_LOC => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::OperatingLoc,
                accounts::OPERATING_LOC,
                "Operating Line of Credit",
                AccountType::Liability,
                Some("Balance Sheet Revolving Operating LOC"),
            )?,
            other => AccountCode::from(other),
        }
    } else {
        match req.loan_kind {
            LoanKind::TermLoan => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::LoanPayable,
                accounts::LOANS_PAYABLE,
                "Notes & Loans Payable",
                AccountType::Liability,
                Some("Balance Sheet Term Debt"),
            )?,
            LoanKind::OperatingLoc => ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::OperatingLoc,
                accounts::OPERATING_LOC,
                "Operating Line of Credit",
                AccountType::Liability,
                Some("Balance Sheet Revolving Operating LOC"),
            )?,
        }
    };

    let catalog = load_accounts_catalog(ws)?;
    let liab_acct = require_active_account(&catalog, resolved_liab_code.as_str())?;
    if liab_acct.account_type != AccountType::Liability {
        return Err(ErpError::Validation(format!(
            "loan liability_account '{}' must be a Liability account",
            liab_acct.code.as_str()
        )));
    }

    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut batch: Vec<EventEnvelope> = Vec::new();
    let mut orig_je_id = None;
    if let Some(ref proc_code) = req
        .proceeds_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && original_principal > Decimal::ZERO
    {
        let proc_acct = require_active_account(&catalog, proc_code)?;
        let mut dims = DimensionTags::new()
            .with_class("financing")
            .with_tax_line_hint("Non-taxable loan origination proceeds (Balance Sheet financing)")
            .with_custom("cash_flow_activity", "financing")
            .with_custom("financing_non_income", "true")
            .with_custom("loan_id", lid);
        if let Some(ref ent) = ent_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!("Loan origination {} — {}", lid, req.lender_name.trim());
        let entry = JournalEntry {
            id: format!("LOAN-ORIG-{lid}"),
            company: ws.company().clone(),
            posting_date: req.origination_date,
            document_date: req.origination_date,
            period: FiscalPeriod::from_date(req.origination_date),
            reference: format!("LOAN-ORIG:{lid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(proc_acct.code, original_principal, ccy, memo.clone())
                    .with_dimensions(dims.clone()),
                JournalLine::credit(liab_acct.code.clone(), original_principal, ccy, memo)
                    .with_dimensions(dims),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;
        orig_je_id = Some(posted.entry.id);
        batch.push(je_ev);
    }

    let payload = LoanRegisteredPayload {
        loan_id: lid.to_string(),
        loan_kind: req.loan_kind,
        lender_name: req.lender_name.trim().to_string(),
        liability_account: liab_acct.code.clone(),
        original_principal,
        credit_limit,
        apr_percent: req.apr_percent,
        origination_date: req.origination_date,
        maturity_date: req.maturity_date,
        payment_frequency: req.payment_frequency,
        term_periods: req.term_periods,
        origination_journal_id: orig_je_id.clone(),
        enterprise_tag: ent_tag.clone(),
        is_mortgage: req.is_mortgage,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        lid,
        "books.loan_registered",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.origination_date));
    batch.push(ev);
    ws.store().append(&batch)?;

    let loan_rec = LoanRecord::from(payload);
    sync_loan_to_master(ws, &loan_rec);
    Ok(loan_rec)
}

impl From<LoanRegisteredPayload> for LoanRecord {
    fn from(payload: LoanRegisteredPayload) -> Self {
        Self {
            loan_id: payload.loan_id,
            loan_kind: payload.loan_kind,
            lender_name: payload.lender_name,
            liability_account: payload.liability_account,
            original_principal: payload.original_principal,
            credit_limit: payload.credit_limit,
            apr_percent: payload.apr_percent,
            origination_date: payload.origination_date,
            maturity_date: payload.maturity_date,
            payment_frequency: payload.payment_frequency,
            term_periods: payload.term_periods,
            current_principal_balance: payload.original_principal,
            total_drawn: payload.original_principal,
            total_principal_paid: Decimal::ZERO,
            total_interest_paid: Decimal::ZERO,
            accrued_unpaid_interest: Decimal::ZERO,
            last_activity_date: Some(payload.origination_date),
            origination_journal_id: payload.origination_journal_id,
            enterprise_tag: payload.enterprise_tag,
            is_mortgage: payload.is_mortgage,
            notes: payload.notes,
            status: "active".to_string(),
        }
    }
}

pub(super) fn is_mortgage_loan(
    loan: &LoanRecord,
    catalog: Option<&BTreeMap<AccountCode, BooksAccount>>,
) -> bool {
    if let Some(explicit) = loan.is_mortgage {
        return explicit;
    }
    if bomcad_finance::sap_alpha_strip(loan.liability_account.as_str()) == "2530" {
        return true;
    }
    if let Some(cat) = catalog
        && cat
            .get(&loan.liability_account)
            .is_some_and(|a| a.name.to_ascii_lowercase().contains("mortgage"))
    {
        return true;
    }
    let text = format!("{} {} {}", loan.loan_id, loan.lender_name, loan.notes).to_ascii_lowercase();
    text.contains("mortgage")
        || text.contains("real estate")
        || text.contains("real-estate")
        || text.contains("land loan")
        || text.contains("farmland")
        || text.contains("farm land")
        || text.contains("form 1098")
}

pub(super) fn sync_loan_to_master(ws: &BooksWorkspace, loan: &LoanRecord) {
    let catalog = load_accounts_catalog(ws).ok();
    let int_role = if is_mortgage_loan(loan, catalog.as_ref()) {
        AccountRole::MortgageInterest
    } else {
        AccountRole::LoanInterest
    };
    let interest_acct = resolve_account_by_role(ws, int_role, accounts::INTEREST_EXPENSE)
        .unwrap_or_else(|_| AccountCode::from(accounts::INTEREST_EXPENSE));
    let rec = MasterLoanRecord {
        id: loan.loan_id.clone(),
        company: ws.company().clone(),
        lender_vendor_id: None,
        name: format!("{} ({})", loan.lender_name, loan.loan_id),
        kind: match loan.loan_kind {
            LoanKind::TermLoan => MasterLoanKind::TermLoan,
            LoanKind::OperatingLoc => MasterLoanKind::OperatingLoc,
        },
        liability_account: loan.liability_account.clone(),
        interest_expense_account: interest_acct,
        original_principal: loan.original_principal,
        current_balance: loan.current_principal_balance,
        credit_limit: loan.credit_limit,
        annual_interest_rate_pct: loan.apr_percent,
        origination_date: loan.origination_date,
        maturity_date: Some(loan.maturity_date),
        payment_frequency: match loan.payment_frequency {
            PaymentFrequency::Monthly => MasterPaymentFrequency::Monthly,
            PaymentFrequency::Quarterly => MasterPaymentFrequency::Quarterly,
            PaymentFrequency::SemiAnnual => MasterPaymentFrequency::SemiAnnual,
            PaymentFrequency::Annual => MasterPaymentFrequency::Annual,
        },
        status: if loan.status == "paid_off" {
            MasterLoanStatus::PaidOff
        } else {
            MasterLoanStatus::Active
        },
    };
    let _ = ws.store().with_writer_tx(|tx| {
        match MasterStore::get::<MasterLoanRecord>(tx, &rec.id)? {
            Some(existing) => {
                let _ = MasterStore::update(tx, &rec, existing.version)?;
            }
            None => {
                let _ = MasterStore::create(tx, &rec)?;
            }
        }
        Ok(())
    });
}

/// Records an Operating LOC / loan draw (`Dr 1100 Bank / Cr 2310 Operating LOC`), explicitly tagged
/// with financing dimensions (`class = "financing"`, `cash_flow_activity = "financing"`,
/// `financing_non_income = "true"`) so Cash-Basis P&L never mistakes borrowed cash for revenue.
pub fn record_loan_draw(ws: &BooksWorkspace, req: RecordLoanDrawRequest) -> ErpResult<LoanDrawRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.draw")?;
    let did = req.draw_id.trim();
    if did.is_empty() {
        return Err(ErpError::Validation("draw_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_drawn".to_string()),
        ..Default::default()
    })?;
    let ccy = ws.currency();
    let amount = round_ccy(req.amount, ccy);
    for ev in prior {
        let rec: LoanDrawRecord = serde_json::from_value(ev.payload)?;
        if rec.draw_id == did {
            if rec.loan_id != req.loan_id.trim() || rec.date != req.date || rec.amount != amount {
                return Err(ErpError::Validation(format!(
                    "draw_id '{did}' already exists for loan '{}' ({} on {}) and cannot be altered to loan '{}' ({amount} on {})",
                    rec.loan_id,
                    rec.amount,
                    rec.date,
                    req.loan_id.trim(),
                    req.date
                )));
            }
            return Ok(rec);
        }
    }

    let loan = list_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("loan '{}' not found", req.loan_id)))?;
    if req.date < loan.origination_date {
        return Err(ErpError::Validation(format!(
            "loan draw date ({}) cannot precede loan '{}' origination date ({})",
            req.date, loan.loan_id, loan.origination_date
        )));
    }
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation("loan draw amount must be positive".into()));
    }
    let resulting_balance = round_ccy(loan.current_principal_balance + amount, ccy);
    if let Some(limit) = loan.credit_limit
        && resulting_balance > limit
    {
        return Err(ErpError::Validation(format!(
            "loan draw of {amount} would push balance ({resulting_balance}) over credit_limit ({limit})"
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let dep_acct = require_active_account(&catalog, &req.deposit_account)?;

    let mut dims = DimensionTags::new()
        .with_class("financing")
        .with_tax_line_hint("Non-taxable Operating LOC / loan draw (Balance Sheet financing)")
        .with_custom("cash_flow_activity", "financing")
        .with_custom("financing_non_income", "true")
        .with_custom("loan_id", &loan.loan_id);
    if let Some(ref ent) = loan.enterprise_tag {
        dims = dims.with_enterprise(ent.clone());
    }

    let memo = if req.memo.trim().is_empty() {
        format!("Operating LOC draw {} — {}", did, loan.lender_name)
    } else {
        req.memo.trim().to_string()
    };

    let je_id = format!("LOAN-DRAW-{did}");
    let entry = JournalEntry {
        id: je_id,
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("LOAN-DRAW:{}:{}", loan.loan_id, did),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(dep_acct.code.clone(), amount, ccy, memo.clone())
                .with_dimensions(dims.clone()),
            JournalLine::credit(loan.liability_account.clone(), amount, ccy, memo.clone())
                .with_dimensions(dims),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let rec = LoanDrawRecord {
        draw_id: did.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        amount,
        deposit_account: dep_acct.code,
        liability_account: loan.liability_account,
        journal_entry_id: posted.entry.id,
        resulting_principal_balance: resulting_balance,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_loan",
        &loan.loan_id,
        "books.loan_drawn",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[je_ev, ev])?;
    if let Ok(updated) = list_loans(ws) {
        if let Some(l) = updated.into_iter().find(|x| x.loan_id == rec.loan_id) {
            sync_loan_to_master(ws, &l);
        }
    }
    Ok(rec)
}

/// Records a loan or Operating LOC payment splitting Principal (`Dr 2500/2310`) + Interest
/// (`Dr 6550 Interest Expense`) against `Cr 1100 Bank` in one balanced journal entry.
/// Accepts explicit `principal_amount`/`interest_amount` OR auto-splits `total_payment` by APR.
pub fn record_loan_payment(
    ws: &BooksWorkspace,
    req: RecordLoanPaymentRequest,
) -> ErpResult<LoanPaymentRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.loans.pay")?;
    let pid = req.payment_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }

    let ccy = ws.currency();
    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        event_type: Some("books.loan_payment_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
        if rec.payment_id == pid {
            let same_loan = rec.loan_id == req.loan_id.trim();
            let same_date = rec.date == req.date;
            let same_principal = req
                .principal_amount
                .is_none_or(|p| round_ccy(p, ccy) == rec.principal_amount);
            let same_interest = req
                .interest_amount
                .is_none_or(|i| round_ccy(i, ccy) == rec.interest_amount);
            let same_total = req
                .total_payment
                .is_none_or(|t| round_ccy(t, ccy) == rec.total_payment);
            let req_pay_from = req.pay_from_account.trim();
            let same_pay_from = rec.pay_from_account.as_str() == req_pay_from;
            let same_convention = rec
                .use_actual_365_interest
                .is_none_or(|prev| prev == req.use_actual_365_interest);
            if !same_loan
                || !same_date
                || !same_principal
                || !same_interest
                || !same_total
                || !same_pay_from
                || !same_convention
            {
                return Err(ErpError::Validation(format!(
                    "loan payment '{pid}' already exists with different loan, date, amounts, bank account, or interest convention; use a new payment_id or reverse the prior payment"
                )));
            }
            return Ok(rec);
        }
    }

    let loan = list_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("loan '{}' not found", req.loan_id)))?;
    if req.date < loan.origination_date {
        return Err(ErpError::Validation(format!(
            "loan payment date ({}) cannot precede loan '{}' origination date ({})",
            req.date, loan.loan_id, loan.origination_date
        )));
    }

    let (principal, interest) = match (req.principal_amount, req.interest_amount, req.total_payment)
    {
        (Some(p), Some(i), opt_tot) => {
            let p = round_ccy(p, ccy);
            let i = round_ccy(i, ccy);
            if p < Decimal::ZERO || i < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "principal_amount and interest_amount cannot be negative".into(),
                ));
            }
            if let Some(t) = opt_tot {
                let t = round_ccy(t, ccy);
                if t != p + i {
                    return Err(ErpError::Validation(format!(
                        "total_payment ({t}) != principal_amount ({p}) + interest_amount ({i})"
                    )));
                }
            }
            (p, i)
        }
        (None, None, Some(tot)) => {
            let tot = round_ccy(tot, ccy);
            if tot <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "total_payment must be positive".into(),
                ));
            }
            let rate = loan.apr_percent / Decimal::from(100);
            let anchor = loan.last_activity_date.unwrap_or(loan.origination_date);
            if req.date < anchor {
                return Err(ErpError::Validation(format!(
                    "backdated loan payment ({}) precedes latest loan activity ({anchor}); supply explicit principal_amount and interest_amount from the lender statement",
                    req.date
                )));
            }
            let computed_interest = if req.use_actual_365_interest {
                let days = (req.date - anchor).num_days();
                let period_accrual = loan.current_principal_balance * rate * Decimal::from(days)
                    / Decimal::from(365);
                round_ccy(loan.accrued_unpaid_interest + period_accrual, ccy)
            } else {
                if loan.last_activity_date.is_some_and(|last| req.date == last) {
                    return Err(ErpError::Validation(format!(
                        "another loan activity already exists on {}; supply explicit principal_amount and interest_amount (e.g. 0.00 interest for a same-day principal curtailment) so a second period of interest is not charged",
                        req.date
                    )));
                }
                if loan.last_activity_date.is_none() && req.date == loan.origination_date {
                    return Err(ErpError::Validation(format!(
                        "periodic loan payment on origination date ({}) has zero elapsed period; supply explicit principal_amount and interest_amount",
                        req.date
                    )));
                }
                let ppy = loan.payment_frequency.periods_per_year().max(1);
                let months_per_period = 12 / ppy;
                let periodic_rate = rate / Decimal::from(ppy);
                let next_full_due = add_months(anchor, months_per_period);
                let effective_rate = if req.date < next_full_due {
                    let full_days = (next_full_due - anchor).num_days().max(1);
                    let actual_days = (req.date - anchor).num_days().max(0);
                    periodic_rate * Decimal::from(actual_days) / Decimal::from(full_days)
                } else {
                    periodic_rate
                };
                round_ccy(
                    loan.accrued_unpaid_interest + loan.current_principal_balance * effective_rate,
                    ccy,
                )
            };
            let interest = computed_interest.min(tot);
            let principal = round_ccy(tot - interest, ccy);
            if principal > loan.current_principal_balance {
                return Err(ErpError::Validation(format!(
                    "computed principal payment ({principal}) exceeds current principal balance ({})",
                    loan.current_principal_balance
                )));
            }
            (principal, interest)
        }
        (Some(p), None, Some(tot)) => {
            let p = round_ccy(p, ccy);
            let tot = round_ccy(tot, ccy);
            if p < Decimal::ZERO || tot < p {
                return Err(ErpError::Validation(
                    "invalid principal_amount vs total_payment".into(),
                ));
            }
            (p, round_ccy(tot - p, ccy))
        }
        (None, Some(i), Some(tot)) => {
            let i = round_ccy(i, ccy);
            let tot = round_ccy(tot, ccy);
            if i < Decimal::ZERO || tot < i {
                return Err(ErpError::Validation(
                    "invalid interest_amount vs total_payment".into(),
                ));
            }
            (round_ccy(tot - i, ccy), i)
        }
        _ => {
            return Err(ErpError::Validation(
                "record_loan_payment requires either `total_payment` or both `principal_amount` and `interest_amount`".into(),
            ));
        }
    };

    let total_payment = round_ccy(principal + interest, ccy);
    if total_payment <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "loan payment total must be positive".into(),
        ));
    }
    if principal > loan.current_principal_balance {
        return Err(ErpError::Validation(format!(
            "principal_amount ({principal}) exceeds remaining principal balance ({})",
            loan.current_principal_balance
        )));
    }

    let catalog_check = load_accounts_catalog(ws)?;
    let mortgage_loan = is_mortgage_loan(&loan, Some(&catalog_check));
    let interest_acct = if mortgage_loan {
        if let Some(m_acct) = catalog_check
            .values()
            .find(|a| a.active && a.role == AccountRole::MortgageInterest)
        {
            m_acct.code.clone()
        } else {
            ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::LoanInterest,
                accounts::INTEREST_EXPENSE,
                "Interest Expense",
                AccountType::Expense,
                Some("Schedule C Line 16 / Schedule F Line 21 Interest"),
            )?
        }
    } else {
        ensure_role_account(
            ws,
            &req.sign_off,
            AccountRole::LoanInterest,
            accounts::INTEREST_EXPENSE,
            "Interest Expense",
            AccountType::Expense,
            Some("Schedule C Line 16 / Schedule F Line 21 Interest"),
        )?
    };

    let catalog = load_accounts_catalog(ws)?;
    let pay_acct = require_active_account(&catalog, &req.pay_from_account)?;

    let memo = if req.memo.trim().is_empty() {
        format!(
            "Loan payment {} — {} (P={}, I={})",
            pid, loan.lender_name, principal, interest
        )
    } else {
        req.memo.trim().to_string()
    };

    let mut princ_dims = DimensionTags::new()
        .with_class("financing")
        .with_tax_line_hint("Non-deductible loan principal repayment")
        .with_custom("cash_flow_activity", "financing")
        .with_custom("loan_id", &loan.loan_id);
    let mut int_dims = DimensionTags::new()
        .with_tax_line_hint(if mortgage_loan {
            "Schedule F Line 21a / Mortgage Interest Paid to Banks"
        } else {
            "Schedule C Line 16 / Schedule F Line 21b Operating Interest"
        })
        .with_custom("loan_id", &loan.loan_id);
    if let Some(ref ent) = loan.enterprise_tag {
        princ_dims = princ_dims.with_enterprise(ent.clone());
        int_dims = int_dims.with_enterprise(ent.clone());
    }

    let mut je_lines = Vec::new();
    if principal > Decimal::ZERO {
        je_lines.push(
            JournalLine::debit(
                loan.liability_account.clone(),
                principal,
                ccy,
                format!("Principal repayment — {} ({})", loan.loan_id, pid),
            )
            .with_dimensions(princ_dims),
        );
    }
    if interest > Decimal::ZERO {
        je_lines.push(
            JournalLine::debit(
                interest_acct,
                interest,
                ccy,
                format!("Interest expense — {} ({})", loan.loan_id, pid),
            )
            .with_dimensions(int_dims),
        );
    }
    je_lines.push(JournalLine::credit(
        pay_acct.code.clone(),
        total_payment,
        ccy,
        memo.clone(),
    ));

    let entry = JournalEntry {
        id: format!("LOAN-PAY-{pid}"),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("LOAN-PAY:{}:{}", loan.loan_id, pid),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let remaining = round_ccy(loan.current_principal_balance - principal, ccy);
    let rec = LoanPaymentRecord {
        payment_id: pid.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        total_payment,
        principal_amount: principal,
        interest_amount: interest,
        liability_account: loan.liability_account,
        pay_from_account: pay_acct.code,
        journal_entry_id: posted.entry.id,
        remaining_principal_balance: remaining,
        checkbook: None,
        use_actual_365_interest: Some(req.use_actual_365_interest),
        memo,
    };
    let ev = payments::payment_event(ws, &actor.id, &rec)?;
    ws.store().append(&[je_ev, ev])?;
    if let Ok(updated) = list_loans(ws) {
        if let Some(l) = updated.into_iter().find(|x| x.loan_id == rec.loan_id) {
            sync_loan_to_master(ws, &l);
        }
    }
    Ok(rec)
}

pub(super) fn load_reversed_journal_ids_through(
    ws: &BooksWorkspace,
    through: Option<NaiveDate>,
) -> ErpResult<HashSet<String>> {
    let mut reversed_je_ids: HashSet<String> = HashSet::new();
    let journal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    for ev in journal_events {
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload)
            && through.is_none_or(|cutoff| je.posting_date <= cutoff)
            && let Some(orig) = je.reverses_entry_id
        {
            reversed_je_ids.insert(orig);
        }
    }
    Ok(reversed_je_ids)
}

/// Re-synchronizes any loan in `MasterStore` impacted by a reversed journal entry
/// (such as a reversed loan payment or operating LOC draw). Returns `true` if one or
/// more loans were matched and re-synced.
pub fn resync_loan_by_journal_entry(
    ws: &BooksWorkspace,
    reversed_je_id: &str,
) -> ErpResult<bool> {
    let target_je = reversed_je_id.trim();
    if target_je.is_empty() {
        return Ok(false);
    }
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_loan".to_string()),
        ..Default::default()
    })?;
    let mut impacted_loan_ids: BTreeSet<String> = BTreeSet::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.loan_drawn" => {
                if let Ok(d) = serde_json::from_value::<LoanDrawRecord>(ev.payload)
                    && d.journal_entry_id == target_je
                {
                    impacted_loan_ids.insert(d.loan_id);
                }
            }
            "books.loan_payment_recorded" => {
                if let Ok(p) = serde_json::from_value::<LoanPaymentRecord>(ev.payload)
                    && p.journal_entry_id == target_je
                {
                    impacted_loan_ids.insert(p.loan_id);
                }
            }
            "books.loan_registered" => {
                if let Ok(r) = serde_json::from_value::<LoanRegisteredPayload>(ev.payload)
                    && r.origination_journal_id.as_deref() == Some(target_je)
                {
                    impacted_loan_ids.insert(r.loan_id);
                }
            }
            _ => {}
        }
    }
    if impacted_loan_ids.is_empty() {
        return Ok(false);
    }
    let loans = list_loans(ws)?;
    for loan in loans {
        if impacted_loan_ids.contains(&loan.loan_id) {
            sync_loan_to_master(ws, &loan);
        }
    }
    Ok(true)
}

/// Re-synchronizes every loan in `ws` to `MasterStore` using live event-sourced balances.
pub fn resync_all_loans_to_master(ws: &BooksWorkspace) -> ErpResult<()> {
    for loan in list_loans(ws)? {
        sync_loan_to_master(ws, &loan);
    }
    Ok(())
}

/// Computes an exact level-payment amortization schedule for a [`LoanRecord`], settling the
/// final payment to an exact `$0.00` ending balance with zero penny drift.
pub fn amortization_schedule(loan: &LoanRecord) -> ErpResult<Vec<AmortizationRow>> {
    scheduled_rows(loan, u32::MAX)
}

pub(super) fn scheduled_rows(loan: &LoanRecord, limit: u32) -> ErpResult<Vec<AmortizationRow>> {
    let principal = if loan.original_principal > Decimal::ZERO {
        loan.original_principal
    } else {
        loan.current_principal_balance
    };
    if principal <= Decimal::ZERO {
        return Ok(vec![]);
    }

    let months_per_period = loan.payment_frequency.months_per_period();
    let total_months = full_months_between(loan.origination_date, loan.maturity_date).max(1) as u32;
    let n = loan
        .term_periods
        .filter(|&t| t > 0)
        .unwrap_or_else(|| {
            let mut periods = total_months.div_ceil(months_per_period).max(1);
            if add_months(loan.origination_date, periods * months_per_period) < loan.maturity_date {
                periods += 1;
            }
            periods
        });

    let ppy = Decimal::from(loan.payment_frequency.periods_per_year());
    let periodic_rate = loan.apr_percent / Decimal::from(100) / ppy;

    let level_payment = if periodic_rate.is_zero() {
        round_ccy(principal / Decimal::from(n), Currency::USD)
    } else {
        use rust_decimal::MathematicalOps;

        let factor = (Decimal::ONE + periodic_rate)
            .checked_powu(u64::from(n))
            .ok_or_else(|| {
                ErpError::Validation("loan amortization factor overflowed decimal precision".into())
            })?;
        let denom = factor - Decimal::ONE;
        let raw = if denom.is_zero() {
            principal / Decimal::from(n)
        } else {
            let num = principal
                .checked_mul(periodic_rate)
                .and_then(|v| v.checked_mul(factor))
                .ok_or_else(|| {
                    ErpError::Validation("scheduled payment overflowed decimal precision".into())
                })?;
            num / denom
        };
        round_ccy(raw, Currency::USD)
    };

    let mut rows = Vec::new();
    let mut balance = round_ccy(principal, Currency::USD);
    let mut cum_interest = Decimal::ZERO;
    let mut prev_date = loan.origination_date;

    for period in 1..=n.min(limit) {
        if balance <= Decimal::ZERO {
            break;
        }
        let raw_due_date = add_months(loan.origination_date, period * months_per_period);
        let clamped_to_maturity = raw_due_date > loan.maturity_date;
        let due_date = if clamped_to_maturity {
            loan.maturity_date
        } else {
            raw_due_date
        };
        let is_final = period == n || due_date >= loan.maturity_date;
        let period_rate = if clamped_to_maturity {
            let full_days = (raw_due_date - prev_date).num_days().max(1);
            let actual_days = (due_date - prev_date).num_days().max(0);
            periodic_rate * Decimal::from(actual_days) / Decimal::from(full_days)
        } else {
            periodic_rate
        };
        let interest = round_ccy(balance * period_rate, Currency::USD);
        let (principal_part, sched_pmt) = if is_final {
            (balance, round_ccy(balance + interest, Currency::USD))
        } else {
            let p = (level_payment - interest).max(Decimal::ZERO).min(balance);
            (p, round_ccy(p + interest, Currency::USD))
        };
        let ending = round_ccy(balance - principal_part, Currency::USD);
        cum_interest = round_ccy(cum_interest + interest, Currency::USD);

        rows.push(AmortizationRow {
            period_number: period,
            due_date,
            beginning_balance: balance,
            scheduled_payment: sched_pmt,
            principal_amount: principal_part,
            interest_amount: interest,
            ending_balance: ending,
            cumulative_interest: cum_interest,
        });
        balance = ending;
        prev_date = due_date;
        if is_final {
            break;
        }
    }

    Ok(rows)
}

