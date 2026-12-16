//! The sales order acknowledgement a customer receives: what they ordered, at what price, and
//! whether anything the record holds stands between the order and its shipment.
//!
//! Every status word on the page comes from [`AckStatus`] and [`ShipmentHold`] values set from the
//! sales order record, in [`status_badges`] and [`hold_lines`]. Nothing on the page is inferred from
//! other text.

use bomcad_erp_core::{CompanyBranding, Currency, Money};
use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{
    PartyAddress, PdfError, PdfResult, format_amount, format_money, format_qty,
    format_unit_price,
};

/// Where the order stands, as the sales order record holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckStatus {
    Draft,
    Confirmed,
    PartiallyShipped,
    Shipped,
    Cancelled,
    Pickup { tax: Option<Decimal> },
    Collected { date: NaiveDate, tax: Decimal, total: Decimal },
    Released,
}

/// Something on the record that keeps the order from shipping and that the customer can act on
/// or needs to plan around.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShipmentHold {
    /// The customer's account is on credit review.
    AccountReview,
    /// A delivery block is set on the order or on the customer.
    DeliveryHold,
    AwaitingStock,
    /// The customer is tax exempt and no exemption certificate is on file.
    TaxExemptionCertificate,
}

/// One order line as the record holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalesOrderAckLine {
    pub line_no: u32,
    pub part_id: String,
    pub revision: Option<String>,
    pub description: String,
    pub qty: Decimal,
    pub qty_shipped: Decimal,
    pub unit: String,
    pub unit_price: Decimal,
    /// The ship date the customer asked for on this line.
    pub requested_date: Option<NaiveDate>,
}

/// Everything a sales order acknowledgement prints, taken from the sales order record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalesOrderAckDoc {
    pub order_id: String,
    pub branding: CompanyBranding,
    pub order_date: NaiveDate,
    pub customer_po: Option<String>,
    pub requested_ship_date: Option<NaiveDate>,
    pub currency: Currency,
    pub status: AckStatus,
    pub holds: Vec<ShipmentHold>,
    pub payment_terms: Option<String>,
    pub bill_to: PartyAddress,
    pub ship_to: PartyAddress,
    pub lines: Vec<SalesOrderAckLine>,
    /// The seller's person for this customer's account.
    pub contact: Option<String>,
    pub page_size_a4: bool,
}

/// Renders the acknowledgement: header with the order's status, order terms, the three parties,
/// the lines at their prices, the order total, and what holds the shipment when anything does.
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
            "sales order '{}' must contain at least one line",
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

    let customer_po = data
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let subtitle = customer_po
        .map(|po| format!("Your PO {po}"))
        .unwrap_or_default();
    let barcode = data.branding.show_barcode.then_some(data.order_id.as_str());
    doc.draw_header_banner(
        "SALES ORDER ACKNOWLEDGEMENT",
        &data.order_id,
        &subtitle,
        &status_badges(data),
        barcode,
    )?;

    let pickup = matches!(
        data.status,
        AckStatus::Pickup { .. } | AckStatus::Collected { .. } | AckStatus::Released
    );
    let mut terms = vec![("Order Date", data.order_date.to_string())];
    if let Some(po) = customer_po {
        terms.push(("Your PO", po.to_string()));
    }
    if let AckStatus::Collected { date, .. } = data.status {
        terms.push(("Picked Up", date.to_string()));
    } else if let Some(day) = data.requested_ship_date {
        let label = if pickup { "Pickup Date" } else { "Requested Ship" };
        terms.push((label, day.to_string()));
    }
    if !pickup && let Some(t) = data.payment_terms.as_deref().filter(|s| !s.trim().is_empty()) {
        terms.push(("Payment Terms", t.trim().to_string()));
    }
    terms.push(("Currency", data.currency.to_string()));
    doc.draw_kv_strip(&terms);

    let seller = seller_lines(&data.branding, data.contact.as_deref());
    if pickup {
        doc.draw_two_column_cards("From", &seller, "Customer", &data.bill_to.display_lines());
    } else {
        doc.draw_three_column_cards(
            "From", &seller, "Bill To", &party_lines(&data.bill_to), "Ship To", &party_lines(&data.ship_to),
        );
    }

    let lines = hold_lines(data);
    if !lines.is_empty() {
        let title = if pickup {
            "Before pickup"
        } else if data.holds == [ShipmentHold::AwaitingStock] {
            "Awaiting stock"
        } else {
            "Shipment on hold"
        };
        doc.draw_callout_box(title, &lines);
    }

    doc.draw_section_heading("Order Lines");
    let any_shipped = !pickup && data.lines.iter().any(|l| !l.qty_shipped.is_zero());
    let mut columns = vec![
        TableColumn::new("Line", 28.0, Align::Center),
        TableColumn::new("Part", 84.0, Align::Left),
        TableColumn::new("Rev", 30.0, Align::Center),
        TableColumn::new("Description", 150.0, Align::Left),
        TableColumn::new("Qty", 46.0, Align::Right),
    ];
    if any_shipped {
        columns.push(TableColumn::new("Shipped", 46.0, Align::Right));
    }
    columns.extend([
        TableColumn::new("Unit Price", 66.0, Align::Right),
        TableColumn::new("Amount", 72.0, Align::Right),
        TableColumn::new("Requested", 62.0, Align::Center),
    ]);

    let mut total = Decimal::ZERO;
    let mut rows = Vec::with_capacity(data.lines.len());
    for line in &data.lines {
        let amount = (line.qty * line.unit_price).round_dp(data.currency.minor_units());
        total += amount;
        let unit = line.unit.trim();
        let with_unit = |q: Decimal| {
            if unit.is_empty() {
                format_qty(q)
            } else {
                format!("{} {unit}", format_qty(q))
            }
        };
        let mut cells = vec![
            CellContent::Monospace(line.line_no.to_string()),
            CellContent::Monospace(line.part_id.clone()),
            CellContent::Monospace(
                line.revision
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .unwrap_or("")
                    .to_string(),
            ),
            CellContent::Text(line.description.clone()),
            CellContent::Monospace(with_unit(line.qty)),
        ];
        if any_shipped {
            cells.push(CellContent::Monospace(with_unit(line.qty_shipped)));
        }
        cells.extend([
            CellContent::Monospace(format_unit_price(line.unit_price, data.currency)),
            CellContent::Monospace(format_amount(amount, data.currency)),
            CellContent::Monospace(
                line.requested_date
                    .or(data.requested_ship_date)
                    .map(|d| d.to_string())
                    .unwrap_or_default(),
            ),
        ]);
        rows.push(TableRow::new(cells));
    }
    doc.draw_table(&columns, &rows);
    let money = |amount| format_money(Money::new(amount, data.currency));
    match data.status {
        AckStatus::Pickup { tax: Some(tax) } | AckStatus::Collected { tax, .. } => {
            let final_row = match data.status {
                AckStatus::Collected { total, .. } => ("Receipt total", money(total), true),
                _ => ("Due at pickup", money(total + tax), true),
            };
            doc.draw_totals_box(&[
                ("Subtotal", money(total), false),
                ("Sales tax", money(tax), false),
                final_row,
            ]);
        }
        AckStatus::Pickup { tax: None } => doc.draw_totals_box(&[("Before tax", money(total), true)]),
        AckStatus::Released => (),
        _ => doc.draw_totals_box(&[("Order Total", money(total), true)]),
    }

    if !pickup && data.status != AckStatus::Cancelled {
        doc.draw_paragraph(&format!(
            "Please check quantities, prices and addresses against your purchase order and tell {} of any difference.",
            data.branding.legal_name.trim()
        ));
    }

    doc.finish()
}

/// The header badges: the order's status, then one hold badge when anything holds the shipment.
fn status_badges(data: &SalesOrderAckDoc) -> Vec<(&'static str, BadgeStyle)> {
    let status = match data.status {
        AckStatus::Draft => ("DRAFT", BadgeStyle::Neutral),
        AckStatus::Confirmed => ("CONFIRMED", BadgeStyle::Pass),
        AckStatus::PartiallyShipped => ("PARTIALLY SHIPPED", BadgeStyle::Pass),
        AckStatus::Shipped => ("SHIPPED", BadgeStyle::Pass),
        AckStatus::Cancelled => ("CANCELLED", BadgeStyle::Fail),
        AckStatus::Pickup { .. } => ("HELD FOR PICKUP", BadgeStyle::Neutral),
        AckStatus::Collected { .. } => ("PICKED UP", BadgeStyle::Pass),
        AckStatus::Released => ("HOLD RELEASED", BadgeStyle::Neutral),
    };
    if hold_lines(data).is_empty() {
        return vec![status];
    }
    let mut badges = Vec::new();
    if data.status != AckStatus::Confirmed {
        badges.push(status);
    }
    let label = if data.holds == [ShipmentHold::AwaitingStock] { "AWAITING STOCK" } else { "ON HOLD" };
    badges.push((label, BadgeStyle::Warn));
    badges
}

/// One sentence per hold the customer should know about. A cancelled or fully shipped order has
/// nothing left to hold.
fn hold_lines(data: &SalesOrderAckDoc) -> Vec<String> {
    match data.status {
        AckStatus::Cancelled | AckStatus::Shipped | AckStatus::Collected { .. } | AckStatus::Released => return Vec::new(),
        AckStatus::Pickup { .. } if !data.holds.is_empty() => {
            return vec!["Please contact us to confirm that your order is ready for pickup.".into()];
        }
        _ => {}
    }
    let has = |h: ShipmentHold| data.holds.contains(&h);
    let mut lines = Vec::new();
    if has(ShipmentHold::AccountReview) {
        lines.push(
            "Your account is under credit review. We need approval before shipping."
                .to_string(),
        );
    } else if has(ShipmentHold::DeliveryHold) {
        lines.push(
            "We are holding shipment of this order and will confirm a ship date when it is released."
                .to_string(),
        );
    }
    if has(ShipmentHold::AwaitingStock) {
        lines.push("We are waiting for stock to fill this order. The requested ship date is not yet confirmed.".to_string());
    }
    if has(ShipmentHold::TaxExemptionCertificate) {
        lines.push(
            "We need a current tax exemption certificate from you before this order ships."
                .to_string(),
        );
    }
    lines
}

fn seller_lines(branding: &CompanyBranding, contact: Option<&str>) -> Vec<String> {
    let has_locality = !branding.city.trim().is_empty()
        || !branding.state.trim().is_empty()
        || !branding.postal_code.trim().is_empty();
    let seller = PartyAddress {
        name: branding.legal_name.clone(),
        attention: None,
        street: branding.street.clone(),
        city: branding.city.clone(),
        state: branding.state.clone(),
        postal_code: branding.postal_code.clone(),
        country_iso2: if has_locality {
            branding.country_iso2.clone()
        } else {
            String::new()
        },
        tax_id: None,
        email: (!branding.email.trim().is_empty()).then(|| branding.email.clone()),
        phone: (!branding.phone.trim().is_empty()).then(|| branding.phone.clone()),
    };
    let mut lines = seller.display_lines();
    if let Some(name) = contact.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Contact: {name}"));
    }
    lines
}

/// The party's card lines; a party with no street, city or postal code on file says so.
fn party_lines(party: &PartyAddress) -> Vec<String> {
    let mut lines = party.display_lines();
    let has_address = !party.street.trim().is_empty()
        || !party.city.trim().is_empty()
        || !party.postal_code.trim().is_empty();
    if !has_address {
        lines.insert(1.min(lines.len()), "Address not on file".to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_text::page_text;

    fn party(name: &str, street: &str, city: &str) -> PartyAddress {
        PartyAddress {
            name: name.to_string(),
            attention: None,
            street: street.to_string(),
            city: city.to_string(),
            state: "WI".to_string(),
            postal_code: if city.is_empty() {
                String::new()
            } else {
                "53214".to_string()
            },
            country_iso2: "US".to_string(),
            tax_id: None,
            email: None,
            phone: Some("414-555-0190".to_string()),
        }
    }

    fn confirmed_order() -> SalesOrderAckDoc {
        SalesOrderAckDoc {
            order_id: "SO-MH-8001".to_string(),
            branding: CompanyBranding {
                legal_name: "Midwest Hydraulic Controls Corp.".to_string(),
                street: "900 Harbor Industrial Blvd".to_string(),
                city: "Milwaukee".to_string(),
                state: "WI".to_string(),
                postal_code: "53204".to_string(),
                country_iso2: "US".to_string(),
                phone: "414-555-0100".to_string(),
                email: "orders@mhc.example".to_string(),
                website: String::new(),
                tax_id: "39-1234567".to_string(),
                remit_to_note: String::new(),
                logo_png_base64: None,
                show_barcode: false,
            },
            order_date: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
            customer_po: Some("NS-PO-2026-4418".to_string()),
            requested_ship_date: NaiveDate::from_ymd_opt(2026, 12, 29),
            currency: Currency::USD,
            status: AckStatus::Confirmed,
            holds: Vec::new(),
            payment_terms: Some("Net 45".to_string()),
            bill_to: party(
                "Northstar Heavy Equipment Inc.",
                "4820 W Greenfield Ave",
                "Milwaukee",
            ),
            ship_to: party(
                "Northstar Heavy Equipment Inc.",
                "4820 W Greenfield Ave, Bldg 4, Receiving Dock B",
                "Milwaukee",
            ),
            lines: vec![SalesOrderAckLine {
                line_no: 1,
                part_id: "MHC-VALVE-ASSY".to_string(),
                revision: Some("A".to_string()),
                description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
                qty: Decimal::from(30),
                qty_shipped: Decimal::ZERO,
                unit: "ea".to_string(),
                unit_price: Decimal::from(590),
                requested_date: None,
            }],
            contact: Some("Elena Rostova".to_string()),
            page_size_a4: false,
        }
    }

    fn text_of(doc: &SalesOrderAckDoc) -> String {
        page_text(&render_sales_order_ack_pdf(doc).expect("render acknowledgement"))
    }

    #[test]
    fn pickup_amounts_distinguish_tax_at_the_counter_from_the_tax_on_the_paid_receipt() {
        let mut order = confirmed_order();
        order.lines[0].qty = Decimal::ONE;
        order.lines[0].unit_price = Decimal::from(18);
        order.status = AckStatus::Pickup { tax: Some(Decimal::new(135, 2)) };
        let held = text_of(&order);
        for expected in ["HELD FOR PICKUP", "1.35 USD", "Due at pickup", "19.35 USD"] {
            assert!(held.contains(expected), "{held}");
        }
        assert!(!held.to_ascii_lowercase().contains("ship"), "{held}");
        order.status = AckStatus::Pickup { tax: None };
        let unknown = text_of(&order);
        assert!(unknown.contains("Before tax") && !unknown.contains("Due at pickup"), "{unknown}");
        order.status = AckStatus::Collected {
            date: NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
            tax: Decimal::new(144, 2),
            total: Decimal::new(1944, 2),
        };
        let paid = text_of(&order);
        assert!(paid.contains("2026-12-15") && !paid.contains("PICKUP DATE"), "{paid}");
        assert!(paid.contains("Receipt total") && paid.contains("19.44 USD"), "{paid}");
        assert!(!paid.contains("Due at pickup"), "{paid}");
        order.status = AckStatus::Released;
        let released = text_of(&order);
        assert!(released.contains("HOLD RELEASED") && !released.contains("Due at pickup"), "{released}");
    }

    #[test]
    fn a_confirmed_order_says_confirmed_and_shows_the_requested_date_as_requested() {
        let text = text_of(&confirmed_order());
        assert!(text.contains("CONFIRMED"), "{text}");
        assert!(text.contains("2026-12-29"), "{text}");
        assert!(text.contains("17,700.00 USD"), "{text}");
        assert!(text.contains("Contact: Elena Rostova"), "{text}");
        for absent in ["DRAFT", "ON HOLD", "Promised", "Pending", "not on file", "TBD"] {
            assert!(!text.contains(absent), "unexpected '{absent}' in: {text}");
        }
    }

    #[test]
    fn a_held_order_names_only_the_holds_on_record() {
        let mut held = confirmed_order();
        held.holds = vec![ShipmentHold::AccountReview, ShipmentHold::DeliveryHold];
        let text = text_of(&held);
        assert!(!text.contains("CONFIRMED"), "{text}");
        assert!(text.contains("ON HOLD"), "{text}");
        assert!(text.contains("under credit review"), "{text}");
        assert!(!text.contains("holding shipment"), "{text}");
        assert!(!text.contains("ADDRESS"), "{text}");
        assert!(!text.contains("not on file"), "{text}");
        assert!(!text.contains("tax exemption"), "{text}");

        held.holds = vec![ShipmentHold::DeliveryHold, ShipmentHold::TaxExemptionCertificate];
        let text = text_of(&held);
        assert!(text.contains("holding shipment"), "{text}");
        assert!(text.contains("tax exemption certificate"), "{text}");
        assert!(!text.contains("credit review"), "{text}");
    }

    #[test]
    fn a_short_order_does_not_promise_the_requested_date() {
        let mut order = confirmed_order();
        order.holds = vec![ShipmentHold::AwaitingStock];
        let text = text_of(&order);
        assert!(text.contains("AWAITING STOCK"), "{text}");
        assert!(!text.contains("ON HOLD"), "{text}");
        assert!(text.contains("waiting for stock"), "{text}");
        assert!(text.contains("not yet confirmed"), "{text}");
        order.holds.push(ShipmentHold::DeliveryHold);
        assert!(text_of(&order).contains("ON HOLD"));
        assert!(!text.contains("CONFIRMED"), "{text}");
    }

    #[test]
    fn a_missing_address_shows_in_its_own_card_only() {
        let mut doc = confirmed_order();
        doc.ship_to = party("Northstar Heavy Equipment Inc.", "", "");
        let text = text_of(&doc);
        assert!(text.contains("Address not on file"), "{text}");
        assert_eq!(text.matches("not on file").count(), 1, "{text}");
        assert!(!text.contains("ON HOLD"), "{text}");
    }

    #[test]
    fn draft_and_cancelled_orders_say_so_and_nothing_more() {
        let mut draft = confirmed_order();
        draft.status = AckStatus::Draft;
        let text = text_of(&draft);
        assert!(text.contains("DRAFT"), "{text}");
        assert!(!text.contains("CONFIRMED"), "{text}");

        let mut cancelled = confirmed_order();
        cancelled.status = AckStatus::Cancelled;
        cancelled.holds = vec![ShipmentHold::AccountReview];
        let text = text_of(&cancelled);
        assert!(text.contains("CANCELLED"), "{text}");
        assert!(!text.contains("ON HOLD"), "{text}");
        assert!(!text.contains("credit review"), "{text}");
    }

    #[test]
    fn shipped_quantities_appear_once_anything_has_shipped() {
        let mut doc = confirmed_order();
        assert!(!text_of(&doc).contains("SHIPPED"));
        doc.status = AckStatus::PartiallyShipped;
        doc.lines[0].qty_shipped = Decimal::from(12);
        let text = text_of(&doc);
        assert!(text.contains("PARTIALLY SHIPPED"), "{text}");
        assert!(text.contains("12 ea"), "{text}");
    }
}
