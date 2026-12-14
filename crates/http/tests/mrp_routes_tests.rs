mod common;

use axum::http::{Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_http::routes::build_http_router;
use bomcad_http::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::json;

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn end_to_end_mrp_ii_cm25_triage_omdu_what_if_and_planned_order_lifecycle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_http_router(app.clone());
    let spec = openapi_json(&route_table());

    let planner = app
        .auth()
        .register_user("pat@mrp.example", "Pat Planner", "PlanPass!2026")
        .unwrap();
    let buyer = app
        .auth()
        .register_user("bob@mrp.example", "Bob Buyer", "BuyerPass!2026")
        .unwrap();

    let (st, _, r_t) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "mrp-fresh",
                "legal_name": "MRP Fresh Mfg",
                "company_code": "MF01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_t}");

    app.auth()
        .grant_membership(
            &planner.user_id,
            "mrp-fresh",
            vec![Role::Planner],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &buyer.user_id,
            "mrp-fresh",
            vec![Role::Buyer],
            vec![],
            vec![],
        )
        .unwrap();

    let planner_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("pat@mrp.example", "PlanPass!2026")
            .unwrap()
            .raw_token
    );
    let buyer_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("bob@mrp.example", "BuyerPass!2026")
            .unwrap()
            .raw_token
    );

    // 1. Seed Company, two Plants, Work Centers, Routing, Items, BOM, and Sales Order.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/master/companies",
            Some(&owner_auth),
            None,
            Some(json!({
                "company_code": "MF01",
                "legal_name": "MRP Fresh Mfg",
                "country_iso2": "US",
                "base_currency": "USD",
                "business_profile": "enterprise_mfg"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    for (pid, name) in [("P100", "Austin Main"), ("P200", "Detroit Satellite")] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mrp-fresh/master/plants",
                Some(&owner_auth),
                None,
                Some(json!({
                    "plant_id": pid,
                    "company": "MF01",
                    "name": name,
                    "country_iso2": "US",
                    "timezone": "America/Chicago",
                    "calendar_code": "US"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    for (wc_id, plant_id, name, alt) in [
        ("WC-CNC-1", "P100", "Haas VF-4 #1", Some("WC-CNC-2")),
        ("WC-CNC-2", "P100", "Haas VF-4 #2", None),
        ("WC-DET-1", "P200", "Detroit Mill #1", None),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mrp-fresh/master/work-centers",
                Some(&owner_auth),
                None,
                Some(json!({
                    "id": wc_id,
                    "company": "MF01",
                    "plant_id": plant_id,
                    "code": wc_id,
                    "name": name,
                    "daily_capacity_minutes": 480,
                    "shifts_per_day": 1,
                    "labor_rate_per_hr": "65.00",
                    "machine_overhead_rate_per_hr": "45.00",
                    "alternate_wc_id": alt
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PUMP-ASSY",
                "company": "MF01",
                "sku": "PUMP-ASSY",
                "name": "Hydraulic Pump Assembly",
                "kind": "manufactured",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "180.000000",
                "default_sell_price": "360.00",
                "plant_mrp": {
                    "P100": {
                        "mrp_type": "PD",
                        "procurement_type": "E",
                        "safety_stock": "2",
                        "in_house_production_days": 5,
                        "lead_time_days": 5
                    }
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SEAL-KIT",
                "company": "MF01",
                "sku": "SEAL-KIT",
                "name": "Viton Seal Kit",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "15.000000",
                "default_sell_price": "30.00",
                "plant_mrp": {
                    "P100": {
                        "mrp_type": "PD",
                        "procurement_type": "F",
                        "safety_stock": "5",
                        "planned_delivery_days": 7,
                        "lead_time_days": 7,
                        "preferred_vendor_id": "V-SEAL"
                    }
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/master/boms",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "BOM-PUMP-A",
                "company": "MF01",
                "plant_id": "P100",
                "parent_item_id": "PUMP-ASSY",
                "revision": "A",
                "base_qty": "1",
                "lines": [{
                    "line_no": 10,
                    "component_item_id": "SEAL-KIT",
                    "qty_per": "2",
                    "unit": "ea"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/master/routings",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "ROUTING-PUMP-A",
                "company": "MF01",
                "plant_id": "P100",
                "item_id": "PUMP-ASSY",
                "revision": "A",
                "ops": [{
                    "op_seq": 10,
                    "name": "CNC Machining",
                    "work_center_id": "WC-CNC-1",
                    "setup_minutes": "30",
                    "run_minutes_per_unit": "45"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-MF-100",
                "company": "MF01",
                "plant_id": "P100",
                "customer_id": "CUST-MF-1",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "PUMP-ASSY",
                    "description": "Hydraulic Pump Assembly",
                    "qty_ordered": "10",
                    "unit": "ea",
                    "unit_price": "360.00",
                    "requested_date": "2026-06-15"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // 2. MD04 (full + single part) & MD07.
    let (st, _, r_md04) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mrp-fresh/mrp/md04?company=MF01&plant=P100&planning_date=2026-06-01",
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_md04}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/md04",
        Method::GET,
        st,
        &r_md04,
    );
    let live_plos = r_md04["data"]["mrp"]["planned_orders"].as_array().unwrap();
    assert!(live_plos.len() >= 2, "expected pump + seal planned orders: {r_md04}");

    let (st, _, r_md04_part) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mrp-fresh/mrp/md04/SEAL-KIT?company=MF01&plant=P100&planning_date=2026-06-01",
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_md04_part}");
    assert_eq!(r_md04_part["data"]["total_parts"], 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/md04/{part_id}",
        Method::GET,
        st,
        &r_md04_part,
    );

    let (st, _, r_md07) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mrp-fresh/mrp/md07?company=MF01&plant=P100&planning_date=2026-06-01",
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_md07}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/md07",
        Method::GET,
        st,
        &r_md07,
    );

    // 3. POST /mrp/run (regenerative) + GET /mrp/pegging/{doc_id}.
    let (st, _, r_run) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/run",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "mode": "regenerative",
                "planning_date": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_run}");
    assert!(r_run["data"]["persisted_planned_orders"].as_u64().unwrap() >= 2);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/run",
        Method::POST,
        st,
        &r_run,
    );

    let run_plos = r_run["data"]["mrp"]["planned_orders"].as_array().unwrap();
    let make_plo_id = run_plos
        .iter()
        .find(|p| p["part_id"] == "PUMP-ASSY")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let buy_plo_id = run_plos
        .iter()
        .find(|p| p["part_id"] == "SEAL-KIT")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, r_peg) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/mrp-fresh/mrp/pegging/{buy_plo_id}?company=MF01&planning_date=2026-06-01"),
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_peg}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/pegging/{doc_id}",
        Method::GET,
        st,
        &r_peg,
    );

    // 4. Firm, unfirm, split, convert (WO with BOM components + Planner Draft PO), batch-convert.
    let (st, _, r_firm) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/mrp-fresh/mrp/planned-orders/{buy_plo_id}/firm"),
            None,
            Some(&planner_cookie),
            Some(json!({ "company": "MF01", "planning_date": "2026-06-01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_firm}");
    assert_eq!(r_firm["data"]["planned_order"]["firmed"], true);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/planned-orders/{id}/firm",
        Method::POST,
        st,
        &r_firm,
    );

    let (st, _, r_unfirm) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/mrp-fresh/mrp/planned-orders/{buy_plo_id}/unfirm"),
            None,
            Some(&planner_cookie),
            Some(json!({ "company": "MF01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_unfirm}");
    assert_eq!(r_unfirm["data"]["planned_order"]["firmed"], false);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/planned-orders/{id}/unfirm",
        Method::POST,
        st,
        &r_unfirm,
    );

    let (st, _, r_split) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/mrp-fresh/mrp/planned-orders/{buy_plo_id}/split"),
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "split_qty": "5",
                "second_due_date": "2026-06-18"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_split}");
    let split_plo_id = r_split["data"]["split_planned_order"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/planned-orders/{id}/split",
        Method::POST,
        st,
        &r_split,
    );

    // Planner converts Make PLO -> Work Order with BOM components hydrated.
    let (st, _, r_wo_conv) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/mrp-fresh/mrp/planned-orders/{make_plo_id}/convert"),
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "target": "wo",
                "planning_date": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_wo_conv}");
    assert_eq!(r_wo_conv["data"]["converted_kind"], "work_order");
    let wo_id = r_wo_conv["data"]["converted_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        r_wo_conv["data"]["document"]["components"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/planned-orders/{id}/convert",
        Method::POST,
        st,
        &r_wo_conv,
    );

    // Batch-convert: Planner converts buy PLO -> draft PO, Buyer converts split PLO -> issued PO.
    let (st, _, r_batch_plan) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/planned-orders/batch-convert",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "planning_date": "2026-06-01",
                "conversions": [{ "planned_order_id": buy_plo_id, "target": "po" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_batch_plan}");
    assert_eq!(r_batch_plan["data"]["converted"][0]["document"]["status"], "draft");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/planned-orders/batch-convert",
        Method::POST,
        st,
        &r_batch_plan,
    );

    let (st, _, r_batch_buy) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/planned-orders/batch-convert",
            None,
            Some(&buyer_cookie),
            Some(json!({
                "company": "MF01",
                "planning_date": "2026-06-01",
                "conversions": [{ "planned_order_id": split_plo_id, "target": "po", "status": "issued" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_batch_buy}");
    let issued_po_id = r_batch_buy["data"]["converted"][0]["converted_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(r_batch_buy["data"]["converted"][0]["document"]["status"], "issued");

    // 5. Exception Triage (POST + GET) & OMDU Execution (Planner blocked from cancelling issued PO; Bucket shortage works).
    let (st, _, r_tr_post) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/exceptions/triage",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "exception_key": "shortage:BUCKET-2026-06-15",
                "status": "acknowledged",
                "note": "Reviewing seal supply"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_tr_post}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/exceptions/triage",
        Method::POST,
        st,
        &r_tr_post,
    );

    let (st, _, r_tr_get) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mrp-fresh/mrp/exceptions/triage?company=MF01",
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_tr_get}");
    assert_eq!(r_tr_get["data"]["triage"].as_array().unwrap().len(), 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/exceptions/triage",
        Method::GET,
        st,
        &r_tr_get,
    );

    let (st, _, r_cancel_forb) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/exceptions/execute",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "reference_id": issued_po_id,
                "action": "cancel",
                "reason": "Planner cannot cancel issued PO"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r_cancel_forb}");

    let (st, _, r_exec_bucket) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/exceptions/execute",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "reference_id": "BUCKET-2026-06-20",
                "action": "create_order",
                "part_id": "SEAL-KIT",
                "plant": "P100",
                "quantity": "4",
                "planning_date": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_exec_bucket}");
    assert_eq!(r_exec_bucket["data"]["executed"], true);
    assert_eq!(r_exec_bucket["data"]["entity_kind"], "purchase_order");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/exceptions/execute",
        Method::POST,
        st,
        &r_exec_bucket,
    );

    // 6. CM25 Schedule + Dispatch (cross-plant blocked 422; same-plant per-order override succeeds).
    let (st, _, r_cm25) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mrp-fresh/mrp/cm25?company=MF01&plant=P100&planning_date=2026-06-01",
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_cm25}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/cm25",
        Method::GET,
        st,
        &r_cm25,
    );

    let (st, _, r_xplant) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/cm25/dispatch",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "work_order_id": wo_id,
                "work_center_id": "WC-DET-1",
                "planning_date": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{r_xplant}");

    let (st, _, r_disp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/cm25/dispatch",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "MF01",
                "work_order_id": wo_id,
                "work_center_id": "WC-CNC-2",
                "op_seq": 10,
                "planning_date": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_disp}");
    assert_eq!(r_disp["data"]["dispatched"], true);
    assert_eq!(r_disp["data"]["work_center_id"], "WC-CNC-2");
    let sched_ops = r_disp["data"]["schedule"]["scheduled_operations"]
        .as_array()
        .unwrap();
    assert!(
        sched_ops
            .iter()
            .any(|op| op["order_id"] == wo_id && op["work_center_id"] == "WC-CNC-2"),
        "expected WO dispatched onto WC-CNC-2: {r_disp}"
    );
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/cm25/dispatch",
        Method::POST,
        st,
        &r_disp,
    );

    // 7. Read-only forked What-If simulation.
    let (st, _, r_wi) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mrp-fresh/mrp/what-if",
            None,
            Some(&planner_cookie),
            Some(json!({
                "scenario_name": "rush-demand-test",
                "company": "MF01",
                "plant": "P100",
                "planning_date": "2026-06-01",
                "include_aps": true,
                "deltas": []
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_wi}");
    assert_eq!(r_wi["data"]["forked_read_only"], true);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/what-if",
        Method::POST,
        st,
        &r_wi,
    );
}
