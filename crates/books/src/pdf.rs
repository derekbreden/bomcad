use bomcad_docs_pdf::{
    Align, BadgeStyle, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use bomcad_erp_core::{ErpError, ErpResult};
use rust_decimal::Decimal;

use crate::builds_sales::{BooksInvoice, list_customer_invoices};
use crate::types::{fmt_money_2, round_ccy};
use crate::vault::BooksWorkspace;

/// Print the current balance. A future-dated invoice can be previewed as of issue.
pub fn render_domestic_invoice_pdf(ws: &BooksWorkspace, invoice_id: &str) -> ErpResult<Vec<u8>> {
    let today = chrono::Local::now().date_naive();
    let inv = match invoice_at(ws, invoice_id, today)? {
        Some(inv) => inv,
        None => {
            let future = invoice_at(ws, invoice_id, chrono::NaiveDate::MAX)?
                .ok_or_else(|| ErpError::NotFound(format!("invoice '{invoice_id}' not found")))?;
            invoice_at(ws, invoice_id, future.date)?
                .ok_or_else(|| ErpError::NotFound(format!("invoice '{invoice_id}' missing at issue")))?
        }
    };
    render_invoice(ws, inv)
}

fn invoice_at(
    ws: &BooksWorkspace,
    id: &str,
    date: chrono::NaiveDate,
) -> ErpResult<Option<BooksInvoice>> {
    Ok(list_customer_invoices(ws, date)?
        .invoices
        .into_iter()
        .find(|invoice| invoice.invoice_id == id.trim()))
}

pub(crate) fn render_invoice_as_of(
    ws: &BooksWorkspace,
    id: &str,
    date: chrono::NaiveDate,
) -> ErpResult<Vec<u8>> {
    let inv = invoice_at(ws, id, date)?
        .ok_or_else(|| ErpError::NotFound(format!("invoice '{id}' not found on {date}")))?;
    render_invoice(ws, inv)
}

fn render_invoice(ws: &BooksWorkspace, inv: BooksInvoice) -> ErpResult<Vec<u8>> {
    let ccy = ws.currency();
    let meta = DocumentMeta::new(
        format!("Invoice {}", inv.invoice_id),
        format!(
            "{} · Invoice {} · {}",
            ws.meta().legal_name,
            inv.invoice_id,
            inv.date
        ),
    );
    let mut doc = PdfDocument::new(PageSize::Letter, meta);

    let badge_style = match inv.status.as_str() {
        "paid" => BadgeStyle::Pass,
        "overdue" => BadgeStyle::Fail,
        "partial" => BadgeStyle::Warn,
        _ => BadgeStyle::Teal,
    };
    let status_label = inv.status.to_ascii_uppercase();
    let subtitle = format!("{} · {}", ws.meta().legal_name, ccy);

    doc.draw_header_banner(
        "INVOICE",
        &inv.invoice_id,
        &subtitle,
        &[(status_label.as_str(), badge_style)],
        None,
        Some(&inv.invoice_id),
    )
    .map_err(|e| ErpError::Storage(format!("PDF header error: {e}")))?;

    doc.draw_kv_strip(&[
        ("Invoice Date", inv.date.to_string()),
        ("Due Date", inv.due_date.to_string()),
        ("Customer", inv.customer_name.clone()),
        ("Currency", ccy.to_string()),
        ("Balance Due", format!("{} {}", fmt_money_2(inv.open_amount), ccy)),
    ]);

    let mut from_lines = vec![ws.meta().legal_name.clone()];
    if let Some(ref st) = ws.meta().street {
        from_lines.push(st.clone());
    }
    if let (Some(city), Some(state)) = (&ws.meta().city, &ws.meta().state) {
        from_lines.push(format!(
            "{city}, {state} {}",
            ws.meta().postal_code.as_deref().unwrap_or("")
        ));
    }
    if let Some(ref ein) = ws.meta().tax_id {
        from_lines.push(format!("Tax ID: {ein}"));
    }

    let bill_to_lines = vec![
        inv.customer_name.clone(),
        format!("Customer ID: {}", inv.customer_id),
        inv.shipment_id
            .as_ref()
            .map(|s| format!("Shipment Ref: {s}"))
            .unwrap_or_else(|| "Standard Invoice".to_string()),
    ];
    doc.draw_two_column_cards("FROM", &from_lines, "BILL TO", &bill_to_lines);

    doc.draw_section_heading("Line Items");
    let columns = vec![
        TableColumn::new("Item", 90.0, Align::Left),
        TableColumn::new("Description", 220.0, Align::Left),
        TableColumn::new("Qty", 55.0, Align::Right),
        TableColumn::new("Unit Price", 80.0, Align::Right),
        TableColumn::new("Amount", 95.0, Align::Right),
    ];
    let rows: Vec<TableRow> = inv
        .lines
        .iter()
        .map(|l| {
            let line_total = round_ccy(l.quantity * l.unit_price, ccy);
            let item_label = if l.is_service {
                "SERVICE".to_string()
            } else if l.part_id.trim().is_empty() {
                "ITEM".to_string()
            } else {
                l.part_id.clone()
            };
            TableRow::texts([
                item_label,
                l.description.clone(),
                l.quantity.to_string(),
                fmt_money_2(l.unit_price),
                fmt_money_2(line_total),
            ])
        })
        .collect();
    doc.draw_table(&columns, &rows);

    let paid = (inv.grand_total - inv.open_amount).max(Decimal::ZERO);
    doc.draw_totals_box(&[
        ("Subtotal", format!("{} {}", fmt_money_2(inv.subtotal), ccy), false),
        ("Sales Tax", format!("{} {}", fmt_money_2(inv.tax_amount), ccy), false),
        ("Invoice Total", format!("{} {}", fmt_money_2(inv.grand_total), ccy), true),
        ("Payments Applied", format!("{} {}", fmt_money_2(paid), ccy), false),
        ("Balance Due", format!("{} {}", fmt_money_2(inv.open_amount), ccy), true),
    ]);

    // The current provider only issues local test links. Keep them off customer copies.
    doc.draw_callout_box("Notes", &[inv.tax_note]);

    doc.finish()
        .map_err(|e| ErpError::Storage(format!("PDF render error: {e}")))
}
