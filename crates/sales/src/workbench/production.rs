//! Released production expected for an order. This forecast neither reserves stock nor releases shipments.

use bomcad_erp_core::{PartId, PlantId};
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

pub(crate) fn expected_output(
    wo: &WorkOrderRecord,
    order_id: Option<&str>,
    today: NaiveDate,
) -> Decimal {
    if !matches!(
        wo.status,
        WorkOrderStatus::Released | WorkOrderStatus::InProgress
    ) || wo.due_date < today
        || wo
            .sales_order_id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && Some(id) != order_id)
    {
        return Decimal::ZERO;
    }
    (wo.qty_ordered - wo.qty_completed - wo.qty_scrapped).max(Decimal::ZERO)
}

pub(crate) struct Production<'a>(Vec<(&'a WorkOrderRecord, Decimal, Decimal)>);

impl<'a> Production<'a> {
    pub fn for_order(orders: &'a [WorkOrderRecord], order_id: &str, today: NaiveDate) -> Self {
        let mut receipts: Vec<_> = orders
            .iter()
            .filter_map(|wo| {
                let qty = expected_output(wo, Some(order_id), today);
                (qty > Decimal::ZERO).then_some((wo, qty, qty))
            })
            .collect();
        receipts.sort_by_key(|(wo, _, _)| (wo.due_date, &wo.id));
        Self(receipts)
    }

    pub fn for_line(
        &mut self,
        plant: &PlantId,
        part: &PartId,
        due: Option<NaiveDate>,
        mut short: Decimal,
    ) -> (Vec<ExpectedReceipt>, Decimal) {
        let mut expected = Vec::new();
        for (wo, remaining_qty, unassigned) in &mut self.0 {
            if short <= Decimal::ZERO || due.is_some_and(|d| wo.due_date > d) {
                break;
            }
            if &wo.plant_id != plant || &wo.item_id != part || unassigned.is_zero() {
                continue;
            }
            let qty = short.min(*unassigned);
            *unassigned -= qty;
            short -= qty;
            expected.push(ExpectedReceipt {
                id: wo.id.clone(),
                due_date: wo.due_date,
                qty: qty.normalize(),
                remaining_qty: remaining_qty.normalize(),
            });
        }
        (expected, short.normalize())
    }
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
    use crate::workbench::{
        WorkbenchCaller, evaluate_sales_order_diagnostics, get_sales_orders_readiness_summary,
    };
    use bomcad_erp_core::{Actor, Currency, Qty, Unit};
    use bomcad_ledger::{
        InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
        ValuationMethod,
    };
    use bomcad_master::{CustomerRecord, ItemKind, ItemRecord, MasterStore, SalesOrderRecord};
    use bomcad_platform_db::TenantDb;
    use chrono::{Duration, Utc};
    use serde_json::json;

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
    fn counts_only_outstanding_released_units_for_this_order_and_deadline() {
        let today = Utc::now().date_naive();
        let mut wo = work_order("WO1", "15", 6);
        wo.qty_completed = Decimal::TWO;
        wo.qty_scrapped = Decimal::ONE;
        wo.sales_order_id = Some("SO1".into());
        assert!(expected_output(&wo, Some("SO2"), today).is_zero());
        let mut other = work_order("WO2", "20", 3);
        for status in [
            WorkOrderStatus::Planned,
            WorkOrderStatus::OnHold,
            WorkOrderStatus::Completed,
        ] {
            other.status = status;
            assert!(expected_output(&other, Some("SO1"), today).is_zero());
        }
        let orders = [
            wo,
            work_order("LATE", "20", 16),
            work_order("PAST", "20", -1),
        ];
        let mut plan = Production::for_order(&orders, "SO1", today);
        let deadline = Some(today + Duration::days(14));
        let take = |plan: &mut Production<'_>, q| {
            plan.for_line(&"P100".into(), &"VALVE".into(), deadline, Decimal::from(q))
        };
        let (receipts, shortage) = take(&mut plan, 12);
        assert!(shortage.is_zero());
        assert_eq!(receipts[0].qty, Decimal::from(12));
        let (receipts, shortage) = take(&mut plan, 4);
        assert!(receipts.is_empty());
        assert_eq!(shortage, Decimal::from(4));
    }

    #[test]
    fn scheduled_production_does_not_release_shipment_or_override_a_hold() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("warehouse");
        let caller = WorkbenchCaller {
            actor: &actor,
            display_name: "Austin",
            is_agent: false,
        };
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
            "standard_unit_cost_6dp": "100", "default_sell_price": "590"
        }))
        .unwrap();
        let mut order: SalesOrderRecord = serde_json::from_value(json!({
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
        let mut policy = LedgerPolicy::new(Currency::USD);
        policy.register_part(PartValuationConfig::new(
            "VALVE",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));
        let receive = |qty, id: &str| {
            LedgerService::post_movement(
                &db,
                &actor,
                &policy,
                MovementRequest::goods_receipt_po(
                    "MH01",
                    "P100",
                    "MAIN",
                    "VALVE",
                    Qty::each(qty),
                    Decimal::ONE,
                    today,
                    id,
                ),
            )
            .unwrap();
        };
        let check = |order: &SalesOrderRecord| {
            evaluate_sales_order_diagnostics(&db, "MH01", order).unwrap()
        };
        receive(14, "PO1");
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
        receive(16, "PO2");
        assert!(!check(&order).can_ship);
        order.delivery_block = None;
        assert!(check(&order).can_ship);
        assert!(check(&order).awaiting_production_until.is_none());
    }
}
