use super::*;

#[derive(Deserialize)]
pub(crate) struct ApplyCustomerCredit {
    credit_id: String,
    invoice_id: String,
    date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    amount: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    available: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    balance_due: Decimal,
    sign_off: ActionSignOff,
}

fn changed() -> ErpError {
    ErpError::Validation(
        "The credit or invoice balance changed. Check the latest amounts before applying credit."
            .into(),
    )
}

pub(crate) fn apply_customer_credit(
    ws: &BooksWorkspace,
    req: ApplyCustomerCredit,
) -> ErpResult<serde_json::Value> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.apply_credit")?;
    let staged = InMemoryEventStore::fork_from(ws.store())?;
    let start = staged.latest_seq()?;
    let report = list_customer_invoices(ws, NaiveDate::MAX)?;
    let memo = open_credit(&report.invoices, req.credit_id.trim(), req.available)?;
    let bill = report
        .invoices
        .iter()
        .find(|i| i.invoice_id == req.invoice_id.trim() && i.grand_total > Decimal::ZERO)
        .ok_or_else(|| ErpError::Validation("Choose an existing invoice.".into()))?;
    if bill.open_amount != req.balance_due {
        return Err(changed());
    }
    let used = stage_credit(ws, &staged, &actor, memo, bill, req.amount, req.date)?;
    let result = used.payload.clone();
    commit_staged(ws, &staged, start, vec![used], None).map_err(|err| match err {
        ErpError::ConcurrencyConflict { .. } => changed(),
        other => other,
    })?;
    Ok(result)
}

pub(in crate::builds_sales) fn open_credit<'a>(
    invoices: &'a [BooksInvoice],
    id: &str,
    available: Decimal,
) -> ErpResult<&'a BooksInvoice> {
    let memo = invoices
        .iter()
        .find(|m| m.invoice_id == id && m.grand_total < Decimal::ZERO)
        .ok_or_else(|| ErpError::Validation("Choose a credit memo in this company.".into()))?;
    if memo.status != "credit_open" || -memo.open_amount != available {
        return Err(changed());
    }
    Ok(memo)
}

pub(in crate::builds_sales) fn stage_credit(
    ws: &BooksWorkspace,
    staged: &InMemoryEventStore,
    actor: &Actor,
    memo: &BooksInvoice,
    bill: &BooksInvoice,
    amount: Decimal,
    date: NaiveDate,
) -> ErpResult<EventEnvelope> {
    let ccy = ws.currency();
    if amount <= Decimal::ZERO || round_ccy(amount, ccy) != amount {
        return Err(ErpError::Validation(format!(
            "Enter a positive amount in {ccy}."
        )));
    }
    if memo.customer_id.is_empty()
        || memo.customer_id != bill.customer_id
        || memo.customer_name != bill.customer_name
    {
        return Err(ErpError::Validation(format!(
            "Choose an invoice for {}.",
            memo.customer_name
        )));
    }
    let available = -memo.open_amount;
    let limit = available.min(bill.open_amount);
    if amount > limit {
        return Err(ErpError::Validation(format!(
            "Apply up to {limit} {ccy} to invoice {}.",
            bill.invoice_id
        )));
    }
    let earliest = memo.date.max(bill.date);
    if date < earliest {
        return Err(ErpError::Validation(format!(
            "Choose {earliest} or a later date."
        )));
    }
    let application = build_finance_engine(ws)?.apply_credit_note(
        staged,
        actor,
        SubledgerKind::Ar,
        ws.company(),
        &memo.invoice_id,
        &bill.invoice_id,
        amount,
        date,
    )?;
    let result = serde_json::json!({
        "credit_id": memo.invoice_id,
        "invoice_id": bill.invoice_id,
        "credit_remaining": (available - amount).to_string(),
        "balance_due": (bill.open_amount - amount).to_string(),
        "application": application,
    });
    // Finance posts against the invoice. Advance the memo in the same write so two
    // tills applying it to different invoices cannot both spend the same balance.
    Ok(EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_invoice",
        &memo.invoice_id,
        "books.credit_used",
        result,
    )
    .with_occurred_at(date_to_utc(date)))
}
