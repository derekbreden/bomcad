//! Hybrid PDF/A-3b Factur-X / ZUGFeRD EN 16931 Invoice PDF generator (`render_hybrid_facturx_pdf`).
//!
//! Renders a crisp, human-readable A4 commercial invoice from [`bomcad_erp_core::TaxInvoice`]
//! AND embeds caller-provided EN 16931 CII XML (`factur-x.xml` or `zugferd-invoice.xml`) into
//! a spec-compliant PDF/A-3b container (`/Type /EmbeddedFile`, `/Subtype /text#2Fxml`,
//! `/AFRelationship /Alternative`, `/Names /EmbeddedFiles`, `/AF`, `/OutputIntents` GTS_PDFA1
//! with sRGB ICC profile, and XMP metadata with `pdfaid:part=3`, `pdfaid:conformance=B`, and
//! `fx:*` Factur-X extension declarations).

use std::collections::BTreeMap;

use bomcad_erp_core::{InvoiceKind, Money, PartyTaxInfo, TaxInvoice};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfA3Attachment, PdfDocument,
    TableColumn, TableRow,
};
use crate::{
    format_amount, format_fixed, format_money, format_qty, format_unit_price, round_tax, PdfError,
    PdfResult,
};

/// Seller banking details rendered in the payment instructions block of a hybrid invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellerBankDetails {
    pub account_holder: String,
    pub iban: String,
    pub bic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_name: Option<String>,
}

/// Configuration options for [`render_hybrid_facturx_pdf`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HybridInvoiceOptions {
    /// Embedded XML attachment filename (`"factur-x.xml"` or `"zugferd-invoice.xml"`).
    pub xml_filename: String,
    /// Factur-X / ZUGFeRD conformance level stamped in XMP (defaults to `"EN 16931"`).
    pub conformance_level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_details: Option<SellerBankDetails>,
    #[serde(default)]
    pub legal_notes: Vec<String>,
    /// Whether to Flate-compress the embedded XML stream (defaults to `true`).
    #[serde(default = "default_true")]
    pub compress_embedded_xml: bool,
    /// Optional QR payload override; defaults to SEPA/invoice verification URI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_payload_override: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Default for HybridInvoiceOptions {
    fn default() -> Self {
        Self {
            xml_filename: "factur-x.xml".into(),
            conformance_level: "EN 16931".into(),
            bank_details: None,
            legal_notes: Vec::new(),
            compress_embedded_xml: true,
            qr_payload_override: None,
        }
    }
}

/// Renders a human-readable A4 commercial invoice from [`TaxInvoice`] and embeds `cii_xml`
/// (`factur-x.xml` or `zugferd-invoice.xml`) into a spec-compliant **PDF/A-3b** hybrid PDF.
pub fn render_hybrid_facturx_pdf(
    invoice: &TaxInvoice,
    cii_xml: &[u8],
    options: &HybridInvoiceOptions,
) -> PdfResult<Vec<u8>> {
    if invoice.invoice_id.trim().is_empty() {
        return Err(PdfError::InvalidInput("invoice_id cannot be empty".into()));
    }
    if invoice.lines.is_empty() {
        return Err(PdfError::InvalidInput(format!(
            "invoice '{}' must have at least one line item",
            invoice.invoice_id
        )));
    }
    if cii_xml.is_empty() {
        return Err(PdfError::InvalidInput(
            "embedded EN 16931 CII XML payload must not be empty".into(),
        ));
    }
    let fname = options.xml_filename.trim();
    if fname.is_empty() || !fname.to_ascii_lowercase().ends_with(".xml") {
        return Err(PdfError::InvalidInput(format!(
            "hybrid XML filename '{fname}' must end with .xml (e.g. factur-x.xml or zugferd-invoice.xml)"
        )));
    }

    let doc_title_kind = match invoice.kind {
        InvoiceKind::CreditNote => "CREDIT NOTE",
        InvoiceKind::Intercompany => "INTERCOMPANY INVOICE",
        InvoiceKind::Standard => "INVOICE",
    };

    let mut meta = DocumentMeta::new(
        format!("{doc_title_kind} {}", invoice.invoice_id),
        format!(
            "PDF/A-3b Hybrid ({}) · {} · {} · Embedded: {}",
            options.conformance_level, invoice.invoice_id, invoice.seller.legal_name, fname
        ),
    );
    meta.subject = format!(
        "Factur-X / ZUGFeRD {} Hybrid {} {}",
        options.conformance_level, doc_title_kind, invoice.invoice_id
    );
    meta.author = invoice.seller.legal_name.clone();
    meta.header_eyebrow = Some(invoice.seller.legal_name.clone());
    meta.show_barcode = true;
    meta.created_at = invoice.issue_datetime;

    // A4 is the canonical European EN 16931 / Factur-X / ZUGFeRD page format (595.28 x 841.89 pt).
    let mut doc = PdfDocument::new(PageSize::A4, meta);

    let mut attachment = PdfA3Attachment::facturx_en16931(fname, cii_xml.to_vec());
    attachment.conformance_level = options.conformance_level.clone();
    attachment.compress_stream = options.compress_embedded_xml;
    doc.set_pdfa3_attachment(attachment)?;

    // Build QR payload (EPC SEPA payment QR when IBAN is supplied, else BOMCAD invoice link).
    let qr_payload = options.qr_payload_override.clone().unwrap_or_else(|| {
        if let Some(ref bank) = options.bank_details {
            format!(
                "BCD\n002\n1\nSCT\n{}\n{}\n{}\n{}{:.2}\n\n{}\n",
                bank.bic,
                bank.account_holder,
                bank.iban.replace(' ', ""),
                invoice.currency,
                invoice.grand_total.round_dp(invoice.currency.minor_units()),
                invoice.invoice_id
            )
        } else {
            format!(
                "bomcad://invoice/{}?total={} {}",
                invoice.invoice_id,
                format_amount(invoice.grand_total, invoice.currency),
                invoice.currency
            )
        }
    });

    let profile_badge = format!("PDF/A-3b · {}", options.conformance_level);
    let xml_badge = format!("XML: {fname}");
    let wbs_badge = invoice.wbs_id.as_ref().map(|w| format!("WBS: {w}"));
    let mut badges: Vec<(&str, BadgeStyle)> = vec![
        (profile_badge.as_str(), BadgeStyle::Teal),
        (xml_badge.as_str(), BadgeStyle::Pass),
    ];
    if let Some(ref wb) = wbs_badge {
        badges.push((wb.as_str(), BadgeStyle::Neutral));
    }

    let subtitle = format!(
        "Series {} · Folio {} · Company {} · Issued {}",
        invoice.series,
        invoice.folio,
        invoice.company,
        invoice.issue_datetime.format("%Y-%m-%d")
    );

    doc.draw_header_banner(
        doc_title_kind,
        &invoice.invoice_id,
        &subtitle,
        &badges,
        Some(&qr_payload),
        Some(&invoice.invoice_id),
    )?;

    // Invoice metadata strip.
    let mut kv = vec![
        ("Issue Date", invoice.issue_datetime.format("%Y-%m-%d").to_string()),
        ("Due Date", invoice.due_date.to_string()),
        ("Currency", invoice.currency.to_string()),
        ("Payment Terms", invoice.payment_terms.clone()),
    ];
    if let Some(ref bref) = invoice.buyer_reference {
        kv.push(("Buyer Ref / Leitweg", bref.clone()));
    }
    if let Some(ref po) = invoice.reference_po {
        kv.push(("Reference PO", po.clone()));
    }
    doc.draw_kv_strip(&kv);

    // Seller & Buyer tax party cards.
    doc.draw_two_column_cards(
        "Seller / Supplier",
        &party_tax_lines(&invoice.seller),
        "Buyer / Bill To",
        &party_tax_lines(&invoice.buyer),
    );

    // Itemized Invoice Lines.
    doc.draw_section_heading("Invoice Line Items");
    let columns = vec![
        TableColumn::new("Ln", 24.0, Align::Center),
        TableColumn::new("Part ID", 78.0, Align::Left),
        TableColumn::new("Description", 160.0, Align::Left),
        TableColumn::new("Qty", 44.0, Align::Right),
        TableColumn::new("UoM", 32.0, Align::Center),
        TableColumn::new("Unit Price", 64.0, Align::Right),
        TableColumn::new("VAT", 48.0, Align::Right),
        TableColumn::new("Net Total", 73.0, Align::Right),
    ];

    let mut tax_groups: BTreeMap<(String, Decimal), Decimal> = BTreeMap::new();
    let mut rows = Vec::with_capacity(invoice.lines.len());
    for l in &invoice.lines {
        let rate_pct = l.tax_rate * Decimal::from(100);
        *tax_groups
            .entry((l.tax_category.clone(), l.tax_rate.normalize()))
            .or_insert(Decimal::ZERO) += l.line_total;

        let mut desc = l.description.clone();
        if let Some(ref cc) = l.commodity_code {
            desc.push_str(&format!("\nCommodity/UNSPSC: {cc}"));
        }

        rows.push(TableRow::new(vec![
            CellContent::Monospace(l.line_no.to_string()),
            CellContent::Monospace(l.part_id.0.clone()),
            CellContent::Text(desc),
            CellContent::Monospace(format_qty(l.quantity)),
            CellContent::Text(l.unit.code().to_string()),
            CellContent::Monospace(format_unit_price(l.unit_price, invoice.currency)),
            CellContent::Monospace(format!("{}% ({})", rate_pct.normalize(), l.tax_category)),
            CellContent::Monospace(format_amount(l.line_total, invoice.currency)),
        ]));
    }
    doc.draw_table(&columns, &rows);

    // VAT / Tax Breakdown Table (EN 16931 BG-23 / BR-CO-17: category tax computed at subtotal level).
    if !tax_groups.is_empty() {
        doc.draw_section_heading("Tax / VAT Summary Breakdown");
        let tax_cols = vec![
            TableColumn::new("Tax Category", 96.0, Align::Left),
            TableColumn::new("Rate %", 70.0, Align::Right),
            TableColumn::new("Taxable Base", 140.0, Align::Right),
            TableColumn::new("Tax Amount", 140.0, Align::Right),
            TableColumn::new("Currency", 77.0, Align::Center),
        ];
        let dp = invoice.currency.minor_units();
        let mut tax_rows = Vec::with_capacity(tax_groups.len());
        for ((cat, rate), base) in &tax_groups {
            let pct = *rate * Decimal::from(100);
            let base_rounded = round_tax(*base, dp);
            let tax_amt = round_tax(base_rounded * *rate, dp);
            tax_rows.push(TableRow::new(vec![
                CellContent::Bold(cat.clone()),
                CellContent::Monospace(format!("{}%", format_fixed(pct, 2))),
                CellContent::Monospace(format_amount(base_rounded, invoice.currency)),
                CellContent::Monospace(format_amount(tax_amt, invoice.currency)),
                CellContent::Monospace(invoice.currency.to_string()),
            ]));
        }
        doc.draw_table(&tax_cols, &tax_rows);
    }

    // Monetary Totals Box.
    let mut totals = vec![
        (
            "Net Subtotal",
            format_money(Money::new(invoice.subtotal, invoice.currency)),
            false,
        ),
        (
            "Total Tax / VAT",
            format_money(Money::new(invoice.tax_total, invoice.currency)),
            false,
        ),
    ];
    if !invoice.withholding_total.is_zero() {
        totals.push((
            "Less: Withholding Tax",
            format!("-{}", format_money(Money::new(invoice.withholding_total, invoice.currency))),
            false,
        ));
    }
    totals.push((
        "AMOUNT DUE",
        format_money(Money::new(invoice.grand_total, invoice.currency)),
        true,
    ));
    if invoice.fx_rate_to_functional != Decimal::ONE {
        totals.push((
            "FX Rate to Functional",
            invoice.fx_rate_to_functional.normalize().to_string(),
            false,
        ));
    }
    doc.draw_totals_box(&totals);

    // Payment instructions & legal notes.
    let mut pay_lines = vec![format!(
        "Payment Method: {} (Code {}) · Terms: {} · Due Date: {}",
        invoice.payment_method, invoice.payment_form, invoice.payment_terms, invoice.due_date
    )];
    if let Some(ref bank) = options.bank_details {
        let bank_label = bank
            .bank_name
            .as_deref()
            .map(|b| format!(" ({b})"))
            .unwrap_or_default();
        pay_lines.push(format!(
            "Bank Transfer: {}{} · IBAN: {} · BIC: {} · Payment Ref: {}",
            bank.account_holder, bank_label, bank.iban, bank.bic, invoice.invoice_id
        ));
    }
    if let Some(ref so) = invoice.reference_so {
        pay_lines.push(format!("Reference Sales Order: {so}"));
    }
    pay_lines.extend(options.legal_notes.iter().cloned());
    pay_lines.push(format!(
        "This PDF/A-3b document embeds the authoritative machine-readable {} XML payload '{}' per ISO 19005-3.",
        options.conformance_level, fname
    ));

    doc.draw_callout_box("Payment Instructions & Statutory Notices", &pay_lines);

    doc.finish()
}

fn party_tax_lines(p: &PartyTaxInfo) -> Vec<String> {
    let mut lines = vec![p.legal_name.clone()];
    lines.push(p.street.clone());
    let city_line = if p.state.trim().is_empty() {
        format!("{} {}, {}", p.postal_code, p.city, p.country_iso2)
    } else {
        format!("{}, {} {} ({})", p.city, p.state, p.postal_code, p.country_iso2)
    };
    lines.push(city_line);
    lines.push(format!("Tax / VAT ID: {}", p.tax_id));
    if let Some(ref regime) = p.tax_regime {
        lines.push(format!("Tax Regime: {regime}"));
    }
    if let Some(ref ea) = p.electronic_address {
        let scheme = p
            .electronic_scheme
            .as_deref()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        lines.push(format!("Electronic ID: {ea}{scheme}"));
    }
    if let Some(ref email) = p.email {
        lines.push(email.clone());
    }
    lines
}
