//! White-label Quote / Estimate PDF generator (`render_quote_pdf`).
//!
//! Supports BOTH:
//! - Standard multi-line service/product estimates (e.g., landscaping/mulch quotes with
//!   property address & customer acceptance signature block), and
//! - Mutually exclusive Quantity-Break Matrix quotes (e.g., CNC job-shop quotes for
//!   Qty 1 / 5 / 10 / 25 with lead times, setup/NRE notes, material spec, revision,
//!   and valid-until date — NEVER summing mutually exclusive quantity tiers).

use bomcad_erp_core::{CompanyBranding, Currency, Money};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{
    format_amount, format_money, format_qty, format_unit_price, PartyAddress, PdfError, PdfResult,
};

/// Single additive line item on a standard service or product estimate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteLineItem {
    pub line_no: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_code: Option<String>,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(default = "default_unit_ea")]
    pub unit: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub taxable: bool,
}

fn default_unit_ea() -> String {
    "ea".to_string()
}

/// Single standalone option in a mutually exclusive quantity-break pricing matrix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QtyBreakTier {
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub setup_nre_fee: Decimal,
    /// The lead time quoted for this option, when one was quoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl QtyBreakTier {
    /// Total cost if the buyer selects ONLY this single quantity-break option.
    pub fn option_total(&self, currency: Currency) -> Decimal {
        let ext = Money::new(self.quantity * self.unit_price, currency)
            .rounded()
            .amount;
        let setup = Money::new(self.setup_nre_fee, currency).rounded().amount;
        ext + setup
    }
}

/// Pricing model for [`QuotePdfDoc`]: either additive line items OR mutually exclusive qty breaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum QuotePricing {
    /// Standard additive estimate (e.g., residential mulch/edging or fixed-scope service quote).
    LineItems {
        lines: Vec<QuoteLineItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tax_rate_pct: Option<Decimal>,
        #[serde(default, with = "rust_decimal::serde::str")]
        tax_amount: Decimal,
        #[serde(default, with = "rust_decimal::serde::str")]
        discount_amount: Decimal,
    },
    /// Mutually exclusive quantity-break pricing matrix (e.g., CNC Qty 1 / 5 / 10 / 25).
    /// Tiers represent independent ordering options and are NEVER summed together.
    QtyBreakMatrix {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part_number: Option<String>,
        part_description: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        material_spec: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_spec: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup_nre_amount: Option<Decimal>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup_nre_note: Option<String>,
        tiers: Vec<QtyBreakTier>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteState {
    Open,
    Accepted,
    Converted,
    Declined,
    Expired,
    Superseded,
}

/// What the priced offer is in the record it prints from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteKind {
    /// A sales quote.
    Quotation(QuoteState),
    /// An estimate written as the customer's copy.
    Estimate,
}

impl Default for QuoteKind {
    fn default() -> Self {
        Self::Quotation(QuoteState::Open)
    }
}

impl QuoteKind {
    fn closed_badge(self) -> Option<(&'static str, BadgeStyle)> {
        match self {
            Self::Estimate | Self::Quotation(QuoteState::Open) => None,
            Self::Quotation(QuoteState::Accepted) => Some(("ACCEPTED", BadgeStyle::Neutral)),
            Self::Quotation(QuoteState::Converted) => Some(("ORDER PLACED", BadgeStyle::Neutral)),
            Self::Quotation(QuoteState::Declined) => Some(("DECLINED", BadgeStyle::Neutral)),
            Self::Quotation(QuoteState::Expired) => Some(("EXPIRED", BadgeStyle::Warn)),
            Self::Quotation(QuoteState::Superseded) => Some(("SUPERSEDED", BadgeStyle::Warn)),
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::Quotation(_) => "QUOTATION",
            Self::Estimate => "ESTIMATE",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Quotation(_) => "Quote",
            Self::Estimate => "Estimate",
        }
    }
}

/// Complete white-label Quote / Estimate PDF payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotePdfDoc {
    #[serde(default)]
    pub kind: QuoteKind,
    pub quote_number: String,
    pub quote_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<NaiveDate>,
    pub currency: Currency,
    pub branding: CompanyBranding,
    pub customer: PartyAddress,
    /// Optional service site / residential property address (e.g. landscaping job site).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_or_property_address: Option<PartyAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_terms: Option<String>,
    pub pricing: QuotePricing,
    #[serde(default)]
    pub scope_notes: Vec<String>,
    #[serde(default)]
    pub terms_and_conditions: Vec<String>,
    #[serde(default = "default_true")]
    pub include_acceptance_signature: bool,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn default_true() -> bool {
    true
}

/// Renders a white-label Quote / Estimate PDF for either a standard line-item service estimate
/// or a mutually exclusive quantity-break manufacturing quote.
pub fn render_quote_pdf(data: &QuotePdfDoc) -> PdfResult<Vec<u8>> {
    if data.quote_number.trim().is_empty() {
        return Err(PdfError::InvalidInput("quote_number cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }
    let closed = data.kind.closed_badge();
    let valid_until = data.valid_until.filter(|_| closed.is_none());
    if let Some(valid_until) = valid_until
        && valid_until < data.quote_date
    {
        return Err(PdfError::InvalidInput(format!(
            "quote valid_until ({valid_until}) cannot precede quote_date ({})",
            data.quote_date
        )));
    }

    match &data.pricing {
        QuotePricing::LineItems { lines, .. } => {
            if lines.is_empty() {
                return Err(PdfError::InvalidInput(format!(
                    "quote '{}' must include at least one line item",
                    data.quote_number
                )));
            }
        }
        QuotePricing::QtyBreakMatrix { tiers, .. } => {
            if tiers.is_empty() {
                return Err(PdfError::InvalidInput(format!(
                    "qty-break quote '{}' must include at least one quantity tier",
                    data.quote_number
                )));
            }
            for tier in tiers {
                if tier.quantity <= Decimal::ZERO {
                    return Err(PdfError::InvalidInput(
                        "qty-break tier quantity must be positive".into(),
                    ));
                }
            }
        }
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let mut meta = DocumentMeta::from_branding(
        format!("{} {} — {}", data.kind.noun(), data.quote_number, data.branding.legal_name),
        match valid_until {
            Some(day) => format!(
                "{} · {} {} · Valid Until {day}",
                data.branding.legal_name,
                data.kind.noun(),
                data.quote_number
            ),
            None => format!(
                "{} · {} {}",
                data.branding.legal_name,
                data.kind.noun(),
                data.quote_number
            ),
        },
        &data.branding,
    );
    meta.subject = format!(
        "{} {} for {}",
        data.kind.noun(),
        data.quote_number,
        data.customer.name
    );

    let mut doc = PdfDocument::new(page_size, meta);

    let valid_badge = valid_until.map(|day| format!("VALID UNTIL {day}"));
    let mut badges: Vec<(&str, BadgeStyle)> = Vec::new();
    if matches!(data.pricing, QuotePricing::QtyBreakMatrix { .. }) {
        badges.push(("QUANTITY OPTIONS", BadgeStyle::Teal));
    }
    if let Some(badge) = closed {
        badges.push(badge);
    } else if let Some(ref vb) = valid_badge {
        badges.push((vb.as_str(), BadgeStyle::Neutral));
    }
    let subtitle = match &data.project_title {
        Some(title) if !title.trim().is_empty() => {
            format!("{} · Currency: {}", title.trim(), data.currency)
        }
        _ => format!("Prepared for {} · Currency: {}", data.customer.name, data.currency),
    };

    doc.draw_header_banner(
        data.kind.heading(),
        &data.quote_number,
        &subtitle,
        &badges,
        Some(&data.quote_number),
    )?;

    let date_label = match data.kind {
        QuoteKind::Quotation(_) => "Quote Date",
        QuoteKind::Estimate => "Estimate Date",
    };
    let mut kv = vec![(date_label, data.quote_date.to_string())];
    if let Some(day) = valid_until {
        kv.push(("Valid Until", day.to_string()));
    }
    kv.push(("Currency", data.currency.to_string()));
    if let Some(terms) = data.payment_terms.as_deref().filter(|s| !s.trim().is_empty()) {
        kv.push(("Payment Terms", terms.trim().to_string()));
    }
    if let QuotePricing::QtyBreakMatrix {
        part_number: Some(part_number),
        revision,
        ..
    } = &data.pricing
    {
        kv.push((
            "Part / Rev",
            match revision.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(rev) => format!("{part_number} Rev {rev}"),
                None => part_number.clone(),
            },
        ));
    }
    doc.draw_kv_strip(&kv);

    let from_lines = branding_address_lines(&data.branding);
    doc.draw_two_column_cards(
        "From",
        &from_lines,
        "Prepared For",
        &data.customer.display_lines(),
    );

    if let Some(ref prop) = data.service_or_property_address {
        let mut prop_lines = prop.display_lines();
        if let Some(ref title) = data.project_title
            && !title.trim().is_empty()
        {
            prop_lines.push(format!("Project: {}", title.trim()));
        }
        doc.draw_callout_box("Service / Property Location", &prop_lines);
    }

    match &data.pricing {
        QuotePricing::LineItems {
            lines,
            tax_rate_pct,
            tax_amount,
            discount_amount,
        } => {
            doc.draw_section_heading("Scope & Estimate Breakdown");
            let with_units = lines.iter().any(|l| !l.unit.trim().is_empty());
            let longest_code = lines.iter()
                .filter_map(|line| line.item_code.as_deref())
                .map(|code| code.trim().chars().count())
                .max()
                .unwrap_or(0);
            let stack_items = matches!(data.kind, QuoteKind::Quotation(_)) && longest_code > 14;
            let with_items = longest_code > 0 && !stack_items;
            let description_w = 206.0
                + if with_units { 0.0 } else { 42.0 }
                + if with_items { 0.0 } else { 76.0 };
            let mut columns = vec![TableColumn::new("Ln", 28.0, Align::Center)];
            if with_items {
                columns.push(TableColumn::new("Item", 76.0, Align::Left));
            }
            let heading = if stack_items { "Part / Description" } else { "Description" };
            columns.push(TableColumn::new(heading, description_w, Align::Left));
            columns.push(TableColumn::new("Qty", 48.0, Align::Right));
            if with_units {
                columns.push(TableColumn::new("Unit", 42.0, Align::Center));
            }
            columns.push(TableColumn::new("Unit Price", 68.0, Align::Right));
            columns.push(TableColumn::new("Amount", 72.0, Align::Right));

            let mut subtotal = Decimal::ZERO;
            let mut rows = Vec::with_capacity(lines.len());
            for l in lines {
                let ext = Money::new(l.quantity * l.unit_price, data.currency)
                    .rounded()
                    .amount;
                subtotal += ext;
                let mut cells = vec![CellContent::Monospace(l.line_no.to_string())];
                if with_items {
                    cells.push(CellContent::Monospace(l.item_code.clone().unwrap_or_default()));
                }
                let description = match l.item_code.as_deref() {
                    Some(code) if stack_items && !code.is_empty() => format!("{code}\n{}", l.description),
                    _ => l.description.clone(),
                };
                cells.push(CellContent::Text(description));
                cells.push(CellContent::Monospace(format_qty(l.quantity)));
                if with_units {
                    cells.push(CellContent::Text(l.unit.clone()));
                }
                cells.push(CellContent::Monospace(format_unit_price(l.unit_price, data.currency)));
                cells.push(CellContent::Monospace(format_amount(ext, data.currency)));
                rows.push(TableRow::new(cells));
            }
            doc.draw_table(&columns, &rows);

            let discount = Money::new(*discount_amount, data.currency).rounded().amount;
            let tax = Money::new(*tax_amount, data.currency).rounded().amount;
            let estimated_total = subtotal - discount + tax;

            let mut totals = vec![(
                "Subtotal",
                format_money(Money::new(subtotal, data.currency)),
                false,
            )];
            if !discount.is_zero() {
                totals.push((
                    "Discount",
                    format!("-{}", format_money(Money::new(discount, data.currency))),
                    false,
                ));
            }
            let tax_label = match tax_rate_pct {
                Some(pct) => format!("Estimated Tax ({}%)", pct.normalize()),
                None => "Estimated Tax".to_string(),
            };
            totals.push((
                tax_label.as_str(),
                format_money(Money::new(tax, data.currency)),
                false,
            ));
            totals.push((
                "ESTIMATED TOTAL",
                format_money(Money::new(estimated_total, data.currency)),
                true,
            ));
            doc.draw_totals_box(&totals);
        }
        QuotePricing::QtyBreakMatrix {
            part_number,
            part_description,
            revision,
            material_spec,
            finish_spec,
            setup_nre_amount,
            setup_nre_note,
            tiers,
        } => {
            doc.draw_section_heading("Part & Manufacturing Specification");
            let mut spec_kv = Vec::new();
            for (label, value) in [
                ("Part Number", part_number),
                ("Revision", revision),
                ("Material Spec", material_spec),
                ("Finish / Process", finish_spec),
            ] {
                if let Some(text) = value.as_ref().filter(|s| !s.trim().is_empty()) {
                    spec_kv.push((label, text.clone()));
                }
            }
            if let Some(nre) = setup_nre_amount {
                spec_kv.push((
                    "One-Time Setup / NRE",
                    format_money(Money::new(*nre, data.currency)),
                ));
            }
            if !spec_kv.is_empty() {
                doc.draw_kv_strip(&spec_kv);
            }

            let mut part_notes = vec![format!("Part Description: {part_description}")];
            if let Some(nre_note) = setup_nre_note
                && !nre_note.trim().is_empty()
            {
                part_notes.push(format!("Setup / NRE Note: {}", nre_note.trim()));
            }
            if closed.is_none() {
                part_notes.push(
                    "Each quantity has its own price. Choose one quantity for your purchase order."
                        .to_string(),
                );
            }
            doc.draw_callout_box("Part details", &part_notes);

            doc.draw_section_heading("Price by quantity");
            let setup = tiers.iter().any(|t| !t.setup_nre_fee.is_zero());
            let lead = tiers.iter().any(|t| t.lead_time.is_some());
            let notes = tiers.iter().any(|t| t.notes.is_some());
            let reserved = if setup { 74.0 } else { 0.0 }
                + if lead { 96.0 } else { 0.0 }
                + if notes { 98.0 } else { 0.0 };
            let spare = (268.0 - reserved) / 4.0;
            let mut columns = vec![
                TableColumn::new("Option", 46.0 + spare, Align::Center),
                TableColumn::new("Order Qty", 56.0 + spare, Align::Right),
                TableColumn::new("Unit Price", 82.0 + spare, Align::Right),
            ];
            if setup {
                columns.push(TableColumn::new("Setup / NRE", 74.0, Align::Right));
            }
            columns.push(TableColumn::new("Option Total", 88.0 + spare, Align::Right));
            if lead {
                columns.push(TableColumn::new("Est. Lead Time", 96.0, Align::Left));
            }
            if notes {
                columns.push(TableColumn::new("Notes", 98.0, Align::Left));
            }
            let mut rows = Vec::with_capacity(tiers.len());
            for (idx, tier) in tiers.iter().enumerate() {
                let mut cells = vec![
                    CellContent::Badge(format!("OPT {}", idx + 1), BadgeStyle::Teal),
                    CellContent::Bold(format_qty(tier.quantity)),
                    CellContent::Monospace(format!(
                        "{} {}",
                        format_unit_price(tier.unit_price, data.currency),
                        data.currency
                    )),
                ];
                if setup {
                    cells.push(CellContent::Monospace(if tier.setup_nre_fee.is_zero() {
                        "Included".to_string()
                    } else {
                        format_money(Money::new(tier.setup_nre_fee, data.currency))
                    }));
                }
                cells.push(CellContent::Bold(format_money(Money::new(tier.option_total(data.currency), data.currency))));
                if lead {
                    cells.push(CellContent::Text(tier.lead_time.clone().unwrap_or_default()));
                }
                if notes {
                    cells.push(CellContent::Text(tier.notes.clone().unwrap_or_default()));
                }
                rows.push(TableRow::new(cells));
            }
            doc.draw_table(&columns, &rows);
        }
    }

    if !data.scope_notes.is_empty() {
        doc.draw_callout_box("Scope & Deliverables", &data.scope_notes);
    }

    let mut terms = data.terms_and_conditions.clone();
    if terms.is_empty()
        && let Some(day) = valid_until
    {
        terms.push(format!(
            "This {} is valid through {day}. Pricing and lead times are subject to confirmation after expiration.",
            data.kind.noun().to_ascii_lowercase()
        ));
    }
    if !data.branding.remit_to_note.trim().is_empty() {
        terms.push(format!("Payment / Remit-To: {}", data.branding.remit_to_note.trim()));
    }
    if !terms.is_empty() {
        doc.draw_callout_box("Terms & Conditions", &terms);
    }

    if data.include_acceptance_signature && closed.is_none() {
        let mut slots: Vec<(&str, Option<String>)> = vec![
            ("Customer Authorized Signature", None),
            ("Printed Name & Title", None),
            ("Acceptance Date", None),
        ];
        if matches!(data.pricing, QuotePricing::QtyBreakMatrix { .. }) {
            slots.push(("Selected Option / Customer PO #", None));
        }
        doc.draw_signature_block(&slots);
    }

    doc.finish()
}

pub(crate) fn branding_address_lines(branding: &CompanyBranding) -> Vec<String> {
    let mut lines = vec![branding.legal_name.clone()];
    if !branding.street.trim().is_empty() {
        lines.push(branding.street.trim().to_string());
    }
    let mut city_state_zip = String::new();
    if !branding.city.trim().is_empty() {
        city_state_zip.push_str(branding.city.trim());
    }
    if !branding.state.trim().is_empty() {
        if !city_state_zip.is_empty() {
            city_state_zip.push_str(", ");
        }
        city_state_zip.push_str(branding.state.trim());
    }
    if !branding.postal_code.trim().is_empty() {
        if !city_state_zip.is_empty() {
            city_state_zip.push(' ');
        }
        city_state_zip.push_str(branding.postal_code.trim());
    }
    if !branding.country_iso2.trim().is_empty() && !city_state_zip.is_empty() {
        city_state_zip.push_str(&format!(" ({})", branding.country_iso2.trim()));
    }
    if !city_state_zip.is_empty() {
        lines.push(city_state_zip);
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
