mod apply;
mod receipt;
pub use receipt::ReceiptReturn;
pub(crate) use apply::apply_customer_credit;
pub(super) use apply::{open_credit, stage_credit};
pub(in crate::builds_sales) use receipt::ReturnStock;

use super::returns::{Shelving, warranty_account};
use super::*;
use crate::accounts::{BooksAccount, account_input};
use bomcad_erp_core::InMemoryEventStore;
use bomcad_finance::FinanceEngine;
use bomcad_platform_db::TenantDb;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
pub(super) struct IssuedCredit {
    request_hash: String,
    pub invoice: BooksInvoice,
}

/// Goods a return authorization in Sales already put back in stock. A credit for them links to
/// the authorization and names them, and shelves nothing again.
#[derive(Debug, Clone)]
pub struct AuthorizedReturn {
    pub rma_id: String,
    /// The item returned, when the authorization's goods are one item.
    pub part_id: Option<String>,
    pub quantity: Decimal,
}

/// Records a customer credit memo, refund, return or no-charge exchange, signed off by the person
/// recording it.
pub fn record_customer_credit(
    ws: &BooksWorkspace,
    req: RecordCustomerCreditRequest,
) -> ErpResult<BooksInvoice> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.credit")?;
    issue(ws, &actor, req, None, |_| Ok(None))
}

/// Credits the goods a return authorization received. `record` writes the authorization's own
/// account of the credit, and both are committed together or not at all.
pub fn credit_authorized_return(
    ws: &BooksWorkspace,
    actor: &Actor,
    req: RecordCustomerCreditRequest,
    returned: &AuthorizedReturn,
    record: impl FnOnce(&BooksInvoice) -> ErpResult<EventEnvelope>,
) -> ErpResult<BooksInvoice> {
    if req.rma_restock.is_some()
        || req.source_receipt_id.is_some()
        || req.is_warranty_exchange
        || req.scrap_returned_unit
        || req.replacement_part_id.is_some()
    {
        return Err(ErpError::Validation(format!(
            "Return {} is already back in stock. Credit it without restocking or exchanging it.",
            returned.rma_id
        )));
    }
    issue(ws, actor, req, Some(returned), |invoice| record(invoice).map(Some))
}

fn nonempty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn names_item(description: &str, name: &str) -> bool {
    let text = description.to_lowercase();
    let item = name.to_lowercase();
    text.match_indices(&item).any(|(start, _)| {
        !text[..start].ends_with(char::is_alphanumeric)
            && !text[start + item.len()..].starts_with(char::is_alphanumeric)
    })
}

fn prior_issue(
    ws: &BooksWorkspace,
    credit_id: &str,
    request_hash: &str,
) -> ErpResult<Option<BooksInvoice>> {
    let existing = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_invoice".into()),
        aggregate_id: Some(credit_id.into()),
        limit: Some(1),
        ..Default::default()
    })?;
    if let Some(event) = existing.into_iter().next() {
        if event.event_type == "books.credit_recorded" {
            let saved: IssuedCredit = serde_json::from_value(event.payload)?;
            if saved.request_hash == request_hash {
                return Ok(Some(saved.invoice));
            }
        }
        return Err(ErpError::Validation(format!(
            "{credit_id} already exists. Review it in Money In before issuing another credit."
        )));
    }
    Ok(None)
}

/// A return can settle an invoice, move stock, and ship a replacement. Each step sees
/// the preceding entries, but no one can see the return until every step succeeds.
fn issue(
    ws: &BooksWorkspace,
    actor: &Actor,
    mut req: RecordCustomerCreditRequest,
    returned: Option<&AuthorizedReturn>,
    record: impl FnOnce(&BooksInvoice) -> ErpResult<Option<EventEnvelope>>,
) -> ErpResult<BooksInvoice> {
    req.credit_id = req.credit_id.trim().into();
    req.customer_id = req.customer_id.trim().into();
    req.customer_name = req.customer_name.trim().into();
    req.description = req.description.trim().into();
    req.apply_to_invoice_id = nonempty(&req.apply_to_invoice_id).map(str::to_owned);
    req.refund_from_account = nonempty(&req.refund_from_account).map(str::to_owned);
    req.replacement_part_id = nonempty(&req.replacement_part_id).map(str::to_owned);
    if req.source_receipt_line.is_some() && req.source_receipt_id.is_none() {
        return Err(ErpError::Validation("Choose the paid receipt for this return.".into()));
    }
    let credit_id = req.credit_id.as_str();
    let ccy = ws.currency();
    let sub = round_ccy(req.amount, ccy);
    let tax = round_ccy(req.tax_amount.unwrap_or_default(), ccy);
    let grand = sub + tax;
    let is_exchange = req.is_warranty_exchange;
    if credit_id.is_empty() || req.customer_id.is_empty() || req.customer_name.is_empty() {
        return Err(ErpError::Validation(
            "Enter a credit number and customer.".into(),
        ));
    }
    if sub < Decimal::ZERO || tax < Decimal::ZERO || (grand.is_zero() && !is_exchange) {
        return Err(ErpError::Validation(
            "Enter a positive credit and a nonnegative tax amount.".into(),
        ));
    }
    if req.apply_to_invoice_id.is_some() && req.refund_from_account.is_some() {
        return Err(ErpError::Validation(
            "Choose either an invoice credit or a refund.".into(),
        ));
    }
    if is_exchange && (!grand.is_zero() || req.refund_from_account.is_some()) {
        return Err(ErpError::Validation(
            "A warranty exchange has no customer charge or refund.".into(),
        ));
    }
    if is_exchange && req.rma_restock.is_none() && req.replacement_part_id.is_none() {
        return Err(ErpError::Validation(
            "Choose a returned item or a replacement.".into(),
        ));
    }
    if req.replacement_part_id.is_none() && req.replacement_quantity.is_some() {
        return Err(ErpError::Validation("Choose the replacement item.".into()));
    }
    if req.scrap_returned_unit && req.rma_restock.is_none() {
        return Err(ErpError::Validation(
            "Choose the returned item to write off.".into(),
        ));
    }

    req.amount = sub.normalize();
    req.tax_amount = Some(tax.normalize());
    if let Some(rma) = &mut req.rma_restock {
        rma.quantity = rma.quantity.normalize();
        rma.unit_cost = rma.unit_cost.map(|cost| cost.normalize());
    }
    let mut input = serde_json::to_value(&req)?;
    if let Some(fields) = input.as_object_mut() {
        fields.remove("sign_off");
        if let Some(rma) = returned {
            fields.insert("rma_id".into(), rma.rma_id.clone().into());
        }
    }
    let request_hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&input)?));
    if let Some(existing) = prior_issue(ws, credit_id, &request_hash)? {
        return Ok(existing);
    }

    let staged = InMemoryEventStore::fork_from(ws.store())?;
    let start = staged.latest_seq()?;
    let receipt_stock = if let Some(id) = req.source_receipt_id.clone() {
        Some(receipt::return_to_receipt(ws, &staged, actor, &mut req, id.trim())?)
    } else {
        None
    };
    let credit_id = req.credit_id.as_str();
    let original = if let Some(id) = &req.apply_to_invoice_id {
        let invoice = list_customer_invoices(ws, NaiveDate::MAX)?
            .invoices
            .into_iter()
            .find(|i| i.invoice_id == *id && i.grand_total > Decimal::ZERO)
            .ok_or_else(|| {
                ErpError::Validation(format!("Choose an existing invoice. {id} was not found."))
            })?;
        if invoice.customer_id != req.customer_id || invoice.customer_name != req.customer_name {
            return Err(ErpError::Validation(format!(
                "Choose an invoice for {}.",
                req.customer_name
            )));
        }
        if req.date < invoice.date {
            return Err(ErpError::Validation(format!(
                "Choose a date on or after {} for invoice {id}.",
                invoice.date
            )));
        }
        if grand > invoice.open_amount {
            return Err(ErpError::Validation(format!(
                "The balance on invoice {id} is {} {ccy}. Reduce the credit or choose a refund.",
                invoice.open_amount
            )));
        }
        Some(invoice)
    } else {
        None
    };
    let catalog = load_accounts_catalog(ws)?;
    let revenue = match nonempty(&req.revenue_account) {
        Some(code) => require_active_account(&catalog, code)?.code,
        None => original
            .as_ref()
            .map(|i| i.revenue_account.clone())
            .unwrap_or_else(|| AccountCode::from(accounts::PRODUCT_REVENUE)),
    };
    let refund = nonempty(&req.refund_from_account)
        .map(|code| require_active_account(&catalog, code))
        .transpose()?;
    if refund
        .as_ref()
        .is_some_and(|a| !a.role.is_settlement_like())
    {
        return Err(ErpError::Validation(
            "Choose the bank or payment account for the refund.".into(),
        ));
    }
    let writes_off = is_exchange
        || req.scrap_returned_unit
        || req.replacement_part_id.is_some()
        || req
            .rma_restock
            .as_ref()
            .is_some_and(|r| r.destination == "scrap");
    let (warranty, new_account) = warranty_account(
        ws,
        &staged,
        actor,
        nonempty(&req.warranty_expense_account),
        writes_off,
    )?;

    let engine = build_finance_engine(ws)?;
    let posting = CreditPosting {
        ws,
        actor,
        store: &staged,
        engine: &engine,
        req: &req,
        warranty: &warranty,
    };
    let mut primary_je_id = String::new();
    let mut description = req.description.clone();
    let mut returned_part = String::new();
    let mut units = Decimal::ONE;
    if let Some(item) = &req.rma_restock {
        returned_part = item.part_id.trim().into();
        units = item.quantity;
        let shelving = Shelving {
            ws,
            actor,
            store: &staged,
            engine: &engine,
            warranty: &warranty,
            date: req.date,
        };
        let shelved = shelving.shelve(
            credit_id,
            credit_id,
            item,
            req.return_location.as_ref(),
            receipt_stock.as_ref(),
            is_exchange,
            req.scrap_returned_unit,
        )?;
        primary_je_id = format!("RMA-{credit_id}");
        if description.is_empty() {
            description = shelved.name;
        } else if !names_item(&description, &shelved.name) {
            description.push_str(" · ");
            description.push_str(&shelved.name);
        }
    }
    if let Some(rma) = returned
        && let Some(part) = &rma.part_id
    {
        returned_part = part.clone();
        units = rma.quantity;
    }
    if let Some(part) = &req.replacement_part_id {
        let replacement_journal = posting.replace(part)?;
        if primary_je_id.is_empty() {
            primary_je_id = replacement_journal;
        }
        if !description.is_empty() {
            description.push_str(" · ");
        }
        description.push_str(&format!(
            "Replacement {part} × {}",
            req.replacement_quantity.unwrap_or(Decimal::ONE)
        ));
    }
    if description.is_empty() {
        description = match &original {
            Some(inv) => format!("Adjustment to invoice {}", inv.invoice_id),
            None => "Customer credit".into(),
        };
    }
    let lines = vec![InvoiceLineInput {
        is_service: returned_part.is_empty(),
        part_id: returned_part,
        description: description.clone(),
        quantity: units,
        unit_price: receipt_stock.as_ref().map_or_else(|| sub / units, |r| r.unit_price),
    }];
    if grand > Decimal::ZERO {
        primary_je_id = posting.issue(
            &description,
            original.as_ref(),
            revenue.clone(),
            refund,
            sub,
            tax,
        )?;
    }
    let status = if is_exchange {
        "warranty_exchange"
    } else if req.apply_to_invoice_id.is_some() {
        "applied"
    } else if req.refund_from_account.is_some() {
        "refunded"
    } else {
        "credit_open"
    };
    let invoice = BooksInvoice {
        counter_sale: None,
        returned_unit: receipt_stock.map(|stock| stock.item.unit),
        invoice_id: credit_id.into(),
        date: req.date,
        due_date: req.date,
        customer_id: req.customer_id.clone(),
        customer_name: req.customer_name.clone(),
        customer_document: None,
        estimate_id: None,
        rma_id: returned.map(|rma| rma.rma_id.clone()),
        revenue_account: revenue,
        lines,
        subtotal: -sub,
        tax_amount: -tax,
        tax_note: String::new(),
        grand_total: -grand,
        open_amount: if status == "credit_open" {
            -grand
        } else {
            Decimal::ZERO
        },
        status: status.into(),
        days_past_due: 0,
        aging_bucket: AgingBucket::Current,
        journal_entry_id: primary_je_id,
        payment_link_url: None,
        customer_po: None,
        line_details: Vec::new(),
        gross_revenue: -sub,
        total_deductions: Decimal::ZERO,
        ship_to_street: None,
        ship_to_city: None,
        ship_to_state: None,
        ship_to_postal_code: None,
        ship_to_country: None,
        marketplace_facilitator: false,
        amount_paid: Decimal::ZERO,
        amount_credited: Decimal::ZERO,
        activity: Vec::new(),
        deposit_credit_applied: Decimal::ZERO,
    };
    let saved = IssuedCredit {
        request_hash,
        invoice,
    };
    let mut batch = vec![
        EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_invoice",
            credit_id,
            "books.credit_recorded",
            serde_json::to_value(&saved)?,
        )
        .with_occurred_at(date_to_utc(req.date)),
    ];
    batch.extend(record(&saved.invoice)?);
    match commit_staged(ws, &staged, start, batch, new_account.as_ref()) {
        Ok(()) => Ok(saved.invoice),
        Err(ErpError::ConcurrencyConflict { .. }) => {
            prior_issue(ws, credit_id, &saved.request_hash)?.ok_or_else(|| {
                ErpError::Validation(
                    "The invoice or stock changed. Review the return and try again.".into(),
                )
            })
        }
        Err(err) => Err(err),
    }
}

/// Commits everything staged on `staged` since `start`, then `extra`, in one write that fails if
/// any record it touches changed after staging began. A new account joins the same write.
pub(in crate::builds_sales) fn commit_staged(
    ws: &BooksWorkspace,
    staged: &InMemoryEventStore,
    start: u64,
    extra: Vec<EventEnvelope>,
    new_account: Option<&BooksAccount>,
) -> ErpResult<()> {
    let mut batch = staged.query(&EventFilter {
        since_seq: Some(start),
        ..Default::default()
    })?;
    batch.extend(extra);
    let mut expected = BTreeMap::new();
    for event in &batch {
        let key = (event.aggregate_type.as_str(), event.aggregate_id.as_str());
        if expected.contains_key(&key) {
            continue;
        }
        let version = staged
            .query(&EventFilter {
                aggregate_type: Some(key.0.into()),
                aggregate_id: Some(key.1.into()),
                ..Default::default()
            })?
            .iter()
            .take_while(|e| e.seq <= Some(start))
            .count() as u64;
        expected.insert(key, version);
    }
    let versions = expected
        .into_iter()
        .map(|((k, id), v)| (k, id, v))
        .collect::<Vec<_>>();
    if let (Some(db), Some(account)) = (ws.tenant_db(), new_account) {
        db.with_writer_tx(|tx| {
            TenantDb::append_expected_in_tx(tx, &versions, &batch)?;
            MasterStore::upsert_account(tx, &account_input(ws, account))?;
            Ok(())
        })
    } else {
        ws.store().append_expected_all(&versions, &batch).map(|_| ())
    }
}

struct CreditPosting<'a> {
    ws: &'a BooksWorkspace,
    actor: &'a Actor,
    store: &'a dyn EventStore,
    engine: &'a FinanceEngine,
    req: &'a RecordCustomerCreditRequest,
    warranty: &'a AccountCode,
}

impl CreditPosting<'_> {
    fn issue(
        &self,
        desc: &str,
        target_inv_record: Option<&BooksInvoice>,
        resolved_rev_acct: AccountCode,
        refund: Option<BooksAccount>,
        sub: Decimal,
        tax: Decimal,
    ) -> ErpResult<String> {
        let Self {
            ws,
            actor,
            store,
            engine,
            req,
            ..
        } = *self;
        let ccy = ws.currency();
        let credit_id = req.credit_id.as_str();
        let grand = sub + tax;
        let credit_inv = TaxInvoice {
            invoice_id: credit_id.to_string(),
            company: ws.company().clone(),
            series: "CRN".to_string(),
            folio: credit_id.to_string(),
            kind: InvoiceKind::CreditNote,
            issue_datetime: date_to_utc(req.date),
            due_date: req.date,
            currency: ccy,
            fx_rate_to_functional: Decimal::ONE,
            seller: company_party_info(ws),
            buyer: PartyTaxInfo {
                legal_name: req.customer_name.trim().to_string(),
                tax_id: req.customer_id.trim().to_string(),
                country_iso2: "US".to_string(),
                postal_code: String::new(),
                state: String::new(),
                city: String::new(),
                street: String::new(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            payment_terms: "Credit".to_string(),
            payment_method: "AR".to_string(),
            payment_form: "credit".to_string(),
            buyer_reference: None,
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new(""),
                description: desc.to_string(),
                quantity: Decimal::ONE,
                unit: Unit::Ea,
                unit_price: sub,
                line_total: sub,
                commodity_code: None,
                tax_category: "TAXABLE".to_string(),
                tax_rate: Decimal::ZERO,
                tax_amount: tax,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: sub,
            tax_total: tax,
            withholding_total: Decimal::ZERO,
            grand_total: grand,
            reference_po: None,
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };

        let multi_rev_dist: Option<Vec<SubledgerDistributionLine>> =
            if req.revenue_account.is_none()
                && let Some(orig_inv) = target_inv_record
                && !orig_inv.line_details.is_empty()
            {
                let mut by_acct: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
                for l in &orig_inv.line_details {
                    let lt = round_ccy(l.quantity * l.unit_price, ccy);
                    if lt > Decimal::ZERO {
                        let code = match l
                            .revenue_account
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            Some(c) => AccountCode::from(c),
                            None if l.is_service => {
                                AccountCode::from(small_biz_accounts::SERVICE_REVENUE)
                            }
                            None => orig_inv.revenue_account.clone(),
                        };
                        *by_acct.entry(code).or_insert(Decimal::ZERO) += lt;
                    }
                }
                if by_acct.len() > 1 {
                    let total_rev: Decimal = by_acct.values().copied().sum();
                    if total_rev > Decimal::ZERO {
                        let entries: Vec<(AccountCode, Decimal)> = by_acct.into_iter().collect();
                        let mut used = Decimal::ZERO;
                        let last = entries.len() - 1;
                        let mut dist = Vec::with_capacity(entries.len());
                        for (idx, (acct, orig_amt)) in entries.into_iter().enumerate() {
                            let share = if idx == last {
                                sub - used
                            } else {
                                round_ccy(sub * orig_amt / total_rev, ccy)
                            };
                            used += share;
                            if share > Decimal::ZERO {
                                dist.push(SubledgerDistributionLine {
                                    account: acct,
                                    is_debit: false,
                                    amount: share,
                                    memo: desc.to_string(),
                                    dimensions: None,
                                    part_id: None,
                                    lot_id: None,
                                });
                            }
                        }
                        if !dist.is_empty() { Some(dist) } else { None }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
        let posted = if let Some(dist) = multi_rev_dist {
            engine.post_ar_invoice_with_lines(store, actor, &credit_inv, ccy, dist)?
        } else {
            engine.post_ar_invoice(
                store,
                actor,
                &credit_inv,
                ccy,
                Some(resolved_rev_acct.clone()),
            )?
        };
        if let Some(ref target_inv) = req.apply_to_invoice_id {
            engine.apply_credit_note(
                store,
                actor,
                SubledgerKind::Ar,
                ws.company(),
                credit_id,
                target_inv.trim(),
                grand,
                req.date,
            )?;
        } else if let Some(account) = refund {
            engine.post_ar_credit_refund(
                store,
                actor,
                &ArCreditRefundRequest {
                    refund_id: format!("REF-{credit_id}"),
                    company: ws.company().clone(),
                    credit_note_id: credit_id.to_string(),
                    refund_date: req.date,
                    amount: grand,
                    currency: ccy,
                    cash_account: Some(account.code),
                    reference: format!("Cash refund for {credit_id}"),
                },
            )?;
        }
        Ok(posted.journal.entry.id)
    }

    fn replace(&self, replacement: &str) -> ErpResult<String> {
        let Self {
            ws,
            req,
            actor,
            engine,
            store,
            ..
        } = *self;
        let id = &req.credit_id;
        let ccy = ws.currency();
        let quantity = req.replacement_quantity.unwrap_or(Decimal::ONE);
        if quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Enter a positive replacement quantity.".into(),
            ));
        }
        let part = PartId::new(replacement);
        let ledger = StockLedger::project(store, ws.company())?;
        let lot = nonempty(&req.replacement_lot_id).map(LotId::new);
        let serial = nonempty(&req.replacement_serial_no).map(SerialNo::new);
        let mut matches = ledger.non_zero_positions().filter(|p| {
            p.key.part_id == part
                && p.key.bucket == StockBucket::Unrestricted
                && p.available() >= quantity
                && p.key.serial_no == serial
                && lot
                    .as_ref()
                    .is_none_or(|l| p.key.lot_id.as_ref() == Some(l))
        });
        let position = matches.next().ok_or_else(|| ErpError::Validation(format!(
            "There isn’t enough {part} available for this replacement. Check the quantity and serial number.")))?;
        if matches.next().is_some() {
            return Err(ErpError::Validation(format!(
                "Choose the lot or serial number for the replacement {part}."
            )));
        }
        let policy = LedgerPolicy::new(ccy)
            .with_writer(BOOKS_WRITER_ID)
            .with_part(PartValuationConfig::new(
                part.clone(),
                position.base_unit,
                position.valuation_method,
                position.inventory_class,
                ccy,
            ));
        let mut delivery = MovementRequest::sales_delivery(
            ws.company().clone(),
            position.key.plant.clone(),
            position.key.storage_location.clone(),
            part.clone(),
            Qty::new(quantity, position.base_unit),
            req.date,
            format!("RMA-REPL:{id}"),
        );
        delivery.lot_id = position.key.lot_id.clone();
        delivery.serial_no = serial;
        let result = LedgerService::post_movement(store, actor, &policy, delivery)?;
        let cost = round_ccy(result.total_value.amount, ccy);
        let journal_id = format!("RMA-REPL-{id}");
        if cost > Decimal::ZERO {
            engine.post_journal(
                store,
                actor,
                JournalEntry {
                    id: journal_id.clone(),
                    company: ws.company().clone(),
                    posting_date: req.date,
                    document_date: req.date,
                    period: FiscalPeriod::from_date(req.date),
                    reference: format!("RMA-REPL:{id}"),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            self.warranty.clone(),
                            cost,
                            ccy,
                            format!("Warranty replacement {part} · {id}"),
                        )
                        .with_part(Some(part.clone()), None),
                        JournalLine::credit(
                            accounts::COGS,
                            cost,
                            ccy,
                            format!("Replacement cost · {id}"),
                        )
                        .with_part(Some(part), None),
                    ],
                    posted_by: actor.id.clone(),
                },
            )?;
        }
        Ok(journal_id)
    }
}
