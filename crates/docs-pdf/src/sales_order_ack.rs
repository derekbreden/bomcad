//! Printable Sales Order Acknowledgement / Confirmation PDF generator (`render_sales_order_ack_pdf`).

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

/// Single order line printed on a Sales Order Acknowledgement PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderAckLine {
    pub line_no: u32,
    pub part_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub unit: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promised_date: Option<NaiveDate>,
}

/// Complete payload for rendering a white-label Sales Order Acknowledgement / Confirmation PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderAckDoc {
    pub order_id: String,
    pub branding: CompanyBranding,
    pub order_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_ship_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promised_ship_date: Option<NaiveDate>,
    pub currency: Currency,
    #[serde(default)]
    pub status: String,
    pub payment_terms: String,
    pub bill_to: PartyAddress,
    pub ship_to: PartyAddress,
    pub lines: Vec<SalesOrderAckLine>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub freight_amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_block: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized_by: Option<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Renders a production Sales Order Acknowledgement / Confirmation PDF with company branding,
/// Bill-To & Ship-To cards, itemized line schedule (Part, Rev, Description, Qty, Unit Price,
/// Extended Total, Promised Date), subtotal/tax/total, credit/delivery status notice, and
/// authorized confirmation block.
pub fn render_sales_order_ack_pdf(data: &SalesOrderAckDoc) -> PdfResult<Vec<u8>> {
    if data.order_id.trim().is_empty() {
        return Err(PdfError::InvalidInput("order_id cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }
    if data.lines.is_empty() {
        return Err(PdfError::InvalidInput(format!(
            "sales order '{}' must contain at least one line item",
            data.order_id
        )));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::from_branding(
        format!("Sales Order Acknowledgement {}", data.order_id),
        format!(
            "{} · Sales Order Acknowledgement {}",
            data.branding.legal_name, data.order_id
        ),
        &data.branding,
    );
    meta.subject = format!(
        "Sales Order Confirmation {} for {}",
        data.order_id, data.bill_to.name
    );

    let mut doc = PdfDocument::new(page_size, meta);

    let status_upper = if data.status.trim().is_empty() {
        "CONFIRMED".to_string()
    } else {
        data.status.trim().replace('_', " ").to_ascii_uppercase()
    };
    let status_style = match status_upper.as_str() {
        "CONFIRMED" | "SHIPPED" | "INVOICED" | "CLOSED" => BadgeStyle::Pass,
        "CANCELLED" | "CANCELED" => BadgeStyle::Fail,
        "DRAFT" => BadgeStyle::Neutral,
        _ => BadgeStyle::Teal,
    };

    let has_credit_hold = data
        .credit_status
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("hold") || s.to_ascii_lowercase().contains("block"));
    let has_delivery_block = data
        .delivery_block
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());

    let mut badges: Vec<(&str, BadgeStyle)> = vec![(status_upper.as_str(), status_style)];
    if has_credit_hold {
        badges.push(("CREDIT REVIEW", BadgeStyle::Warn));
    }
    if has_delivery_block {
        badges.push(("DELIVERY HOLD", BadgeStyle::Warn));
    }

    let subtitle = match data.customer_po.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(po) => format!(
            "{} · Customer PO {} · {}",
            data.branding.legal_name, po, data.currency
        ),
        None => format!("{} · {}", data.branding.legal_name, data.currency),
    };
    let qr_uri = format!("bomcad://sales/orders/{}", data.order_id);
    let barcode_opt = data.branding.show_barcode.then_some(data.order_id.as_str());

    doc.draw_header_banner(
        "SALES ORDER ACKNOWLEDGEMENT",
        &data.order_id,
        &subtitle,
        &badges,
        Some(&qr_uri),
        barcode_opt,
    )?;

    let req_date_str = data
        .requested_ship_date
        .map(|d| d.to_string())
        .unwrap_or_else(|| "Per Schedule".to_string());
    let prom_date_str = data
        .promised_ship_date
        .or(data.requested_ship_date)
        .map(|d| d.to_string())
        .unwrap_or_else(|| "TBD".to_string());
    let po_str = data
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-")
        .to_string();

    doc.draw_kv_strip(&[
        ("Sales Order #", data.order_id.clone()),
        ("Order Date", data.order_date.to_string()),
        ("Customer PO #", po_str),
        ("Requested Ship", req_date_str),
        ("Promised Ship", prom_date_str),
        ("Payment Terms", data.payment_terms.clone()),
    ]);

    doc.draw_two_column_cards(
        "Bill To",
        &data.bill_to.display_lines(),
        "Ship To",
        &data.ship_to.display_lines(),
    );

    doc.draw_section_heading("Confirmed Order Line Items");
    let columns = vec![
        TableColumn::new("Line", 28.0, Align::Center),
        TableColumn::new("Part ID", 78.0, Align::Left),
        TableColumn::new("Rev", 32.0, Align::Center),
        TableColumn::new("Description", 150.0, Align::Left),
        TableColumn::new("Qty", 44.0, Align::Right),
        TableColumn::new("Unit Price", 68.0, Align::Right),
        TableColumn::new("Ext Total", 76.0, Align::Right),
        TableColumn::new("Promised", 64.0, Align::Center),
    ];

    let mut subtotal = Decimal::ZERO;
    let mut rows = Vec::with_capacity(data.lines.len());
    for line in &data.lines {
        let ext = (line.qty * line.unit_price).round_dp(data.currency.minor_units());
        subtotal += ext;
        let rev = line
            .revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|r| {
                if r.to_ascii_lowercase().starts_with("rev") {
                    r.to_string()
                } else {
                    format!("Rev {r}")
                }
            })
            .unwrap_or_else(|| "-".to_string());
        let promised = line
            .promised_date
            .or(data.promised_ship_date)
            .or(data.requested_ship_date)
            .map(|d| d.to_string())
            .unwrap_or_else(|| "-".to_string());
        let qty_str = if line.unit.trim().is_empty() {
            format_qty(line.qty)
        } else {
            format!("{} {}", format_qty(line.qty), line.unit.trim())
        };

        rows.push(TableRow::new(vec![
            CellContent::Monospace(line.line_no.to_string()),
            CellContent::Monospace(line.part_id.clone()),
            CellContent::Monospace(rev),
            CellContent::Text(line.description.clone()),
            CellContent::Monospace(qty_str),
            CellContent::Monospace(format_unit_price(line.unit_price, data.currency)),
            CellContent::Monospace(format_amount(ext, data.currency)),
            CellContent::Monospace(promised),
        ]));
    }
    doc.draw_table(&columns, &rows);

    let grand_total = subtotal + data.freight_amount + data.tax_amount;
    let mut totals = vec![(
        "Subtotal",
        format_money(Money::new(subtotal, data.currency)),
        false,
    )];
    if !data.freight_amount.is_zero() {
        totals.push((
            "Freight / Handling",
            format_money(Money::new(data.freight_amount, data.currency)),
            false,
        ));
    }
    if !data.tax_amount.is_zero() {
        totals.push((
            "Estimated Tax",
            format_money(Money::new(data.tax_amount, data.currency)),
            false,
        ));
    }
    totals.push((
        "ORDER TOTAL",
        format_money(Money::new(grand_total, data.currency)),
        true,
    ));
    doc.draw_totals_box(&totals);

    // Credit & Delivery Status Notice + Notes.
    let mut notice_lines = Vec::new();
    let credit_label = data
        .credit_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Approved");
    let deliv_label = data
        .delivery_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|b| format!("Delivery Hold ({b})"))
        .unwrap_or_else(|| "Cleared for Scheduled Shipment".to_string());
    let billing_label = data
        .billing_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|b| format!(" | Billing Hold: {b}"))
        .unwrap_or_default();
    notice_lines.push(format!(
        "Credit Status: {credit_label}   |   Delivery Status: {deliv_label}{billing_label}"
    ));
    notice_lines.push(format!(
        "Please review quantities, part revisions, pricing, and ship-to address on Sales Order {} and notify {} immediately of any discrepancies.",
        data.order_id, data.branding.legal_name
    ));
    for n in &data.notes {
        let t = n.trim();
        if !t.is_empty() {
            notice_lines.push(t.to_string());
        }
    }
    doc.draw_callout_box("Order Confirmation & Delivery Status Notice", &notice_lines);

    let auth_by = data
        .authorized_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("local-owner"))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| data.branding.legal_name.clone());
    doc.draw_signature_block(&[
        ("Authorized Order Confirmation", Some(auth_by)),
        ("Confirmation Date", Some(data.order_date.to_string())),
        ("Customer Reference", data.customer_po.clone()),
    ]);

    doc.finish()
}
