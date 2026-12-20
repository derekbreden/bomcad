//! A counter hold is an open sales order. Its demand is the reservation.
use bomcad_erp_core::{EventFilter, EventStore, InMemoryEventStore, Permission};
use bomcad_master::{MasterEngine, MasterError, MasterStore, SalesOrderRecord, SalesOrderStatus};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::{
    Commitment, CounterSaleRequest, Error, Result, SalesOrdersCaller, SalesOrdersOutcome,
    check_permission, evaluate_sales_order_diagnostics, pickup_stock_all,
};
use crate::orders_service::create_order_from_master;

pub const STAFF_NOTE_LIMIT: usize = 240;

fn staff_note(hold: &mut serde_json::Map<String, Value>) -> Result<()> {
    let Some(value) = hold.remove("staff_note") else {
        return Ok(());
    };
    let note = value
        .as_str()
        .filter(|text| {
            text.chars().count() <= STAFF_NOTE_LIMIT
                && !text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        })
        .ok_or_else(|| {
            Error::Validation(format!(
                "Enter a pickup note of up to {STAFF_NOTE_LIMIT} characters."
            ))
        })?;
    if !note.trim().is_empty() {
        hold.insert("staff_note".into(), json!(note.trim()));
    }
    Ok(())
}

pub(crate) fn edit_staff_note(order: &mut SalesOrderRecord, note: String) -> Result<()> {
    let hold = order.lines.first_mut()
        .and_then(|line| line.configuration_json.as_mut())
        .and_then(|fields| fields.get_mut("pickup_hold"))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::Validation("Choose an item held for pickup.".into()))?;
    hold.insert("staff_note".into(), Value::String(note));
    staff_note(hold)
}

pub(crate) fn check_pickup_date(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    order: &SalesOrderRecord,
    date: chrono::NaiveDate,
) -> Result<()> {
    let diag = evaluate_sales_order_diagnostics(db, order.company.as_str(), order)?;
    pickup_stock_all(db, caller, &diag, date, Commitment::ExistingOrder)?;
    Ok(())
}

fn terms(order: &mut SalesOrderRecord) -> Result<Decimal> {
    if order.lines.is_empty() {
        return Err(Error::Validation("Choose at least one stock item to hold.".into()));
    }
    if order.id.is_empty()
        || order.id.len() > 96
        || !order
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || order.plant_id.as_str().trim().is_empty()
        || order.status != SalesOrderStatus::Confirmed
        || order.payment_terms_days != 0
        || order.partners.is_some()
        || order.credit_status.is_some()
        || order.delivery_block.is_some()
        || order.billing_block.is_some()
        || !order.notes.is_empty()
    {
        return Err(Error::Validation(
            "Check the order number, customer and item. The full amount is due at pickup.".into(),
        ));
    }
    let mut order_tax: Option<Decimal> = None;
    for (idx, line) in order.lines.iter_mut().enumerate() {
        if line.line_no != (idx as u32) + 1
            || !line.qty_shipped.is_zero()
            || line.requested_date.is_some() && line.requested_date != order.requested_date
        {
            return Err(Error::Validation(
                "Check the order number, customer and item. The full amount is due at pickup."
                    .into(),
            ));
        }
        let hold = line
            .configuration_json
            .as_mut()
            .and_then(Value::as_object_mut)
            .filter(|fields| fields.len() == 1)
            .and_then(|fields| fields.get_mut("pickup_hold"))
            .and_then(Value::as_object_mut)
            .filter(|fields| {
                fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "tax_rate" | "staff_note"))
            })
            .ok_or_else(|| Error::Validation("Choose an item to hold for pickup.".into()))?;
        staff_note(hold)?;
        let tax = match hold.get("tax_rate") {
            Some(value) => value
                .as_str()
                .and_then(|raw| Decimal::from_str_exact(raw).ok())
                .ok_or_else(|| {
                    Error::Validation("Enter a sales tax percentage or leave it blank.".into())
                })?,
            None => Decimal::ZERO,
        };
        if let Some(prev_tax) = order_tax {
            if prev_tax != tax {
                return Err(Error::Validation(
                    "Use one sales tax rate across all items on a pickup hold.".into(),
                ));
            }
        } else {
            order_tax = Some(tax);
        }
        CounterSaleRequest::amounts(line.qty_ordered, line.unit_price, tax, order.currency)?;
    }
    Ok(order_tax.unwrap_or(Decimal::ZERO))
}

pub fn hold_order(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    mut order: SalesOrderRecord,
) -> Result<SalesOrdersOutcome> {
    if caller.is_agent {
        return Err(Error::Forbidden("A person must confirm the hold.".into()));
    }
    for permission in [Permission::ReadAll, Permission::WriteSales] {
        check_permission(
            caller.actor,
            permission,
            &order.company,
            Some(&order.plant_id),
        )?;
    }
    let day = order
        .requested_date
        .filter(|d| *d >= order.order_date)
        .ok_or_else(|| {
            Error::Validation("Choose a pickup day on or after the order date.".into())
        })?;
    let tax = terms(&mut order)?;
    db.commit_from_snapshot(
        || {
            let order = MasterEngine::prepare_create::<SalesOrderRecord>(db, caller.actor, json!(order))
                .map_err(|e| match e {
                    MasterError::Forbidden(message) => Error::Forbidden(message),
                    MasterError::Erp(err) => err.into(),
                    _ => Error::Validation(e.to_string()),
                })?;
            if let Some(stored) = db.with_reader(|tx| MasterStore::get::<SalesOrderRecord>(tx, &order.id))? {
                if stored.status != "archived" && stored.data == order {
                    return Ok((order, Vec::new()));
                }
                return Err(Error::Conflict("That order number is already in use. Check the existing order before holding another item.".into()));
            }
            if !db.query(&EventFilter {
                aggregate_type: Some("so".into()),
                aggregate_id: Some(order.id.clone()),
                ..Default::default()
            })?.is_empty() {
                return Err(Error::Conflict("That order number has already been used.".into()));
            }
            let diag = evaluate_sales_order_diagnostics(db, order.company.as_str(), &order)?;
            if diag.customer.tax_exempt && !tax.is_zero() {
                return Err(Error::Validation("This customer is tax exempt. Remove the sales tax.".into()));
            }
            pickup_stock_all(db, caller, &diag, day, Commitment::NewHold)?;
            let staged = InMemoryEventStore::new();
            create_order_from_master(&order, caller.actor, &staged)?;
            Ok((order, staged.export_snapshot()?))
        },
        |tx, (order, events)| {
            if events.is_empty() {
                return Ok(SalesOrdersOutcome::ok(json!(order)));
            }
            MasterStore::create(tx, &order)?;
            TenantDb::append_expected_in_tx(tx, &[("so", order.id.as_str(), 0)], &events)?;
            Ok(SalesOrdersOutcome::with_event(json!(order), json!({
                "kind":"so.created", "company":order.company, "sales_order_id":order.id,
                "actor":caller.actor.id
            })))
        },
    )
}
