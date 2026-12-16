mod apply;
mod receipt;
pub use receipt::ReceiptReturn;
pub(crate) use apply::apply_customer_credit;
pub(super) use apply::{open_credit, stage_credit};

use super::*;
use crate::accounts::{BooksAccount, account_input, prepare_account};
use bomcad_erp_core::{Actor, EventId, InMemoryEventStore};
use bomcad_finance::FinanceEngine;
use bomcad_master::ItemRecord;
use bomcad_platform_db::TenantDb;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
pub(super) struct IssuedCredit {
    request_hash: String,
    pub invoice: BooksInvoice,
}

pub fn record_customer_credit(
    ws: &BooksWorkspace,
    req: impl Into<RecordCustomerCreditV3Request>,
) -> ErpResult<BooksInvoice> {
    record_customer_credit_v3(ws, req.into())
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
pub fn record_customer_credit_v3(
    ws: &BooksWorkspace,
    mut req: RecordCustomerCreditV3Request,
) -> ErpResult<BooksInvoice> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.invoices.credit")?;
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
    }
    let request_hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&input)?));
    if let Some(existing) = prior_issue(ws, credit_id, &request_hash)? {
        return Ok(existing);
    }

    let staged = InMemoryEventStore::fork_from(ws.store())?;
    let start = staged.latest_seq()?;
    let receipt_stock = if let Some(id) = req.source_receipt_id.clone() {
        Some(receipt::return_to_receipt(ws, &staged, &actor, &mut req, id.trim())?)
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
    let warranty = match nonempty(&req.warranty_expense_account) {
        Some(code) => require_active_account(&catalog, code)?.code,
        None => resolve_account_by_role(
            ws,
            AccountRole::WarrantyRma,
            small_biz_accounts::WARRANTY_RMA_EXPENSE,
        )?,
    };
    let mut new_account = None;
    if is_exchange
        || req.scrap_returned_unit
        || req.replacement_part_id.is_some()
        || req
            .rma_restock
            .as_ref()
            .is_some_and(|r| r.destination == "scrap")
    {
        if catalog.contains_key(&warranty) {
            require_active_account(&catalog, warranty.as_str())?;
        } else {
            let (account, event) = prepare_account(
                ws,
                CreateAccountV2Request {
                    code: warranty.as_str().into(),
                    name: "Warranty & RMA Expense".into(),
                    account_type: AccountType::Expense,
                    role: AccountRole::WarrantyRma,
                    parent_code: None,
                    tax_line_hint: Some("Schedule C / Form 1120 Warranty & RMA Expense".into()),
                    sign_off: req.sign_off.clone(),
                },
            )?;
            staged.append(&[event])?;
            new_account = Some(account);
        }
    }

    let engine = build_finance_engine(ws)?;
    let posting = CreditPosting {
        ws,
        actor: &actor,
        store: &staged,
        engine: &engine,
        req: &req,
        warranty,
    };
    let mut primary_je_id = String::new();
    let mut description = req.description.clone();
    let mut returned_part = String::new();
    let mut units = Decimal::ONE;
    if let Some(returned) = &req.rma_restock {
        returned_part = returned.part_id.trim().into();
        units = returned.quantity;
        let name = posting.restock(returned, original.as_ref(), receipt_stock.as_ref())?;
        primary_je_id = format!("RMA-{credit_id}");
        if description.is_empty() {
            description = name;
        } else if !names_item(&description, &name) {
            description.push_str(" · ");
            description.push_str(&name);
        }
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
        part_id: returned_part,
        description: description.clone(),
        quantity: units,
        unit_price: receipt_stock.as_ref().map_or_else(|| sub / units, |r| r.unit_price),
        is_service: req.rma_restock.is_none(),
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
        shipment_id: None,
        estimate_id: None,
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
    let record = IssuedCredit {
        request_hash,
        invoice,
    };
    let saved = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_invoice",
        credit_id,
        "books.credit_recorded",
        serde_json::to_value(&record)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    let result = post_credit(ws, &staged, start, saved, new_account.as_ref());
    match result {
        Ok(_) => Ok(record.invoice),
        Err(ErpError::ConcurrencyConflict { .. }) => {
            prior_issue(ws, credit_id, &record.request_hash)?.ok_or_else(|| {
                ErpError::Validation(
                    "The invoice or stock changed. Review the return and try again.".into(),
                )
            })
        }
        Err(err) => Err(err),
    }
}

fn post_credit(
    ws: &BooksWorkspace,
    staged: &InMemoryEventStore,
    start: u64,
    saved: EventEnvelope,
    new_account: Option<&BooksAccount>,
) -> ErpResult<()> {
    let mut batch = staged.query(&EventFilter {
        since_seq: Some(start),
        ..Default::default()
    })?;
    batch.push(saved);
    let mut expected = BTreeMap::new();
    for event in &batch {
        let key = (event.aggregate_type.as_str(), event.aggregate_id.as_str());
        if expected.contains_key(&key) {
            continue;
        }
        let version = if event.event_type == "books.credit_recorded" {
            0
        } else {
            staged
                .query(&EventFilter {
                    aggregate_type: Some(key.0.into()),
                    aggregate_id: Some(key.1.into()),
                    ..Default::default()
                })?
                .iter()
                .take_while(|e| e.seq <= Some(start))
                .count() as u64
        };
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
    req: &'a RecordCustomerCreditV3Request,
    warranty: AccountCode,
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

    fn restock(
        &self,
        rma: &RmaRestockInput,
        original: Option<&BooksInvoice>,
        receipt: Option<&receipt::ReturnStock>,
    ) -> ErpResult<String> {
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
        let part = PartId::new(rma.part_id.trim());
        if part.as_str().is_empty() || rma.quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Choose the returned item and enter a positive quantity.".into(),
            ));
        }
        let destination = rma.destination.trim().to_ascii_lowercase();
        let scrap = req.scrap_returned_unit || destination == "scrap";
        let bucket = match destination.as_str() {
            "quarantine" | "1340" | "qa" | "qa_hold" | "scrap" => StockBucket::Quarantine,
            "fg" | "1320" | "unrestricted" | "" => {
                if req.is_warranty_exchange || scrap {
                    StockBucket::Quarantine
                } else {
                    StockBucket::Unrestricted
                }
            }
            _ => {
                return Err(ErpError::Validation(
                    "Choose a destination for the returned item.".into(),
                ));
            }
        };
        let ledger = StockLedger::project(store, ws.company())?;
        let serial = nonempty(&rma.serial_no).map(SerialNo::new);
        if let Some(sn) = &serial {
            if rma.quantity != Decimal::ONE {
                return Err(ErpError::Validation(
                    "Return one item at a time when entering a serial number.".into(),
                ));
            }
            if ledger.active_serial_position(sn).is_some() {
                return Err(ErpError::Validation(format!(
                    "Serial {sn} is already in stock."
                )));
            }
        }
        let lot = nonempty(&rma.lot_id).map(LotId::new);
        let mut shelves = ledger.positions().filter(|p| {
            p.key.part_id == part
                && p.key.bucket == StockBucket::Unrestricted
                && lot
                    .as_ref()
                    .is_none_or(|l| p.key.lot_id.as_ref() == Some(l))
                && req.return_location.as_ref().is_none_or(|l| {
                    p.key.plant == l.plant && p.key.storage_location == l.storage_location
                })
        });
        let shelf = shelves.next();
        if let Some(pos) = shelf
            && shelves.any(|other| {
                pos.key.plant != other.key.plant
                    || pos.key.storage_location != other.key.storage_location
            })
        {
            return Err(ErpError::Validation(format!(
                "Choose which stock location receives {part}."
            )));
        }
        let (plant, location) = if let Some(r) = receipt {
            (r.plant.clone(), r.item.storage_location.clone())
        } else if let Some(pos) = shelf {
            (pos.key.plant.clone(), pos.key.storage_location.clone())
        } else if let Some(loc) = &req.return_location {
            return Err(ErpError::Validation(format!(
                "Check the selected location for {part} at {}.",
                loc.plant
            )));
        } else {
            (
                PlantId::new(DEFAULT_PLANT),
                StorageLocation::new(DEFAULT_STORAGE_LOCATION),
            )
        };
        let (class, unit, method) = if let Some(r) = receipt {
            (r.item.inventory_class, r.item.unit, r.item.valuation_method)
        } else if let Some(s) = shelf {
            (s.inventory_class, s.base_unit, s.valuation_method)
        } else {
            (InventoryClass::FinishedGoods, Unit::Ea, ValuationMethod::Fifo)
        };
        let stock_key = StockKey::new(
            ws.company().clone(),
            plant.clone(),
            location,
            part.clone(),
            bucket,
            lot,
            serial,
        );
        let item = if let Some(db) = ws.tenant_db() {
            db.with_reader(|conn| MasterStore::get::<ItemRecord>(conn, part.as_str()))?
                .filter(|item| &item.data.company == ws.company())
                .map(|item| item.data)
        } else {
            None
        };
        if receipt.is_some()
            && (item.as_ref().is_some_and(|i| i.base_unit != unit)
                || ledger.positions().any(|p| {
                    p.key.part_id == part && !p.on_hand.is_zero() && p.base_unit != unit
                }))
        {
            return Err(ErpError::Validation(format!(
                "Check the stock unit for {part}. The receipt uses {unit}."
            )));
        }
        let shipment =
            nonempty(&rma.shipment_id).or_else(|| original.and_then(|i| i.shipment_id.as_deref()));
        let cost = if let Some(cost) = rma.unit_cost {
            cost
        } else if let Some(sid) = shipment {
            let ship = list_shipments(ws)?
                .into_iter()
                .find(|s| {
                    s.shipment_id == sid
                        && s.finished_part == part
                        && s.date <= req.date
                        && s.units_shipped > Decimal::ZERO
                        && nonempty(&rma.serial_no)
                            .is_none_or(|sn| s.serials.iter().any(|s| s == sn))
                })
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "Check the shipment for {part} or enter its unit cost."
                    ))
                })?;
            UnitCost::from_total_and_qty(ship.total_cogs, ship.units_shipped, ccy)?.amount()
        } else {
            return Err(ErpError::Validation(format!(
                "Enter the cost of one {part} to put it back in stock."
            )));
        };
        let unit_cost = UnitCost::new(cost, ccy).amount();
        let value = receipt.map_or_else(|| round_ccy(rma.quantity * unit_cost, ccy), |r| r.value);
        if value < Decimal::ZERO || (value.is_zero() && receipt.is_none()) {
            return Err(ErpError::Validation(format!(
                "Enter a positive unit cost for {part}."
            )));
        }
        let inventory = stock_key.bucket.inventory_account(class);
        let offset = if req.is_warranty_exchange {
            self.warranty.clone()
        } else {
            AccountCode::from(accounts::COGS)
        };
        let occurred = date_to_utc(req.date);
        let layer = format!("RMA:{id}:{}", EventId::now());
        for write_off in [false, true].into_iter().take(if scrap { 2 } else { 1 }) {
            let (prefix, event, movement, code, debit, credit, sign) = if write_off {
                (
                    "RMA-SCRAP",
                    "stock.rma_scrapped",
                    MovementType::Scrap,
                    "551",
                    &self.warranty,
                    &inventory,
                    -Decimal::ONE,
                )
            } else {
                (
                    "RMA",
                    "stock.rma_restocked",
                    MovementType::CycleCountAdjustment,
                    "651",
                    &inventory,
                    &offset,
                    Decimal::ONE,
                )
            };
            let reference = format!("{prefix}:{id}");
            let reason = if write_off {
                format!("Write off returned {part} · {id}")
            } else {
                format!("Return {part} · {id}")
            };
            let mut stock = EventEnvelope::new(
                ws.company().clone(),
                Some(plant.clone()),
                &actor.id,
                BOOKS_WRITER_ID,
                "stock",
                part.as_str(),
                event,
                serde_json::Value::Null,
            )
            .with_occurred_at(occurred);
            stock.causation_id = receipt.map(|r| r.item.stock_event_id);
            let journal = JournalEntry {
                id: format!("{prefix}-{id}"),
                company: ws.company().clone(),
                posting_date: req.date,
                document_date: req.date,
                period: FiscalPeriod::from_date(req.date),
                reference: reference.clone(),
                source_event_id: Some(stock.id),
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(debit.clone(), value, ccy, reason.clone())
                        .with_part(Some(part.clone()), stock_key.lot_id.clone()),
                    JournalLine::credit(credit.clone(), value, ccy, reason.clone())
                        .with_part(Some(part.clone()), stock_key.lot_id.clone()),
                ],
                posted_by: actor.id.clone(),
            };
            let (_, journal_event) = engine.prepare_journal(store, actor, journal)?;
            stock.payload = serde_json::to_value(StockEventPayload {
                movement_type: movement,
                sap_code: code.into(),
                part_id: part.clone(),
                posting_date: req.date,
                reference,
                base_unit: unit,
                base_qty: rma.quantity,
                tx_qty: Qty::new(rma.quantity, unit),
                currency: ccy,
                valuation_method: method,
                inventory_class: class,
                total_value: value,
                variance_account: None,
                variance_amount: None,
                source_key: write_off.then(|| stock_key.clone()),
                dest_key: (!write_off).then(|| stock_key.clone()),
                lot_id: stock_key.lot_id.clone(),
                serial_no: stock_key.serial_no.clone(),
                order_id: None,
                wbs_id: None,
                partner_company: None,
                wip_delta: Decimal::ZERO,
                layer_deltas: vec![LayerDelta {
                    stock_key: stock_key.clone(),
                    layer_id: layer.clone(),
                    received_at: occurred,
                    source_event_id: stock.id,
                    unit_cost,
                    qty_delta: sign * rma.quantity,
                    value_delta: sign * value,
                    currency: ccy,
                    base_unit: unit,
                    inventory_class: class,
                    valuation_method: method,
                }],
                reservation_deltas: Vec::new(),
                reason: Some(reason),
                journal_event_id: Some(journal_event.id),
                paired_event_id: None,
            })?;
            store.append(&[stock, journal_event])?;
        }
        Ok(item.map(|i| i.name).unwrap_or_else(|| format!("Returned {part}")))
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
