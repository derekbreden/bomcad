use super::*;
use crate::banking::account_clearances;
use crate::checks::check_number_from_reference;
use crate::reports::JournalHumanizer;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckbookSource {
    pub payee: String,
    pub reference: String,
    pub interest_account: Option<AccountCode>,
    pub cleared_on: Option<NaiveDate>,
}

#[derive(Debug, Serialize)]
pub struct LoanSummary {
    #[serde(flatten)]
    pub loan: LoanRecord,
    #[serde(with = "rust_decimal::serde::str")]
    pub scheduled_payment: Decimal,
    pub available_payments: Vec<LoanPaymentRecord>,
}

#[derive(Debug, Deserialize)]
pub struct LinkLoanPaymentsRequest {
    pub loan_id: String,
    pub journal_entry_ids: Vec<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

pub(super) fn payment_event(
    ws: &BooksWorkspace,
    actor_id: &str,
    payment: &LoanPaymentRecord,
) -> ErpResult<EventEnvelope> {
    Ok(EventEnvelope::new(
        ws.company().clone(),
        None,
        actor_id,
        BOOKS_WRITER_ID,
        "books_loan",
        &payment.loan_id,
        "books.loan_payment_recorded",
        serde_json::to_value(payment)?,
    )
    .with_occurred_at(date_to_utc(payment.date)))
}

enum Activity {
    Payment(LoanPaymentRecord),
    Draw(LoanDrawRecord),
}

#[derive(Default)]
struct LoanBook {
    loans: BTreeMap<String, LoanRecord>,
    payments: Vec<LoanPaymentRecord>,
    draws: Vec<LoanDrawRecord>,
    reversed: HashSet<String>,
}

impl LoanBook {
    // A December check can be linked after January's payment. Rebuild every running
    // balance in posting order, including rows that follow a reversal or a late link.
    fn read(ws: &BooksWorkspace, links: Vec<LoanPaymentRecord>) -> ErpResult<Self> {
        Self::read_through(ws, links, None)
    }

    fn read_through(
        ws: &BooksWorkspace,
        links: Vec<LoanPaymentRecord>,
        through: Option<NaiveDate>,
    ) -> ErpResult<Self> {
        let mut book = Self {
            reversed: load_reversed_journal_ids_through(ws, through)?,
            ..Default::default()
        };
        let mut events = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_loan".to_string()),
            ..Default::default()
        })?;
        events.sort_by_key(|ev| ev.seq);
        let mut activity = Vec::new();
        for ev in events {
            match ev.event_type.as_str() {
                "books.loan_registered" => {
                    let p: LoanRegisteredPayload = serde_json::from_value(ev.payload)?;
                    book.loans.insert(p.loan_id.clone(), LoanRecord::from(p));
                }
                "books.loan_drawn" => {
                    let draw: LoanDrawRecord = serde_json::from_value(ev.payload)?;
                    if !book.reversed.contains(&draw.journal_entry_id)
                        && through.is_none_or(|cutoff| draw.date <= cutoff)
                    {
                        activity.push((draw.date, Activity::Draw(draw)));
                    }
                }
                "books.loan_payment_recorded" => {
                    let payment: LoanPaymentRecord = serde_json::from_value(ev.payload)?;
                    if !book.reversed.contains(&payment.journal_entry_id)
                        && through.is_none_or(|cutoff| payment.date <= cutoff)
                    {
                        activity.push((payment.date, Activity::Payment(payment)));
                    }
                }
                _ => {}
            }
        }
        let reviewing = links.first().map(|p| p.loan_id.clone());
        activity.extend(links.into_iter().map(|p| (p.date, Activity::Payment(p))));
        activity.sort_by_key(|(date, _)| *date);
        let ccy = ws.currency();
        for (date, item) in activity {
            let id = match &item {
                Activity::Draw(d) => &d.loan_id,
                Activity::Payment(p) => &p.loan_id,
            };
            let Some(loan) = book.loans.get_mut(id) else {
                continue;
            };
            let prev_date = loan.last_activity_date.unwrap_or(loan.origination_date);
            let is_periodic_payment = matches!(
                &item,
                Activity::Payment(p) if p.use_actual_365_interest == Some(false)
            );
            if date > prev_date
                && loan.current_principal_balance > Decimal::ZERO
                && loan.apr_percent > Decimal::ZERO
            {
                let rate = loan.apr_percent / Decimal::from(100);
                if is_periodic_payment {
                    let ppy = Decimal::from(loan.payment_frequency.periods_per_year());
                    loan.accrued_unpaid_interest +=
                        round_ccy(loan.current_principal_balance * rate / ppy, ccy);
                } else {
                    let days = (date - prev_date).num_days();
                    loan.accrued_unpaid_interest += loan.current_principal_balance
                        * rate
                        * Decimal::from(days)
                        / Decimal::from(365);
                }
            }
            loan.last_activity_date =
                Some(loan.last_activity_date.map_or(date, |last| last.max(date)));
            match item {
                Activity::Draw(mut draw) => {
                    loan.total_drawn = round_ccy(loan.total_drawn + draw.amount, ccy);
                    loan.current_principal_balance =
                        round_ccy(loan.current_principal_balance + draw.amount, ccy);
                    draw.resulting_principal_balance = loan.current_principal_balance;
                    book.draws.push(draw);
                }
                Activity::Payment(mut payment) => {
                    if reviewing.as_ref() == Some(&loan.loan_id)
                        && payment.principal_amount > loan.current_principal_balance
                    {
                        return Err(ErpError::Validation(format!(
                            "These payments exceed the principal owed on {date}. Review the selected payments."
                        )));
                    }
                    loan.total_principal_paid =
                        round_ccy(loan.total_principal_paid + payment.principal_amount, ccy);
                    loan.total_interest_paid =
                        round_ccy(loan.total_interest_paid + payment.interest_amount, ccy);
                    loan.accrued_unpaid_interest = (loan.accrued_unpaid_interest
                        - payment.interest_amount)
                        .max(Decimal::ZERO);
                    loan.current_principal_balance = round_ccy(
                        loan.current_principal_balance - payment.principal_amount,
                        ccy,
                    )
                    .max(Decimal::ZERO);
                    payment.remaining_principal_balance = loan.current_principal_balance;
                    book.payments.push(payment);
                }
            }
        }
        for loan in book.loans.values_mut() {
            if loan.loan_kind == LoanKind::TermLoan && loan.current_principal_balance.is_zero() {
                loan.status = "paid_off".to_owned();
            }
        }
        Ok(book)
    }
}

pub fn list_loans(ws: &BooksWorkspace) -> ErpResult<Vec<LoanRecord>> {
    Ok(LoanBook::read(ws, vec![])?.loans.into_values().collect())
}

pub fn list_loan_draws(
    ws: &BooksWorkspace,
    loan_id: Option<&str>,
    tax_year: Option<i32>,
) -> ErpResult<Vec<LoanDrawRecord>> {
    Ok(LoanBook::read(ws, vec![])?
        .draws
        .into_iter()
        .filter(|d| {
            loan_id.is_none_or(|id| id == d.loan_id)
                && tax_year.is_none_or(|year| year == d.date.year())
        })
        .collect())
}

pub fn list_loan_draws_as_of(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
) -> ErpResult<Vec<LoanDrawRecord>> {
    Ok(LoanBook::read_through(ws, vec![], Some(as_of))?.draws)
}

pub fn list_loan_payments(
    ws: &BooksWorkspace,
    loan_id: Option<&str>,
    tax_year: Option<i32>,
) -> ErpResult<Vec<LoanPaymentRecord>> {
    let mut payments: Vec<_> = LoanBook::read(ws, vec![])?
        .payments
        .into_iter()
        .filter(|p| {
            loan_id.is_none_or(|id| id == p.loan_id)
                && tax_year.is_none_or(|year| year == p.date.year())
        })
        .collect();
    fill_clearances(ws, &mut payments)?;
    Ok(payments)
}

pub fn list_loan_payments_as_of(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
) -> ErpResult<Vec<LoanPaymentRecord>> {
    let mut payments = LoanBook::read_through(ws, vec![], Some(as_of))?.payments;
    fill_clearances(ws, &mut payments)?;
    Ok(payments)
}

fn fill_clearances(ws: &BooksWorkspace, payments: &mut [LoanPaymentRecord]) -> ErpResult<()> {
    let mut clearances = BTreeMap::new();
    for payment in payments {
        if let Some(source) = &mut payment.checkbook {
            let bank = &payment.pay_from_account;
            if !clearances.contains_key(bank) {
                clearances.insert(bank.clone(), account_clearances(ws, bank)?);
            }
            source.cleared_on = clearances[bank].get(&payment.journal_entry_id).copied();
        }
    }
    Ok(())
}

fn checkbook_payment(
    entry: &JournalEntry,
    loan: &LoanRecord,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    names: &JournalHumanizer,
    ccy: Currency,
) -> Option<LoanPaymentRecord> {
    if entry.posting_date < loan.origination_date || entry.reverses_entry_id.is_some() {
        return None;
    }
    let mut principal = Decimal::ZERO;
    let mut interest = Decimal::ZERO;
    let mut interest_account = None;
    let mut paid = None;
    for line in &entry.lines {
        if line.currency != ccy
            || line
                .dimensions
                .as_ref()
                .is_some_and(|tags| tags.custom.contains_key("loan_id"))
        {
            return None;
        }
        if line.account == loan.liability_account && line.debit > Decimal::ZERO {
            principal += line.debit;
        } else {
            match catalog.get(&line.account)?.role {
                AccountRole::Bank if line.credit > Decimal::ZERO && paid.is_none() => {
                    paid = Some(line)
                }
                AccountRole::LoanInterest | AccountRole::MortgageInterest
                    if line.debit > Decimal::ZERO =>
                {
                    if interest_account
                        .as_ref()
                        .is_some_and(|code| code != &line.account)
                    {
                        return None;
                    }
                    interest_account = Some(line.account.clone());
                    interest += line.debit;
                }
                _ => return None,
            }
        }
    }
    let paid = paid?;
    if principal <= Decimal::ZERO
        || principal > loan.current_principal_balance
        || paid.credit != principal + interest
    {
        return None;
    }
    let (_, description, payee) = names.humanize(entry);
    let payee = payee?;
    if !payee.trim().eq_ignore_ascii_case(loan.lender_name.trim()) {
        return None;
    }
    let reference = check_number_from_reference(&entry.reference)
        .map(|number| format!("Check {number}"))
        .unwrap_or_else(|| entry.reference.clone());
    Some(LoanPaymentRecord {
        payment_id: format!("checkbook:{}", entry.id),
        loan_id: loan.loan_id.clone(),
        date: entry.posting_date,
        total_payment: paid.credit,
        principal_amount: principal,
        interest_amount: interest,
        liability_account: loan.liability_account.clone(),
        pay_from_account: paid.account.clone(),
        journal_entry_id: entry.id.clone(),
        remaining_principal_balance: loan.current_principal_balance - principal,
        memo: description,
        checkbook: Some(CheckbookSource {
            payee,
            reference,
            interest_account,
            cleared_on: None,
        }),
        use_actual_365_interest: None,
    })
}

pub fn loan_summaries(ws: &BooksWorkspace) -> ErpResult<Vec<LoanSummary>> {
    loan_summaries_through(ws, None)
}

pub fn loan_summaries_as_of(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<Vec<LoanSummary>> {
    loan_summaries_through(ws, Some(as_of))
}

fn loan_summaries_through(
    ws: &BooksWorkspace,
    through: Option<NaiveDate>,
) -> ErpResult<Vec<LoanSummary>> {
    let book = LoanBook::read_through(ws, vec![], through)?;
    if book.loans.is_empty() {
        return Ok(vec![]);
    }
    let names = JournalHumanizer::load(ws);
    let catalog = load_accounts_catalog(ws)?;
    let mut used = book.reversed;
    used.extend(book.payments.into_iter().map(|p| p.journal_entry_id));
    let mut journals = build_finance_engine(ws)?.load_journal_entries(ws.store(), ws.company())?;
    journals.retain(|entry| {
        !used.contains(&entry.id) && through.is_none_or(|cutoff| entry.posting_date <= cutoff)
    });
    journals.sort_by(|a, b| a.posting_date.cmp(&b.posting_date).then(a.id.cmp(&b.id)));
    let mut summaries = Vec::new();
    for loan in book.loans.into_values() {
        let scheduled_payment = if loan.current_principal_balance.is_zero() {
            Decimal::ZERO
        } else if loan.loan_kind == LoanKind::OperatingLoc {
            round_ccy(
                loan.current_principal_balance * loan.apr_percent
                    / Decimal::from(100 * loan.payment_frequency.periods_per_year()),
                ws.currency(),
            )
        } else {
            scheduled_rows(&loan, 1)?
                .first()
                .map(|r| r.scheduled_payment)
                .unwrap_or_default()
        };
        let mut available_payments: Vec<_> = journals
            .iter()
            .filter_map(|entry| checkbook_payment(entry, &loan, &catalog, &names, ws.currency()))
            .collect();
        fill_clearances(ws, &mut available_payments)?;
        summaries.push(LoanSummary {
            loan,
            scheduled_payment,
            available_payments,
        });
    }
    Ok(summaries)
}

pub fn link_loan_payments(
    ws: &BooksWorkspace,
    request: LinkLoanPaymentsRequest,
) -> ErpResult<Vec<LoanPaymentRecord>> {
    let actor = request
        .sign_off
        .require_confirmed(ws.company(), "books.loans.link_payments")?;
    let id = request.loan_id.trim();
    let selected: BTreeSet<_> = request
        .journal_entry_ids
        .iter()
        .map(String::as_str)
        .collect();
    if selected.is_empty() || selected.len() != request.journal_entry_ids.len() {
        return Err(ErpError::Validation("Choose each payment once.".into()));
    }
    let version = ws
        .store()
        .query(&EventFilter {
            aggregate_type: Some("books_loan".into()),
            aggregate_id: Some(id.into()),
            ..Default::default()
        })?
        .len() as u64;
    let already: Vec<_> = list_loan_payments(ws, Some(id), None)?
        .into_iter()
        .filter(|p| p.checkbook.is_some() && selected.contains(p.journal_entry_id.as_str()))
        .collect();
    if already.len() == selected.len() {
        return Ok(already);
    }
    let summary = loan_summaries(ws)?
        .into_iter()
        .find(|s| s.loan.loan_id == id)
        .ok_or_else(|| ErpError::NotFound(format!("Loan {id} not found.")))?;
    let links: Vec<_> = summary
        .available_payments
        .into_iter()
        .filter(|p| selected.contains(p.journal_entry_id.as_str()))
        .collect();
    if links.len() != selected.len() {
        return Err(ErpError::Validation(
            "A selected payment is unavailable or already linked. Review this loan again.".into(),
        ));
    }
    let book = LoanBook::read(ws, links)?;
    let payments: Vec<_> = book
        .payments
        .into_iter()
        .filter(|p| p.loan_id == id && selected.contains(p.journal_entry_id.as_str()))
        .collect();
    if payments.len() != selected.len() {
        return Err(ErpError::Validation(
            "The checkbook changed. Review the payments again.".into(),
        ));
    }
    let mut events = Vec::new();
    let mut expected = vec![("books_loan", id, version)];
    let sources: Vec<_> = payments
        .iter()
        .map(|payment| format!("{}:{}", ws.company().as_str(), payment.journal_entry_id))
        .collect();
    for (payment, source) in payments.iter().zip(&sources) {
        expected.push(("books_loan_source", source, 0));
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_loan_source",
            source,
            "books.loan_payment_linked",
            serde_json::json!({"loan_id":id, "payment_id":payment.payment_id}),
        ));
        events.push(payment_event(ws, &actor.id, payment)?);
    }
    ws.store().append_expected_all(&expected, &events)?;
    sync_loan_to_master(ws, &book.loans[id]);
    Ok(payments)
}
