//! Printable Sales Order Acknowledgement / Confirmation PDF generator (`render_sales_order_ack_pdf`).

use bomcad_erp_core::{CompanyBranding, Currency, Money};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, Color, DocumentMeta, Font, PageSize, PdfDocument, TableColumn,
    TableRow, wrap_text,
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
        "Sales Order Acknowledgement {} for {}",
        data.order_id, data.bill_to.name
    );

    let mut doc = PdfDocument::new(page_size, meta);

    let raw_status = data.status.trim().to_ascii_lowercase();
    let is_cancelled = matches!(raw_status.as_str(), "cancelled" | "canceled");
    let missing_bill_to = !has_address_lines(&data.bill_to);
    let missing_ship_to = !has_address_lines(&data.ship_to);

    let has_credit_hold = data.credit_status.as_deref().is_some_and(|s| {
        let low = s.trim().to_ascii_lowercase();
        low.contains("hold")
            || low.contains("block")
            || low.contains("pending")
            || low.contains("review")
            || low.contains("exceed")
    });
    let has_delivery_block = data
        .delivery_block
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_billing_block = data
        .billing_block
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_holds = has_credit_hold || has_delivery_block || has_billing_block;
    let has_schedule_technical_blocker = notes_indicate_schedule_or_technical_review(&data.notes);
    let has_tax_cert_blocker = notes_indicate_tax_exemption_review(&data.notes);
    let has_other_blocker = has_schedule_technical_blocker || has_tax_cert_blocker;

    let is_pending_status = raw_status.is_empty()
        || raw_status == "draft"
        || raw_status.contains("pending")
        || raw_status.contains("hold")
        || raw_status.contains("review");
    let is_confirmed_state = matches!(
        raw_status.as_str(),
        "confirmed"
            | "in_production"
            | "in production"
            | "partially_shipped"
            | "partially shipped"
            | "shipped"
            | "invoiced"
            | "closed"
    );
    let cleared_for_shipment = !is_cancelled
        && is_confirmed_state
        && !is_pending_status
        && !has_holds
        && !has_other_blocker
        && !missing_bill_to
        && !missing_ship_to;

    let mut badges: Vec<(&str, BadgeStyle)> = if is_cancelled {
        vec![("CANCELLED", BadgeStyle::Fail)]
    } else if cleared_for_shipment {
        vec![("CONFIRMED", BadgeStyle::Pass)]
    } else if !has_holds && !missing_ship_to && !missing_bill_to && !has_other_blocker {
        vec![("DRAFT — PENDING CONFIRMATION", BadgeStyle::Warn)]
    } else if !has_holds && !missing_ship_to && !missing_bill_to && has_schedule_technical_blocker {
        vec![("DRAFT — SCHEDULE / TECH REVIEW", BadgeStyle::Warn)]
    } else if !has_holds && !missing_ship_to && !missing_bill_to {
        vec![("DRAFT — PENDING REVIEW", BadgeStyle::Warn)]
    } else {
        vec![(
            "DRAFT — PENDING HOLDS / ADDRESS",
            if has_holds {
                BadgeStyle::Fail
            } else {
                BadgeStyle::Warn
            },
        )]
    };
    if !is_cancelled {
        if has_credit_hold {
            badges.push(("CREDIT REVIEW", BadgeStyle::Warn));
        }
        if has_delivery_block {
            badges.push(("DELIVERY HOLD", BadgeStyle::Warn));
        }
        if has_billing_block {
            badges.push(("BILLING HOLD", BadgeStyle::Warn));
        }
        if missing_ship_to || missing_bill_to {
            badges.push(("ADDRESS REQUIRED", BadgeStyle::Warn));
        }
        if has_schedule_technical_blocker && (has_holds || missing_ship_to || missing_bill_to) {
            badges.push(("SCHEDULE / TECH REVIEW", BadgeStyle::Warn));
        }
        if has_tax_cert_blocker {
            badges.push(("TAX CERT REQUIRED", BadgeStyle::Warn));
        }
    }

    let mut subtitle_parts = vec![data.branding.legal_name.trim().to_string()];
    if let Some(po) = data
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        subtitle_parts.push(format!("Customer PO {po}"));
    }
    subtitle_parts.push(data.currency.to_string());
    if !data.branding.phone.trim().is_empty() {
        subtitle_parts.push(data.branding.phone.trim().to_string());
    }
    if !data.branding.email.trim().is_empty() {
        subtitle_parts.push(data.branding.email.trim().to_string());
    }
    let subtitle = subtitle_parts.join(" · ");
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

    // Prominent Page 1 order status banner reflecting live holds and address completeness.
    let (banner_bg, banner_fg, banner_heading, banner_detail) = if is_cancelled {
        (
            Color::from_rgb8(0xFE, 0xE2, 0xE2),
            Color::from_rgb8(0x99, 0x1B, 0x1B),
            "ORDER CANCELLED — DO NOT SHIP",
            "This sales order has been cancelled and is not scheduled for fulfillment.".to_string(),
        )
    } else if cleared_for_shipment {
        (
            Color::from_rgb8(0xDC, 0xFC, 0xE7),
            Color::from_rgb8(0x16, 0x65, 0x34),
            "CONFIRMED — CLEARED FOR SCHEDULED SHIPMENT",
            "Order lines, billing and shipping addresses, and account standing are verified for scheduled shipment."
                .to_string(),
        )
    } else {
        let mut reasons: Vec<&str> = Vec::new();
        if missing_ship_to || missing_bill_to {
            reasons.push("address confirmation");
        }
        if has_credit_hold {
            reasons.push("credit clearance");
        }
        if has_delivery_block {
            reasons.push("delivery release");
        }
        if has_billing_block {
            reasons.push("billing verification");
        }
        if has_tax_cert_blocker {
            reasons.push("tax exemption verification");
        }
        if has_schedule_technical_blocker {
            reasons.push("schedule and technical review");
        }
        if reasons.is_empty() {
            reasons.push("order confirmation");
        }
        let heading = if has_schedule_technical_blocker {
            if has_holds && (missing_ship_to || missing_bill_to) {
                "DRAFT — PENDING HOLDS, ADDRESS & SCHEDULE / TECHNICAL REVIEW"
            } else if has_holds {
                "DRAFT — PENDING HOLDS & SCHEDULE / TECHNICAL REVIEW"
            } else if missing_ship_to || missing_bill_to {
                "DRAFT — PENDING ADDRESS & SCHEDULE / TECHNICAL REVIEW"
            } else {
                "DRAFT — PENDING SCHEDULE / TECHNICAL REVIEW"
            }
        } else if !has_holds && !missing_ship_to && !missing_bill_to && !has_other_blocker {
            "DRAFT — PENDING CONFIRMATION"
        } else if !has_holds && !missing_ship_to && !missing_bill_to {
            "DRAFT — PENDING REVIEW"
        } else {
            "DRAFT — PENDING HOLDS / ADDRESS"
        };
        let detail = if !has_holds && !missing_ship_to && !missing_bill_to && !has_other_blocker {
            "Pending order confirmation — not cleared for scheduled shipment until the sales order is confirmed."
                .to_string()
        } else if has_other_blocker && !has_holds && !missing_ship_to && !missing_bill_to {
            format!(
                "Pending {} — not cleared for scheduled shipment until all schedule, technical, and order review items are finalized.",
                reasons.join(" / ")
            )
        } else if has_other_blocker {
            format!(
                "Pending {} — not cleared for scheduled shipment until all holds, address details, and review items are finalized.",
                reasons.join(" / ")
            )
        } else {
            format!(
                "Pending {} — not cleared for scheduled shipment until all holds and address details are finalized.",
                reasons.join(" / ")
            )
        };
        if has_holds {
            (
                Color::from_rgb8(0xFE, 0xE2, 0xE2),
                Color::from_rgb8(0x99, 0x1B, 0x1B),
                heading,
                detail,
            )
        } else {
            (
                Color::from_rgb8(0xFE, 0xF3, 0xC7),
                Color::from_rgb8(0x92, 0x40, 0x0E),
                heading,
                detail,
            )
        }
    };
    draw_status_banner(&mut doc, banner_bg, banner_fg, banner_heading, &banner_detail);

    let req_date_str = data
        .requested_ship_date
        .map(|d| d.to_string())
        .unwrap_or_else(|| "Per Schedule".to_string());
    let prom_date_str = if is_cancelled {
        "Cancelled".to_string()
    } else if !cleared_for_shipment {
        "Pending Clearance".to_string()
    } else {
        data.promised_ship_date
            .or(data.requested_ship_date)
            .map(|d| d.to_string())
            .unwrap_or_else(|| "TBD".to_string())
    };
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

    let seller_lines = seller_contact_lines(&data.branding);
    let mut bill_to_lines = data.bill_to.display_lines();
    if missing_bill_to {
        bill_to_lines.push("Billing address: Pending confirmation".to_string());
    }
    let mut ship_to_lines = data.ship_to.display_lines();
    if missing_ship_to {
        ship_to_lines.push("Shipping address: Pending confirmation".to_string());
    }
    doc.draw_three_column_cards(
        "Seller / Issued By",
        &seller_lines,
        "Bill To",
        &bill_to_lines,
        "Ship To",
        &ship_to_lines,
    );

    let lines_heading = if is_cancelled {
        "Cancelled Order Line Items"
    } else if cleared_for_shipment {
        "Confirmed Order Line Items"
    } else {
        "Order Line Items (Pending Final Review)"
    };
    doc.draw_section_heading(lines_heading);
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
        let promised = if is_cancelled {
            "-".to_string()
        } else if !cleared_for_shipment {
            "TBD".to_string()
        } else {
            line.promised_date
                .or(data.promised_ship_date)
                .or(data.requested_ship_date)
                .map(|d| d.to_string())
                .unwrap_or_else(|| "TBD".to_string())
        };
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

    // Credit & Delivery Status Notice + customer-safe remarks.
    let mut notice_lines = Vec::new();
    let credit_label = if has_credit_hold {
        data.credit_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(format_credit_status)
            .unwrap_or_else(|| "Pending Account Review".to_string())
    } else {
        data.credit_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(format_credit_status)
            .unwrap_or_else(|| "Approved".to_string())
    };
    let deliv_label = if is_cancelled {
        "Cancelled".to_string()
    } else if cleared_for_shipment {
        "Cleared for Scheduled Shipment".to_string()
    } else if has_delivery_block {
        "Delivery Hold — Pending Clearance".to_string()
    } else {
        "Pending Review — Not Cleared for Shipment".to_string()
    };
    let billing_label = if has_billing_block {
        " | Billing Hold: Pending Verification"
    } else {
        ""
    };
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
    let notice_title = if is_cancelled {
        "Order Cancellation Notice"
    } else if cleared_for_shipment {
        "Order Confirmation & Delivery Status Notice"
    } else {
        "Order Review & Pending Clearance Notice"
    };
    doc.draw_callout_box(notice_title, &notice_lines);

    let recorded_signer = data
        .authorized_by
        .as_deref()
        .map(str::trim)
        .filter(|s| {
            let low = s.to_ascii_lowercase();
            !s.is_empty()
                && low != "local-owner"
                && low != "local_owner"
                && low != "local owner"
                && low != "system"
        })
        .map(ToOwned::to_owned);
    if is_cancelled {
        doc.draw_signature_block(&[
            ("Order Status", Some("Cancelled".to_string())),
            ("Order Date", Some(data.order_date.to_string())),
            ("Customer Reference", data.customer_po.clone()),
        ]);
    } else if cleared_for_shipment {
        let auth_by = recorded_signer.unwrap_or_else(|| "Pending Order Confirmation".to_string());
        doc.draw_signature_block(&[
            ("Authorized Order Confirmation", Some(auth_by)),
            ("Confirmation Date", Some(data.order_date.to_string())),
            ("Customer Reference", data.customer_po.clone()),
        ]);
    } else {
        doc.draw_signature_block(&[
            (
                "Order Confirmation Status",
                Some("Pending Order Confirmation".to_string()),
            ),
            ("Order Date", Some(data.order_date.to_string())),
            ("Customer Reference", data.customer_po.clone()),
        ]);
    }

    doc.finish()
}

fn format_credit_status(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Pending Review".to_string();
    }
    let normalized = trimmed
        .to_ascii_lowercase()
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    match normalized.as_str() {
        "ok" | "approved" | "cleared" | "pass" | "passed" | "good" => "Approved".to_string(),
        "released" | "credit_released" => "Released".to_string(),
        "hold" | "credit_hold" | "on_hold" | "on_credit_hold" | "blocked" | "credit_blocked"
        | "credit_exceeded" | "exceeded" | "pending_account_review" | "account_review" => {
            "Pending Account Review".to_string()
        }
        "pending" | "pending_review" | "review" | "credit_review" | "under_review" => {
            "Pending Review".to_string()
        }
        _ => {
            if trimmed.contains('_') || trimmed == trimmed.to_ascii_lowercase() {
                trimmed
                    .split(['_', ' '])
                    .filter(|w| !w.is_empty())
                    .map(|w| {
                        let mut chars = w.chars();
                        match chars.next() {
                            Some(first) => {
                                format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                trimmed.to_string()
            }
        }
    }
}

fn has_address_lines(party: &PartyAddress) -> bool {
    !party.street.trim().is_empty()
        || !party.city.trim().is_empty()
        || !party.postal_code.trim().is_empty()
}

fn notes_indicate_schedule_or_technical_review(notes: &[String]) -> bool {
    notes.iter().any(|n| {
        let low = n.trim().to_ascii_lowercase();
        if low.is_empty() {
            return false;
        }
        low.contains("schedule and technical review")
            || low.contains("schedule / technical review")
            || low.contains("schedule/technical review")
            || low.contains("technical review")
            || low.contains("engineering review")
            || low.contains("stock shortage")
            || low.contains("backorder")
            || low.contains("open eco")
            || (low.starts_with("action required")
                && (low.contains("schedule")
                    || low.contains("technical")
                    || low.contains("engineering")
                    || low.contains("stock")
                    || low.contains("shortage")
                    || low.contains("eco")
                    || low.contains("pricing")))
    })
}

fn notes_indicate_tax_exemption_review(notes: &[String]) -> bool {
    notes.iter().any(|n| {
        let low = n.trim().to_ascii_lowercase();
        low.contains("tax exemption")
    })
}

fn seller_contact_lines(branding: &CompanyBranding) -> Vec<String> {
    let has_loc = !branding.city.trim().is_empty()
        || !branding.state.trim().is_empty()
        || !branding.postal_code.trim().is_empty();
    let party = PartyAddress {
        name: branding.legal_name.clone(),
        attention: None,
        street: branding.street.clone(),
        city: branding.city.clone(),
        state: branding.state.clone(),
        postal_code: branding.postal_code.clone(),
        country_iso2: if has_loc {
            branding.country_iso2.clone()
        } else {
            String::new()
        },
        tax_id: (!branding.tax_id.trim().is_empty()).then(|| branding.tax_id.clone()),
        email: (!branding.email.trim().is_empty()).then(|| branding.email.clone()),
        phone: (!branding.phone.trim().is_empty()).then(|| branding.phone.clone()),
    };
    let mut lines = party.display_lines();
    if !branding.website.trim().is_empty() {
        lines.push(branding.website.trim().to_string());
    }
    lines
}

fn draw_status_banner(
    doc: &mut PdfDocument,
    bg: Color,
    fg: Color,
    heading: &str,
    detail: &str,
) {
    let cw = doc.content_width();
    let inner_w = cw - 18.0;
    let detail_lines = wrap_text(detail, Font::Helvetica, 7.6, inner_w);
    let banner_h = 20.0 + detail_lines.len().max(1) as f64 * 10.0 + 4.0;
    doc.ensure_space(banner_h + 8.0);

    let x = doc.margin_left();
    let y_top = doc.cursor_y();
    let y_bottom = y_top - banner_h;
    doc.draw_rect(x, y_bottom, cw, banner_h, Some(bg), Some((fg, 1.0)));
    doc.draw_rect(x, y_bottom, 4.0, banner_h, Some(fg), None);
    doc.draw_text(x + 10.0, y_top - 12.5, heading, Font::HelveticaBold, 8.2, fg);
    let mut ly = y_top - 23.5;
    for line in &detail_lines {
        doc.draw_text(x + 10.0, ly, line, Font::Helvetica, 7.6, fg);
        ly -= 10.0;
    }
    doc.set_cursor_y(y_bottom - 8.0);
}

#[cfg(test)]
mod tests {
    use std::io::Read;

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

    fn seller_branding() -> CompanyBranding {
        CompanyBranding {
            legal_name: "Midwest Hydraulic Components Inc.".to_string(),
            street: "900 Harbor Industrial Blvd".to_string(),
            city: "Milwaukee".to_string(),
            state: "WI".to_string(),
            postal_code: "53204".to_string(),
            country_iso2: "US".to_string(),
            phone: "414-555-0100".to_string(),
            email: "orders@mhc.example".to_string(),
            website: "https://mhc.example".to_string(),
            tax_id: "39-1234567".to_string(),
            remit_to_note: String::new(),
            logo_png_base64: None,
            show_barcode: false,
        }
    }

    fn base_ack_doc() -> SalesOrderAckDoc {
        SalesOrderAckDoc {
            order_id: "SO-MH-8001".to_string(),
            branding: seller_branding(),
            order_date: NaiveDate::from_ymd_opt(2026, 5, 10).unwrap(),
            customer_po: Some("NS-PO-2026-4418".to_string()),
            requested_ship_date: NaiveDate::from_ymd_opt(2026, 5, 24),
            promised_ship_date: NaiveDate::from_ymd_opt(2026, 5, 24),
            currency: Currency::USD,
            status: "confirmed".to_string(),
            payment_terms: "Net 45".to_string(),
            bill_to: PartyAddress {
                name: "Northstar Heavy Equipment Inc.".to_string(),
                attention: None,
                street: "500 Commerce Dr".to_string(),
                city: "Green Bay".to_string(),
                state: "WI".to_string(),
                postal_code: "54301".to_string(),
                country_iso2: "US".to_string(),
                tax_id: None,
                email: Some("ap@northstar.example".to_string()),
                phone: Some("414-555-0190".to_string()),
            },
            ship_to: PartyAddress {
                name: "Northstar Assembly Plant 2".to_string(),
                attention: Some("Receiving Gate 3".to_string()),
                street: "880 Assembly Way".to_string(),
                city: "Appleton".to_string(),
                state: "WI".to_string(),
                postal_code: "54911".to_string(),
                country_iso2: "US".to_string(),
                tax_id: None,
                email: None,
                phone: Some("414-555-0190".to_string()),
            },
            lines: vec![SalesOrderAckLine {
                line_no: 1,
                part_id: "MHC-VALVE-ASSY".to_string(),
                revision: Some("A".to_string()),
                description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
                qty: Decimal::from(30),
                unit: "EA".to_string(),
                unit_price: Decimal::from(590),
                promised_date: NaiveDate::from_ymd_opt(2026, 5, 24),
            }],
            tax_amount: Decimal::ZERO,
            freight_amount: Decimal::ZERO,
            credit_status: Some("Approved".to_string()),
            delivery_block: None,
            billing_block: None,
            notes: Vec::new(),
            authorized_by: Some("Elena Rostova".to_string()),
            page_size_a4: false,
        }
    }

    #[test]
    fn sales_order_ack_stamps_draft_banner_when_blocked_or_missing_address() {
        let mut doc = base_ack_doc();
        doc.ship_to.street.clear();
        doc.ship_to.city.clear();
        doc.ship_to.postal_code.clear();
        doc.credit_status = Some("Credit Hold".to_string());

        let bytes = render_sales_order_ack_pdf(&doc).expect("render pending SO ack");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("DRAFT \u{2014} PENDING HOLDS / ADDRESS"));
        assert!(text.contains("Pending Order Confirmation"));
        assert!(text.contains("Pending Clearance"));
        assert!(text.contains("TBD"));
        assert!(text.contains("Credit Status: Pending Account Review"));
        assert!(!text.contains("On Credit Hold"));
        assert!(!text.contains("CONFIRMED"));
        assert!(!text.contains("Cleared for Scheduled Shipment"));
        assert!(text.contains("900 Harbor Industrial Blvd"));
        assert!(text.contains("orders@mhc.example"));
    }

    #[test]
    fn sales_order_ack_suppresses_promised_dates_when_blocked_and_formats_credit_status() {
        let mut blocked = base_ack_doc();
        blocked.requested_ship_date = NaiveDate::from_ymd_opt(2026, 5, 24);
        blocked.promised_ship_date = NaiveDate::from_ymd_opt(2026, 6, 15);
        blocked.lines[0].promised_date = NaiveDate::from_ymd_opt(2026, 6, 20);
        blocked.credit_status = Some("credit_hold".to_string());

        let blocked_bytes = render_sales_order_ack_pdf(&blocked).expect("render blocked SO ack");
        let blocked_text = extract_pdf_text(&blocked_bytes);
        assert!(blocked_text.contains("Pending Clearance"));
        assert!(blocked_text.contains("TBD"));
        assert!(blocked_text.contains("2026-05-24"));
        assert!(!blocked_text.contains("2026-06-15"));
        assert!(!blocked_text.contains("2026-06-20"));
        assert!(blocked_text.contains("Credit Status: Pending Account Review"));
        assert!(!blocked_text.contains("On Credit Hold"));
        assert!(!blocked_text.contains("Credit Status: credit_hold"));

        for (raw, expected) in [
            ("ok", "Credit Status: Approved"),
            ("released", "Credit Status: Released"),
            ("pending", "Credit Status: Pending Review"),
            ("hold", "Credit Status: Pending Account Review"),
            ("credit_hold", "Credit Status: Pending Account Review"),
            ("credit_blocked", "Credit Status: Pending Account Review"),
            ("blocked", "Credit Status: Pending Account Review"),
            ("on credit hold", "Credit Status: Pending Account Review"),
            ("On Credit Hold", "Credit Status: Pending Account Review"),
        ] {
            let mut doc = base_ack_doc();
            doc.credit_status = Some(raw.to_string());
            let bytes = render_sales_order_ack_pdf(&doc).expect("render formatted credit SO ack");
            let text = extract_pdf_text(&bytes);
            assert!(
                text.contains(expected),
                "expected '{expected}' for raw credit_status '{raw}', got: {text}"
            );
            assert!(!text.contains("On Credit Hold"));
            assert!(!text.contains(&format!("Credit Status: {raw} ")));
        }
    }

    #[test]
    fn sales_order_ack_stamps_confirmed_banner_and_seller_header_when_cleared() {
        let doc = base_ack_doc();
        let bytes = render_sales_order_ack_pdf(&doc).expect("render cleared SO ack");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("CONFIRMED \u{2014} CLEARED FOR SCHEDULED SHIPMENT"));
        assert!(text.contains("Elena Rostova"));
        assert!(text.contains("900 Harbor Industrial Blvd"));
        assert!(text.contains("414-555-0100"));
        assert!(text.contains("orders@mhc.example"));
    }

    #[test]
    fn sales_order_ack_prints_approved_credit_on_healthy_missing_address_order() {
        let mut doc = base_ack_doc();
        doc.credit_status = None;
        doc.ship_to.street.clear();
        doc.ship_to.city.clear();
        doc.ship_to.postal_code.clear();
        doc.notes
            .push("Action required before shipment: confirm shipping address.".to_string());

        let bytes = render_sales_order_ack_pdf(&doc).expect("render missing-address SO ack");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("DRAFT \u{2014} PENDING HOLDS / ADDRESS"));
        assert!(text.contains("ADDRESS REQUIRED"));
        assert!(text.contains("Credit Status: Approved"));
        assert!(text.contains("Action required before shipment: confirm shipping address."));
        assert!(!text.contains("Credit Status: Pending Review"));
        assert!(!text.contains("Credit Status: Pending Account Review"));
        assert!(!text.contains("CREDIT REVIEW"));
        assert!(!text.contains("Pending action required before shipment: pending"));
    }

    #[test]
    fn sales_order_ack_confirms_released_credit_override_with_promised_dates() {
        let mut doc = base_ack_doc();
        doc.credit_status = Some("Released".to_string());

        let bytes = render_sales_order_ack_pdf(&doc).expect("render released-credit SO ack");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("CONFIRMED \u{2014} CLEARED FOR SCHEDULED SHIPMENT"));
        assert!(text.contains("Credit Status: Released"));
        assert!(text.contains("2026-05-24"));
        assert!(!text.contains("DRAFT \u{2014} PENDING HOLDS / ADDRESS"));
        assert!(!text.contains("Pending Clearance"));
        assert!(!text.contains("TBD"));
    }

    #[test]
    fn sales_order_ack_banner_includes_schedule_and_technical_review_alongside_missing_address() {
        let mut doc = base_ack_doc();
        doc.status = "draft_pending_holds_address".to_string();
        doc.ship_to.street.clear();
        doc.ship_to.city.clear();
        doc.ship_to.postal_code.clear();
        doc.notes.push(
            "Action required before shipment: confirm shipping address / complete order schedule and technical review."
                .to_string(),
        );

        let bytes = render_sales_order_ack_pdf(&doc).expect("render combined blocker SO ack");
        let text = extract_pdf_text(&bytes);

        assert!(
            text.contains("DRAFT \u{2014} PENDING ADDRESS & SCHEDULE / TECHNICAL REVIEW"),
            "{text}"
        );
        assert!(
            text.contains("Pending address confirmation / schedule and technical review"),
            "{text}"
        );
        assert!(text.contains("ADDRESS REQUIRED"));
        assert!(text.contains("SCHEDULE / TECH REVIEW"));
        assert!(!text.contains("CONFIRMED"));
        assert!(!text.contains("Cleared for Scheduled Shipment"));

        let mut tech_only = base_ack_doc();
        tech_only.notes.push(
            "Action required before shipment: complete order schedule and technical review."
                .to_string(),
        );
        let tech_bytes =
            render_sales_order_ack_pdf(&tech_only).expect("render schedule/technical SO ack");
        let tech_text = extract_pdf_text(&tech_bytes);
        assert!(
            tech_text.contains("DRAFT \u{2014} PENDING SCHEDULE / TECHNICAL REVIEW"),
            "{tech_text}"
        );
        assert!(
            tech_text.contains("DRAFT \u{2014} SCHEDULE / TECH REVIEW"),
            "{tech_text}"
        );
        assert!(
            !tech_text.contains("PENDING HOLDS / ADDRESS"),
            "{tech_text}"
        );
        assert!(
            tech_text.contains("Pending schedule and technical review"),
            "{tech_text}"
        );
        assert!(!tech_text.contains("CONFIRMED"));
    }

    #[test]
    fn sales_order_ack_stamps_pending_confirmation_for_clean_draft() {
        let mut doc = base_ack_doc();
        doc.status = "draft_pending_confirmation".to_string();
        doc.credit_status = Some("Approved".to_string());
        doc.delivery_block = None;
        doc.billing_block = None;

        let bytes = render_sales_order_ack_pdf(&doc).expect("render clean draft SO ack");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("DRAFT \u{2014} PENDING CONFIRMATION"), "{text}");
        assert!(
            text.contains("Pending order confirmation"),
            "{text}"
        );
        assert!(!text.contains("PENDING HOLDS / ADDRESS"), "{text}");
    }
}
