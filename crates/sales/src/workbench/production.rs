//! Released production expected for an order. This forecast neither reserves stock nor releases shipments.

use bomcad_master::{WorkOrderRecord, WorkOrderStatus};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;

use super::diagnostics::{SalesOrderBlocker, SalesOrderLineAvailability};

#[derive(Clone, Debug, Serialize)]
pub struct ExpectedReceipt {
    pub id: String,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_qty: Decimal,
}

pub(crate) fn expected_output(wo: &WorkOrderRecord, today: NaiveDate) -> Decimal {
    if !matches!(
        wo.status,
        WorkOrderStatus::Released | WorkOrderStatus::InProgress
    ) || wo.due_date < today
    {
        return Decimal::ZERO;
    }
    bomcad_ops::work_order::remaining_output(
        wo.qty_ordered, wo.qty_completed, wo.qty_scrapped, wo.qty_remake,
    )
}

pub(crate) fn awaiting_production_until(blockers: &[SalesOrderBlocker]) -> Option<NaiveDate> {
    let mut latest = None;
    for issue in blockers.iter().filter(|b| b.severity == "error") {
        latest = latest.max(Some(issue.scheduled_for?));
    }
    latest
}

pub(super) struct StockIssue {
    pub title: String,
    pub detail: String,
    pub action: String,
    pub route: &'static str,
}

pub(super) fn stock_issue(
    line: &SalesOrderLineAvailability,
    due: Option<NaiveDate>,
    other_stock: Decimal,
    taken: Decimal,
) -> StockIssue {
    let short = line.short_by_date;
    let unit = &line.unit;
    let deadline = due
        .map(|d| format!(" by {}", d.format("%b %-d")))
        .unwrap_or_default();
    let title = if short.is_zero() {
        format!("{} · Awaiting stock", line.item_id)
    } else {
        format!("{} · {short} {unit} short{deadline}", line.item_id)
    };
    let mut detail = format!(
        "Line {} needs {} {unit}{deadline}. {} has {} available now",
        line.line_no, line.qty_open, line.fulfillment_plant_id, line.available,
    );
    if !line.expected_receipts.is_empty() {
        let qty: Decimal = line.expected_receipts.iter().map(|wo| wo.qty).sum();
        let refs = line
            .expected_receipts
            .iter()
            .map(|wo| {
                let share = if wo.qty < wo.remaining_qty {
                    format!("{} of {}", wo.qty, wo.remaining_qty)
                } else {
                    wo.qty.to_string()
                };
                format!("{} · {share} due {}", wo.id, wo.due_date.format("%b %-d"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        detail.push_str(&format!(" and {qty} in production for this line ({refs})"));
    }
    detail.push('.');
    if taken > Decimal::ZERO {
        detail.push_str(&format!(
            " Earlier deliveries need {} of the {} {unit} on hand.",
            taken.normalize(),
            line.on_hand
        ));
    }
    let (action, route) = if short.is_zero() {
        (
            "Check shipping readiness when the remaining stock is received.".into(),
            "ops.mes",
        )
    } else if other_stock > Decimal::ZERO {
        (
            format!(
                "Other plants have {other_stock} {unit}. Check transfer dates for the remaining {short} {unit}."
            ),
            "ops.inventory",
        )
    } else {
        (
            format!(
                "Can Operations source the remaining {short} {unit}{deadline} or confirm a later ship date?"
            ),
            "ops.planning",
        )
    };
    StockIssue {
        title,
        detail,
        action,
        route,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orders_service::{
        SalesOrdersCaller, SalesOrdersError,
        fulfillment::{cancel_order, ship_order},
    };
    use crate::workbench::{
        WorkbenchCaller, evaluate_sales_atp, evaluate_sales_order_diagnostics,
        get_sales_order_diagnostics, get_sales_orders_readiness_summary, split_sales_order_line,
    };
    use bomcad_erp_core::{Actor, Currency, Qty, Unit};
    use bomcad_ledger::{
        InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
        ValuationMethod,
    };
    use bomcad_master::{
        CustomerRecord, ItemKind, ItemRecord, MasterStore, PurchaseOrderRecord, SalesOrderRecord,
    };
    use bomcad_platform_db::TenantDb;
    use chrono::{Duration, Utc};
    use serde_json::{Value, json};

    fn work_order(id: &str, qty: &str, days: i64) -> WorkOrderRecord {
        let today = Utc::now().date_naive();
        serde_json::from_value(json!({
            "id": id, "company": "MH01", "plant_id": "P100", "item_id": "VALVE",
            "qty_ordered": qty, "revision": "A", "start_date": today,
            "due_date": today + Duration::days(days), "status": "released",
        }))
        .unwrap()
    }

    #[test]
    fn counts_only_outstanding_released_units() {
        let today = Utc::now().date_naive();
        let mut wo = work_order("WO1", "15", 6);
        wo.qty_completed = Decimal::TWO;
        wo.qty_scrapped = Decimal::ONE;
        wo.sales_order_id = Some("SO1".into());
        assert_eq!(expected_output(&wo, today), Decimal::from(12));
        wo.qty_remake = Decimal::ONE;
        assert_eq!(expected_output(&wo, today), Decimal::from(13));
        let mut other = work_order("WO2", "20", 3);
        for status in [
            WorkOrderStatus::Planned,
            WorkOrderStatus::OnHold,
            WorkOrderStatus::Completed,
        ] {
            other.status = status;
            assert!(expected_output(&other, today).is_zero());
        }
        assert!(expected_output(&work_order("PAST", "20", -1), today).is_zero());
    }

    fn caller(actor: &Actor) -> WorkbenchCaller<'_> {
        WorkbenchCaller {
            actor,
            display_name: "Austin",
            is_agent: false,
        }
    }

    fn valves() -> (TenantDb, SalesOrderRecord, WorkOrderRecord) {
        valves_with_reserve(0)
    }

    fn valves_with_reserve(safety: i64) -> (TenantDb, SalesOrderRecord, WorkOrderRecord) {
        let db = TenantDb::open_in_memory().unwrap();
        let today = Utc::now().date_naive();
        let address = json!({"street":"100 Main St","city":"Appleton","state":"WI","postal_code":"54911","country_iso2":"US"});
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "C1", "company": "MH01", "code": "C1", "name": "Northstar",
            "shipping_address": address, "billing_address": address
        }))
        .unwrap();
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "VALVE", "company": "MH01", "sku": "VALVE", "name": "Valve",
            "kind": ItemKind::Manufactured, "base_unit": Unit::Ea,
            "plant_mrp": {"P100": {"safety_stock": safety.to_string()}},
            "standard_unit_cost_6dp": "100", "default_sell_price": "590"
        }))
        .unwrap();
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO1", "company": "MH01", "plant_id": "P100", "customer_id": "C1",
            "order_date": today, "requested_date": today + Duration::days(14),
            "currency": "USD", "status": "confirmed",
            "lines": [{"line_no": 1, "item_id": "VALVE", "description": "Valve",
                "qty_ordered": "30", "unit": Unit::Ea, "unit_price": "590"}]
        }))
        .unwrap();
        let mut existing = work_order("WO1", "12", 6);
        existing.sales_order_id = Some(order.id.clone());
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &order)?;
            MasterStore::create(tx, &existing)?;
            Ok(())
        })
        .unwrap();
        receive(&db, 14, "PO1", None);
        (db, order, existing)
    }

    fn receive(db: &TenantDb, qty: i64, id: &str, lot: Option<&str>) {
        let actor = Actor::system_admin("warehouse");
        let today = Utc::now().date_naive();
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "VALVE",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
        let mut receipt = MovementRequest::goods_receipt_po(
            "MH01",
            "P100",
            "MAIN",
            "VALVE",
            Qty::each(qty),
            Decimal::ONE,
            today,
            id,
        );
        receipt.lot_id = lot.map(bomcad_erp_core::LotId::new);
        LedgerService::post_movement(db, &actor, &policy, receipt).unwrap();
    }

    #[test]
    fn scheduled_production_does_not_release_shipment_or_override_a_hold() {
        let (db, mut order, existing) = valves();
        let actor = Actor::system_admin("warehouse");
        let caller = caller(&actor);
        let check = |order: &SalesOrderRecord| {
            evaluate_sales_order_diagnostics(&db, "MH01", order).unwrap()
        };
        let diag = check(&order);
        assert_eq!(diag.line_availability[0].short_by_date, Decimal::from(4));
        assert!(diag.blockers[0].title.contains("4 ea short"));
        assert!(diag.blockers[0].suggested_action.contains("remaining 4 ea"));
        assert!(diag.awaiting_production_until.is_none());
        let mut split = order.clone();
        split.lines[0].qty_ordered = Decimal::from(26);
        let mut rest = split.lines[0].clone();
        rest.line_no = 2;
        rest.qty_ordered = Decimal::from(4);
        split.lines.push(rest);
        let mixed = check(&split);
        assert!(!mixed.can_ship);
        assert_eq!(mixed.error_count, 2);
        assert!(mixed.awaiting_production_until.is_none());
        assert_eq!(mixed.blockers[0].line_no, Some(2));
        assert!(mixed.blockers[0].scheduled_for.is_none());
        assert_eq!(mixed.blockers[1].scheduled_for, Some(existing.due_date));
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &work_order("WO2", "14", 3))?;
            Ok(())
        })
        .unwrap();
        let diag = check(&order);
        assert_eq!(
            diag.awaiting_production_until,
            Some(existing.due_date),
            "{:?}",
            diag.blockers
        );
        assert!(!diag.can_ship);
        let forecast = &diag.line_availability[0].expected_receipts;
        assert_eq!(forecast[0].qty, Decimal::from(14));
        assert_eq!(forecast[1].qty, Decimal::TWO);
        assert_eq!(forecast[1].remaining_qty, Decimal::from(12));
        assert!(
            diag.blockers[0]
                .detail
                .contains("14 available now and 16 in production for this line")
        );
        assert!(diag.blockers[0].detail.contains("2 of 12 due"));
        let summary =
            get_sales_orders_readiness_summary(&db, &caller, Some("MH01"), vec![]).unwrap();
        assert_eq!(
            summary["by_order"]["SO1"]["awaiting_production_until"],
            existing.due_date.to_string()
        );
        assert_eq!(summary["ready_to_ship"], 0);
        assert_eq!(summary["by_order"]["SO1"]["scheduled_count"], 1);
        order.delivery_block = Some("credit_hold".into());
        assert!(check(&order).awaiting_production_until.is_none());
        receive(&db, 16, "PO2", None);
        assert!(!check(&order).can_ship);
        order.delivery_block = None;
        assert!(check(&order).can_ship);
        assert!(check(&order).awaiting_production_until.is_none());
    }

    fn split(db: &TenantDb, separate: bool, due: i64) -> Value {
        split_keeping(db, separate, due, 26)
    }

    fn split_keeping(db: &TenantDb, separate: bool, due: i64, keep: u32) -> Value {
        let actor = Actor::system_admin("sales");
        split_sales_order_line(
            db,
            &caller(&actor),
            "SO1",
            serde_json::from_value(json!({
                "company": "MH01", "line_no": 1, "ship_now_qty": keep,
                "backorder_requested_date": Utc::now().date_naive() + Duration::days(due),
                "split_to_new_order": separate
            }))
            .unwrap(),
            Vec::new(),
        )
        .unwrap()
        .payload
    }

    fn stock(db: &TenantDb, order: &str, qty: i64, days: i64) -> Value {
        let actor = Actor::system_admin("sales");
        evaluate_sales_atp(
            db,
            &caller(&actor),
            serde_json::from_value(json!({
                "company": "MH01", "sales_order_id": order,
                "part_id": "VALVE", "requested_plant": "P100", "qty_requested": qty,
                "requested_date": Utc::now().date_naive() + Duration::days(days),
                "allow_ctp": false
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn ship(db: &TenantDb, order: &str, line: u32, qty: i64) -> Result<(), SalesOrdersError> {
        let actor = Actor::system_admin("warehouse");
        ship_order(
            db,
            SalesOrdersCaller {
                actor: &actor,
                is_agent: false,
            },
            order,
            serde_json::from_value(json!({
                "company": "MH01", "lines": [{"line_no": line, "quantity_shipped": qty}]
            }))
            .unwrap(),
        )
        .map(|_| ())
    }

    #[test]
    fn numbered_and_unnumbered_stock_ship_only_from_the_chosen_lot() {
        let (db, _, _) = valves();
        receive(&db, 16, "PO2", Some("L2"));
        let actor = Actor::system_admin("warehouse");
        let post = |lot: Option<&str>, qty: i64| {
            ship_order(
                &db,
                SalesOrdersCaller {
                    actor: &actor,
                    is_agent: false,
                },
                "SO1",
                serde_json::from_value(json!({
                    "company": "MH01", "lines": [{
                        "line_no": 1, "quantity_shipped": qty, "storage_location": "MAIN",
                        "lot_id": lot
                    }]
                }))
                .unwrap(),
            )
        };
        let missing = post(None, 16).unwrap_err().to_string();
        assert!(missing.contains("Choose a lot for VALVE on line 1"));
        assert!(missing.contains("14 ea"));
        let wrong = post(Some("L3"), 16).unwrap_err().to_string();
        assert!(wrong.contains("No VALVE from lot L3"));
        assert!(wrong.contains("MAIN at P100"));
        let too_many = post(Some("L2"), 17).unwrap_err().to_string();
        assert!(too_many.contains("Lot L2 has 16 ea"));
        let partial = post(None, 14).unwrap();
        assert!(partial.data["shipment"]["lines"][0]["lot_id"].is_null());
        let shipped = post(Some("L2"), 16).unwrap();
        assert_eq!(shipped.data["shipment"]["lines"][0]["lot_id"], "L2");
        assert_eq!(
            shipped.data["shipment"]["lines"][0]["quantity_shipped"],
            "16"
        );
    }

    #[test]
    fn later_line_cannot_reuse_stock_or_receipts_needed_by_the_first_delivery() {
        let (db, _, _) = valves();
        split(&db, false, 28);
        let actor = Actor::system_admin("sales");
        let check = |line: u32, qty: i64| {
            evaluate_sales_atp(
                &db,
                &caller(&actor),
                serde_json::from_value(json!({
                    "company": "MH01", "sales_order_id": "SO1", "sales_order_line": line,
                    "part_id": "VALVE", "requested_plant": "P100", "qty_requested": qty,
                    "requested_date": Utc::now().date_naive() + Duration::days(28),
                    "allow_ctp": false
                }))
                .unwrap(),
            )
        };
        assert_eq!(check(1, 26).unwrap()["promised_qty"], "26");
        let later = check(2, 4).unwrap();
        assert_eq!(later["shortage_qty"], "4");
        assert_eq!(later["local_available"], "0");
        assert_eq!(later["plant_stocks"][0]["earlier_demand"], "14");
        assert_eq!(check(2, 1).unwrap()["shortage_qty"], "1");
        assert!(check(9, 4).is_err());
        receive(&db, 3, "PO2", None);
        assert_eq!(check(2, 4).unwrap()["shortage_qty"], "1");
    }

    #[test]
    fn only_the_confirmed_open_quantity_can_draw_on_safety_stock() {
        let (db, _, _) = valves_with_reserve(10);
        split_keeping(&db, true, 28, 6);
        let check = |qty| stock(&db, "SO1", qty, 14);
        assert_eq!(check(4)["plant_stocks"][0]["reserve_used"], "0");
        assert_eq!(check(6)["plant_stocks"][0]["reserve_used"], "2");
        let extra = check(14);
        assert_eq!(extra["local_available"], "6");
        assert_eq!(extra["plant_stocks"][0]["reserve_used"], "2");
        ship(&db, "SO1", 1, 2).unwrap();
        assert_eq!(check(14)["local_available"], "4");
        let later = stock(&db, "SO1-BO1", 24, 28);
        assert_eq!(later["local_available"], "8");
        assert_eq!(later["plant_stocks"][0]["reserve_used"], "8");
        assert_eq!(later["shortage_qty"], "4");
    }

    #[test]
    fn a_backorder_keeps_its_share_of_the_original_build_in_both_views() {
        for (kept, scheduled) in [(14, 12), (18, 8)] {
            let (db, _, job) = valves_with_reserve(10);
            let actor = Actor::system_admin("warehouse");
            split_keeping(&db, true, 28, kept);
            let parent = stock(&db, "SO1", i64::from(kept), 14);
            let remainder = 30 - i64::from(kept);
            let child = stock(&db, "SO1-BO1", remainder, 28);
            assert_eq!(parent["promised_qty"], kept.to_string());
            assert_eq!(child["shortage_qty"], "4");
            assert_eq!(
                child["plant_stocks"][0]["scheduled_receipt_qty"],
                scheduled.to_string()
            );
            let diag =
                get_sales_order_diagnostics(&db, &caller(&actor), "SO1-BO1", Some("MH01"), vec![])
                    .unwrap();
            let line = &diag.line_availability[0];
            assert_eq!(line.short_by_date, Decimal::from(4));
            assert_eq!(line.expected_receipts[0].id, job.id);
            assert_eq!(line.expected_receipts[0].qty, Decimal::from(scheduled));
            assert!(!diag.can_ship);
            assert!(ship(&db, "SO1-BO1", 1, 1).is_err());
        }
    }

    #[test]
    fn separate_backorder_cannot_spend_stock_owed_on_the_original() {
        let (db, _, existing) = valves();
        let actor = Actor::system_admin("warehouse");
        let caller = caller(&actor);
        let outcome = split(&db, true, 28);
        assert_eq!(
            outcome["diagnostics"]["awaiting_production_until"],
            existing.due_date.to_string()
        );
        let notes = outcome["sales_order"]["notes"].to_string();
        assert!(notes.contains("Kept 26 ea"));
        assert!(!notes.contains("ship 26 ea now"));
        let summary =
            get_sales_orders_readiness_summary(&db, &caller, Some("MH01"), vec![]).unwrap();
        assert_eq!(summary["ready_to_ship"], 0);
        assert_eq!(
            summary["by_order"]["SO1-BO1"]["top_blocker_code"],
            "STOCK_SHORTAGE"
        );
        let child =
            || get_sales_order_diagnostics(&db, &caller, "SO1-BO1", Some("MH01"), vec![]).unwrap();
        let diag = child();
        assert_eq!(diag.line_availability[0].available, Decimal::ZERO);
        assert_eq!(diag.line_availability[0].short_by_date, Decimal::from(4));
        assert!(diag.line_availability[0].expected_receipts.is_empty());
        assert!(diag.customer.this_order_open_value.starts_with("2360"));
        assert!(diag.customer.other_open_so_backlog.starts_with("15340"));
        let parent = stock(&db, "SO1", 26, 14);
        assert_eq!(parent["local_available"], "14");
        assert_eq!(parent["promised_qty"], "26");
        let check = stock(&db, "SO1-BO1", 4, 28);
        assert_eq!(check["local_available"], "0");
        assert_eq!(check["shortage_qty"], "4");
        assert_eq!(check["plant_stocks"][0]["earlier_demand"], "14");
        assert_eq!(check["plant_stocks"][0]["on_hand"], "14");
        assert!(check["promised_date"].is_null());
        assert_eq!(stock(&db, "SO1-BO1", 4, 1)["shortage_qty"], "4");
        assert!(matches!(
            ship(&db, "SO1-BO1", 1, 4),
            Err(SalesOrdersError::Unprocessable {
                code: "SHIPMENT_BLOCKED",
                ..
            })
        ));
        ship(&db, "SO1", 1, 8).unwrap();
        assert_eq!(stock(&db, "SO1", 18, 14)["local_available"], "6");
        assert_eq!(stock(&db, "SO1-BO1", 4, 28)["shortage_qty"], "4");
        assert!(!child().can_ship);
        receive(&db, 14, "PO2", None);
        assert_eq!(stock(&db, "SO1-BO1", 4, 28)["local_available"], "2");
        assert!(!child().can_ship);
        ship(&db, "SO1-BO1", 1, 2).unwrap();
        // The purchase covers the original order's entire balance. Its scheduled
        // build can cover the two remaining on this split, but neither can ship yet.
        let waiting = child();
        let line = &waiting.line_availability[0];
        assert_eq!(line.available, Decimal::ZERO);
        assert_eq!(line.short_by_date, Decimal::ZERO);
        assert_eq!(line.expected_receipts.len(), 1);
        assert_eq!(line.expected_receipts[0].id, existing.id);
        assert_eq!(line.expected_receipts[0].qty, Decimal::TWO);
        assert!(!waiting.can_ship);
        assert!(ship(&db, "SO1-BO1", 1, 1).is_err());
        assert_eq!(stock(&db, "SO1", 18, 14)["local_available"], "18");
        assert_eq!(stock(&db, "UNBOOKED", 2, 28)["promised_qty"], "0");
    }

    #[test]
    fn cancellation_releases_stock_to_the_backorder_without_releasing_dedicated_production() {
        let (db, _, _) = valves();
        split(&db, true, 28);
        let actor = Actor::system_admin("sales");
        cancel_order(
            &db,
            SalesOrdersCaller {
                actor: &actor,
                is_agent: false,
            },
            "SO1",
            serde_json::from_value(json!({"company":"MH01"})).unwrap(),
        )
        .unwrap();
        let result = stock(&db, "SO1-BO1", 4, 28);
        assert_eq!(result["local_available"], "14");
        assert_eq!(result["promised_qty"], "4");
        assert_eq!(result["plant_stocks"][0]["scheduled_receipt_qty"], "0");
        ship(&db, "SO1-BO1", 1, 4).unwrap();
    }

    #[test]
    fn only_uncommitted_receipts_from_issued_purchase_orders_are_free_for_new_demand() {
        let (db, order, _) = valves();
        db.with_writer_tx(|tx| {
            for (id, status, project) in [("PO2", "issued", None), ("PO3", "draft", None), ("PO4", "issued", Some("PROJECT"))] {
                let purchase: PurchaseOrderRecord = serde_json::from_value(json!({
                    "id": id, "company": "MH01", "plant_id": "P100", "vendor_id": "V1",
                    "order_date": order.order_date, "expected_date": order.order_date + Duration::days(9),
                    "currency": "USD", "status": status,
                    "lines": [{"line_no": 1, "item_id": "VALVE", "description": "Valve",
                        "qty_ordered": "6", "unit": "ea", "unit_cost": "420", "wbs_id": project}]
                })).unwrap();
                MasterStore::create(tx, &purchase)?;
            }
            Ok(())
        }).unwrap();
        let check = stock(&db, "UNBOOKED", 4, 21);
        assert_eq!(check["scheduled_receipts"].as_array().unwrap().len(), 1);
        assert_eq!(check["scheduled_receipts"][0]["id"], "PO2-L1");
        assert_eq!(check["scheduled_receipts"][0]["open_qty"], "6");
        assert_eq!(check["scheduled_receipts"][0]["qty"], "2");
        assert_eq!(check["plant_stocks"][0]["incoming_qty"], "6");
        assert_eq!(check["plant_stocks"][0]["scheduled_receipt_qty"], "2");
        assert_eq!(check["shortage_qty"], "2");
    }

    #[test]
    fn shared_production_only_covers_the_balance_left_after_earlier_orders() {
        let (db, original, _) = valves();
        let mut later = original.clone();
        later.id = "SO-LATER".into();
        later.requested_date = Some(original.order_date + Duration::days(21));
        later.lines[0].qty_ordered = Decimal::from(8);
        let mut draft = original.clone();
        draft.id = "DRAFT".into();
        draft.status = bomcad_master::SalesOrderStatus::Draft;
        let mut other_plant = original.clone();
        other_plant.id = "OTHER".into();
        other_plant.lines[0].configuration_json = Some(json!({"fulfillment_plant_id":"P200"}));
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &work_order("SHARED", "10", 8))?;
            MasterStore::create(tx, &later)?;
            MasterStore::create(tx, &draft)?;
            MasterStore::create(tx, &other_plant)?;
            Ok(())
        })
        .unwrap();
        let first = evaluate_sales_order_diagnostics(&db, "MH01", &original).unwrap();
        assert_eq!(first.line_availability[0].available, Decimal::from(14));
        assert_eq!(
            first.line_availability[0].expected_receipts[1].qty,
            Decimal::from(4)
        );
        let next = evaluate_sales_order_diagnostics(&db, "MH01", &later).unwrap();
        let line = &next.line_availability[0];
        assert_eq!(line.short_by_date, Decimal::TWO);
        assert_eq!(line.expected_receipts.len(), 1);
        assert_eq!(line.expected_receipts[0].qty, Decimal::from(6));
        let check = stock(&db, "SO-LATER", 8, 21);
        assert_eq!(check["scheduled_receipts"][0]["qty"], "6");
        assert_eq!(check["shortage_qty"], "2");
        assert_eq!(stock(&db, "UNBOOKED", 8, 21)["promised_qty"], "0");
    }

    #[test]
    fn shipment_of_one_line_respects_its_siblings_even_when_they_are_omitted() {
        let (db, _, _) = valves();
        let outcome = split(&db, false, 28);
        assert_eq!(
            outcome["diagnostics"]["line_availability"][1]["available"],
            "0"
        );
        let check = stock(&db, "SO1", 30, 28);
        assert_eq!(check["local_available"], "14");
        assert_eq!(check["shortage_qty"], "4");
        assert!(matches!(
            ship(&db, "SO1", 2, 4),
            Err(SalesOrdersError::Unprocessable {
                code: "SHIPMENT_BLOCKED",
                ..
            })
        ));
        ship(&db, "SO1", 1, 14).unwrap();
        let (db, _, _) = valves();
        let outcome = split(&db, false, 7);
        let lines = &outcome["diagnostics"]["line_availability"];
        assert_eq!(lines[0]["available"], "10");
        assert_eq!(lines[1]["available"], "14");
        assert_eq!(lines[0]["short_by_date"], "4");
        assert!(ship(&db, "SO1", 1, 11).is_err());
        ship(&db, "SO1", 2, 4).unwrap();
    }
}
