//! Settle one confirmed stock line at its agreed price when the customer collects it.
mod hold;
pub use hold::{STAFF_NOTE_LIMIT, hold_order};
pub(super) use hold::{check_pickup_date, edit_staff_note};

use std::{collections::BTreeMap, path::Path, sync::Arc};

use bomcad_books::{
    CounterCheckout, CounterPickup, CounterSaleRequest, check_counter_permissions,
    counter_stock_item, finance_service::open_books_workspace,
};
use bomcad_erp_core::{
    Dimension, EventFilter, EventStore, LotId, Money, Permission, PlantId, SerialNo,
    StorageLocation,
};
use bomcad_ledger::{
    StockBucket, StockLedger,
    inventory_service::{build_tenant_ledger_policy, company_currency},
};
use bomcad_master::{CustomerRecord, ItemRecord, MasterStore, SalesOrderRecord, SalesOrderStatus};
use bomcad_ops::service::transfers::plant_stock_report;
use bomcad_platform_db::{DocumentRow, TenantDb};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    SalesOrdersCaller, SalesOrdersError as Error, SalesOrdersOutcome, SalesOrdersResult as Result,
    ensure_so_in_event_store, fulfillment::with_fulfillment, margin::has_linked_document,
    so_line_fulfillment_plant,
};
use crate::{
    ShipmentLineInput, ShipmentRequest,
    order::record_order_invoice,
    ship_sales_order,
    workbench::{
        check_permission,
        diagnostics::{SalesOrderDiagnosticsResult, evaluate_sales_order_diagnostics},
        load_sales_order_for_company,
    },
};

#[derive(Debug, Clone, Deserialize)]
pub struct PickupRequest {
    pub order_version: u64,
    pub line_no: u32,
    pub customer_id: String,
    #[serde(flatten)]
    pub sale: CounterSaleRequest,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PickupReceipt {
    pub invoice_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
}

/// The cashier can confirm a different tax rate at collection. The posted receipt
/// includes the entire sale, including any portion paid with store credit.
pub fn pickup_receipts<'a>(
    orders: impl IntoIterator<Item = &'a SalesOrderRecord>,
    documents: &[DocumentRow],
) -> BTreeMap<&'a str, PickupReceipt> {
    let collected: BTreeMap<_, _> = orders
        .into_iter()
        .filter(|order| {
            matches!(order.status, SalesOrderStatus::Invoiced | SalesOrderStatus::Shipped | SalesOrderStatus::Closed)
                && order.is_pickup_hold()
        })
        .map(|order| (order.id.as_str(), order))
        .collect();
    let mut receipts = BTreeMap::new();
    if collected.is_empty() {
        return receipts;
    }
    for row in documents {
        if !row.payload_json.contains("\"pickup\"") {
            continue;
        }
        let Ok(invoice) = serde_json::from_str::<serde_json::Value>(&row.payload_json) else {
            continue;
        };
        let sale = &invoice["counter_sale"];
        if let Some(id) = sale["pickup"]["order_id"].as_str()
            && let Some(order) = collected.get(id)
            && row.company == order.company
            && invoice["customer_id"] == order.customer_id.as_str()
            && sale["plant"] == order.plant_id.as_str()
            && sale["currency"] == order.currency.to_string()
            && let Ok(receipt) = serde_json::from_value(invoice)
        {
            receipts.insert(order.id.as_str(), receipt);
        }
    }
    receipts
}

#[derive(Debug, Clone, Serialize)]
pub struct PickupOffer {
    pub order_version: u64,
    pub line_no: u32,
    pub plant: PlantId,
    pub shelves: Vec<PickupShelf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PickupShelf {
    pub storage_location: StorageLocation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(with = "rust_decimal::serde::str")]
    pub available: Decimal,
}

fn authorize(
    caller: SalesOrdersCaller<'_>,
    order: &SalesOrderRecord,
    plant: &PlantId,
) -> Result<()> {
    if caller.is_agent {
        return Err(Error::Forbidden(
            "A person must confirm the payment and pickup.".into(),
        ));
    }
    check_permission(
        caller.actor,
        Permission::ReadAll,
        &order.company,
        Some(&order.plant_id),
    )?;
    check_counter_permissions(caller.actor, &order.company, plant)
        .map_err(|e| Error::Forbidden(e.to_string()))
}

fn has_prior_activity(db: &TenantDb, order: &SalesOrderRecord) -> Result<bool> {
    let invoice_prefix = format!("INV-{}-", order.id);
    let events = db.query(&EventFilter {
        company: Some(order.company.clone()),
        ..Default::default()
    })?;
    Ok(events.iter().any(|ev| match ev.event_type.as_str() {
        "so.shipped" | "so.invoiced" | "so.cancelled" => ev.aggregate_id == order.id,
        "books.customer_deposit_recorded" => ev.payload["reference_order_id"] == order.id,
        "books.invoice_recorded" => {
            ev.payload["counter_sale"]["pickup"]["order_id"] == order.id
                || ev
                    .aggregate_id
                    .strip_prefix(&invoice_prefix)
                    .is_some_and(|suffix| suffix.parse::<u32>().is_ok())
        }
        _ => false,
    }))
}

fn changed() -> Error {
    Error::Conflict(
        "The order changed. Review the customer, quantity and price before taking payment.".into(),
    )
}

fn no_stock() -> Error {
    Error::Conflict(
        "The full order is no longer available on this shelf. Check stock before taking payment."
            .into(),
    )
}

enum Commitment {
    NewHold,
    ExistingOrder,
}

pub(crate) fn offer(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    diag: &SalesOrderDiagnosticsResult,
    order_version: u64,
    date: NaiveDate,
) -> Result<(PickupOffer, ItemRecord)> {
    let order = &diag.order;
    let Some(first) = order.lines.first() else {
        return Err(changed());
    };
    let plant = so_line_fulfillment_plant(first, &order.plant_id);
    for line in &order.lines {
        let line_plant = so_line_fulfillment_plant(line, &order.plant_id);
        if line_plant != plant {
            return Err(changed());
        }
    }
    authorize(caller, order, &plant)?;
    if has_linked_document(db, caller, order)? {
        return Err(Error::Conflict(
            "Check the existing delivery or invoice before taking another payment.".into(),
        ));
    }
    let mut offers = pickup_stock_all(db, caller, diag, date, Commitment::ExistingOrder)?;
    let (shelves, item) = offers.remove(0);
    Ok((
        PickupOffer {
            order_version,
            line_no: first.line_no,
            plant,
            shelves,
        },
        item,
    ))
}

fn pickup_stock_all(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    diag: &SalesOrderDiagnosticsResult,
    date: NaiveDate,
    commitment: Commitment,
) -> Result<Vec<(Vec<PickupShelf>, ItemRecord)>> {
    let order = &diag.order;
    if order.lines.is_empty() {
        return Err(changed());
    }
    if order.status != SalesOrderStatus::Confirmed
        || order.currency != company_currency(db, &order.company)?
        || diag.customer.payer_id != order.customer_id.as_str()
        || order.partners.as_ref().is_some_and(|p| {
            [
                &p.bill_to_customer_id,
                &p.ship_to_customer_id,
                &p.payer_customer_id,
            ]
            .into_iter()
            .flatten()
            .any(|id| !id.trim().is_empty() && id != order.customer_id.as_str())
        })
    {
        return Err(changed());
    }
    if let Some(blocker) = diag
        .blockers
        .iter()
        .find(|b| b.severity == "error" && b.code != "MISSING_SHIP_TO")
    {
        return Err(Error::Conflict(blocker.detail.clone()));
    }
    if SalesOrderRecord::pending_prices(db, &order.company)?
        .iter()
        .any(|(id, request)| order.awaiting_price(id, request))
    {
        return Err(Error::Conflict(
            "Wait for the price decision before taking payment.".into(),
        ));
    }
    if has_prior_activity(db, order)? {
        return Err(Error::Conflict(
            "Check the existing delivery, invoice or deposit before taking another payment.".into(),
        ));
    }
    if !db
        .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, order.customer_id.as_str()))?
        .is_some_and(|row| {
            row.company == order.company
                && row.status == "active"
                && row.data.name == diag.customer.name
                && !row.data.name.trim().is_empty()
        })
    {
        return Err(changed());
    }

    let ledger = StockLedger::project(db, &order.company)?;
    let mut order_totals_by_part_plant: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for line in &order.lines {
        let plant = so_line_fulfillment_plant(line, &order.plant_id);
        if !line.qty_shipped.is_zero()
            || line.qty_ordered <= Decimal::ZERO
            || line.unit_price <= Decimal::ZERO
            || line.unit_price != line.unit_price.round_dp(order.currency.minor_units())
            || line.unit.dimension() == Dimension::Count && !line.qty_ordered.fract().is_zero()
            || line.wbs_id.is_some()
            || line.service_visit().is_some()
            || line.is_configured_mto
            || line.configured_sku.is_some()
            || line.configured_file_id.is_some()
            || line.configured_bom_json.is_some()
            || line.configured_routing_json.is_some()
        {
            return Err(changed());
        }
        *order_totals_by_part_plant
            .entry((line.item_id.as_str().to_owned(), plant.as_str().to_owned()))
            .or_insert(Decimal::ZERO) += line.qty_ordered;
    }

    let mut out = Vec::with_capacity(order.lines.len());
    for line in &order.lines {
        let plant = so_line_fulfillment_plant(line, &order.plant_id);
        let part = line.item_id.as_str();
        let item = counter_stock_item(db, &order.company, &plant, part, date)?;
        if matches!(item.kind, bomcad_master::ItemKind::Service) {
            return Err(changed());
        }
        if line.unit != item.base_unit {
            return Err(changed());
        }
        let stock = plant_stock_report(db, caller.actor, &order.company, Some(part.to_owned()))?
            .stock(part, plant.as_str());
        let days = item.min_remaining_shelf_life_days.unwrap_or_default();
        let usable = ledger.available_for_part_on_date(&item.id, Some(&plant), date, days);
        let total_requested = order_totals_by_part_plant
            .get(&(part.to_owned(), plant.as_str().to_owned()))
            .copied()
            .unwrap_or(line.qty_ordered);
        let available = match commitment {
            Commitment::NewHold => stock.available_for_sale(usable),
            // Confirmed demand already includes this order's lines. Protect every other order and transfer.
            Commitment::ExistingOrder => {
                usable - (stock.open_demand_qty - total_requested).max(Decimal::ZERO)
            }
        };
        if available < total_requested {
            return Err(match commitment {
                Commitment::NewHold => Error::Conflict(format!(
                    "{} has {} {} available to hold at {} after orders and reserves.",
                    item.name,
                    available.normalize(),
                    line.unit,
                    plant
                )),
                Commitment::ExistingOrder => no_stock(),
            });
        }
        let mut shelves = Vec::new();
        for position in ledger.positions() {
            let key = &position.key;
            if key.plant != plant
                || key.part_id != item.id
                || key.bucket != StockBucket::Unrestricted
                || position.base_unit != line.unit
                || position.currency != order.currency
                || key.serial_no.is_some() && line.qty_ordered != Decimal::ONE
            {
                continue;
            }
            let shelf_avail = ledger
                .usable_on_date_with_mhdrz(key, date, days)
                .min(available);
            if shelf_avail >= line.qty_ordered {
                shelves.push(PickupShelf {
                    storage_location: key.storage_location.clone(),
                    lot_id: key.lot_id.clone(),
                    serial_no: key.serial_no.clone(),
                    available: shelf_avail,
                });
            }
        }
        if shelves.is_empty() {
            return Err(no_stock());
        }
        out.push((shelves, item));
    }
    Ok(out)
}

pub fn pick_up_order(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: SalesOrdersCaller<'_>,
    id: &str,
    req: PickupRequest,
) -> Result<SalesOrdersOutcome> {
    let sale = &req.sale;
    if sale.lines.is_empty() {
        return Err(changed());
    }
    let company = &sale.company;
    let original = load_sales_order_for_company(db, company, id)?;
    authorize(caller, &original.data, &sale.plant)?;
    let ws = open_books_workspace(db, tenant_dir, company)
        .map_err(|e| Error::Internal(e.to_string()))?;
    with_fulfillment(db, |staged| {
        let stored = load_sales_order_for_company(db, company, id)?;
        let order = &stored.data;
        authorize(caller, order, &sale.plant)?;
        if order.customer_id.as_str() != req.customer_id || sale.lines.len() != order.lines.len() {
            return Err(changed());
        }
        let shipment_id = format!("PICKUP-{}", sale.receipt_id);
        let link = CounterPickup {
            order_id: id.to_owned(),
            order_version: req.order_version,
            line_no: req.line_no,
            shipment_id: shipment_id.clone(),
        };
        let checkout = CounterCheckout::begin(&ws, caller.actor, sale, Some((link, order)))?;
        if let Some(invoice) = checkout.existing()? {
            return Ok((SalesOrdersOutcome::ok(json!(invoice)), None));
        }
        if stored.version != req.order_version || sale.date < order.order_date {
            return Err(changed());
        }
        if has_linked_document(db, caller, order)? {
            return Err(Error::Conflict(
                "Check the existing delivery or invoice before taking another payment.".into(),
            ));
        }
        let diag = evaluate_sales_order_diagnostics(db, company.as_str(), order)?;
        let line_offers = pickup_stock_all(db, caller, &diag, sale.date, Commitment::ExistingOrder)?;
        if order.lines[0].line_no != req.line_no
            || sale.currency != order.currency
            || diag.customer.tax_exempt && !sale.tax_rate.is_zero()
        {
            return Err(changed());
        }
        let mut ship_lines = Vec::with_capacity(order.lines.len());
        let mut items = Vec::with_capacity(order.lines.len());
        for ((line, selection), (shelves, item)) in order
            .lines
            .iter()
            .zip(sale.lines.iter())
            .zip(line_offers.into_iter())
        {
            let line_plant = so_line_fulfillment_plant(line, &order.plant_id);
            if sale.plant != line_plant
                || selection.part_id != line.item_id.as_str()
                || selection.quantity != line.qty_ordered
                || selection.unit_price != line.unit_price
            {
                return Err(changed());
            }
            if !shelves.iter().any(|s| {
                s.storage_location == selection.storage_location
                    && s.lot_id == selection.lot_id
                    && s.serial_no == selection.serial_no
            }) {
                return Err(no_stock());
            }
            ship_lines.push(ShipmentLineInput {
                so_line_no: line.line_no,
                quantity: line.qty_ordered,
                storage_location: selection.storage_location.clone(),
                lot_id: selection.lot_id.clone(),
                serial_nos: selection.serial_no.iter().cloned().collect(),
                source_bucket: None,
                consume_reservation: false,
            });
            items.push(item);
        }
        let (mut so, _) = ensure_so_in_event_store(db, staged, caller.actor, company, id)?;
        if so.customer_id != order.customer_id
            || so.partner_company.is_some()
            || so.currency != order.currency
            || !so.invoice_ids.is_empty()
            || !so.shipments.is_empty()
            || so
                .lines
                .iter()
                .any(|l| !l.invoiced_qty.is_zero() || !l.shipped_qty.is_zero())
        {
            return Err(changed());
        }
        let shipment = ship_sales_order(
            &mut so,
            ShipmentRequest {
                shipment_id,
                ship_date: sale.date,
                ship_from_plant: Some(sale.plant.clone()),
                carrier: "Counter pickup".into(),
                tracking_no: None,
                lines: ship_lines,
            },
            &build_tenant_ledger_policy(db, company, "sales")?,
            caller.actor,
            staged,
            "sales",
        )?;
        let mut settled_pairs = Vec::with_capacity(items.len());
        let mut invoice_lines = Vec::with_capacity(order.lines.len());
        for ((ship_line, item), order_line) in shipment
            .lines
            .iter()
            .zip(items.into_iter())
            .zip(order.lines.iter())
        {
            let [stock_id] = ship_line.stock_event_ids.as_slice() else {
                return Err(no_stock());
            };
            settled_pairs.push((Some(*stock_id), item));
            invoice_lines.push((order_line.line_no, order_line.qty_ordered));
        }
        let first_stock_id = settled_pairs[0].0;
        let invoice = checkout.settle(staged, settled_pairs, Some(&diag.customer.name))?;
        record_order_invoice(
            &mut so,
            &invoice.invoice_id,
            invoice_lines,
            Money::new(invoice.grand_total, order.currency),
            first_stock_id,
            caller.actor,
            staged,
            "sales",
        )?;
        let event = json!({
            "kind": "so.invoiced", "company": company, "sales_order_id": id,
            "invoice_id": invoice.invoice_id, "shipment_id": shipment.shipment_id,
            "actor": caller.actor.id,
        });
        Ok((
            SalesOrdersOutcome::with_event(json!(invoice), event),
            Some(so),
        ))
    })
}
