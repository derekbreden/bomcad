//! Printable Shipment Packing Slip PDF generator (`render_packing_slip_pdf`).

use bomcad_erp_core::{LotId, PartId, SerialNo, Unit};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{format_fixed, format_qty, PartyAddress, PdfError, PdfResult};

/// Carton, pallet, or crate handling unit in a physical shipment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandlingUnit {
    pub unit_id: String,
    /// Package type, e.g. `"Pallet"`, `"Carton"`, `"Wooden Crate"`.
    pub package_type: String,
    /// Exterior dimensions (e.g. `"120 x 80 x 95 cm"`).
    pub dimensions_cm: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_weight_kg: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_or_sscc: Option<String>,
}

/// Itemized part / lot / serial line contained in a shipment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackingSlipLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_shipped: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default)]
    pub serial_numbers: Vec<SerialNo>,
    pub handling_unit_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_weight_kg: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_of_origin: Option<String>,
}

/// Complete shipment payload for rendering a Packing Slip PDF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackingSlipData {
    pub shipment_id: String,
    pub sales_order_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    pub ship_date: NaiveDate,
    pub carrier: String,
    pub service_level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoterms: Option<String>,
    pub ship_from: PartyAddress,
    pub ship_to: PartyAddress,
    pub handling_units: Vec<HandlingUnit>,
    pub lines: Vec<PackingSlipLine>,
    #[serde(default)]
    pub special_instructions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_uri_override: Option<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Renders a printable Packing Slip PDF with Shipment/SO header, ship-from/ship-to blocks,
/// carton/pallet handling units table, itemized part/lot/serial list, net & gross weights,
/// and scannable Code128 + QR codes.
pub fn render_packing_slip_pdf(data: &PackingSlipData) -> PdfResult<Vec<u8>> {
    if data.shipment_id.trim().is_empty() {
        return Err(PdfError::InvalidInput("shipment_id cannot be empty".into()));
    }
    if data.lines.is_empty() {
        return Err(PdfError::InvalidInput(format!(
            "packing slip '{}' must contain at least one line",
            data.shipment_id
        )));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::new(
        format!("Packing Slip {}", data.shipment_id),
        format!(
            "Shipment {} · SO {} · Shipped {} · {}",
            data.shipment_id, data.sales_order_id, data.ship_date, data.ship_from.name
        ),
    );
    meta.subject = format!(
        "Packing Slip {} for Sales Order {}",
        data.shipment_id, data.sales_order_id
    );
    meta.author = data.ship_from.name.clone();
    meta.header_eyebrow = Some(data.ship_from.name.clone());
    meta.show_barcode = true;

    let mut doc = PdfDocument::new(page_size, meta);

    let subtitle = match &data.customer_po {
        Some(cpo) => format!(
            "Sales Order {} · Customer PO {} · Carrier: {}",
            data.sales_order_id, cpo, data.carrier
        ),
        None => format!(
            "Sales Order {} · Carrier: {} ({})",
            data.sales_order_id, data.carrier, data.service_level
        ),
    };
    let qr_uri = data
        .qr_uri_override
        .clone()
        .unwrap_or_else(|| format!("bomcad://shipment/{}", data.shipment_id));

    let pkg_badge = format!("{} HANDLING UNIT(S)", data.handling_units.len().max(1));
    let mut badges: Vec<(&str, BadgeStyle)> = vec![(pkg_badge.as_str(), BadgeStyle::Teal)];
    if let Some(ref inc) = data.incoterms {
        badges.push((inc.as_str(), BadgeStyle::Neutral));
    }

    doc.draw_header_banner(
        "PACKING SLIP",
        &data.shipment_id,
        &subtitle,
        &badges,
        Some(&qr_uri),
        Some(&data.shipment_id),
    )?;

    let mut kv = vec![
        ("Ship Date", data.ship_date.to_string()),
        ("Sales Order", data.sales_order_id.clone()),
        (
            "Customer PO",
            data.customer_po.clone().unwrap_or_else(|| "-".into()),
        ),
        ("Carrier", format!("{} ({})", data.carrier, data.service_level)),
        (
            "Tracking / AWB",
            data.tracking_number.clone().unwrap_or_else(|| "-".into()),
        ),
    ];
    if let Some(ref inc) = data.incoterms {
        kv.push(("Incoterms", inc.clone()));
    }
    doc.draw_kv_strip(&kv);

    doc.draw_two_column_cards(
        "Ship From",
        &data.ship_from.display_lines(),
        "Ship To / Consignee",
        &data.ship_to.display_lines(),
    );

    // Handling Units / Packages Table.
    let mut total_hu_net = Decimal::ZERO;
    let mut total_hu_gross = Decimal::ZERO;
    if !data.handling_units.is_empty() {
        doc.draw_section_heading("Handling Units (Cartons / Pallets)");
        let hu_cols = vec![
            TableColumn::new("Unit ID", 82.0, Align::Left),
            TableColumn::new("Type", 78.0, Align::Left),
            TableColumn::new("Dimensions", 98.0, Align::Left),
            TableColumn::new("Tracking / SSCC", 142.0, Align::Left),
            TableColumn::new("Net (kg)", 70.0, Align::Right),
            TableColumn::new("Gross (kg)", 70.0, Align::Right),
        ];
        let mut hu_rows = Vec::with_capacity(data.handling_units.len());
        for hu in &data.handling_units {
            total_hu_net += hu.net_weight_kg;
            total_hu_gross += hu.gross_weight_kg;
            hu_rows.push(TableRow::new(vec![
                CellContent::Monospace(hu.unit_id.clone()),
                CellContent::Text(hu.package_type.clone()),
                CellContent::Text(hu.dimensions_cm.clone()),
                CellContent::Monospace(
                    hu.tracking_or_sscc
                        .clone()
                        .unwrap_or_else(|| "-".into()),
                ),
                CellContent::Monospace(format_fixed(hu.net_weight_kg, 2)),
                CellContent::Monospace(format_fixed(hu.gross_weight_kg, 2)),
            ]));
        }
        doc.draw_table(&hu_cols, &hu_rows);
    }

    // Itemized Shipment Contents (Part / Lot / Serial).
    doc.draw_section_heading("Shipment Contents (Parts, Lots & Serials)");
    let line_cols = vec![
        TableColumn::new("Ln", 26.0, Align::Center),
        TableColumn::new("Part ID", 82.0, Align::Left),
        TableColumn::new("Description", 146.0, Align::Left),
        TableColumn::new("Lot / Serial Numbers", 126.0, Align::Left),
        TableColumn::new("Unit ID", 58.0, Align::Center),
        TableColumn::new("Qty", 46.0, Align::Right),
        TableColumn::new("Net kg", 56.0, Align::Right),
    ];

    let mut total_line_net = Decimal::ZERO;
    let mut total_qty = Decimal::ZERO;
    let mut line_rows = Vec::with_capacity(data.lines.len());
    for l in &data.lines {
        total_line_net += l.net_weight_kg;
        total_qty += l.quantity_shipped;

        let mut trace_parts = Vec::new();
        if let Some(ref lot) = l.lot_id {
            trace_parts.push(format!("Lot: {lot}"));
        }
        if !l.serial_numbers.is_empty() {
            let sns = l
                .serial_numbers
                .iter()
                .map(|s| s.0.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            trace_parts.push(format!("S/N: {sns}"));
        }
        if trace_parts.is_empty() {
            trace_parts.push("-".into());
        }

        let mut desc = l.description.clone();
        if let Some(ref coo) = l.country_of_origin {
            desc.push_str(&format!(" [COO: {coo}]"));
        }

        line_rows.push(TableRow::new(vec![
            CellContent::Monospace(l.line_no.to_string()),
            CellContent::Monospace(l.part_id.0.clone()),
            CellContent::Text(desc),
            CellContent::Monospace(trace_parts.join("\n")),
            CellContent::Monospace(l.handling_unit_id.clone()),
            CellContent::Monospace(format!("{} {}", format_qty(l.quantity_shipped), l.unit.code())),
            CellContent::Monospace(format_fixed(l.net_weight_kg, 2)),
        ]));
    }
    doc.draw_table(&line_cols, &line_rows);

    let net_total = if total_hu_net > Decimal::ZERO {
        total_hu_net
    } else {
        total_line_net
    };
    let gross_total = if total_hu_gross > Decimal::ZERO {
        total_hu_gross
    } else {
        net_total
    };

    doc.draw_totals_box(&[
        ("Total Line Items", data.lines.len().to_string(), false),
        ("Total Units Shipped", format_qty(total_qty), false),
        (
            "Total Handling Units",
            data.handling_units.len().max(1).to_string(),
            false,
        ),
        ("Total Net Weight", format!("{} kg", format_fixed(net_total, 2)), false),
        (
            "TOTAL GROSS WEIGHT",
            format!("{} kg", format_fixed(gross_total, 2)),
            true,
        ),
    ]);

    if !data.special_instructions.is_empty() {
        doc.draw_callout_box("Handling & Receiving Instructions", &data.special_instructions);
    }

    doc.draw_signature_block(&[
        ("Packed & Verified By", None),
        ("Carrier Pickup Signature", None),
        ("Consignee Received Good Order & Date", None),
    ]);

    doc.finish()
}
