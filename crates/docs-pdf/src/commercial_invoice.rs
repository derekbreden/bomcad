//! Printable International Customs Commercial Invoice PDF generator (`render_commercial_invoice_pdf`).

use std::fmt;

use bomcad_erp_core::{Currency, Money, PartId, Unit};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{
    format_amount, format_fixed, format_money, format_qty, format_unit_price, PdfError, PdfResult,
};

/// ICC Incoterms 2020 trade term codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Incoterm {
    Exw,
    Fca,
    Fob,
    Cif,
    Cpt,
    Cip,
    Dap,
    Dpu,
    Ddp,
}

impl Incoterm {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Exw => "EXW",
            Self::Fca => "FCA",
            Self::Fob => "FOB",
            Self::Cif => "CIF",
            Self::Cpt => "CPT",
            Self::Cip => "CIP",
            Self::Dap => "DAP",
            Self::Dpu => "DPU",
            Self::Ddp => "DDP",
        }
    }
}

impl fmt::Display for Incoterm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Customs Exporter or Importer party block with jurisdiction tax ID (EIN / USt-IdNr / RFC) and EORI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomsParty {
    pub legal_name: String,
    /// Tax ID label such as `"EIN"`, `"USt-IdNr"`, `"RFC"`, or `"VAT ID"`.
    pub tax_id_label: String,
    pub tax_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eori: Option<String>,
    pub street: String,
    pub city: String,
    #[serde(default)]
    pub state: String,
    pub postal_code: String,
    pub country_iso2: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

impl CustomsParty {
    fn display_lines(&self) -> Vec<String> {
        let mut lines = vec![self.legal_name.clone()];
        lines.push(self.street.clone());
        let city_line = if self.state.trim().is_empty() {
            format!("{} {}, {}", self.postal_code, self.city, self.country_iso2)
        } else {
            format!(
                "{}, {} {} ({})",
                self.city, self.state, self.postal_code, self.country_iso2
            )
        };
        lines.push(city_line);
        lines.push(format!("{}: {}", self.tax_id_label, self.tax_id));
        if let Some(ref eori) = self.eori {
            lines.push(format!("EORI: {eori}"));
        }
        if let Some(ref contact) = self.contact {
            lines.push(format!("Contact: {contact}"));
        }
        lines
    }
}

/// Line item on an international customs commercial invoice with 8-digit HS code and COO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommercialInvoiceLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    /// 8-digit Harmonized System tariff code (e.g. `"85030099"` or `"8503.00.99"`).
    pub hs_code: String,
    /// ISO 3166-1 alpha-2 Country of Origin (e.g. `"US"`, `"DE"`, `"MX"`).
    pub country_of_origin: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_mass_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_mass_kg: Decimal,
}

/// Complete payload for an International Customs Commercial Invoice PDF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommercialInvoiceData {
    pub invoice_number: String,
    pub invoice_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awb_or_bl_number: Option<String>,
    pub incoterm: Incoterm,
    pub incoterm_place: String,
    pub currency: Currency,
    /// Optional secondary customs / reporting currency and FX rate (`1 currency = rate * secondary`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_currency: Option<Currency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_fx_rate: Option<Decimal>,
    pub exporter: CustomsParty,
    pub importer: CustomsParty,
    pub reason_for_export: String,
    pub total_packages: u32,
    pub lines: Vec<CommercialInvoiceLine>,
    #[serde(default)]
    pub freight_cost: Decimal,
    #[serde(default)]
    pub insurance_cost: Decimal,
    /// Exporter origin & customs truth declaration printed at the bottom.
    pub origin_declaration: String,
    pub signatory_name: String,
    pub signatory_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_uri_override: Option<String>,
    #[serde(default = "default_a4")]
    pub page_size_a4: bool,
}

fn default_a4() -> bool {
    true
}

/// Renders an international Customs Commercial Invoice PDF with Exporter/Importer tax IDs
/// (EIN / USt-IdNr / RFC), Incoterms (`DAP`/`EXW`/`FOB`), 8-digit HS codes, Country of Origin
/// per line, net & gross mass, multi-currency totals, and formal exporter origin declaration.
pub fn render_commercial_invoice_pdf(data: &CommercialInvoiceData) -> PdfResult<Vec<u8>> {
    if data.invoice_number.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "commercial invoice number cannot be empty".into(),
        ));
    }
    if data.lines.is_empty() {
        return Err(PdfError::InvalidInput(format!(
            "commercial invoice '{}' must have at least one line",
            data.invoice_number
        )));
    }
    // Validate 8-digit HS codes (ignoring punctuation dots/spaces).
    for l in &data.lines {
        let digits: String = l.hs_code.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() < 8 {
            return Err(PdfError::InvalidInput(format!(
                "commercial invoice line {} HS code '{}' must contain at least 8 digits",
                l.line_no, l.hs_code
            )));
        }
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::new(
        format!("Commercial Invoice {}", data.invoice_number),
        format!(
            "Commercial Invoice {} · {} {} · Exporter: {}",
            data.invoice_number, data.incoterm, data.incoterm_place, data.exporter.legal_name
        ),
    );
    meta.subject = format!(
        "International Customs Commercial Invoice {}",
        data.invoice_number
    );
    meta.author = data.exporter.legal_name.clone();
    meta.header_eyebrow = Some(data.exporter.legal_name.clone());
    meta.show_barcode = true;

    let mut doc = PdfDocument::new(page_size, meta);

    let incoterm_badge = format!("INCOTERMS 2020: {} {}", data.incoterm, data.incoterm_place);
    let route_badge = format!(
        "{} -> {}",
        data.exporter.country_iso2, data.importer.country_iso2
    );
    let subtitle = format!(
        "International Customs Invoice · Reason: {} · Currency: {}",
        data.reason_for_export, data.currency
    );
    let qr_uri = data
        .qr_uri_override
        .clone()
        .unwrap_or_else(|| format!("bomcad://customs-invoice/{}", data.invoice_number));

    doc.draw_header_banner(
        "COMMERCIAL INVOICE",
        &data.invoice_number,
        &subtitle,
        &[
            (incoterm_badge.as_str(), BadgeStyle::Teal),
            (route_badge.as_str(), BadgeStyle::Neutral),
        ],
        Some(&qr_uri),
        Some(&data.invoice_number),
    )?;

    doc.draw_kv_strip(&[
        ("Invoice Date", data.invoice_date.to_string()),
        (
            "Export Ref",
            data.export_reference.clone().unwrap_or_else(|| "-".into()),
        ),
        (
            "AWB / B/L No.",
            data.awb_or_bl_number.clone().unwrap_or_else(|| "-".into()),
        ),
        (
            "Incoterms",
            format!("{} {}", data.incoterm, data.incoterm_place),
        ),
        ("Packages", data.total_packages.to_string()),
        ("Currency", data.currency.to_string()),
    ]);

    doc.draw_two_column_cards(
        "Exporter / Shipper",
        &data.exporter.display_lines(),
        "Importer / Consignee",
        &data.importer.display_lines(),
    );

    // Customs Line Table.
    doc.draw_section_heading("Customs Schedule & Valuation");
    let columns = vec![
        TableColumn::new("Ln", 24.0, Align::Center),
        TableColumn::new("Part & Goods Description", 168.0, Align::Left),
        TableColumn::new("HS Code", 64.0, Align::Center),
        TableColumn::new("COO", 32.0, Align::Center),
        TableColumn::new("Qty", 46.0, Align::Right),
        TableColumn::new("Net kg", 46.0, Align::Right),
        TableColumn::new("Unit Value", 68.0, Align::Right),
        TableColumn::new("Total Value", 75.0, Align::Right),
    ];

    let mut subtotal = Decimal::ZERO;
    let mut total_net_kg = Decimal::ZERO;
    let mut total_gross_kg = Decimal::ZERO;
    let mut rows = Vec::with_capacity(data.lines.len());

    for l in &data.lines {
        let ext = Money::new(l.quantity * l.unit_value, data.currency).rounded();
        subtotal += ext.amount;
        total_net_kg += l.net_mass_kg;
        total_gross_kg += l.gross_mass_kg;

        rows.push(TableRow::new(vec![
            CellContent::Monospace(l.line_no.to_string()),
            CellContent::Text(format!("{} — {}", l.part_id, l.description)),
            CellContent::Monospace(l.hs_code.clone()),
            CellContent::Bold(l.country_of_origin.to_ascii_uppercase()),
            CellContent::Monospace(format!("{} {}", format_qty(l.quantity), l.unit.code())),
            CellContent::Monospace(format_fixed(l.net_mass_kg, 2)),
            CellContent::Monospace(format_unit_price(l.unit_value, data.currency)),
            CellContent::Monospace(format_amount(ext.amount, data.currency)),
        ]));
    }
    doc.draw_table(&columns, &rows);

    let grand_total = subtotal + data.freight_cost + data.insurance_cost;
    let mut totals = vec![
        (
            "Total Net Mass / Gross Mass",
            format!(
                "{} / {} kg",
                format_fixed(total_net_kg, 2),
                format_fixed(total_gross_kg, 2)
            ),
            false,
        ),
        (
            "Goods Subtotal",
            format_money(Money::new(subtotal, data.currency)),
            false,
        ),
    ];
    if !data.freight_cost.is_zero() {
        totals.push((
            "International Freight",
            format_money(Money::new(data.freight_cost, data.currency)),
            false,
        ));
    }
    if !data.insurance_cost.is_zero() {
        totals.push((
            "Marine / Cargo Insurance",
            format_money(Money::new(data.insurance_cost, data.currency)),
            false,
        ));
    }
    totals.push((
        "TOTAL CUSTOMS VALUE",
        format_money(Money::new(grand_total, data.currency)),
        true,
    ));

    if let (Some(sec_ccy), Some(fx)) = (data.secondary_currency, data.secondary_fx_rate)
        && sec_ccy != data.currency
        && fx > Decimal::ZERO
    {
        let converted = Money::new(grand_total * fx, sec_ccy);
        totals.push((
            "Customs Reporting Equiv.",
            format!("{} (@ {})", format_money(converted), fx.normalize()),
            false,
        ));
    }
    doc.draw_totals_box(&totals);

    // Exporter origin & customs compliance declaration.
    doc.draw_callout_box(
        "Exporter Origin & Customs Declaration",
        &[
            data.origin_declaration.clone(),
            "I hereby certify that the information on this commercial invoice is true and correct, \
             and that the contents, HS tariff classifications, and countries of origin are as stated above."
                .to_string(),
        ],
    );

    doc.draw_signature_block(&[
        (
            "Authorized Exporter Signatory",
            Some(format!("{} ({})", data.signatory_name, data.signatory_title)),
        ),
        ("Date", Some(data.invoice_date.to_string())),
        ("Company Stamp / Signature", None),
    ]);

    doc.finish()
}
