//! Printable Purchase Order PDF generator (`render_purchase_order_pdf`).

use std::collections::BTreeSet;

use bomcad_erp_core::{Money, WbsId};
use bomcad_procure::{PoStatus, PurchaseOrder};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{
    format_amount, format_money, format_qty, format_unit_price, PartyAddress, PdfError, PdfResult,
};

/// Contextual party, terms, and layout details for rendering a [`PurchaseOrder`] as PDF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchaseOrderDocContext {
    pub buyer: PartyAddress,
    pub vendor: PartyAddress,
    pub ship_to: PartyAddress,
    /// Optional header-level ETO WBS tag; line-level WBS tags are also automatically collected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub payment_terms: String,
    pub delivery_terms: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping_method: Option<String>,
    #[serde(default)]
    pub freight_amount: Decimal,
    #[serde(default)]
    pub tax_amount: Decimal,
    #[serde(default)]
    pub notes: Vec<String>,
    /// Optional QR URI override; defaults to `bomcad://po/<po.id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_uri_override: Option<String>,
    #[serde(default = "default_letter")]
    pub page_size_a4: bool,
}

fn default_letter() -> bool {
    false
}

/// Renders a production-ready Purchase Order PDF with industrial teal header, vendor & ship-to
/// plant blocks, optional ETO WBS tag, itemized line table, currency totals, payment/delivery
/// terms, scannable Code128 PO barcode, and QR code linking `bomcad://po/<id>`.
pub fn render_purchase_order_pdf(
    po: &PurchaseOrder,
    ctx: &PurchaseOrderDocContext,
) -> PdfResult<Vec<u8>> {
    if po.id.trim().is_empty() {
        return Err(PdfError::InvalidInput("PO id cannot be empty".into()));
    }
    if po.lines.is_empty() {
        return Err(PdfError::InvalidInput(format!(
            "PO '{}' must contain at least one line item",
            po.id
        )));
    }

    let page_size = if ctx.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::new(
        format!("Purchase Order {}", po.id),
        format!(
            "PO {} · Company {} · Plant {} · {}",
            po.id, po.company, po.plant, ctx.buyer.name
        ),
    );
    meta.subject = format!("Purchase Order {} for Vendor {}", po.id, po.vendor_id);
    meta.author = ctx.buyer.name.clone();
    meta.header_eyebrow = Some(ctx.buyer.name.clone());
    meta.show_barcode = true;
    meta.created_at = po.created_at;

    let mut doc = PdfDocument::new(page_size, meta);

    // Collect distinct ETO WBS tags across header and lines.
    let mut wbs_tags: BTreeSet<String> = BTreeSet::new();
    if let Some(w) = &ctx.wbs_id {
        wbs_tags.insert(w.0.clone());
    }
    for line in &po.lines {
        if let Some(w) = &line.wbs_id {
            wbs_tags.insert(w.0.clone());
        }
    }

    let (status_label, status_style) = match po.status {
        PoStatus::Approved | PoStatus::Received | PoStatus::Invoiced | PoStatus::Closed => {
            (format_po_status(po.status), BadgeStyle::Pass)
        }
        PoStatus::PartiallyReceived => (format_po_status(po.status), BadgeStyle::Warn),
        PoStatus::Cancelled => (format_po_status(po.status), BadgeStyle::Fail),
        PoStatus::Draft => (format_po_status(po.status), BadgeStyle::Neutral),
    };

    let wbs_badge_text = if wbs_tags.is_empty() {
        None
    } else {
        Some(format!(
            "ETO WBS: {}",
            wbs_tags.iter().cloned().collect::<Vec<_>>().join(", ")
        ))
    };

    let mut badges: Vec<(&str, BadgeStyle)> = vec![(status_label.as_str(), status_style)];
    if let Some(ref wb) = wbs_badge_text {
        badges.push((wb.as_str(), BadgeStyle::Teal));
    }

    let subtitle = match &po.rfq_id {
        Some(rfq) => format!(
            "Company {} · Plant {} · Awarded from RFQ {}",
            po.company, po.plant, rfq
        ),
        None => format!("Company {} · Plant {}", po.company, po.plant),
    };
    let qr_uri = ctx
        .qr_uri_override
        .clone()
        .unwrap_or_else(|| format!("bomcad://po/{}", po.id));

    doc.draw_header_banner(
        "PURCHASE ORDER",
        &po.id,
        &subtitle,
        &badges,
        Some(&qr_uri),
        Some(&po.id),
    )?;

    // Metadata strip.
    let order_date = po.created_at.format("%Y-%m-%d").to_string();
    let approved_str = po
        .approved_at
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "Pending".into());
    let mut kv = vec![
        ("Order Date", order_date),
        ("Approved", approved_str),
        ("Vendor ID", po.vendor_id.0.clone()),
        ("Currency", po.currency.to_string()),
        ("Payment Terms", ctx.payment_terms.clone()),
        ("Delivery Terms", ctx.delivery_terms.clone()),
    ];
    if let Some(ref ship) = ctx.shipping_method {
        kv.push(("Ship Via", ship.clone()));
    }
    doc.draw_kv_strip(&kv);

    // Vendor & Ship-To Plant address cards.
    let mut vendor_lines = ctx.vendor.display_lines();
    vendor_lines.push(format!("Vendor Code: {}", po.vendor_id));
    let mut ship_to_lines = ctx.ship_to.display_lines();
    ship_to_lines.push(format!("Receiving Plant: {}", po.plant));
    if let Some(ref w) = ctx.wbs_id {
        ship_to_lines.push(format!("Project / WBS (Q-Stock): {w}"));
    }
    doc.draw_two_column_cards("Vendor / Supplier", &vendor_lines, "Ship To Plant", &ship_to_lines);

    // Itemized PO Line Table.
    doc.draw_section_heading("Order Line Items");
    let columns = vec![
        TableColumn::new("Line", 32.0, Align::Center),
        TableColumn::new("Part ID", 88.0, Align::Left),
        TableColumn::new("Description / Delivery / WBS", 190.0, Align::Left),
        TableColumn::new("Qty", 52.0, Align::Right),
        TableColumn::new("UoM", 34.0, Align::Center),
        TableColumn::new("Unit Price", 68.0, Align::Right),
        TableColumn::new("Extended", 76.0, Align::Right),
    ];

    let mut subtotal = Decimal::ZERO;
    let mut rows = Vec::with_capacity(po.lines.len());
    for line in &po.lines {
        let ext = line.extended_ordered(po.currency);
        subtotal += ext.amount;

        let mut desc = line.description.clone();
        let mut tags = Vec::new();
        if let Some(exp) = line.expected_delivery {
            tags.push(format!("Req: {exp}"));
        }
        if let Some(ref w) = line.wbs_id {
            tags.push(format!("WBS: {w}"));
        }
        if !tags.is_empty() {
            desc.push('\n');
            desc.push_str(&tags.join(" · "));
        }

        rows.push(TableRow::new(vec![
            CellContent::Monospace(line.line_no.to_string()),
            CellContent::Monospace(line.part_id.0.clone()),
            CellContent::Text(desc),
            CellContent::Monospace(format_qty(line.ordered_qty)),
            CellContent::Text(line.unit.code().to_string()),
            CellContent::Monospace(format_unit_price(line.unit_price, po.currency)),
            CellContent::Monospace(format_amount(ext.amount, po.currency)),
        ]));
    }
    doc.draw_table(&columns, &rows);

    // Currency totals block.
    let grand_total = subtotal + ctx.freight_amount + ctx.tax_amount;
    let mut totals = vec![(
        "Subtotal",
        format_money(Money::new(subtotal, po.currency)),
        false,
    )];
    if !ctx.freight_amount.is_zero() {
        totals.push((
            "Freight / Handling",
            format_money(Money::new(ctx.freight_amount, po.currency)),
            false,
        ));
    }
    if !ctx.tax_amount.is_zero() {
        totals.push((
            "Estimated Tax",
            format_money(Money::new(ctx.tax_amount, po.currency)),
            false,
        ));
    }
    totals.push((
        "TOTAL ORDER VALUE",
        format_money(Money::new(grand_total, po.currency)),
        true,
    ));
    if po.currency != po.functional_currency {
        let fn_total = Money::new(grand_total * po.fx_rate_to_functional, po.functional_currency);
        totals.push((
            "Functional Equiv.",
            format!(
                "{} (@ {})",
                format_money(fn_total),
                po.fx_rate_to_functional.normalize()
            ),
            false,
        ));
    }
    doc.draw_totals_box(&totals);

    // Payment / Delivery Terms & Notes.
    let mut term_lines = vec![
        format!(
            "Payment Terms: {}   |   Delivery Terms: {}   |   Bill To: {}",
            ctx.payment_terms, ctx.delivery_terms, ctx.buyer.name
        ),
        format!(
            "Reference PO number {} on all packing slips, shipping labels, certificates of conformance, and vendor invoices.",
            po.id
        ),
    ];
    term_lines.extend(ctx.notes.iter().cloned());
    doc.draw_callout_box("Terms, Billing & Delivery Instructions", &term_lines);

    // Approval signatures.
    doc.draw_signature_block(&[
        ("Prepared / Requested By", Some(po.created_by.clone())),
        ("Authorized Buyer Approval", po.approved_by.clone()),
        ("Vendor Acknowledgment & Date", None),
    ]);

    doc.finish()
}

fn format_po_status(status: PoStatus) -> String {
    match status {
        PoStatus::Draft => "DRAFT",
        PoStatus::Approved => "APPROVED",
        PoStatus::PartiallyReceived => "PARTIALLY RECEIVED",
        PoStatus::Received => "RECEIVED",
        PoStatus::Invoiced => "INVOICED",
        PoStatus::Closed => "CLOSED",
        PoStatus::Cancelled => "CANCELLED",
    }
    .to_string()
}
