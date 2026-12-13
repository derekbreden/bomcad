//! White-label B2B & domestic invoice PDF renderer for `bomcad-books`.
//!
//! Uses customer [`CompanyBranding`] (never stamping `"BOMCAD INDUSTRIAL ERP"`), renders full
//! Bill-To & Ship-To street addresses, Customer PO#, Payment Terms (`Net 30`, `Due on Receipt`),
//! Part Revision / Heat Lots, Remit-To ACH/check instructions, opt-in barcodes (`show_barcode: false`
//! by default), and live payment links strictly gated by [`is_live_payment_url`].

use std::collections::BTreeMap;

use bomcad_docs_pdf::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PartyAddress, PdfDocument, TableColumn,
    TableRow,
};
use bomcad_erp_core::{CompanyBranding, ErpError, ErpResult, EventFilter, EventStore};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::builds_sales::{BooksInvoice, BooksShipment, list_customer_invoices, list_shipments};
use crate::types::{fmt_money_2, round_ccy};
use crate::vault::BooksWorkspace;

/// Optional per-line engineering & lot traceability metadata displayed on B2B/manufacturing invoices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLineTraceMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heat_lot: Option<String>,
    #[serde(default)]
    pub serial_numbers: Vec<String>,
}

/// Optional white-label B2B / domestic invoice presentation & address metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceRenderOptions {
    /// Overrides the company branding derived from the workspace vault metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branding: Option<CompanyBranding>,
    /// Full customer Bill-To postal address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill_to: Option<PartyAddress>,
    /// Optional Ship-To / job-site street address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to: Option<PartyAddress>,
    /// Buyer Purchase Order number (`Customer PO#`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    /// Explicit payment terms label (e.g. `"Net 30"`, `"Due on Receipt"`). Auto-derived from due date if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_terms: Option<String>,
    /// Explicit Remit-To ACH / check payment instructions (falls back to `branding.remit_to_note`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remit_to_instructions: Option<String>,
    /// Per-line (0-based index) part revision / MTR heat-lot / serial traceability metadata.
    #[serde(default)]
    pub line_trace_overrides: BTreeMap<usize, InvoiceLineTraceMeta>,
    /// Optional live hosted payment URL override (printed ONLY if [`is_live_payment_url`] returns `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_url_override: Option<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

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
    render_domestic_invoice_pdf_with_options(ws, invoice_id, None, &InvoiceRenderOptions::default())
}

/// Renders a white-label B2B / domestic invoice PDF with full Bill-To/Ship-To addresses,
/// Customer PO#, Payment Terms, Part Revision/Heat Lots, Remit-To ACH/check instructions,
/// and live-only payment link gating.
pub fn render_domestic_invoice_pdf_with_options(
    ws: &BooksWorkspace,
    invoice_id: &str,
    as_of: Option<NaiveDate>,
    options: &InvoiceRenderOptions,
) -> ErpResult<Vec<u8>> {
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
    render_invoice(ws, inv, options)
}

fn invoice_at(
    ws: &BooksWorkspace,
    id: &str,
    date: NaiveDate,
) -> ErpResult<Option<BooksInvoice>> {
    Ok(list_customer_invoices(ws, date)?
        .invoices
        .into_iter()
        .find(|invoice| invoice.invoice_id == id.trim()))
}

pub(crate) fn render_invoice_as_of(
    ws: &BooksWorkspace,
    id: &str,
    date: NaiveDate,
) -> ErpResult<Vec<u8>> {
    render_domestic_invoice_pdf_with_options(ws, id, Some(date), &InvoiceRenderOptions::default())
}

fn render_invoice(
    ws: &BooksWorkspace,
    inv: BooksInvoice,
    options: &InvoiceRenderOptions,
) -> ErpResult<Vec<u8>> {
    let ccy = ws.currency();
    let branding = options
        .branding
        .clone()
        .unwrap_or_else(|| company_branding_from_workspace(ws));
    let legal_name = if branding.legal_name.trim().is_empty() {
        ws.meta().legal_name.clone()
    } else {
        branding.legal_name.clone()
    };

    let page_size = if options.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let mut meta = DocumentMeta::from_branding(
        format!("Invoice {} — {}", inv.invoice_id, legal_name),
        format!("{} · Invoice {} · {}", legal_name, inv.invoice_id, inv.date),
        &branding,
    );
    meta.author = legal_name.clone();
    meta.header_eyebrow = Some(legal_name.clone());
    meta.subject = format!("Invoice {} for {}", inv.invoice_id, inv.customer_name);

    let mut doc = PdfDocument::new(page_size, meta);

    // Resolve optional linked shipment for automatic Part Revision / Heat Lot / Serial traceability.
    let linked_shipment: Option<BooksShipment> = inv.shipment_id.as_deref().and_then(|sid| {
        list_shipments(ws)
            .ok()
            .and_then(|ships| ships.into_iter().find(|s| s.shipment_id == sid))
    });

    let badge_style = match inv.status.as_str() {
        "paid" => BadgeStyle::Pass,
        "overdue" => BadgeStyle::Fail,
        "partial" => BadgeStyle::Warn,
        _ => BadgeStyle::Teal,
    };
    let status_label = inv.status.to_ascii_uppercase();

    let terms_label = options
        .payment_terms
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| derive_payment_terms(inv.date, inv.due_date));

    let subtitle = format!("{legal_name} · {terms_label} · {ccy}");

    let mut badges: Vec<(&str, BadgeStyle)> = vec![(status_label.as_str(), badge_style)];
    let po_badge = options
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|po| format!("PO# {po}"));
    if let Some(ref pb) = po_badge {
        badges.push((pb.as_str(), BadgeStyle::Neutral));
    }

    // Barcode is opt-in (`branding.show_barcode` defaults to `false`).
    doc.draw_header_banner(
        "INVOICE",
        &inv.invoice_id,
        &subtitle,
        &badges,
        None,
        Some(&inv.invoice_id),
    )
    .map_err(|e| ErpError::Storage(format!("PDF header error: {e}")))?;

    let mut kv = vec![
        ("Invoice Date", inv.date.to_string()),
        ("Due Date", inv.due_date.to_string()),
        ("Payment Terms", terms_label.clone()),
        (
            "Customer PO#",
            options
                .customer_po
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
                .to_string(),
        ),
        ("Currency", ccy.to_string()),
        ("Balance Due", format!("{} {}", fmt_money_2(inv.open_amount), ccy)),
    ];
    if let Some(ref ship) = linked_shipment {
        kv.push(("Shipment", ship.shipment_id.clone()));
    }
    doc.draw_kv_strip(&kv);

    // FROM & BILL TO address blocks.
    let from_lines = build_from_lines(&branding, &legal_name);
    let mut bill_to_lines = match &options.bill_to {
        Some(addr) => addr.display_lines(),
        None => vec![
            inv.customer_name.clone(),
            format!("Customer ID: {}", inv.customer_id),
        ],
    };
    if options.bill_to.is_some() {
        bill_to_lines.push(format!("Customer ID: {}", inv.customer_id));
    }
    if let Some(ref po) = options.customer_po
        && !po.trim().is_empty()
    {
        bill_to_lines.push(format!("Customer PO#: {}", po.trim()));
    }
    doc.draw_two_column_cards("FROM", &from_lines, "BILL TO", &bill_to_lines);

    // Optional SHIP TO and/or Shipment & Part/Heat-Lot Traceability cards.
    if options.ship_to.is_some() || linked_shipment.is_some() {
        let ship_to_lines = match &options.ship_to {
            Some(addr) => addr.display_lines(),
            None => vec![
                inv.customer_name.clone(),
                "Same as Bill-To Address".to_string(),
            ],
        };
        let trace_lines = match &linked_shipment {
            Some(ship) => {
                let mut t = vec![
                    format!("Shipment Ref: {}", ship.shipment_id),
                    format!("Work Order: {}", ship.work_order_id),
                    format!("Part / Rev: {} Rev {}", ship.finished_part, ship.revision),
                    format!("Heat / Lot #: {}", ship.component_lot),
                ];
                if !ship.serials.is_empty() {
                    t.push(format!("Serial(s): {}", ship.serials.join(", ")));
                }
                t
            }
            None => vec![
                format!("Payment Terms: {terms_label}"),
                format!(
                    "Customer PO#: {}",
                    options
                        .customer_po
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("-")
                ),
            ],
        };
        doc.draw_two_column_cards(
            "SHIP TO",
            &ship_to_lines,
            "SHIPMENT & TRACEABILITY",
            &trace_lines,
        );
    }

    // Line items table with optional Part Revision / Heat Lot / Serial metadata.
    doc.draw_section_heading("Line Items");
    let columns = vec![
        TableColumn::new("Item", 96.0, Align::Left),
        TableColumn::new("Description / Rev / Lot", 224.0, Align::Left),
        TableColumn::new("Qty", 50.0, Align::Right),
        TableColumn::new("Unit Price", 80.0, Align::Right),
        TableColumn::new("Amount", 90.0, Align::Right),
    ];
    let rows: Vec<TableRow> = inv
        .lines
        .iter()
        .enumerate()
        .map(|(idx, l)| {
            let line_total = round_ccy(l.quantity * l.unit_price, ccy);
            let item_label = if l.is_service {
                "SERVICE".to_string()
            } else if l.part_id.trim().is_empty() {
                "ITEM".to_string()
            } else {
                l.part_id.clone()
            };

            let mut desc = l.description.clone();
            let mut tags = Vec::new();
            if let Some(meta_ov) = options.line_trace_overrides.get(&idx) {
                if let Some(ref rev) = meta_ov.revision
                    && !rev.trim().is_empty()
                {
                    tags.push(format!("Rev {}", rev.trim()));
                }
                if let Some(ref lot) = meta_ov.heat_lot
                    && !lot.trim().is_empty()
                {
                    tags.push(format!("Heat/Lot: {}", lot.trim()));
                }
                if !meta_ov.serial_numbers.is_empty() {
                    tags.push(format!("S/N: {}", meta_ov.serial_numbers.join(", ")));
                }
            } else if let Some(ref ship) = linked_shipment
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

            TableRow::new(vec![
                CellContent::Monospace(item_label),
                CellContent::Text(desc),
                CellContent::Monospace(l.quantity.normalize().to_string()),
                CellContent::Monospace(fmt_money_2(l.unit_price)),
                CellContent::Monospace(fmt_money_2(line_total)),
            ])
        })
        .collect();
    doc.draw_table(&columns, &rows);

    let paid = (inv.grand_total - inv.open_amount).max(Decimal::ZERO);
    doc.draw_totals_box(&[
        ("Subtotal", format!("{} {}", fmt_money_2(inv.subtotal), ccy), false),
        ("Sales Tax", format!("{} {}", fmt_money_2(inv.tax_amount), ccy), false),
        ("Invoice Total", format!("{} {}", fmt_money_2(inv.grand_total), ccy), true),
        ("Payments Applied", format!("{} {}", fmt_money_2(paid), ccy), false),
        ("Balance Due", format!("{} {}", fmt_money_2(inv.open_amount), ccy), true),
    ]);

    // Remit-To ACH / Check Instructions.
    let remit_text = options
        .remit_to_instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let n = branding.remit_to_note.trim();
            if n.is_empty() { None } else { Some(n) }
        });
    let mut remit_lines = Vec::new();
    match remit_text {
        Some(custom) => remit_lines.push(custom.to_string()),
        None => remit_lines.push(format!(
            "Remit payment to {legal_name} ({terms_label}). Please reference Invoice {} on checks or ACH transfers.",
            inv.invoice_id
        )),
    }

    // Live payment link ONLY when `is_live_payment_url` passes AND balance is still open!
    let candidate_url = options
        .payment_url_override
        .as_deref()
        .or(inv.payment_link_url.as_deref());
    if inv.open_amount > Decimal::ZERO
        && let Some(url) = candidate_url
        && is_live_payment_url(url)
    {
        remit_lines.push(format!("Pay Online: {}", url.trim()));
    }
    doc.draw_callout_box("Remit-To & Payment Instructions", &remit_lines);

    if !inv.tax_note.trim().is_empty() {
        doc.draw_callout_box("Notes", &[inv.tax_note]);
    }

    doc.finish()
        .map_err(|e| ErpError::Storage(format!("PDF render error: {e}")))
}

fn derive_payment_terms(issue_date: NaiveDate, due_date: NaiveDate) -> String {
    let days = (due_date - issue_date).num_days();
    if days <= 0 {
        "Due on Receipt".to_string()
    } else {
        format!("Net {days}")
    }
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
        CreateInvoiceRequest, InvoiceLineInput, PaymentLinkRequest, create_customer_invoice,
        create_payment_link,
    };
    use crate::types::ActionSignOff;
    use crate::vault::CreateCompanyRequest;

    fn nd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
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
    fn domestic_invoice_pdf_uses_white_label_branding_and_blocks_sandbox_links() {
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
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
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
            },
        )
        .unwrap();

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

        let mut line_traces = BTreeMap::new();
        line_traces.insert(
            0,
            InvoiceLineTraceMeta {
                revision: Some("D".into()),
                heat_lot: Some("HEAT-7075-88241".into()),
                serial_numbers: vec!["SN-001".into(), "SN-002".into()],
            },
        );

        let opts = InvoiceRenderOptions {
            branding: None,
            bill_to: Some(PartyAddress {
                name: "AeroActuator Systems Inc.".into(),
                attention: Some("Accounts Payable".into()),
                street: "800 Hangar Way".into(),
                city: "Wichita".into(),
                state: "KS".into(),
                postal_code: "67209".into(),
                country_iso2: "US".into(),
                tax_id: None,
                email: Some("ap@aeroactuator.com".into()),
                phone: None,
            }),
            ship_to: Some(PartyAddress {
                name: "AeroActuator Receiving Dock B".into(),
                attention: None,
                street: "804 Hangar Way".into(),
                city: "Wichita".into(),
                state: "KS".into(),
                postal_code: "67209".into(),
                country_iso2: "US".into(),
                tax_id: None,
                email: None,
                phone: None,
            }),
            customer_po: Some("PO-AA-90210".into()),
            payment_terms: None, // auto-derives Net 30
            remit_to_instructions: Some(
                "ACH Routing 073902145 / Acct 884019283 or check payable to Heartland Precision CNC LLC."
                    .into(),
            ),
            line_trace_overrides: line_traces,
            payment_url_override: None,
            page_size_a4: false,
        };

        let pdf_sandbox_blocked =
            render_domestic_invoice_pdf_with_options(&ws, "INV-2026-501", Some(nd(2026, 6, 2)), &opts)
                .expect("render B2B invoice");
        let text = extract_pdf_text(&pdf_sandbox_blocked);
        assert!(!text.contains("BOMCAD INDUSTRIAL ERP"));
        assert!(!text.contains("checkout.sandbox.local"));
        assert!(!text.contains("Pay Online:"));
        assert!(text.contains("Heartland Precision CNC LLC"));
        assert!(text.contains("800 Hangar Way"));
        assert!(text.contains("804 Hangar Way"));
        assert!(text.contains("PO-AA-90210"));
        assert!(text.contains("Net 30"));
        assert!(text.contains("Rev D"));
        assert!(text.contains("HEAT-7075-88241"));
        assert!(text.contains("ACH Routing 073902145"));

        // Now supply a REAL live HTTPS payment URL -> MUST appear!
        let mut live_opts = opts.clone();
        live_opts.payment_url_override =
            Some("https://pay.heartlandprecision.com/inv/INV-2026-501".into());
        let pdf_live = render_domestic_invoice_pdf_with_options(
            &ws,
            "INV-2026-501",
            Some(nd(2026, 6, 2)),
            &live_opts,
        )
        .expect("render invoice with live link");
        let live_text = extract_pdf_text(&pdf_live);
        assert!(live_text.contains("Pay Online: https://pay.heartlandprecision.com/inv/INV-2026-501"));
    }
}
