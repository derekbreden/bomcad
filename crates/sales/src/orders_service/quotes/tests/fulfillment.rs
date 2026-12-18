use super::*;
use crate::orders_service::fulfillment::{cancel_order, ship_order};
use crate::orders_service::margin::{MarginQuery, order_margin};
use bomcad_erp_core::Currency;
use bomcad_ledger::{
    LedgerService, MovementRequest, inventory_service::build_tenant_ledger_policy,
};
use bomcad_master::CompanyRecord;

#[test]
fn materials_and_labor_keep_their_identity_from_custom_quote_through_delivery() {
    installation(false);
}

#[test]
fn cancellation_preserves_the_booking_and_frees_the_crews_time() {
    installation(true);
}

fn installation(cancel: bool) {
    let db = seed_quote_fixture("Q-SEED");
    let actor = Actor::system_admin("sales");
    let caller = SalesOrdersCaller {
        actor: &actor,
        is_agent: false,
    };
    let company = CompanyCode::new("US01");
    let shop: CompanyRecord = serde_json::from_value(json!({
        "company_code": company, "legal_name": "Spring Tool",
        "business_profile": "enterprise_mfg", "base_currency": Currency::USD
    }))
    .unwrap();
    let hours: ItemRecord = serde_json::from_value(json!({
        "company": company, "id": "INSTALL", "sku": "INSTALL", "name": "Installation",
        "kind": "service", "base_unit": "hr", "standard_unit_cost_6dp": "40",
        "default_sell_price": "95"
    }))
    .unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &shop)?;
        MasterStore::create(tx, &hours)?;
        let mut customer = MasterStore::get::<CustomerRecord>(tx, "CUST-DEP-1")?.unwrap();
        customer.data.shipping_address = Some(
            serde_json::from_value(json!({
                "street": "1 Main", "city": "Omaha", "state": "NE",
                "postal_code": "68102", "country_iso2": "US"
            }))
            .unwrap(),
        );
        MasterStore::update(tx, &customer.data, customer.version)?;
        Ok(())
    })
    .unwrap();
    let req = serde_json::from_value(json!({
        "id": "Q-JUNE", "company": company, "customer_id": "CUST-DEP-1", "title": "Installation",
        "lines": [
            { "line_no": 10, "description": "Materials", "unit": "ea", "qty": "1", "unit_price": "625", "line_total": "625", "configuration_json": {"estimated_unit_cost":"220"} },
            { "line_no": 20, "description": "Labor", "unit": "hr", "qty": "8", "unit_price": "95", "line_total": "760", "configuration_json": {"estimated_unit_cost":"42"} }
        ]
    })).unwrap();
    create_quote(&db, caller, req).unwrap();
    let convert = |parts: Value| {
        let body = serde_json::from_value(json!({
            "company": company, "plant": "P100", "selected_qty": 1, "line_parts": parts,
        }))
        .unwrap();
        award_quote(&db, &books_dir(), caller, "Q-JUNE", body)
    };
    assert!(convert(json!({"10":"PART-DEP-1"})).is_err());
    assert!(convert(json!({"10":"PART-DEP-1", "20":"PART-DEP-1"})).is_err());
    let award = convert(json!({"10":"PART-DEP-1", "20":"INSTALL"})).unwrap();
    let order = &award.data["sales_order_record"];
    let id = order["id"].as_str().unwrap();
    assert_eq!(order["lines"][0]["item_id"], "PART-DEP-1");
    assert_eq!(order["lines"][1]["item_id"], "INSTALL");
    let deliver = || {
        ship_order(
            &db,
            caller,
            id,
            serde_json::from_value(json!({
                "company": company, "lines": [
                    {"line_no":20, "quantity_shipped":"8"},
                    {"line_no":10, "quantity_shipped":"1"}
                ]
            }))
            .unwrap(),
        )
    };
    assert!(deliver().is_err());
    let policy = build_tenant_ledger_policy(&db, &company, "sales").unwrap();
    let receipt = MovementRequest::goods_receipt_po(
        "US01",
        "P100",
        "MAIN",
        "PART-DEP-1",
        Qty::each(1),
        Decimal::from(120),
        business_date(Utc::now(), None),
        "PO-1",
    );
    LedgerService::post_movement(db.as_ref(), &actor, &policy, receipt).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let ws = bomcad_books::BooksWorkspace::open_on_tenant_db(
        db.clone(),
        company.clone(),
        tmp.path().join("files"),
        None,
    )
    .unwrap();
    let signed = bomcad_books::ActionSignOff::owner_confirmed("sales");
    let schedule = |total: &str, number: u32| {
        bomcad_books::schedule_visit(
            &ws,
            serde_json::from_value(json!({
                "source":"job","customer_id":"CUST-DEP-1","name":"Temporary name",
                "sales_line":{"order_id": id, "line_no":number,"unit":"hr"},
                "price":total,"location":"1 Main","visit_date":"2026-06-02","crew_id":"West",
                "start_time":"08:30:00","sign_off":signed
            }))
            .unwrap(),
        )
    };
    assert!(schedule("760", 10).is_err());
    assert!(schedule("761", 20).is_err());
    let visit = schedule("760", 20).unwrap();
    assert!(schedule("760", 20).is_err());
    assert!(
        matches!(deliver(), Err(SalesOrdersError::Unprocessable { message, .. }) if message.contains("Complete the visit"))
    );
    bomcad_books::move_visits(
        &ws,
        serde_json::from_value(json!({
            "visits":[{"visit_id":visit.visit_id,"revision":1}], "from":"2026-06-02", "to":"2026-06-03",
            "assignment":{"start_time":"09:00:00", "crew_id":"East"}, "sign_off":signed
        }))
        .unwrap(),
    )
    .unwrap();
    let job = bomcad_books::list_jobs(&ws).unwrap().pop().unwrap();
    assert_eq!(job.visit.sales_line().unwrap().order_id, id);
    assert_eq!(job.visit.crew_id.as_deref(), Some("East"));
    assert_eq!(job.name, "Labor");
    assert_eq!(job.total, Decimal::from(760));
    assert_eq!(job.lines[0].unit_price, Decimal::from(95));
    assert_eq!(job.lines[0].quantity, Decimal::from(8));
    let record = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, id))
        .unwrap()
        .unwrap();
    assert_eq!(
        record.data.lines[1].service_visit(),
        Some(visit.visit_id.as_str())
    );
    let update = |data: &SalesOrderRecord| {
        bomcad_master::MasterEngine::update_entity(
            &db,
            &actor,
            "sales-orders",
            id,
            record.version,
            json!(data),
        )
    };
    let mut changed = record.data.clone();
    changed.lines[1].unit_price = Decimal::from(86);
    assert!(update(&changed).unwrap_err().to_string().contains("job"));
    changed.lines.pop();
    assert!(update(&changed).is_err());
    let mut dates = record.data;
    dates.payment_terms_days = 10;
    dates.requested_date = dates.order_date.checked_add_days(chrono::Days::new(21));
    update(&dates).unwrap();
    assert_eq!(bomcad_books::list_jobs(&ws).unwrap()[0].visit, job.visit);
    let cancel_order = || {
        cancel_order(
            &db,
            caller,
            id,
            serde_json::from_value(json!({
                "company":"US01", "reason":"Customer withdrew"
            }))
            .unwrap(),
        )
    };
    if cancel {
        cancel_order().unwrap();
        let stopped = bomcad_books::list_jobs(&ws).unwrap().pop().unwrap();
        assert_eq!(stopped.visit.status, bomcad_books::VisitStatus::Cancelled);
        assert_eq!(stopped.visit.appointment, job.visit.appointment);
        assert_eq!(stopped.visit.crew_id, job.visit.crew_id);
        assert!(
            bomcad_books::complete_visit(
                &ws,
                bomcad_books::CompleteVisit {
                    visit_id: visit.visit_id.clone(),
                    sign_off: signed.clone(),
                }
            )
            .is_err()
        );
        assert!(deliver().is_err());
        return;
    }

    bomcad_books::complete_visit(
        &ws,
        bomcad_books::CompleteVisit {
            visit_id: visit.visit_id.clone(),
            sign_off: signed.clone(),
        },
    )
    .unwrap();
    assert!(schedule("760", 20).is_err());
    assert!(cancel_order().is_err());
    let separate = bomcad_books::batch_invoice_completed_visits(&ws, serde_json::from_value(json!({
        "batch_id":"FIELD", "invoice_date":"2026-06-03", "filter_ids":[visit.visit_id], "sign_off":signed
    })).unwrap());
    assert!(separate.unwrap_err().to_string().contains(id));
    let result = deliver().unwrap();
    let lines = &result.data["shipment"]["lines"];
    assert_eq!(lines[0]["part_id"], "INSTALL");
    assert!(lines[0]["storage_location"].is_null());
    assert!(
        lines[0]["stock_event_ids"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(lines[1]["stock_event_ids"].as_array().unwrap().len(), 1);
    let margin = order_margin(
        &db,
        caller,
        id,
        MarginQuery {
            company: Some("US01".into()),
        },
    )
    .unwrap();
    assert_eq!(margin.delivered_value, Decimal::from(1385));
    assert_eq!(margin.goods_cost, Decimal::from(120));
    assert_eq!(margin.lines[0].delivered_cost, Some(Decimal::from(120)));
    assert_eq!(margin.lines[1].delivered_cost, None);
    assert_eq!(margin.estimated_cost, Some(Decimal::from(556)));
    assert_eq!(margin.lines[0].uncosted, Decimal::ZERO);
    assert_eq!(margin.lines[1].uncosted, Decimal::from(8));
    assert_eq!(margin.lines[1].unbilled, Decimal::from(8));
    assert!(margin.contribution.is_none());
    assert!(deliver().is_err());
}

#[test]
fn services_need_neither_a_warehouse_nor_a_shipping_address() {
    let db = seed_quote_fixture("Q-SERVICE");
    let actor = Actor::system_admin("sales");
    let caller = SalesOrdersCaller {
        actor: &actor,
        is_agent: false,
    };
    let convert = || award_quote(&db, &books_dir(), caller, "Q-SERVICE", default_award_req());
    let mut result = convert().unwrap();
    let order = result.data["sales_order_record"]["id"].take();
    let deliver = || {
        ship_order(
            &db,
            caller,
            order.as_str().unwrap(),
            serde_json::from_value(json!({
                "company": "US01", "lines": [{"line_no": 1, "quantity_shipped": "1"}]
            }))
            .unwrap(),
        )
    };
    assert!(
        matches!(deliver(), Err(SalesOrdersError::Unprocessable{message, ..}) if message.contains("Shipping address"))
    );
    db.with_writer_tx(|tx| {
        let mut item = MasterStore::get::<ItemRecord>(tx, "PART-DEP-1")?.unwrap();
        item.data.kind = ItemKind::Service;
        MasterStore::update(tx, &item.data, item.version)?;
        Ok(())
    })
    .unwrap();
    let result = deliver().unwrap();
    assert!(result.data["shipment"]["lines"][0]["storage_location"].is_null());
}
