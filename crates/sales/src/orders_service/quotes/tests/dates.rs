use super::*;
use crate::orders_service::fulfillment::{RescheduleSalesOrderRequest, reschedule_order};
use chrono::Duration;

fn schedule_quote() -> TenantDb {
    let db = seed_quote_fixture("QT-BUILD");
    db.with_writer_tx(|tx| {
        let mut quote = MasterStore::get::<QuoteEstimateRecord>(tx, "QT-BUILD")?.unwrap();
        quote.data.lines[0].configured_routing_json = Some(json!({
            "id": "RT-ASM", "plant": "P100", "part_id": "PART-DEP-1", "revision": "A",
            "operations": [{
                "seq": 10, "work_center_id": "WC-ASM", "description": "Bench assembly",
                "setup_minutes": "20", "run_minutes_per_unit": "15", "queue_minutes": "0"
            }]
        }));
        MasterStore::update(tx, &quote.data, quote.version)?;
        Ok(())
    })
    .unwrap();
    db
}

#[test]
fn order_date_at_the_desk_and_customer_date_reach_production_together() {
    let db = schedule_quote();
    let owner = Actor::system_admin("derek");
    let caller = SalesOrdersCaller {
        actor: &owner,
        is_agent: false,
    };
    let company = CompanyCode::new("US01");
    let offset = Some(
        if Utc::now().time() < chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap() {
            -720
        } else {
            840
        },
    );
    let today = business_date(Utc::now(), offset);
    let start = today + Duration::days(4);
    let due = today + Duration::days(44);
    let result = award_quote(
        &db,
        caller,
        "QT-BUILD",
        AwardSalesQuoteRequest {
            create_work_order: true,
            utc_offset_minutes: offset,
            requested_ship_date: Some(due),
            production_start: Some(start),
            ..default_award_req()
        },
    )
    .unwrap();
    let order = &result.data["sales_order_record"];
    let id = order["id"].as_str().unwrap();
    assert_eq!(order["order_date"], json!(today));
    assert_eq!(order["requested_date"], json!(due));
    assert_eq!(order["lines"][0]["requested_date"], json!(due));
    let wo = db.query_work_orders(&company, None).unwrap().remove(0);
    assert_eq!(wo.start_date, Some(start.to_string()));
    assert_eq!(wo.due_date, Some(due.to_string()));
    let check = |date| {
        let master = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &wo.wo_id))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(master.due_date, date);
        assert_eq!(master.start_date, start);
        let ops = hydrate_ops_engine(&db, &company, "calendar").unwrap();
        assert_eq!(
            ops.work_order(&WorkOrderId::new(&wo.wo_id))
                .unwrap()
                .planned_due,
            date
        );
        let row = db.query_work_orders(&company, None).unwrap().remove(0);
        assert_eq!(row.due_date, Some(date.to_string()));
        let so = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, id))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(so.requested_date, Some(date));
        assert_eq!(so.lines[0].requested_date, Some(date));
        let live = SalesOrder::replay_from_store_for_company(&db, &company, id).unwrap();
        assert_eq!(live.requested_delivery_date, date);
    };
    check(due);
    let revised = due + Duration::days(7);
    let request = || RescheduleSalesOrderRequest {
        requested_date: Some(revised.to_string()),
        reason: Some("Customer shut down next week".into()),
        ..Default::default()
    };
    let rep = sales_rep_actor();
    let err = reschedule_order(
        &db,
        SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        },
        id,
        request(),
    )
    .unwrap_err();
    assert!(matches!(err, SalesOrdersError::Forbidden(_)));
    check(due);
    let result = reschedule_order(&db, caller, id, request()).unwrap();
    assert_eq!(result.data["work_order_ids"], json!([wo.wo_id]));
    check(revised);
}

#[test]
fn an_invalid_build_window_leaves_the_quote_available() {
    let db = schedule_quote();
    let owner = Actor::system_admin("derek");
    let caller = SalesOrdersCaller {
        actor: &owner,
        is_agent: false,
    };
    let today = business_date(Utc::now(), None);
    for (start, due) in [(0, -1), (2, 1), (-1, 5)] {
        let err = award_quote(
            &db,
            caller,
            "QT-BUILD",
            AwardSalesQuoteRequest {
                create_work_order: true,
                requested_ship_date: Some(today + Duration::days(due)),
                production_start: Some(today + Duration::days(start)),
                ..default_award_req()
            },
        )
        .unwrap_err();
        assert!(matches!(err, SalesOrdersError::Validation(_)));
    }
    assert!(
        db.query_sales_orders(&CompanyCode::new("US01"), None)
            .unwrap()
            .is_empty()
    );
    let quote = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, "QT-BUILD"))
        .unwrap()
        .unwrap()
        .data;
    assert_eq!(quote.status, QuoteStatus::Sent);
}
