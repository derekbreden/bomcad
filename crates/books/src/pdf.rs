//! White-label invoice PDF renderer for `bomcad-books`, printed from the invoice record.
//!
//! Uses the workspace's [`CompanyBranding`], the customer's PO and the payment terms the invoice
//! dates imply, part revision / heat lot from a linked shipment, remit-to instructions, opt-in
//! barcodes (`show_barcode: false` by default), and payment links gated by
//! [`is_live_payment_url`].

use bomcad_docs_pdf::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PartyAddress, PdfDocument,
    QtyBreakTier, QuoteKind, QuoteLineItem, QuotePdfDoc, QuotePricing, TableColumn, TableRow,
    format_amount, format_unit_price, render_quote_pdf,
};
use bomcad_erp_core::{CompanyBranding, ErpError, ErpResult, EventFilter, EventStore, Qty, Unit};
use bomcad_finance::ReceivableAction;
use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::builds_sales::{
    BooksInvoice, BooksShipment, CustomerDocument, EstimateMode, InvoiceLineInput, InvoiceLineV2,
    list_customer_invoices, list_estimates, list_shipments,
};
use crate::crm_service::{list_route_visits, list_service_customers, service_location};
use crate::types::round_ccy;
use crate::vault::BooksWorkspace;
use bomcad_master::{CustomerRecord, ListQuery, MasterStore, PostalAddress};

/// Returns `true` ONLY for genuine public HTTPS live payment URLs.
///
/// Rejects local/sandbox/test URLs such as `checkout.sandbox.local`, `localhost`, `127.0.0.1`,
/// `*.local`, `*.test`, `*.example`, `sandbox.*`, `plink_test_*`, `cs_test_*`, and non-HTTPS schemes.
pub fn is_live_payment_url(url: &str) -> bool {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    // Strip optional `:port` (rejecting IPv6 bracket literals like `[::1]`).
    if authority.starts_with('[') {
        return false;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();

    if host.is_empty() || !host.contains('.') {
        return false;
    }
    if matches!(
        host.as_str(),
        "localhost" | "127.0.0.1" | "0.0.0.0" | "example.com" | "example.org" | "example.net"
    ) {
        return false;
    }
    if host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with(".test")
        || host.ends_with(".invalid")
        || host.ends_with(".example")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
    {
        return false;
    }
    if host
        .split('.')
        .any(|label| label == "sandbox" || label == "localhost" || label == "staging")
    {
        return false;
    }
    // Reject IPv4 literals (e.g. 10.0.0.1, 192.168.x.x).
    if host.split('.').all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit())) {
        return false;
    }

    let lower_full = trimmed.to_ascii_lowercase();
    if lower_full.contains("plink_test_")
        || lower_full.contains("cs_test_")
        || lower_full.contains("test_sandbox")
    {
        return false;
    }

    true
}

/// Builds white-label [`CompanyBranding`] from the private vault's metadata (and any saved
/// `books.branding_updated` / `company.branding_updated` event in the event store).
pub fn company_branding_from_workspace(ws: &BooksWorkspace) -> CompanyBranding {
    let m = ws.meta();
    let mut branding = CompanyBranding {
        legal_name: m.legal_name.clone(),
        street: m.street.clone().unwrap_or_default(),
        city: m.city.clone().unwrap_or_default(),
        state: m.state.clone().unwrap_or_default(),
        postal_code: m.postal_code.clone().unwrap_or_default(),
        country_iso2: m.country_iso2.clone(),
        phone: String::new(),
        email: String::new(),
        website: String::new(),
        tax_id: m.tax_id.clone().unwrap_or_default(),
        remit_to_note: String::new(),
        logo_png_base64: None,
        show_barcode: false,
    };

    // Apply latest persisted branding override event if present in the vault store.
    if let Ok(mut events) = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_branding".to_string()),
        ..Default::default()
    }) {
        events.sort_by_key(|ev| ev.seq);
        if let Some(last) = events.last()
            && let Ok(saved) = serde_json::from_value::<CompanyBranding>(last.payload.clone())
        {
            if !saved.legal_name.trim().is_empty() {
                branding.legal_name = saved.legal_name;
            }
            if !saved.street.trim().is_empty() {
                branding.street = saved.street;
            }
            if !saved.city.trim().is_empty() {
                branding.city = saved.city;
            }
            if !saved.state.trim().is_empty() {
                branding.state = saved.state;
            }
            if !saved.postal_code.trim().is_empty() {
                branding.postal_code = saved.postal_code;
            }
            if !saved.country_iso2.trim().is_empty() {
                branding.country_iso2 = saved.country_iso2;
            }
            if !saved.phone.trim().is_empty() {
                branding.phone = saved.phone;
            }
            if !saved.email.trim().is_empty() {
                branding.email = saved.email;
            }
            if !saved.website.trim().is_empty() {
                branding.website = saved.website;
            }
            if !saved.tax_id.trim().is_empty() {
                branding.tax_id = saved.tax_id;
            }
            if !saved.remit_to_note.trim().is_empty() {
                branding.remit_to_note = saved.remit_to_note;
            }
            branding.logo_png_base64 = saved.logo_png_base64.or(branding.logo_png_base64);
            branding.show_barcode = saved.show_barcode;
        }
    }

    branding
}

/// Print the current balance. A future-dated invoice can be previewed as of issue.
pub fn render_domestic_invoice_pdf(ws: &BooksWorkspace, invoice_id: &str) -> ErpResult<Vec<u8>> {
    render_invoice_pdf(ws, invoice_id, None, false).map(|(_, bytes)| bytes)
}

/// Renders the invoice as the record holds it on `as_of` (today when `None`).
pub(crate) fn render_invoice_pdf(
    ws: &BooksWorkspace,
    invoice_id: &str,
    as_of: Option<NaiveDate>,
    gift: bool,
) -> ErpResult<(String, Vec<u8>)> {
    let inv = match as_of {
        Some(day) => invoice_at(ws, invoice_id, day)?
            .ok_or_else(|| ErpError::NotFound(format!("invoice '{invoice_id}' not found on {day}")))?,
        None => {
            let today = chrono::Local::now().date_naive();
            match invoice_at(ws, invoice_id, today)? {
                Some(inv) => inv,
                None => {
                    let future = invoice_at(ws, invoice_id, NaiveDate::MAX)?
                        .ok_or_else(|| {
                            ErpError::NotFound(format!("invoice '{invoice_id}' not found"))
                        })?;
                    invoice_at(ws, invoice_id, future.date)?.ok_or_else(|| {
                        ErpError::NotFound(format!("invoice '{invoice_id}' missing at issue"))
                    })?
                }
            }
        }
    };
    if inv.counter_sale.is_some() && inv.status == "paid" {
        let kind = if gift { "gift-receipt" } else { "receipt" };
        return Ok((format!("{kind}-{invoice_id}.pdf"), render_receipt(ws, &inv, gift)?));
    }
    if gift {
        return Err(ErpError::Validation("Choose a paid counter sale for a gift receipt.".into()));
    }
    Ok((format!("invoice-{invoice_id}.pdf"), render_invoice(ws, inv)?))
}

fn receipt_quantity(qty: Qty) -> String {
    match qty.unit {
        Unit::Ea => qty.value.normalize().to_string(),
        Unit::Pair | Unit::Set | Unit::Pack | Unit::Roll if qty.value != Decimal::ONE => {
            format!("{qty}s")
        }
        _ => qty.to_string(),
    }
}

fn render_receipt(ws: &BooksWorkspace, invoice: &BooksInvoice, gift: bool) -> ErpResult<Vec<u8>> {
    let sale = invoice.counter_sale.as_ref()
        .filter(|sale| !invoice.lines.is_empty() && sale.items().len() == invoice.lines.len())
        .ok_or_else(|| ErpError::Validation("Check the items on this receipt.".into()))?;
    let branding = company_branding_from_workspace(ws);
    let kind = if gift { "Gift receipt" } else { "Receipt" };
    let number = &invoice.invoice_id;
    let seller = &branding.legal_name;
    let meta = DocumentMeta::from_branding(
        format!("{seller} · {kind} {number}"),
        format!("{seller} · {kind} {number}"),
        &branding,
    );
    let mut doc = PdfDocument::new(PageSize::Letter, meta);
    doc.draw_header_banner(
        &kind.to_uppercase(),
        number,
        &invoice.date.format("%B %-d, %Y").to_string(),
        &[("PAID", BadgeStyle::Pass)],
        Some(number),
    )
    .map_err(|e| ErpError::Storage(e.to_string()))?;

    let mut columns = vec![
        TableColumn::new("Item", 104.0, Align::Left),
        TableColumn::new("Description", if gift { 336.0 } else { 192.0 }, Align::Left),
        TableColumn::new("Quantity", 88.0, Align::Right),
    ];
    let ccy = ws.currency();
    if !gift {
        columns.extend([
            TableColumn::new("Unit price", 72.0, Align::Right),
            TableColumn::new("Amount", 72.0, Align::Right),
        ]);
    }
    let mut rows = Vec::with_capacity(invoice.lines.len());
    let repeated = sale.repeated_parts();
    for (index, (line, item)) in invoice.lines.iter().zip(sale.items()).enumerate() {
        let line_no = index + 1;
        let mut description = line.description.clone();
        if repeated.contains(item.part_id.as_str()) {
            description.push_str(&format!(" · Line {line_no}"));
        }
        for identifier in item.identifiers() {
            description.push('\n');
            description.push_str(&identifier);
        }
        let sold = Qty::new(line.quantity, item.unit);
        let returned = Qty::new(sale.returned_quantity(line_no), item.unit);
        if !returned.is_zero() {
            let remaining = sold.checked_sub(returned)?;
            if remaining.is_zero() {
                description.push_str("\nReturned in full");
            } else {
                description.push_str(&format!(
                    "\n{} returned · {} remaining",
                    receipt_quantity(returned), receipt_quantity(remaining)
                ));
            }
        }
        let mut cells = vec![
            CellContent::Monospace(line.part_id.clone()),
            CellContent::Text(description),
            CellContent::Monospace(receipt_quantity(sold)),
        ];
        if !gift {
            cells.extend([
                CellContent::Monospace(format_unit_price(line.unit_price, ccy)),
                CellContent::Monospace(format_amount(item.subtotal, ccy)),
            ]);
        }
        rows.push(TableRow::new(cells));
    }
    doc.draw_table(&columns, &rows);
    if !gift {
        let money = |value| format!("{} {ccy}", format_amount(value, ccy));
        let tax = format!("Sales tax ({}%)", sale.tax_rate.normalize());
        let paid = format!("Paid by {}", sale.payment.label().to_lowercase());
        let mut totals: Vec<(&str, String, bool)> = vec![
            ("Subtotal", money(invoice.subtotal), false),
            (&tax, money(invoice.tax_amount), false),
        ];
        if let Some(credit) = &sale.credit {
            totals.push(("Total paid", money(invoice.grand_total), true));
            totals.push(("Store credit used", money(credit.amount), false));
        }
        if !invoice.amount_paid.is_zero() {
            totals.push((&paid, money(invoice.amount_paid), sale.credit.is_none()));
        }
        if let Some(cash) = sale.cash_tendered {
            totals.push(("Cash received", money(cash), false));
            totals.push(("Change", money(cash - invoice.amount_paid), true));
        }
        doc.draw_totals_box(&totals);
        if let Some(pickup) = &sale.pickup {
            doc.draw_paragraph(&format!(
                "Order {} · {}",
                pickup.order_id, invoice.customer_name
            ));
        }
        if let Some(credit) = &sale.credit {
            doc.draw_paragraph(&format!(
                "Credit memo {} · {} · Balance after this sale {}",
                credit.credit_id, credit.customer_name, money(credit.available - credit.amount)
            ));
        }
    }
    let contact = build_from_lines(&branding, seller);
    if contact.len() > 1 {
        doc.draw_card(seller, &contact[1..]);
    }
    doc.finish().map_err(|e| ErpError::Storage(e.to_string()))
}

/// Prints a customer estimate as the record holds it: its lines or quantity options, its
/// estimated tax, and the customer's contact details and terms when Books has the customer on file.
pub fn render_estimate_pdf(ws: &BooksWorkspace, estimate_id: &str) -> ErpResult<(String, Vec<u8>)> {
    let est = list_estimates(ws)?
        .into_iter()
        .find(|e| e.estimate_id == estimate_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("estimate '{estimate_id}' not found")))?;
    let (party, terms_days) = customer_on_file(
        ws,
        &est.customer_id,
        &est.customer_name,
        est.customer_document.as_ref(),
    );

    let lines: Vec<InvoiceLineV2> = if est.line_details.is_empty() {
        est.lines.iter().cloned().map(Into::into).collect()
    } else {
        est.line_details.clone()
    };
    let part_code = |l: &InvoiceLineV2| Some(l.part_id.trim().to_string()).filter(|p| !p.is_empty());
    let pricing = match est.mode {
        EstimateMode::Standard => QuotePricing::LineItems {
            lines: lines
                .iter()
                .enumerate()
                .map(|(idx, l)| QuoteLineItem {
                    line_no: u32::try_from(idx + 1).unwrap_or(u32::MAX),
                    item_code: part_code(l),
                    description: l.description.clone(),
                    quantity: l.quantity,
                    unit: est.customer_document.as_ref()
                        .map_or_else(String::new, |document| document.unit(idx).to_string()),
                    unit_price: l.unit_price,
                    taxable: false,
                })
                .collect(),
            tax_rate_pct: None,
            tax_amount: est.estimated_tax,
            discount_amount: Decimal::ZERO,
        },
        EstimateMode::QtyBreaks => QuotePricing::QtyBreakMatrix {
            part_number: lines.first().and_then(part_code),
            part_description: lines.first().map(|l| l.description.clone()).unwrap_or_default(),
            revision: None,
            material_spec: None,
            finish_spec: None,
            setup_nre_amount: None,
            setup_nre_note: None,
            tiers: est
                .option_totals
                .iter()
                .map(|o| QtyBreakTier {
                    quantity: o.quantity,
                    unit_price: o.unit_price,
                    setup_nre_fee: Decimal::ZERO,
                    lead_time: None,
                    notes: Some(o.option_label.clone()).filter(|l| !l.trim().is_empty()),
                })
                .collect(),
        },
    };

    let revision = est.customer_document.as_ref().and_then(CustomerDocument::revision_number);
    let doc = QuotePdfDoc {
        kind: QuoteKind::Estimate,
        quote_number: revision.map_or_else(|| est.estimate_id.clone(), |number| {
            format!("{} · Revision {number}", est.estimate_id)
        }),
        quote_date: est.date,
        valid_until: Some(est.valid_until),
        currency: ws.currency(),
        branding: customer_document_branding(ws, est.customer_document.as_ref()),
        customer: party,
        service_or_property_address: None,
        project_title: est.customer_document.as_ref()
            .map(|document| document.job.clone()).filter(|job| !job.trim().is_empty()),
        payment_terms: terms_days.map(bomcad_docs_pdf::payment_terms_label),
        pricing,
        scope_notes: est.customer_document.as_ref()
            .map(|document| document.notes.lines().map(str::to_owned).collect())
            .unwrap_or_default(),
        terms_and_conditions: Vec::new(),
        include_acceptance_signature: true,
        page_size_a4: false,
    };
    let filename = match &est.customer_document {
        Some(document) => {
            let customer: String = est.customer_name.chars().take(64).collect();
            let job: String = document.job.chars().take(64).collect();
            let version = revision.map_or_else(String::new, |number| format!("-revision-{number}"));
            [customer, job, est.estimate_id + &version].into_iter()
                .filter(|text| !text.is_empty()).collect::<Vec<_>>().join("-")
        }
        None => format!("estimate-{}", est.estimate_id),
    };
    let bytes = render_quote_pdf(&doc).map_err(|e| ErpError::Storage(format!("estimate PDF error: {e}")))?;
    Ok((filename, bytes))
}

fn customer_document_branding(ws: &BooksWorkspace, document: Option<&CustomerDocument>) -> CompanyBranding {
    let branding = company_branding_from_workspace(ws);
    match document {
        Some(document) if !document.seller.trim().eq_ignore_ascii_case(branding.legal_name.trim()) => {
            CompanyBranding::minimal(document.seller.trim())
        }
        _ => branding,
    }
}

/// The customer as the documents they receive address them: the name on the record, the billing
/// address (else the shipping address) from the customer book or else the address the customer
/// copy was written to, their email and phone, and their payment terms in days when any are
/// recorded.
fn customer_on_file(
    ws: &BooksWorkspace,
    customer_id: &str,
    customer_name: &str,
    document: Option<&CustomerDocument>,
) -> (PartyAddress, Option<u16>) {
    let id = customer_id.trim();
    let name = customer_name.trim();
    let record: Option<CustomerRecord> = ws.tenant_db().and_then(|db| {
        db.with_reader(|conn| {
            MasterStore::list::<CustomerRecord>(
                conn,
                &ListQuery {
                    company: Some(ws.company().as_str().to_string()),
                    limit: Some(1000),
                    ..Default::default()
                },
            )
        })
        .ok()
        .and_then(|page| {
            let customers: Vec<CustomerRecord> = page.items.into_iter().map(|s| s.data).collect();
            let by_id = customers
                .iter()
                .position(|c| c.id.as_str() == id || c.code.eq_ignore_ascii_case(id));
            let by_name = || {
                customers
                    .iter()
                    .position(|c| !name.is_empty() && c.name.trim().eq_ignore_ascii_case(name))
            };
            by_id.or_else(by_name).map(|i| customers[i].clone())
        })
    });
    let service = list_service_customers(ws)
        .unwrap_or_default()
        .into_iter()
        .find(|c| c.customer_id == id);
    let address: Option<PostalAddress> = record
        .as_ref()
        .and_then(|c| {
            c.billing_address
                .clone()
                .or_else(|| c.shipping_address.clone())
        })
        .or_else(|| service.as_ref().and_then(|c| c.billing_address.clone()))
        .or_else(|| document.and_then(|d| d.address.clone()));
    let street = address
        .as_ref()
        .map(|a| match a.street2.as_deref().map(str::trim) {
            Some(s2) if !s2.is_empty() => format!("{}, {s2}", a.street.trim()),
            _ => a.street.trim().to_string(),
        });
    let terms_days = record
        .as_ref()
        .map(|c| c.payment_terms_days)
        .or_else(|| service.as_ref().map(|c| c.payment_terms_days));
    let party = PartyAddress {
        name: name.to_string(),
        attention: None,
        street: street.unwrap_or_default(),
        city: address
            .as_ref()
            .map(|a| a.city.trim().to_string())
            .unwrap_or_default(),
        state: address
            .as_ref()
            .map(|a| a.state.trim().to_string())
            .unwrap_or_default(),
        postal_code: address
            .as_ref()
            .map(|a| a.postal_code.trim().to_string())
            .unwrap_or_default(),
        country_iso2: address
            .as_ref()
            .map(|a| a.country_iso2.trim().to_string())
            .unwrap_or_default(),
        tax_id: None,
        email: record
            .as_ref()
            .and_then(|c| c.email.clone())
            .or_else(|| service.as_ref().and_then(|c| c.email.clone())),
        phone: record
            .as_ref()
            .and_then(|c| c.phone.clone())
            .or_else(|| service.as_ref().and_then(|c| c.phone.clone())),
    };
    (party, terms_days)
}

fn invoice_at(ws: &BooksWorkspace, id: &str, date: NaiveDate) -> ErpResult<Option<BooksInvoice>> {
    Ok(list_customer_invoices(ws, date)?
        .invoices
        .into_iter()
        .find(|invoice| invoice.invoice_id == id.trim()))
}

fn render_invoice(ws: &BooksWorkspace, inv: BooksInvoice) -> ErpResult<Vec<u8>> {
    let ccy = ws.currency();
    let branding = customer_document_branding(ws, inv.customer_document.as_ref());
    let legal_name = if branding.legal_name.trim().is_empty() {
        ws.meta().legal_name.clone()
    } else {
        branding.legal_name.clone()
    };

    let page_size = PageSize::Letter;

    let exchange = inv.status == "warranty_exchange";
    let credit = inv.grand_total < Decimal::ZERO;
    let kind = if exchange { "Warranty exchange" } else if credit { "Credit memo" } else { "Invoice" };
    let money = |amount: Decimal| format!("{} {ccy}", format_amount(amount.abs(), ccy));
    let balance_label = if credit { "Credit available" } else { "Balance Due" };
    let mut meta = DocumentMeta::from_branding(
        format!("{kind} {} — {}", inv.invoice_id, legal_name),
        format!("{legal_name} · {kind} {} · {}", inv.invoice_id, inv.date),
        &branding,
    );
    meta.author = legal_name.clone();
    meta.header_eyebrow = Some(legal_name.clone());
    meta.subject = format!("{kind} {} for {}", inv.invoice_id, inv.customer_name);

    let mut doc = PdfDocument::new(page_size, meta);

    // Resolve optional linked shipment for automatic Part Revision / Heat Lot / Serial traceability.
    let linked_shipment: Option<BooksShipment> = inv.shipment_id.as_deref().and_then(|sid| {
        list_shipments(ws)
            .ok()
            .and_then(|ships| ships.into_iter().find(|s| s.shipment_id == sid))
    });

    let badge_style = match inv.status.as_str() {
        "paid" | "settled" | "credited" | "applied" | "refunded" => BadgeStyle::Pass,
        "overdue" => BadgeStyle::Fail,
        "partial" => BadgeStyle::Warn,
        _ => BadgeStyle::Teal,
    };
    let status_label = match inv.status.as_str() {
        "credit_open" => "AVAILABLE".into(),
        "warranty_exchange" => "NO CHARGE".into(),
        other => other.to_ascii_uppercase(),
    };

    let terms_label = bomcad_docs_pdf::payment_terms_label((inv.due_date - inv.date).num_days());
    let customer_po = inv
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let subtitle = if exchange || credit {
        format!("{legal_name} · {ccy}")
    } else {
        format!("{legal_name} · {terms_label} · {ccy}")
    };

    let mut badges: Vec<(&str, BadgeStyle)> = vec![(status_label.as_str(), badge_style)];
    let po_badge = customer_po.as_deref().map(|po| format!("PO# {po}"));
    if let Some(ref pb) = po_badge {
        badges.push((pb.as_str(), BadgeStyle::Neutral));
    }

    // Barcode is opt-in (`branding.show_barcode` defaults to `false`).
    doc.draw_header_banner(
        &kind.to_ascii_uppercase(),
        &inv.invoice_id,
        &subtitle,
        &badges,
        Some(&inv.invoice_id),
    )
    .map_err(|e| ErpError::Storage(format!("PDF header error: {e}")))?;

    let mut kv = if credit || exchange {
        vec![("Issued", inv.date.to_string())]
    } else {
        vec![
            ("Invoice Date", inv.date.to_string()),
            ("Due Date", inv.due_date.to_string()),
            ("Payment Terms", terms_label.clone()),
        ]
    };
    if let Some(ref po) = customer_po {
        kv.push(("Your PO", po.clone()));
    }
    if let Some(document) = &inv.customer_document && !document.job.trim().is_empty() {
        kv.push(("Job", document.job.clone()));
    }
    kv.push(("Currency", ccy.to_string()));
    if !exchange {
        kv.push((balance_label, money(inv.open_amount)));
    }
    if let Some(ref ship) = linked_shipment {
        kv.push(("Shipment", ship.shipment_id.clone()));
    }
    doc.draw_kv_strip(&kv);

    // FROM & BILL TO address blocks.
    let from_lines = build_from_lines(&branding, &legal_name);
    let bill_to_lines = customer_on_file(
        ws,
        &inv.customer_id,
        &inv.customer_name,
        inv.customer_document.as_ref(),
    )
    .0
    .display_lines();
    let recipient = if credit || exchange {
        "CUSTOMER"
    } else {
        "BILL TO"
    };
    doc.draw_two_column_cards("FROM", &from_lines, recipient, &bill_to_lines);

    if inv.lines.iter().any(|line| line.is_service) {
        let mut sites = std::collections::BTreeMap::<String, Vec<String>>::new();
        for visit in list_route_visits(ws)? {
            if visit.billed_invoice_id.as_ref() != Some(&inv.invoice_id)
                || visit.customer_id != inv.customer_id
            {
                continue;
            }
            let location = match visit.service_location {
                Some(site) => site,
                None => service_location(ws, &visit.customer_id, &visit.property_id)?,
            };
            sites
                .entry(location)
                .or_default()
                .push(format!("Job {} · {}", visit.visit_id, visit.visit_date));
        }
        for (location, visits) in sites {
            for batch in visits.chunks(24) {
                let mut lines = Vec::new();
                if !location.is_empty() {
                    lines.push(location.clone());
                }
                lines.push(batch.join("     "));
                doc.draw_card("SERVICE VISITS", &lines);
            }
        }
    }

    if let Some(ref ship) = linked_shipment {
        let mut trace = vec![
            format!("Shipment Ref: {}", ship.shipment_id),
            format!("Work Order: {}", ship.work_order_id),
            format!("Part / Rev: {} Rev {}", ship.finished_part, ship.revision),
            format!("Heat / Lot #: {}", ship.component_lot),
        ];
        if !ship.serials.is_empty() {
            trace.push(format!("Serial(s): {}", ship.serials.join(", ")));
        }
        doc.draw_card("Shipment & Traceability", &trace);
    }

    // Line items table with optional Part Revision / Heat Lot / Serial metadata.
    doc.draw_section_heading("Line Items");
    let part_of = |l: &InvoiceLineInput| -> Option<String> {
        let part = l.part_id.trim();
        (!l.is_service && !part.is_empty()).then(|| part.to_string())
    };
    let has_parts = inv.lines.iter().any(|l| part_of(l).is_some());
    let qty_width = if inv.returned_unit.is_some() || inv.customer_document.is_some() { 88.0 } else { 50.0 };
    let mut columns = Vec::new();
    if has_parts {
        columns.push(TableColumn::new("Item", 96.0, Align::Left));
    }
    columns.extend([
        TableColumn::new(
            if linked_shipment.is_some() { "Description / Rev / Lot" } else { "Description" },
            (if has_parts { 274.0 } else { 370.0 }) - qty_width,
            Align::Left,
        ),
        TableColumn::new("Qty", qty_width, Align::Right),
        TableColumn::new(if credit && inv.returned_unit.is_none() { "Unit credit" } else { "Unit price" }, 80.0, Align::Right),
        TableColumn::new("Amount", 90.0, Align::Right),
    ]);
    let rows: Vec<TableRow> = inv
        .lines
        .iter()
        .enumerate()
        .map(|(index, l)| {
            // A split return carries the receipt's price and its exact share of rounded cents.
            let line_total = if inv.returned_unit.is_some() {
                inv.subtotal.abs()
            } else {
                round_ccy(l.quantity * l.unit_price, ccy)
            };

            let mut desc = l.description.clone();
            let mut tags = Vec::new();
            if let Some(ref ship) = linked_shipment
                && !l.is_service
                && (l.part_id.trim().is_empty() || l.part_id.trim() == ship.finished_part.as_str())
            {
                if !ship.revision.trim().is_empty() {
                    tags.push(format!("Rev {}", ship.revision.trim()));
                }
                if !ship.component_lot.as_str().trim().is_empty() {
                    tags.push(format!("Heat/Lot: {}", ship.component_lot));
                }
                if !ship.serials.is_empty() {
                    tags.push(format!("S/N: {}", ship.serials.join(", ")));
                }
            }
            if !tags.is_empty() {
                desc.push('\n');
                desc.push_str(&tags.join(" · "));
            }

            let mut cells = Vec::new();
            if has_parts {
                cells.push(CellContent::Monospace(part_of(l).unwrap_or_default()));
            }
            let unit = inv.returned_unit.or_else(|| inv.customer_document.as_ref().map(|document| document.unit(index)));
            let quantity = match unit {
                Some(unit) => receipt_quantity(Qty::new(l.quantity, unit)),
                None => l.quantity.normalize().to_string(),
            };
            cells.extend([
                CellContent::Text(desc),
                CellContent::Monospace(quantity),
                CellContent::Monospace(format_unit_price(l.unit_price, ccy)),
                CellContent::Monospace(format_amount(line_total, ccy)),
            ]);
            TableRow::new(cells)
        })
        .collect();
    doc.draw_table(&columns, &rows);

    if !inv.activity.is_empty() {
        let activity: Vec<_> = inv.activity.iter().map(|entry| {
            let action = match entry.kind {
                ReceivableAction::Payment => "Payment received",
                ReceivableAction::Credit => "Credit memo",
                ReceivableAction::AppliedTo => "Applied to invoice",
                ReceivableAction::Refund => "Refund",
            };
            format!("{}   ·   {action} {}   ·   {}", entry.date, entry.reference, money(entry.amount))
        }).collect();
        doc.draw_card("Account activity", &activity);
    }

    if exchange {
        doc.draw_totals_box(&[("Customer charge", money(Decimal::ZERO), true)]);
    } else {
        let mut totals = vec![
            ("Subtotal", money(inv.subtotal), false),
            ("Sales Tax", money(inv.tax_amount), false),
            (if credit { "Credit issued" } else { "Invoice Total" }, money(inv.grand_total), true),
        ];
        if !credit {
            totals.push(("Payments received", money(inv.amount_paid), false));
            if !inv.amount_credited.is_zero() {
                totals.push(("Credits applied", money(inv.amount_credited), false));
            }
        }
        totals.push((balance_label, money(inv.open_amount), true));
        doc.draw_totals_box(&totals);
    }

    // Remit-to instructions while anything is owed, with the live payment link when there is one.
    if inv.open_amount > Decimal::ZERO {
        let mut remit_lines = vec![match branding.remit_to_note.trim() {
            "" => format!(
                "Remit payment to {legal_name} ({terms_label}). Please include invoice {} with your payment.",
                inv.invoice_id
            ),
            note => note.to_string(),
        }];
        if let Some(url) = inv.payment_link_url.as_deref()
            && is_live_payment_url(url)
        {
            remit_lines.push(format!("Pay Online: {}", url.trim()));
        }
        doc.draw_callout_box("Remit-To & Payment Instructions", &remit_lines);
    }

    let mut notes: Vec<String> = inv.customer_document.as_ref()
        .map(|document| document.notes.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    if !inv.tax_note.trim().is_empty() {
        notes.push(inv.tax_note);
    }
    if !notes.is_empty() {
        doc.draw_callout_box("Notes", &notes);
    }

    doc.finish()
        .map_err(|e| ErpError::Storage(format!("PDF render error: {e}")))
}

fn build_from_lines(branding: &CompanyBranding, legal_name: &str) -> Vec<String> {
    let mut lines = vec![legal_name.to_string()];
    if !branding.street.trim().is_empty() {
        lines.push(branding.street.trim().to_string());
    }
    let mut city_line = String::new();
    if !branding.city.trim().is_empty() {
        city_line.push_str(branding.city.trim());
    }
    if !branding.state.trim().is_empty() {
        if !city_line.is_empty() {
            city_line.push_str(", ");
        }
        city_line.push_str(branding.state.trim());
    }
    if !branding.postal_code.trim().is_empty() {
        if !city_line.is_empty() {
            city_line.push(' ');
        }
        city_line.push_str(branding.postal_code.trim());
    }
    if !city_line.is_empty() {
        lines.push(city_line);
    }
    if !branding.phone.trim().is_empty() {
        lines.push(format!("Tel: {}", branding.phone.trim()));
    }
    if !branding.email.trim().is_empty() {
        lines.push(branding.email.trim().to_string());
    }
    if !branding.website.trim().is_empty() {
        lines.push(branding.website.trim().to_string());
    }
    if !branding.tax_id.trim().is_empty() {
        lines.push(format!("Tax ID: {}", branding.tax_id.trim()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use bomcad_erp_core::Currency;
    use flate2::read::ZlibDecoder;
    use tempfile::TempDir;

    use super::*;
    use crate::builds_sales::{
        CreateEstimateV2Request, CreateInvoiceRequest, CreateInvoiceV2Request, EstimateMode,
        InvoiceLineInput, PaymentLinkRequest, create_customer_invoice, create_estimate,
        create_payment_link,
    };
    use crate::crm_service::{UpsertServiceCustomerRequest, upsert_service_customer};
    use crate::types::ActionSignOff;
    use crate::vault::CreateCompanyRequest;

    fn nd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn receipt_counts_name_the_package_and_measures_keep_their_fraction() {
        for unit in [Unit::Pack, Unit::Pair, Unit::Roll, Unit::Set] {
            assert_eq!(receipt_quantity(Qty::new(dec("1.00"), unit)), format!("1 {unit}"));
            assert_eq!(receipt_quantity(Qty::new(dec("2"), unit)), format!("2 {unit}s"));
        }
        assert_eq!(receipt_quantity(Qty::each(2)), "2");
        assert_eq!(receipt_quantity(Qty::new(dec("12.345678"), Unit::Cm)), "12.345678 cm");
    }

    fn extract_pdf_text(pdf: &[u8]) -> String {
        let mut combined = String::new();
        let mut pos = 0usize;
        while let Some(rel) = pdf[pos..].windows(6).position(|w| w == b"stream") {
            let st = pos + rel + 6;
            let data_start = if pdf.get(st) == Some(&b'\r') && pdf.get(st + 1) == Some(&b'\n') {
                st + 2
            } else if matches!(pdf.get(st), Some(b'\n' | b'\r')) {
                st + 1
            } else {
                pos = st;
                continue;
            };
            let Some(end_rel) = pdf[data_start..].windows(9).position(|w| w == b"endstream") else {
                break;
            };
            let mut chunk = &pdf[data_start..data_start + end_rel];
            if chunk.ends_with(b"\r\n") {
                chunk = &chunk[..chunk.len() - 2];
            } else if chunk.ends_with(b"\n") || chunk.ends_with(b"\r") {
                chunk = &chunk[..chunk.len() - 1];
            }
            let mut decoded = Vec::new();
            let mut decoder = ZlibDecoder::new(chunk);
            if decoder.read_to_end(&mut decoded).is_ok() {
                let s = String::from_utf8_lossy(&decoded);
                if s.contains("Tj") {
                    combined.push_str(&s);
                    combined.push('\n');
                }
            }
            pos = data_start + end_rel + 9;
        }
        combined
    }

    fn credit_workspace(tmp: &TempDir) -> BooksWorkspace {
        let company = serde_json::from_value(serde_json::json!({
            "company_code": "US01", "legal_name": "Cedar Street Cycles",
            "currency": "USD", "fiscal_year_start_month": 1, "country_iso2": "US"
        })).unwrap();
        BooksWorkspace::create_blank(tmp.path().join("shop"), company).unwrap()
    }

    #[test]
    fn invoice_prints_only_the_service_visits_billed_on_that_copy() {
        use crate::crm_service::{batch_invoice_completed_visits, complete_visit, schedule_visit};
        use serde_json::{from_value, json};
        let tmp = TempDir::new().unwrap();
        let ws = credit_workspace(&tmp);
        let owner = ActionSignOff::owner_confirmed("owner");
        upsert_service_customer(&ws, from_value(json!({
            "customer_id": "FIG-ACCOUNT", "name": "Fig Cafe", "sign_off": owner,
            "properties": [
                {"property_id": "FIRST", "label": "Uptown", "street": "310 Grove", "city": "Omaha",
                 "gate_code": "0815", "notes": "Ask for the key"},
                {"property_id": "SECOND", "label": "77 Center"}
            ]
        })).unwrap()).unwrap();
        for (day, site) in [(7, "FIRST"), (8, "SECOND"), (9, "FIRST")] {
            let visit = schedule_visit(&ws, from_value(json!({
                "source": "job", "name": "Front windows", "price": "78", "visit_date": nd(2025, 12, day),
                "customer_id": "FIG-ACCOUNT", "property_id": site, "sign_off": owner,
                "notes": "Broken latch", "crew_instructions": "Side door"
            })).unwrap()).unwrap();
            complete_visit(
                &ws,
                from_value(json!({"visit_id": visit.visit_id, "sign_off": owner})).unwrap(),
            )
            .unwrap();
        }
        let batch = batch_invoice_completed_visits(
            &ws,
            from_value(json!({
                "batch_id": "FRIDAY", "invoice_date": "2025-12-15", "sign_off": owner
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(batch.invoice_count, 2);
        let text = extract_pdf_text(
            &render_domestic_invoice_pdf(&ws, &batch.invoices[0].invoice_id).unwrap(),
        );
        for expected in [
            "Fig Cafe",
            "Uptown",
            "310 Grove, Omaha",
            "Job 101",
            "Job 103",
            "2025-12-07",
            "2025-12-09",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        for private in [
            "FIG-ACCOUNT",
            "FIRST",
            "77 Center",
            "Job 102",
            "0815",
            "Ask for",
            "Broken latch",
            "Side door",
            "ACH",
        ] {
            assert!(!text.contains(private), "{text}");
        }
    }

    fn memo(id: &str, amount: &str) -> crate::RecordCustomerCreditV3Request {
        serde_json::from_value(serde_json::json!({
            "credit_id": id, "date": "2026-06-04", "customer_id": "LEE", "customer_name": "Lee Bell",
            "amount": amount, "description": "Returned rear light, receipt 747",
            "sign_off": {"confirmed": true}
        })).unwrap()
    }

    #[test]
    fn a_return_posts_the_credit_and_item_once_even_after_a_failed_attempt() {
        use crate::record_customer_credit;
        use bomcad_ledger::StockLedger;
        let tmp = TempDir::new().unwrap();
        let ws = credit_workspace(&tmp);
        let mut request = memo("CM-747", "25");
        let count = ws.store().latest_seq().unwrap();
        request.rma_restock = Some(serde_json::from_value(serde_json::json!({
            "part_id": "RL25", "quantity": "1", "destination": "fg"
        })).unwrap());
        let err = record_customer_credit(&ws, request.clone()).unwrap_err();
        assert!(err.to_string().contains("cost of one RL25"));
        assert_eq!(ws.store().latest_seq().unwrap(), count);

        request.rma_restock.as_mut().unwrap().unit_cost = Some(dec("12"));
        let mut exchange = request.clone();
        exchange.is_warranty_exchange = true;
        exchange.amount = Decimal::ZERO;
        exchange.replacement_part_id = Some("OUT-OF-STOCK".into());
        assert!(record_customer_credit(&ws, exchange).is_err());
        assert_eq!(ws.store().latest_seq().unwrap(), count);

        record_customer_credit(&ws, request.clone()).unwrap();
        let posted = ws.store().latest_seq().unwrap();
        request.amount = dec("25.00");
        record_customer_credit(&ws, request.clone()).unwrap();
        request.amount = dec("26");
        assert!(record_customer_credit(&ws, request).unwrap_err().to_string().contains("already exists"));
        assert_eq!(ws.store().latest_seq().unwrap(), posted);
        let stock = StockLedger::project(ws.store(), ws.company()).unwrap();
        let shelf = stock.positions().find(|p| p.key.part_id.as_str() == "RL25").unwrap();
        assert_eq!((shelf.on_hand, shelf.total_value()), (dec("1"), dec("12")));
        let credit = invoice_at(&ws, "CM-747", nd(2026, 6, 4)).unwrap().unwrap();
        assert_eq!(credit.status, "credit_open");
        assert_eq!(credit.open_amount, dec("-25"));
        let text = extract_pdf_text(&render_invoice(&ws, credit).unwrap());
        for value in ["CREDIT MEMO", "Credit available", "25.00", "RL25", "receipt 747"] {
            assert!(text.contains(value), "{value}");
        }
        for value in ["CREDIT_OPEN", "-25.00", "Balance Due", "Remit payment", "Due Date"] {
            assert!(!text.contains(value), "{value}");
        }
    }

    #[test]
    fn a_refund_does_not_leave_credit_available_or_show_as_money_received() {
        let tmp = TempDir::new().unwrap();
        let ws = credit_workspace(&tmp);
        let mut request = memo("CM-REF", "25");
        request.refund_from_account = Some("1100".into());
        crate::record_customer_credit(&ws, request.clone()).unwrap();
        let count = ws.store().latest_seq().unwrap();
        crate::record_customer_credit(&ws, request).unwrap();
        assert_eq!(ws.store().latest_seq().unwrap(), count);
        let credit = invoice_at(&ws, "CM-REF", nd(2026, 6, 4)).unwrap().unwrap();
        assert_eq!(credit.status, "refunded");
        assert_eq!(credit.amount_paid, Decimal::ZERO);
        assert_eq!(credit.open_amount, Decimal::ZERO);
        assert_eq!(credit.activity[0].kind, ReceivableAction::Refund);
        let text = extract_pdf_text(&render_invoice(&ws, credit).unwrap());
        assert!(text.contains("REFUNDED"));
        assert!(!text.contains("Payments received"));
    }

    #[test]
    fn invoice_and_print_distinguish_payment_credit_and_mixed_settlement_by_date() {
        use crate::{RecordCustomerPaymentRequest, record_customer_credit, record_customer_payment};
        let tmp = TempDir::new().unwrap();
        let ws = credit_workspace(&tmp);
        for id in ["INV-MOW", "INV-TRIM"] {
            let request: CreateInvoiceRequest = serde_json::from_value(serde_json::json!({
                "invoice_id": id, "date": "2026-06-01", "due_date": "2026-06-30",
                "customer_id": "LEE", "customer_name": "Lee Bell",
                "lines": [{"part_id":"", "description":"Visit 2026-06-01", "quantity":"1",
                           "unit_price":"85", "is_service":true}],
                "sign_off": {"confirmed": true}
            })).unwrap();
            create_customer_invoice(&ws, request).unwrap();
        }
        let mut request = memo("CM-MOW", "85");
        request.apply_to_invoice_id = Some("INV-MOW".into());
        request.description = "Duplicate visit".into();
        let mut too_much = request.clone();
        too_much.amount = dec("86");
        let before = ws.store().latest_seq().unwrap();
        assert!(record_customer_credit(&ws, too_much).is_err());
        assert_eq!(ws.store().latest_seq().unwrap(), before);
        record_customer_credit(&ws, request.clone()).unwrap();
        record_customer_credit(&ws, request.clone()).unwrap();
        let issued = invoice_at(&ws, "INV-MOW", nd(2026, 6, 3)).unwrap().unwrap();
        assert!(issued.activity.is_empty());
        assert_eq!(issued.open_amount, dec("85"));
        let credited = invoice_at(&ws, "INV-MOW", nd(2026, 6, 4)).unwrap().unwrap();
        assert_eq!(credited.status, "credited");
        assert_eq!((credited.amount_paid, credited.amount_credited, credited.open_amount),
                   (dec("0"), dec("85"), dec("0")));
        let text = extract_pdf_text(&render_invoice(&ws, credited).unwrap());
        for value in ["CREDITED", "Credits applied", "CM-MOW", "Payments received"] {
            assert!(text.contains(value), "{value}");
        }
        assert!(!text.contains("PAID"));
        let credit = invoice_at(&ws, "CM-MOW", nd(2026, 6, 4)).unwrap().unwrap();
        assert_eq!(credit.status, "applied");
        let text = extract_pdf_text(&render_invoice(&ws, credit).unwrap());
        assert!(text.contains("Applied to invoice INV-MOW"));

        let payment: RecordCustomerPaymentRequest = serde_json::from_value(serde_json::json!({
            "invoice_id": "INV-TRIM", "payment_id": "PAY-20", "date": "2026-06-03",
            "amount":"20", "deposit_account":"1100", "sign_off":{"confirmed":true}
        })).unwrap();
        record_customer_payment(&ws, payment).unwrap();
        request.credit_id = "CM-TRIM".into();
        request.apply_to_invoice_id = Some("INV-TRIM".into());
        request.amount = dec("25");
        record_customer_credit(&ws, request.clone()).unwrap();
        request.date = nd(2026, 6, 5);
        request.amount = dec("40");
        request.credit_id = "CM-FINAL".into();
        record_customer_credit(&ws, request).unwrap();
        let partial = invoice_at(&ws, "INV-TRIM", nd(2026, 6, 4)).unwrap().unwrap();
        assert_eq!(partial.status, "partial");
        assert_eq!((partial.amount_paid, partial.amount_credited, partial.open_amount),
                   (dec("20"), dec("25"), dec("40")));
        assert_eq!(partial.activity[0].reference, "PAY-20");
        assert_eq!(partial.activity[1].reference, "CM-TRIM");
        let text = extract_pdf_text(&render_invoice(&ws, partial).unwrap());
        assert!(text.contains("40.00") && text.contains("25.00") && text.contains("20.00"));
        assert!(!text.contains("CM-FINAL"));
        let settled = invoice_at(&ws, "INV-TRIM", nd(2026, 6, 5)).unwrap().unwrap();
        assert_eq!(settled.status, "settled");
        assert_eq!((settled.amount_paid, settled.amount_credited, settled.open_amount),
                   (dec("20"), dec("65"), dec("0")));
        let text = extract_pdf_text(&render_invoice(&ws, settled).unwrap());
        assert!(text.contains("SETTLED") && text.contains("65.00") && text.contains("20.00"));
        assert!(!text.contains("Remit payment"));
    }

    #[test]
    fn live_payment_url_gate_blocks_sandbox_and_allows_live_https() {
        assert!(!is_live_payment_url(
            "https://checkout.sandbox.local/bomcad/pay/INV1?amount=100.00&ccy=USD"
        ));
        assert!(!is_live_payment_url("http://pay.example-company.com/inv/1"));
        assert!(!is_live_payment_url("https://localhost:8443/pay/1"));
        assert!(!is_live_payment_url("https://127.0.0.1/pay/1"));
        assert!(!is_live_payment_url("https://sandbox.stripe.com/pay/123"));
        assert!(!is_live_payment_url("https://checkout.stripe.com/c/pay/cs_test_a1b2c3"));
        assert!(!is_live_payment_url("https://pay.acmecorp.test/inv/1"));

        assert!(is_live_payment_url("https://buy.stripe.com/c/pay/cs_live_abc123"));
        assert!(is_live_payment_url("https://pay.greenridgelawn.com/invoice/INV-2026-104"));
    }

    #[test]
    fn an_invoice_prints_the_record_with_white_label_branding_and_live_links_only() {
        let tmp = TempDir::new().unwrap();
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("vault"),
            CreateCompanyRequest {
                company_code: "HPC".into(),
                legal_name: "Heartland Precision CNC LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: Some("42-9876543".into()),
                street: Some("420 Oak Creek Rd".into()),
                city: Some("Cedar Rapids".into()),
                state: Some("IA".into()),
                postal_code: Some("52402".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        let sign = ActionSignOff::owner_confirmed("owen");
        let mut request: CreateInvoiceV2Request = CreateInvoiceRequest {
                invoice_id: "INV-2026-501".into(),
                date: nd(2026, 6, 1),
                due_date: Some(nd(2026, 7, 1)),
                customer_id: "CUST-AERO".into(),
                customer_name: "AeroActuator Systems Inc.".into(),
                shipment_id: None,
                estimate_id: None,
                revenue_account: None,
                lines: vec![InvoiceLineInput {
                    part_id: "AA-7075-HSG".into(),
                    description: "CNC Machined Actuator Gimbal Housing".into(),
                    quantity: dec("10"),
                    unit_price: dec("185.00"),
                    is_service: false,
                }],
                tax_amount: Some(dec("0.00")),
                tax_note: "B2B resale exempt on file.".into(),
                sign_off: sign.clone(),
            }
            .into();
        request.customer_po = Some("PO-AA-90210".into());
        create_customer_invoice(&ws, request).unwrap();

        // Without a configured payment processor URL, create_payment_link MUST fail closed!
        let unconfigured_err = create_payment_link(
            &ws,
            PaymentLinkRequest {
                invoice_id: "INV-2026-501".into(),
                provider_checkout_url: None,
                provider: None,
                sign_off: sign.clone(),
            },
        )
        .expect_err("unconfigured payment link must fail closed");
        assert!(
            unconfigured_err
                .to_string()
                .contains("INTEGRATION_NOT_CONFIGURED"),
            "expected INTEGRATION_NOT_CONFIGURED, got: {unconfigured_err}"
        );

        // Fake sandbox URL MUST also be rejected fail-closed!
        let fake_url_err = create_payment_link(
            &ws,
            PaymentLinkRequest {
                invoice_id: "INV-2026-501".into(),
                provider_checkout_url: Some(
                    "https://checkout.sandbox.local/bomcad/pay/INV-2026-501".into(),
                ),
                provider: Some("sandbox".into()),
                sign_off: sign.clone(),
            },
        )
        .expect_err("sandbox placeholder URL must be rejected");
        assert!(
            fake_url_err
                .to_string()
                .contains("invalid provider_checkout_url"),
            "unexpected error: {fake_url_err}"
        );

        let text = extract_pdf_text(
            &render_invoice_pdf(&ws, "INV-2026-501", Some(nd(2026, 6, 2)), false).expect("render invoice").1,
        );
        assert!(!text.contains("BOMCAD INDUSTRIAL ERP"));
        assert!(!text.contains("checkout.sandbox.local"));
        assert!(!text.contains("Pay Online:"));
        assert!(text.contains("Heartland Precision CNC LLC"));
        assert!(text.contains("PO-AA-90210"), "{text}");
        assert!(text.contains("Net 30"));
        assert!(text.contains("Remit payment to Heartland Precision CNC LLC"), "{text}");

        create_payment_link(
            &ws,
            PaymentLinkRequest {
                invoice_id: "INV-2026-501".into(),
                provider_checkout_url: Some(
                    "https://pay.heartlandprecision.com/inv/INV-2026-501".into(),
                ),
                provider: Some("stripe".into()),
                sign_off: sign,
            },
        )
        .expect("record a live payment link");
        let live_text = extract_pdf_text(
            &render_invoice_pdf(&ws, "INV-2026-501", Some(nd(2026, 6, 2)), false)
                .expect("render invoice with live link").1,
        );
        assert!(live_text.contains("Pay Online: https://pay.heartlandprecision.com/inv/INV-2026-501"));
    }
    #[test]
    fn an_estimate_prints_as_an_estimate_from_its_record() {
        let tmp = TempDir::new().unwrap();
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("vault"),
            CreateCompanyRequest {
                company_code: "SPX".into(),
                legal_name: "Sparkline Exterior Services LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: Some("640 Meadowbrook Yard Dr".into()),
                city: Some("Madison".into()),
                state: Some("WI".into()),
                postal_code: Some("53711".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();
        upsert_service_customer(
            &ws,
            UpsertServiceCustomerRequest {
                customer_id: "CUST-OAKRIDGE".into(),
                name: "Oakridge Dental Plaza".into(),
                email: Some("facilities@oakridgedental.example".into()),
                phone: None,
                sms_opt_in: false,
                payment_terms_days: 15,
                tax_exempt: false,
                exemption_cert_no: None,
                default_revenue_account: String::new(),
                default_tax_zone: None,
                billing_address: Some(PostalAddress {
                    street: "1250 Commerce Pkwy".into(),
                    street2: Some("Suite 200".into()),
                    city: "Madison".into(),
                    state: "wi".into(),
                    postal_code: "53711".into(),
                    country_iso2: "US".into(),
                }),
                properties: Vec::new(),
                active: true,
                sign_off: ActionSignOff::owner_confirmed("dana"),
            },
        )
        .unwrap();
        create_estimate(
            &ws,
            CreateEstimateV2Request {
                estimate_id: "EST-1042".into(),
                date: nd(2026, 4, 2),
                valid_until: Some(nd(2026, 5, 2)),
                customer_id: "CUST-OAKRIDGE".into(),
                customer_name: "Oakridge Dental Plaza".into(),
                mode: EstimateMode::Standard,
                lines: vec![InvoiceLineInput {
                    part_id: String::new(),
                    description: "Spring hardwood mulch refresh (8 cu yd)".into(),
                    quantity: dec("1"),
                    unit_price: dec("1280.00"),
                    is_service: true,
                }
                .into()],
                estimated_tax: Some(dec("0.00")),
                customer_document: None,
                sign_off: ActionSignOff::owner_confirmed("dana"),
            },
        )
        .unwrap();

        let (_, pdf) = render_estimate_pdf(&ws, "EST-1042").expect("render estimate");
        let text = extract_pdf_text(&pdf);
        assert!(text.contains("ESTIMATE"), "{text}");
        assert!(!text.contains("QUOTATION"), "{text}");
        assert!(text.contains("EST-1042"), "{text}");
        assert!(text.contains("Oakridge Dental Plaza"), "{text}");
        assert!(text.contains("1250 Commerce Pkwy, Suite 200"), "{text}");
        assert!(text.contains("Madison, WI 53711"), "{text}");
        assert!(text.contains("facilities@oakridgedental.example"), "{text}");
        assert!(text.contains("Net 15"), "{text}");
        assert!(text.contains("1,280.00"), "{text}");
        assert!(text.contains("This estimate is valid through 2026-05-02"), "{text}");
        assert!(render_estimate_pdf(&ws, "EST-MISSING").is_err());

        let request: CreateInvoiceV2Request = CreateInvoiceRequest {
                invoice_id: "INV-1042".into(),
                date: nd(2026, 4, 20),
                due_date: Some(nd(2026, 5, 5)),
                customer_id: "CUST-OAKRIDGE".into(),
                customer_name: "Oakridge Dental Plaza".into(),
                shipment_id: None,
                estimate_id: None,
                revenue_account: None,
                lines: vec![InvoiceLineInput {
                    part_id: String::new(),
                    description: "Spring hardwood mulch refresh (8 cu yd)".into(),
                    quantity: dec("1"),
                    unit_price: dec("1280.00"),
                    is_service: true,
                }],
                tax_amount: Some(dec("0.00")),
                tax_note: String::new(),
                sign_off: ActionSignOff::owner_confirmed("dana"),
            }
            .into();
        create_customer_invoice(&ws, request).unwrap();
        let text =
            extract_pdf_text(&render_domestic_invoice_pdf(&ws, "INV-1042").expect("render invoice"));
        assert!(text.contains("1250 Commerce Pkwy, Suite 200"), "{text}");
        assert!(text.contains("Spring hardwood mulch refresh"), "{text}");
        assert!(!text.contains("(SERVICE)"), "{text}");
        assert!(!text.contains("(ITEM)"), "{text}");
        assert!(text.contains("(DESCRIPTION)"), "{text}");
    }

    #[test]
    fn an_estimate_written_in_the_estimate_tool_prints_the_address_it_was_written_to() {
        let tmp = TempDir::new().unwrap();
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("vault"),
            CreateCompanyRequest {
                company_code: "RAY".into(),
                legal_name: "Ray's Electric".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: "US".into(),
            },
        )
        .unwrap();
        let id = "EST-20261217-0A1B2C3D";
        create_estimate(
            &ws,
            CreateEstimateV2Request {
                estimate_id: id.into(),
                date: nd(2026, 12, 17),
                valid_until: Some(nd(2027, 1, 16)),
                customer_id: format!("GUEST-{id}"),
                customer_name: "Maria Russo".into(),
                mode: EstimateMode::Standard,
                lines: vec![InvoiceLineInput {
                    part_id: String::new(),
                    description: "EV charger on a 50 A circuit".into(),
                    quantity: dec("1"),
                    unit_price: dec("1450.00"),
                    is_service: true,
                }
                .into()],
                estimated_tax: Some(dec("0.00")),
                customer_document: Some(CustomerDocument {
                    seller: "Ray's Electric".into(),
                    job: "EV charger".into(),
                    notes: String::new(),
                    units: vec![Unit::Ea],
                    address: Some(PostalAddress {
                        street: "210 Elm St".into(),
                        city: "Rye".into(),
                        state: "NY".into(),
                        postal_code: "10580".into(),
                        country_iso2: "US".into(),
                        ..Default::default()
                    }),
                    editable_copy: None,
                }),
                sign_off: ActionSignOff::owner_confirmed("ray"),
            },
        )
        .unwrap();
        let (_, pdf) = render_estimate_pdf(&ws, id).unwrap();
        let text = extract_pdf_text(&pdf);
        assert!(text.contains("Maria Russo"), "{text}");
        assert!(text.contains("210 Elm St"), "{text}");
        assert!(text.contains("Rye, NY 10580"), "{text}");
    }
}
