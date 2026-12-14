//! Printable Purchase Order PDF generator (`render_purchase_order_pdf`).

use std::collections::{BTreeMap, BTreeSet};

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

/// Optional per-line supplier & drawing metadata (drawing revision and vendor part number)
/// keyed by `PoLine::line_no`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLineExtraMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_part_number: Option<String>,
}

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

/// Renders a production-ready Purchase Order PDF with industrial teal header, vendor, ship-to
/// plant, and bill-to blocks, optional ETO WBS tag, itemized line table (including drawing revision
/// and vendor part number when supplied), currency totals, Incoterms 2020 & payment terms,
/// scannable Code128 PO barcode, and QR code linking `bomcad://po/<id>`.
pub fn render_purchase_order_pdf(
    po: &PurchaseOrder,
    ctx: &PurchaseOrderDocContext,
) -> PdfResult<Vec<u8>> {
    render_purchase_order_pdf_with_meta(po, ctx, &BTreeMap::new())
}

/// Renders a Purchase Order PDF with per-line drawing revision and vendor part number metadata.
pub fn render_purchase_order_pdf_with_meta(
    po: &PurchaseOrder,
    ctx: &PurchaseOrderDocContext,
    line_meta: &BTreeMap<u32, PoLineExtraMeta>,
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

    let approved_str = po
        .approved_at
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "Pending".into());
    let subtitle = match &po.rfq_id {
        Some(rfq) => format!(
            "Company {} · Plant {} · Approved {} · Awarded from RFQ {}",
            po.company, po.plant, approved_str, rfq
        ),
        None => format!(
            "Company {} · Plant {} · Approved {}",
            po.company, po.plant, approved_str
        ),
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

    // Metadata strip (5 well-proportioned single-row cells).
    let order_date = po.created_at.format("%Y-%m-%d").to_string();
    let kv = vec![
        ("Order Date", order_date),
        ("Vendor ID", po.vendor_id.0.clone()),
        ("Currency", po.currency.to_string()),
        ("Payment Terms", ctx.payment_terms.clone()),
        ("Incoterms 2020", ctx.delivery_terms.clone()),
    ];
    doc.draw_kv_strip(&kv);

    // Vendor, Ship-To Plant, and Bill-To address cards.
    let mut vendor_lines = ctx.vendor.display_lines();
    vendor_lines.push(format!("Vendor Code: {}", po.vendor_id));
    let mut ship_to_lines = ctx.ship_to.display_lines();
    ship_to_lines.push(format!("Receiving Plant: {}", po.plant));
    if let Some(ref w) = ctx.wbs_id {
        ship_to_lines.push(format!("Project / WBS (Q-Stock): {w}"));
    }
    let bill_to_lines = ctx.buyer.display_lines();
    doc.draw_three_column_cards(
        "Vendor / Supplier",
        &vendor_lines,
        "Ship To Plant",
        &ship_to_lines,
        "Bill To",
        &bill_to_lines,
    );

    // Itemized PO Line Table (Part ID, Drawing Rev, Supplier-Facing Description & Vendor PN, Qty, UoM, Unit Price, Extended).
    doc.draw_section_heading("Order Line Items");
    let columns = vec![
        TableColumn::new("Line", 28.0, Align::Center),
        TableColumn::new("Part ID", 82.0, Align::Left),
        TableColumn::new("Rev", 32.0, Align::Center),
        TableColumn::new("Description / Vendor PN / Delivery", 172.0, Align::Left),
        TableColumn::new("Qty", 48.0, Align::Right),
        TableColumn::new("UoM", 32.0, Align::Center),
        TableColumn::new("Unit Price", 68.0, Align::Right),
        TableColumn::new("Extended", 78.0, Align::Right),
    ];

    let mut subtotal = Decimal::ZERO;
    let mut rows = Vec::with_capacity(po.lines.len());
    for line in &po.lines {
        let ext = line.extended_ordered(po.currency);
        subtotal += ext.amount;

        let extra = line_meta.get(&line.line_no);
        let rev_str = extra
            .and_then(|m| m.revision.as_deref())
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

        let mut desc = strip_internal_stock_tags(&line.description);
        let mut tags = Vec::new();
        if let Some(vpn) = extra
            .and_then(|m| m.vendor_part_number.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            tags.push(format!("Vendor PN: {vpn}"));
        }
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
            CellContent::Monospace(rev_str),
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
    let ship_via_segment = ctx
        .shipping_method
        .as_deref()
        .map(|s| format!("   |   Ship Via: {s}"))
        .unwrap_or_default();
    let mut term_lines = vec![
        format!(
            "Payment Terms: {}   |   Incoterms 2020: {}{}",
            ctx.payment_terms, ctx.delivery_terms, ship_via_segment
        ),
        format!(
            "Reference PO number {} on all packing slips, shipping labels, certificates of conformance, and vendor invoices.",
            po.id
        ),
    ];
    term_lines.extend(ctx.notes.iter().cloned());
    doc.draw_callout_box("Terms, Billing & Delivery Instructions", &term_lines);

    // Approval signatures (never emit internal system ID `local-owner`).
    let buyer_fallback = ctx
        .buyer
        .attention
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ctx.buyer.name.as_str());
    let prepared_by = sanitize_signer_name(&po.created_by, buyer_fallback);
    let approved_by = po
        .approved_by
        .as_deref()
        .map(|s| sanitize_signer_name(s, buyer_fallback));
    doc.draw_signature_block(&[
        ("Prepared / Requested By", Some(prepared_by)),
        ("Authorized Buyer Approval", approved_by),
        ("Vendor Acknowledgment & Date", None),
    ]);

    doc.finish()
}

fn strip_internal_stock_tags(raw: &str) -> String {
    let cleaned = raw
        .replace("[Stock] · ", "")
        .replace(" · [Stock]", "")
        .replace("[Stock] ", "")
        .replace(" [Stock]", "")
        .replace("[Stock]", "");
    cleaned.trim().to_string()
}

fn sanitize_signer_name(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("local-owner") {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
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
