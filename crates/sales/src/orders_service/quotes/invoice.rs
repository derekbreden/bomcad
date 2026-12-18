//! Service work billed straight from its quote: one invoice that links to the quote and carries
//! its customer copy, posted in the same commit that marks the quote invoiced. Made or stocked
//! goods ship from an order instead, so a quote with them is refused here.
use super::*;
use bomcad_books::{finance_service::open_books_workspace, prepare_customer_invoice};
use bomcad_master::CompanyRecord;
use std::{path::Path, sync::Arc};

#[derive(Debug, Deserialize)]
pub struct InvoiceQuoteLine {
    pub description: String,
    pub quantity: FlexDec,
    pub unit_price: FlexDec,
}

#[derive(Debug, Deserialize)]
pub struct InvoiceQuoteRequest {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    pub invoice_id: String,
    #[serde(default)]
    pub date: Option<NaiveDate>,
    #[serde(default)]
    pub due_date: Option<NaiveDate>,
    /// The work as billed, when it differs from the quote. The quote's lines otherwise.
    #[serde(default)]
    pub lines: Option<Vec<InvoiceQuoteLine>>,
    #[serde(default)]
    pub tax_amount: Option<FlexDec>,
    /// The invoice as the customer's copy keeps it, when the person reviewed it as one.
    #[serde(default)]
    pub customer_document: Option<CustomerDocument>,
}

/// What a quote line bills as: its catalog part, and whether it books to service revenue.
fn billing_kind(db: &TenantDb, quote: &QuoteEstimateRecord, line: &QuoteLineRecord) -> SalesOrdersResult<(String, bool)> {
    let goods = || {
        SalesOrdersError::Validation(format!(
            "Line {} is a made or stocked part. Create an order to ship it, then invoice the delivery.",
            line.line_no
        ))
    };
    if configuration::is_configured(line) {
        return Err(goods());
    }
    let Some(part) = line.item_id.as_ref().map(|p| p.as_str().trim()).filter(|p| !p.is_empty()) else {
        return Ok((String::new(), true));
    };
    db.with_reader(|conn| {
        if MasterStore::get::<ServiceItemRecord>(conn, part)?.is_some_and(|s| s.data.company == quote.company) {
            return Ok(Some(true));
        }
        Ok(MasterStore::get::<ItemRecord>(conn, part)?
            .filter(|s| s.data.company == quote.company)
            .map(|s| s.data.kind)
            .and_then(|kind| match kind {
                ItemKind::Service => Some(true),
                ItemKind::NonInventory => Some(false),
                _ => None,
            }))
    })?
    .map(|service| (part.to_owned(), service))
    .ok_or_else(goods)
}

pub fn invoice_quote(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    req: InvoiceQuoteRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    if caller.is_agent {
        return Err(SalesOrdersError::Forbidden("A person must post an invoice.".into()));
    }
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(
        caller.as_ledger_caller(),
        &company,
        None,
        &[Permission::PostInvoice, Permission::PostJournal],
    )?;
    let stored = lifecycle::load(db, &company, quote_id)?;
    let quote = &stored.data;
    if let Some(order) = &quote.converted_so_id {
        return Err(SalesOrdersError::Conflict(format!(
            "Quote {} became order {order}. Invoice the order's deliveries.",
            quote.id
        )));
    }
    if let Some(invoice) = quote.converted_invoice_ids.first()
        && invoice != req.invoice_id.trim()
    {
        return Err(SalesOrdersError::Conflict(format!(
            "Quote {} is already on invoice {invoice}.",
            quote.id
        )));
    }
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let statuses = history::read(db, &company)?;
    let recorded = statuses.get(&quote.id);
    let status = resolve_quote_lifecycle_status(quote, recorded.map(|h| h.status.as_str()), today);
    if quote.status == QuoteStatus::Declined || (status == "converted" && quote.converted_invoice_ids.is_empty()) {
        return Err(SalesOrdersError::Validation(format!(
            "Quote {} is closed. Revise it before invoicing.",
            quote.id
        )));
    }
    if !quote.qty_options.is_empty() || quote.lines.is_empty() {
        return Err(SalesOrdersError::Validation(
            "Create an order for the quantity the customer chose.".into(),
        ));
    }
    let kinds = quote
        .lines
        .iter()
        .map(|line| billing_kind(db, quote, line))
        .collect::<SalesOrdersResult<Vec<_>>>()?;
    let customer = db
        .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, quote.customer_id.as_str()))?
        .filter(|c| c.data.company == company)
        .ok_or_else(|| {
            SalesOrdersError::Validation(format!(
                "Choose a customer on quote {} before invoicing it.",
                quote.id
            ))
        })?
        .data;

    let billed: Vec<(String, Decimal, Decimal, Unit, String, bool)> = match &req.lines {
        None => quote
            .lines
            .iter()
            .zip(&kinds)
            .map(|(line, (part, service))| {
                (line.description.clone(), line.qty, line.unit_price, line.unit, part.clone(), *service)
            })
            .collect(),
        Some(lines) => lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let quantity = line.quantity.parse("quantity")?;
                let unit_price = line.unit_price.parse("unit_price")?;
                let quoted = quote.lines.get(index).filter(|q| q.description.trim() == line.description.trim());
                let (part, service) = quoted
                    .and_then(|_| kinds.get(index).cloned())
                    .unwrap_or((String::new(), true));
                let unit = quoted.map_or(Unit::Ea, |q| q.unit);
                Ok((line.description.trim().to_owned(), quantity, unit_price, unit, part, service))
            })
            .collect::<SalesOrdersResult<Vec<_>>>()?,
    };
    let tax = match &req.tax_amount {
        Some(amount) => amount.parse("tax_amount")?,
        None => quote.tax_amount,
    };
    let document = match req.customer_document {
        Some(document) => document,
        None => {
            let seller = match quote.customer_document.as_ref() {
                Some(copy) => copy.seller.clone(),
                None => db
                    .with_reader(|conn| MasterStore::get::<CompanyRecord>(conn, company.as_str()))?
                    .map_or_else(|| company.to_string(), |c| c.data.legal_name),
            };
            let units = match &req.lines {
                Some(_) => billed.iter().map(|line| line.3).collect(),
                None => quote.lines.iter().map(|line| line.unit).collect(),
            };
            CustomerDocument {
                seller,
                job: quote.title.clone(),
                notes: quote.notes.clone().unwrap_or_default(),
                units,
                address: quote
                    .customer_document
                    .as_ref()
                    .and_then(|copy| copy.address.clone())
                    .or_else(|| customer.billing_address.clone()),
                editable_copy: None,
            }
        }
    };

    let request = serde_json::from_value(json!({
        "invoice_id": req.invoice_id.trim(),
        "date": req.date.unwrap_or(today),
        "due_date": req.due_date,
        "customer_id": customer.id.as_str(),
        "customer_name": customer.name,
        "customer_document": document,
        "estimate_id": quote.id,
        "customer_po": recorded.and_then(|h| h.customer_po.clone()),
        "lines": billed.iter().map(|(description, quantity, unit_price, _, part, service)| json!({
            "part_id": part,
            "description": description,
            "quantity": quantity.to_string(),
            "unit_price": unit_price.to_string(),
            "is_service": service,
        })).collect::<Vec<_>>(),
        "tax_amount": tax.to_string(),
    }))
    .map_err(|e| SalesOrdersError::Validation(format!("Check the invoice details: {e}")))?;
    let ws = open_books_workspace(db, tenant_dir, &company)
        .map_err(|e| SalesOrdersError::Internal(e.to_string()))?;
    let (invoice, mut batch) = prepare_customer_invoice(&ws, caller.actor, request)?;
    if batch.is_empty() {
        if quote.converted_invoice_ids.first() == Some(&invoice.invoice_id) {
            return Ok(SalesOrdersOutcome::ok(json!({ "quote": quote, "invoice": invoice })));
        }
        return Err(SalesOrdersError::Conflict(format!(
            "Invoice {} already exists. Open it in Money In.",
            invoice.invoice_id
        )));
    }

    let mut invoiced = quote.clone();
    invoiced.status = QuoteStatus::Converted;
    invoiced.converted_invoice_ids = vec![invoice.invoice_id.clone()];
    let mut step = lifecycle::Transition::new(&quote.id, &status, "converted", &caller.actor.id, Utc::now());
    step.invoice_id = Some(invoice.invoice_id.clone());
    batch.push(step.event(&company)?);
    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &invoiced, stored.version)?;
        TenantDb::append_expected_in_tx(
            tx,
            &[
                ("books_invoice", &invoice.invoice_id, 0),
                ("ar", &invoice.invoice_id, 0),
                ("journal", &invoice.journal_entry_id, 0),
            ],
            &batch,
        )?;
        Ok(())
    })
    .map_err(|e| match e {
        ErpError::ConcurrencyConflict { .. } => SalesOrdersError::Conflict(format!(
            "Quote {} changed while it was being invoiced. Check it and try again.",
            quote.id
        )),
        other => SalesOrdersError::Erp(other),
    })?;

    let event = json!({
        "kind": "quote.invoiced",
        "company": company.as_str(),
        "quote_id": quote.id,
        "invoice_id": invoice.invoice_id,
        "actor": caller.actor.id,
    });
    Ok(SalesOrdersOutcome::with_event(
        json!({ "quote": invoiced, "invoice": invoice }),
        event,
    ))
}
