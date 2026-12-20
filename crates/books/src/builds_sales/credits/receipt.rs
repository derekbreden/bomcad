use super::*;
use bomcad_erp_core::Dimension;

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct ReceiptReturn {
    #[serde(default = "first_line")]
    pub line_no: usize,
    pub credit_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
}

fn first_line() -> usize {
    1
}

/// The shelf, price and cost of the item a counter receipt sold.
pub(in crate::builds_sales) struct ReturnStock {
    pub plant: PlantId,
    pub item: CounterItem,
    pub unit_price: Decimal,
    pub value: Decimal,
}

pub(super) fn return_to_receipt(
    ws: &BooksWorkspace,
    store: &InMemoryEventStore,
    actor: &Actor,
    req: &mut RecordCustomerCreditRequest,
    id: &str,
) -> ErpResult<ReturnStock> {
    let invalid = || ErpError::Validation("Choose a paid counter receipt in this company.".into());
    let invoice = list_customer_invoices(ws, NaiveDate::MAX)?
        .invoices
        .into_iter()
        .find(|i| i.invoice_id == id && i.status == "paid")
        .ok_or_else(invalid)?;
    let sale = invoice.counter_sale.ok_or_else(invalid)?;
    super::super::counter::check_counter_permissions(actor, ws.company(), &sale.plant)?;
    let choose = || ErpError::Validation("Choose the item being returned on this receipt.".into());
    let line_no = match (req.source_receipt_line, invoice.lines.len()) {
        (None, 1) => 1,
        (Some(number), _) if number > 0 => number,
        _ => return Err(choose()),
    };
    let index = line_no - 1;
    let line = invoice.lines.get(index).ok_or_else(choose)?;
    let item = sale
        .items()
        .get(index)
        .filter(|i| i.part_id == line.part_id)
        .ok_or_else(choose)?;
    if req.date < invoice.date {
        return Err(ErpError::Validation(format!(
            "Choose {} or a later date.",
            invoice.date
        )));
    }
    if sale.credit.is_some() || sale.pickup.is_some() {
        if req.customer_id != invoice.customer_id || req.customer_name != invoice.customer_name {
            return Err(ErpError::Validation(format!(
                "Return the credit to {} on this receipt.",
                invoice.customer_name
            )));
        }
    } else if req.customer_id == invoice.customer_id
        || req.customer_name.eq_ignore_ascii_case("Walk-in")
    {
        return Err(ErpError::Validation(
            "Choose the person receiving the credit.".into(),
        ));
    }
    if req.apply_to_invoice_id.is_some()
        || req.is_warranty_exchange
        || req.replacement_part_id.is_some()
        || req.refund_from_account.is_some()
        || req.scrap_returned_unit
    {
        return Err(ErpError::Validation(
            "Use the receipt to issue store credit for the returned item.".into(),
        ));
    }
    let returned = sale.returned_quantity(line_no);
    let remaining = line.quantity - returned;
    if remaining.is_zero() {
        return Err(ErpError::Validation(format!(
            "This item has already been returned in full on receipt {id}."
        )));
    }
    let qty = if item.is_service {
        if req.rma_restock.is_some()
            || req.return_location.is_some()
            || req.revenue_account.is_some()
        {
            return Err(ErpError::Validation(
                "Service lines do not restock inventory; omit rma_restock.".into(),
            ));
        }
        remaining
    } else {
        let rma = req
            .rma_restock
            .as_mut()
            .ok_or_else(|| ErpError::Validation("Choose the returned item.".into()))?;
        if rma.part_id != item.part_id
            || !matches!(rma.destination.as_str(), "fg" | "quarantine")
            || rma.unit_cost.is_some()
            || req.return_location.is_some()
            || rma.serial_no.is_some()
            || rma.lot_id.is_some()
            || req.revenue_account.is_some()
        {
            return Err(ErpError::Validation(
                "Use the item and original location on the receipt.".into(),
            ));
        }
        let qty = rma.quantity;
        if qty <= Decimal::ZERO
            || qty > remaining
            || qty.normalize().scale() > 6
            || (item.unit.dimension() == Dimension::Count && !qty.fract().is_zero())
        {
            return Err(ErpError::Validation(format!(
                "Check the quantity. Up to {} {} can be returned on {id}.",
                remaining.normalize(),
                item.unit
            )));
        }
        qty
    };
    // Round cumulative shares so the last return recovers the exact remaining cents.
    let share = |total: Decimal| -> ErpResult<Decimal> {
        let through = |n| {
            total
                .checked_mul(n)
                .and_then(|t| t.checked_div(line.quantity))
                .map(|t| round_ccy(t, ws.currency()))
                .ok_or_else(|| {
                    ErpError::Validation("Check the receipt quantity and amount.".into())
                })
        };
        Ok(through(returned + qty)? - through(returned)?)
    };
    if req.amount != share(item.subtotal)?
        || req.tax_amount.unwrap_or_default() != share(item.tax_amount)?
    {
        return Err(ErpError::Validation(
            "Check the price, tax and remaining quantity on this receipt.".into(),
        ));
    }
    let value = if item.is_service {
        Decimal::ZERO
    } else {
        share(item.total_cost)?
    };
    req.revenue_account = Some(
        invoice
            .line_details
            .get(index)
            .and_then(|line| line.revenue_account.clone())
            .unwrap_or_else(|| invoice.revenue_account.as_str().to_owned()),
    );
    req.description = format!("{} · Receipt {id}", line.description);
    if sale.repeated_parts().contains(item.part_id.as_str()) {
        req.description.push_str(&format!(" · Line {line_no}"));
    }
    for identifier in item.identifiers() {
        req.description.push_str(" · ");
        req.description.push_str(&identifier);
    }
    if let Some(rma) = req.rma_restock.as_mut() {
        rma.serial_no = item.serial_no.as_ref().map(ToString::to_string);
        rma.lot_id = item.lot_id.as_ref().map(ToString::to_string);
        rma.unit_cost = Some(UnitCost::from_total_and_qty(value, qty, ws.currency())?.amount());
        req.return_location = Some(ReturnLocation {
            plant: sale.plant.clone(),
            storage_location: item.storage_location.clone(),
        });
    }
    let returned = ReceiptReturn {
        line_no,
        credit_id: req.credit_id.clone(),
        date: req.date,
        quantity: qty,
    };
    let event = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_invoice",
        id,
        "books.counter_returned",
        serde_json::to_value(returned)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    store.append(&[event])?;
    Ok(ReturnStock {
        item: item.clone(),
        plant: sale.plant,
        unit_price: line.unit_price,
        value,
    })
}
