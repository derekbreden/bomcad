//! A quote written as the customer's copy of an estimate: the copy's checks, the same estimate
//! arriving again with more revisions, and an invoice that billed it before it arrived.
use super::*;
use bomcad_erp_core::Currency;
use bomcad_master::StoredEntity;

/// Checks the customer's copy and keeps its job, notes and units in step with the quote. A copy
/// from the no-account tool numbers the quote's revision. The copy charges one tax amount on the
/// whole job, so each line is taxable exactly when that amount is above zero.
pub(super) fn fit(quote: &mut QuoteEstimateRecord, currency: Currency) -> SalesOrdersResult<()> {
    if quote.customer_document.is_none() {
        return Ok(());
    }
    let taxed = !quote.tax_amount.is_zero();
    for line in &mut quote.lines {
        line.taxable = taxed;
    }
    let Some(document) = quote.customer_document.as_mut() else {
        return Ok(());
    };
    if !quote.qty_options.is_empty() {
        return Err(SalesOrdersError::Validation(
            "Write the estimate's work and materials as lines.".into(),
        ));
    }
    document.job = quote.title.clone();
    document.notes = quote.notes.clone().unwrap_or_default();
    document.units = quote.lines.iter().map(|line| line.unit).collect();
    document.validate("estimate", &quote.id, currency, quote.lines.len())?;
    if let Some(count) = document.revision_count() {
        quote.revision = count;
    }
    Ok(())
}

/// The estimate arriving again under its number: the same copy returns the quote as saved, a copy
/// that adds revisions revises it, and anything else is refused.
pub(super) fn arrive_again(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    stored: StoredEntity<QuoteEstimateRecord>,
    incoming: QuoteEstimateRecord,
    today: NaiveDate,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let id = incoming.id.clone();
    let (Some(prior), Some(next)) = (&stored.data.customer_document, &incoming.customer_document)
    else {
        return Err(SalesOrdersError::Conflict(format!("Quote {id} already exists.")));
    };
    if stored.data.company != incoming.company {
        return Err(SalesOrdersError::Conflict(format!("Quote {id} already exists.")));
    }
    if prior == next && stored.data.customer_id == incoming.customer_id {
        return Ok(SalesOrdersOutcome::ok(json!({ "quote": stored.data })));
    }
    if stored.data.converted_so_id.is_some() || !stored.data.converted_invoice_ids.is_empty() {
        return Err(SalesOrdersError::Validation(format!(
            "Estimate {id} is already on an order or invoice."
        )));
    }
    if stored.data.customer_id != incoming.customer_id || !next.follows(prior) {
        return Err(SalesOrdersError::Validation(format!(
            "Estimate {id} already exists with different details. Reopen it to see the latest copy."
        )));
    }
    let statuses = history::read(db, &stored.data.company)?;
    let status = resolve_quote_lifecycle_status(
        &stored.data,
        statuses.get(&id).map(|h| h.status.as_str()),
        today,
    );
    if status == "accepted" {
        return Err(SalesOrdersError::Validation(format!(
            "Estimate {id} was accepted. Invoice it or create its order."
        )));
    }
    let saved = lifecycle::save_revision(db, caller.actor, &stored, incoming, None, None)?;
    Ok(SalesOrdersOutcome::ok(json!({ "quote": saved })))
}

/// An invoice brought in before its estimate bills it already: the estimate arrives invoiced, and
/// only under the invoice's customer.
pub(super) fn billed_before(
    db: &TenantDb,
    quote: &mut QuoteEstimateRecord,
) -> SalesOrdersResult<Option<String>> {
    if quote.customer_document.is_none() {
        return Ok(None);
    }
    let invoices = db.query(&EventFilter {
        company: Some(quote.company.clone()),
        aggregate_type: Some("books_invoice".into()),
        event_type: Some("books.invoice_recorded".into()),
        ..Default::default()
    })?;
    let Some(invoice) = invoices
        .iter()
        .find(|event| event.payload["estimate_id"].as_str() == Some(quote.id.as_str()))
    else {
        return Ok(None);
    };
    let invoice_id = invoice.payload["invoice_id"]
        .as_str()
        .unwrap_or(&invoice.aggregate_id)
        .to_owned();
    if invoice.payload["customer_id"].as_str() != Some(quote.customer_id.as_str()) {
        return Err(SalesOrdersError::Validation(format!(
            "Use the customer on invoice {invoice_id} to save this estimate."
        )));
    }
    quote.status = QuoteStatus::Converted;
    quote.converted_invoice_ids = vec![invoice_id.clone()];
    Ok(Some(invoice_id))
}
