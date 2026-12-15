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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_terms: Option<String>,
    /// The Incoterms 2020 rule agreed with the vendor, when the record holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_terms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping_method: Option<String>,
    #[serde(default)]
    pub freight_amount: Decimal,
    #[serde(default)]
    pub tax_amount: Decimal,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default = "default_letter")]
    pub page_size_a4: bool,
}

fn default_letter() -> bool {
    false
}

/// Renders a production-ready Purchase Order PDF with industrial teal header, vendor, ship-to
/// plant, and bill-to blocks, optional ETO WBS tag, itemized line table (including drawing revision
/// and vendor part number when supplied), currency totals, Incoterms 2020 & payment terms, and a
/// Code128 barcode of the PO number.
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
    let footer_po_ref = format_po_ref(&po.id);
    let mut meta = DocumentMeta::new(
        format!("Purchase Order {}", po.id),
        format!("{} · {}", footer_po_ref, ctx.buyer.name),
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

    let prepared_by = sanitize_optional_signer(&po.created_by);
    let approved_by = po.approved_by.as_deref()
        .filter(|_| po.status != PoStatus::Draft)
        .and_then(sanitize_optional_signer);
    let approval_segment = match po.status {
        PoStatus::Draft => "Pending Buyer Approval".to_string(),
        PoStatus::Cancelled => po.cancel_reason.clone().unwrap_or_default(),
        _ if approved_by.is_some() => match po.approved_at {
            Some(date) => format!("Approved {}", date.format("%Y-%m-%d")),
            None => "Buyer approval recorded".to_string(),
        },
        _ => format!("Order date {}", po.created_at.format("%Y-%m-%d")),
    };
    let (status_label, status_style) = match po.status {
        PoStatus::Approved if approved_by.is_none() => ("ISSUED".into(), BadgeStyle::Teal),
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
        Some(rfq) => format!("{approval_segment} · Awarded from RFQ {rfq}"),
        None => approval_segment,
    };
    doc.draw_header_banner(
        "PURCHASE ORDER",
        &po.id,
        &subtitle,
        &badges,
        Some(&po.id),
    )?;

    // Metadata strip (5 single-row cells).
    let order_date = po.created_at.format("%Y-%m-%d").to_string();
    let delivery_terms = ctx
        .delivery_terms
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(normalize_incoterms_2020);
    let payment_terms = ctx
        .payment_terms
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let mut kv = vec![
        ("Order Date", order_date),
        ("Vendor No.", po.vendor_id.0.clone()),
        ("Currency", po.currency.to_string()),
    ];
    if let Some(t) = payment_terms {
        kv.push(("Payment Terms", t.to_string()));
    }
    if let Some(ref t) = delivery_terms {
        kv.push(("Incoterms 2020", t.clone()));
    }
    doc.draw_kv_strip(&kv);

    // Vendor, Ship-To, and Bill-To address cards.
    let vendor_lines = ctx.vendor.display_lines();
    let mut ship_to_lines = ctx.ship_to.display_lines();
    if ctx.ship_to.street.trim().is_empty() || ctx.ship_to.city.trim().is_empty() {
        ship_to_lines.push("Confirm address before dispatch".to_string());
    }
    if let Some(ref w) = ctx.wbs_id {
        ship_to_lines.push(format!("Project: {w}"));
    }
    let bill_to_lines = ctx.buyer.display_lines();
    doc.draw_three_column_cards(
        "Vendor / Supplier",
        &vendor_lines,
        "Ship To",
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
    doc.draw_totals_box(&totals);

    // Payment / Delivery Terms & Notes.
    let ship_via_segment = ctx
        .shipping_method
        .as_deref()
        .map(|s| format!("   |   Ship Via: {s}"))
        .unwrap_or_default();
    let terms_line = [
        payment_terms.map(|t| format!("Payment Terms: {t}")),
        delivery_terms.map(|t| format!("Incoterms 2020: {t}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("   |   ");
    let mut term_lines = Vec::new();
    if !terms_line.is_empty() || !ship_via_segment.is_empty() {
        term_lines.push(format!("{terms_line}{ship_via_segment}").trim_start_matches("   |   ").to_string());
    }
    term_lines.push(format!(
        "Reference Purchase Order {} on all packing slips, shipping labels, certificates of conformance, and vendor invoices.",
        po.id
    ));
    term_lines.extend(ctx.notes.iter().cloned());
    doc.draw_callout_box("Terms, Billing & Delivery Instructions", &term_lines);

    // Approval signatures reflect recorded creator and approver metadata.
    doc.draw_signature_block(&[
        ("Prepared / Requested By", prepared_by),
        ("Authorized Buyer Approval", approved_by),
        ("Vendor Acknowledgment & Date", None),
    ]);

    doc.finish()
}

/// Normalizes a delivery-terms string into a valid ICC Incoterms 2020 rule.
pub fn normalize_incoterms_2020(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "DAP (Delivered at Place)".to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "fob destination"
        || lower == "fob dest"
        || lower == "f.o.b. destination"
        || lower.starts_with("fob destination ")
        || lower.starts_with("fob destination-")
        || lower.starts_with("fob destination—")
    {
        return "DAP (Delivered at Place)".to_string();
    }
    if lower == "fob origin"
        || lower == "fob shipping point"
        || lower == "f.o.b. origin"
        || lower.starts_with("fob origin ")
    {
        return "FCA (Free Carrier)".to_string();
    }
    trimmed.to_string()
}

fn format_po_ref(po_id: &str) -> String {
    let trimmed = po_id.trim();
    let upper = trimmed.to_ascii_uppercase();
    if upper.starts_with("PO-") || upper.starts_with("PO ") {
        trimmed.to_string()
    } else {
        format!("PO {trimmed}")
    }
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

fn sanitize_optional_signer(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || lower == "local-owner"
        || lower == "local_owner"
        || lower == "local owner"
        || lower == "system"
        || lower.starts_with("local-owner@")
        || lower == "owner@local.bomcad"
    {
        None
    } else {
        Some(trimmed.to_string())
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

#[cfg(test)]
mod tests {
    use std::io::Read;

    use bomcad_erp_core::{CompanyCode, Currency, PartId, PlantId, Unit, VendorId};
    use bomcad_procure::PoLine;
    use chrono::{DateTime, NaiveDate, Utc};
    use flate2::read::ZlibDecoder;

    use super::*;
    use crate::pdf_writer::decode_winansi_byte;

    fn extract_pdf_text(pdf: &[u8]) -> String {
        let mut raw = String::new();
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
            let mut dec = ZlibDecoder::new(chunk);
            let mut buf = Vec::new();
            if dec.read_to_end(&mut buf).is_ok() {
                raw.push_str(&String::from_utf8_lossy(&buf));
            } else {
                raw.push_str(&String::from_utf8_lossy(chunk));
            }
            raw.push('\n');
            pos = data_start + end_rel + 9;
        }
        unescape_pdf_literals(&raw)
    }

    fn unescape_pdf_literals(input: &str) -> String {
        let bytes = input.as_bytes();
        let mut out = String::with_capacity(input.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'(' => {
                        out.push('(');
                        i += 2;
                    }
                    b')' => {
                        out.push(')');
                        i += 2;
                    }
                    b'\\' => {
                        out.push('\\');
                        i += 2;
                    }
                    b'0'..=b'3'
                        if i + 3 < bytes.len()
                            && matches!(bytes[i + 2], b'0'..=b'7')
                            && matches!(bytes[i + 3], b'0'..=b'7') =>
                    {
                        if let Ok(val) = u8::from_str_radix(&input[i + 1..i + 4], 8) {
                            out.push(decode_winansi_byte(val));
                        }
                        i += 4;
                    }
                    _ => {
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                }
            } else {
                out.push(bytes[i] as char);
                i += 1;
            }
        }
        out
    }

    fn sample_po(id: &str, status: PoStatus, approved_by: Option<&str>, approved_at: Option<DateTime<Utc>>) -> PurchaseOrder {
        let dt = DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDate::from_ymd_opt(2026, 5, 10)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap(),
            Utc,
        );
        PurchaseOrder {
            id: id.to_string(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("P200"),
            vendor_id: VendorId::new("V-FORGE"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            status,
            rfq_id: None,
            created_by: "Sarah Chen".to_string(),
            approved_by: approved_by.map(ToOwned::to_owned),
            created_at: dt,
            approved_at,
            lines: vec![PoLine {
                line_no: 1,
                part_id: PartId::new("MHC-CAST-01"),
                description: "Ductile Iron Valve Body Casting".to_string(),
                ordered_qty: Decimal::from(40),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: Decimal::from(48),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: NaiveDate::from_ymd_opt(2026, 5, 24),
            }],
            receipts: Vec::new(),
            cancel_reason: None,
        }
    }

    fn sample_ctx(delivery_terms: &str) -> PurchaseOrderDocContext {
        PurchaseOrderDocContext {
            buyer: PartyAddress {
                name: "Midwest Hydraulic Components Inc.".to_string(),
                attention: Some("Purchasing Department".to_string()),
                street: "900 Harbor Industrial Blvd".to_string(),
                city: "Milwaukee".to_string(),
                state: "WI".to_string(),
                postal_code: "53204".to_string(),
                country_iso2: "US".to_string(),
                tax_id: None,
                email: Some("purchasing@mhc.example".to_string()),
                phone: Some("414-555-0100".to_string()),
            },
            vendor: PartyAddress {
                name: "Great Lakes Forgings GmbH".to_string(),
                attention: None,
                street: "1450 Foundry Rd, Suite 200".to_string(),
                city: "Racine".to_string(),
                state: "WI".to_string(),
                postal_code: "53403".to_string(),
                country_iso2: "US".to_string(),
                tax_id: None,
                email: Some("orders@glforgings.example".to_string()),
                phone: Some("414-555-0133".to_string()),
            },
            ship_to: PartyAddress {
                name: "Midwest Hydraulic — Plant P200".to_string(),
                attention: Some("Receiving Dock".to_string()),
                street: "Industriestrasse 44".to_string(),
                city: "Stuttgart".to_string(),
                state: "BW".to_string(),
                postal_code: "70565".to_string(),
                country_iso2: "DE".to_string(),
                tax_id: None,
                email: None,
                phone: None,
            },
            wbs_id: None,
            payment_terms: Some("Net 30".to_string()),
            delivery_terms: Some(delivery_terms.to_string()),
            shipping_method: None,
            freight_amount: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            notes: vec!["Vendor Confirmed Date: 2026-05-22 (Expedite Requested)".to_string()],
            page_size_a4: false,
        }
    }

    #[test]
    fn purchase_order_pdf_avoids_double_prefix_normalizes_incoterms_and_prints_vendor_address() {
        let po = sample_po("PO-MH-5001", PoStatus::Draft, None, None);
        let ctx = sample_ctx("FOB Destination");
        let bytes = render_purchase_order_pdf(&po, &ctx).expect("render PO PDF");
        let text = extract_pdf_text(&bytes);

        assert!(!text.contains("PO PO-MH-5001"), "must omit double PO prefix");
        assert!(text.contains("PO-MH-5001"));
        assert!(!text.contains("FOB Destination"));
        assert!(text.contains("DAP (Delivered at Place)"));
        assert!(text.contains("1450 Foundry Rd, Suite 200"));
        assert!(text.contains("Racine, WI 53403"));
        assert!(text.contains("Pending Buyer Approval"));
        assert!(!text.contains("Approved 2026-05-10"));
        assert!(text.contains("Expedite Requested"));
    }

    #[test]
    fn purchase_order_pdf_omits_placeholder_approver_and_preserves_valid_incoterms() {
        let po = sample_po("PO-MH-5002", PoStatus::Approved, Some("local-owner"), None);
        let ctx = sample_ctx("DAP Stuttgart Plant P200");
        let bytes = render_purchase_order_pdf(&po, &ctx).expect("render PO PDF");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("DAP Stuttgart Plant P200"));
        assert!(text.contains("ISSUED"));
        assert!(!text.contains("Pending Buyer Approval"));
        assert!(!text.contains("local-owner"));
    }

    #[test]
    fn supplier_copy_separates_approval_from_the_delivery_address() {
        let po = sample_po("PO-MH-5003", PoStatus::Approved, Some("Jo Ramos"), None);
        let mut ctx = sample_ctx("DAP");
        ctx.ship_to.street.clear();
        let text = extract_pdf_text(&render_purchase_order_pdf(&po, &ctx).unwrap());
        assert!(text.contains("APPROVED"));
        assert!(text.contains("Jo Ramos"));
        assert!(text.contains("Confirm address before dispatch"));
        assert!(!text.contains("Pending Buyer Approval"));
    }
}
