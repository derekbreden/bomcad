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
    let ccy = ws.currency();
    if req.amount <= Decimal::ZERO || round_ccy(req.amount, ccy) != req.amount {
        return Err(ErpError::Validation(format!(
            "Enter a positive amount in {ccy}."
        )));
    }
    let staged = InMemoryEventStore::fork_from(ws.store())?;
    let start = staged.latest_seq()?;
    let report = list_customer_invoices(ws, NaiveDate::MAX)?;
    let find = |id: &str| report.invoices.iter().find(|i| i.invoice_id == id.trim());
    let memo = find(&req.credit_id)
        .filter(|m| m.grand_total < Decimal::ZERO)
        .ok_or_else(|| ErpError::Validation("Choose an existing credit memo.".into()))?;
    let bill = find(&req.invoice_id)
        .filter(|i| i.grand_total > Decimal::ZERO)
        .ok_or_else(|| ErpError::Validation("Choose an existing invoice.".into()))?;
    if memo.customer_id.is_empty()
        || memo.customer_id != bill.customer_id
        || memo.customer_name != bill.customer_name
    {
        return Err(ErpError::Validation(format!(
            "Choose an invoice for {}.",
            memo.customer_name
        )));
    }
    if -memo.open_amount != req.available || bill.open_amount != req.balance_due {
        return Err(changed());
    }
    if req.amount > req.available || req.amount > req.balance_due {
        return Err(ErpError::Validation(format!(
            "Apply up to {} {ccy} to invoice {}.",
            req.available.min(req.balance_due),
            bill.invoice_id
        )));
    }
    let earliest = memo.date.max(bill.date);
    if req.date < earliest {
        return Err(ErpError::Validation(format!(
            "Choose {earliest} or a later date."
        )));
    }
    let application = build_finance_engine(ws)?.apply_credit_note(
        &staged,
        &actor,
        SubledgerKind::Ar,
        ws.company(),
        &memo.invoice_id,
        &bill.invoice_id,
        req.amount,
        req.date,
    )?;
    let result = serde_json::json!({
        "credit_id": memo.invoice_id,
        "invoice_id": bill.invoice_id,
        "credit_remaining": (req.available - req.amount).to_string(),
        "balance_due": (req.balance_due - req.amount).to_string(),
        "application": application,
    });
    // Finance posts against the invoice. Advance the memo in the same write so two
    // tills applying it to different invoices cannot both spend the same balance.
    let used = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_invoice",
        &memo.invoice_id,
        "books.credit_used",
        result.clone(),
    )
    .with_occurred_at(date_to_utc(req.date));
    post_credit(ws, &staged, start, used, None).map_err(|err| match err {
        ErpError::ConcurrencyConflict { .. } => changed(),
        other => other,
    })?;
    Ok(result)
}
