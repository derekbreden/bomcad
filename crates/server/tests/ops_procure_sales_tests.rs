mod common;

use axum::http::{Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send, send_json};

#[tokio::test]
async fn end_to_end_work_orders_procurement_and_sales_orders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    for path in [
        "/api/tenants/{tenant}/ops/work-orders",
        "/api/tenants/{tenant}/ops/work-orders/{id}/components",
        "/api/tenants/{tenant}/ops/work-orders/{id}/availability",
        "/api/tenants/{tenant}/ops/work-orders/{id}/release",
        "/api/tenants/{tenant}/ops/work-orders/{id}/costing",
        "/api/tenants/{tenant}/ops/work-orders/{id}/kit",
        "/api/tenants/{tenant}/ops/work-orders/{id}/remnant-return",
        "/api/tenants/{tenant}/ops/work-orders/{id}/outside-process/send",
        "/api/tenants/{tenant}/ops/work-orders/{id}/outside-process/receive",
        "/api/tenants/{tenant}/ops/work-orders/{id}/confirm",
        "/api/tenants/{tenant}/ops/work-orders/{id}/complete",
        "/api/tenants/{tenant}/ops/work-orders/{id}/reschedule",
        "/api/tenants/{tenant}/ops/work-orders/{id}/cancel",
        "/api/tenants/{tenant}/ops/work-orders/{id}/split",
        "/api/tenants/{tenant}/ops/scrap-remake",
        "/api/tenants/{tenant}/ops/sales-orders/{id}/lines/{line_no}/release-mto-wo",
        "/api/tenants/{tenant}/procure/purchase-orders",
        "/api/tenants/{tenant}/procure/purchase-orders/{id}/lines/{line_no}",
        "/api/tenants/{tenant}/procure/purchase-orders/{id}/issue",
        "/api/tenants/{tenant}/procure/purchase-orders/{id}/expedite",
        "/api/tenants/{tenant}/procure/purchase-orders/{id}/receive",
        "/api/tenants/{tenant}/procure/purchase-orders/{id}/reschedule",
        "/api/tenants/{tenant}/procure/purchase-orders/{id}/cancel",
        "/api/tenants/{tenant}/procure/landed-cost",
        "/api/tenants/{tenant}/procure/requisitions/convert-to-po",
        "/api/tenants/{tenant}/procure/requisitions/{id}/convert-to-po",
        "/api/tenants/{tenant}/procure/requisitions/non-stock",
        "/api/tenants/{tenant}/procure/one-time-vendor-requests",
        "/api/tenants/{tenant}/procure/one-time-vendor-requests/{id}/approve",
        "/api/tenants/{tenant}/procure/one-time-vendor-requests/{id}/reject",
        "/api/tenants/{tenant}/procure/buyer-queue",
        "/api/tenants/{tenant}/procure/non-stock/{pr_id}/trace",
        "/api/tenants/{tenant}/sales/orders/{id}/margin",
        "/api/tenants/{tenant}/sales/orders/{id}/ship",
        "/api/tenants/{tenant}/sales/orders/{id}/reschedule",
        "/api/tenants/{tenant}/sales/orders/{id}/cancel",
        "/api/tenants/{tenant}/sales/quote-matrix",
        "/api/tenants/{tenant}/sales/quotes",
        "/api/tenants/{tenant}/sales/quotes/{id}/award",
        "/api/tenants/{tenant}/sales/quotes/{id}/pdf",
        "/api/tenants/{tenant}/sales/quotes/{id}/invoice",
        "/api/tenants/{tenant}/sales/quotes/{id}/revise",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing route '{path}'"
        );
    }

    let auditor = app
        .auth()
        .register_user("aud@ops.example", "Audrey Auditor", "AudPass!2026")
        .unwrap();
    let auditor_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("aud@ops.example", "AudPass!2026")
            .unwrap()
            .raw_token
    );

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "ops-exec-co",
                "companies": ["US01"],
                "plants": ["P100"]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/members",
            Some(&owner_auth),
            None,
            Some(json!({
                "user_id": auditor.user_id,
                "roles": [Role::Auditor],
                "allowed_companies": ["US01"],
                "allowed_plants": ["P100"]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Seed company, plant, vendor, customer, raw + finished items, and BOM.
    for (url, payload) in [
        (
            "/api/tenants/ops-exec-co/master/companies",
            json!({
                "company_code": "US01",
                "legal_name": "Ops Execution Corp",
                "country_iso2": "US",
                "base_currency": "USD",
                "business_profile": "enterprise_mfg"
            }),
        ),
        (
            "/api/tenants/ops-exec-co/master/plants",
            json!({
                "company": "US01",
                "plant_id": "P100",
                "name": "Milwaukee Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US"
            }),
        ),
        (
            "/api/tenants/ops-exec-co/master/vendors",
            json!({
                "id": "V-METAL",
                "company": "US01",
                "code": "V-METAL",
                "name": "Midwest Metals Inc",
                "currency": "USD",
                "payment_terms_days": 30
            }),
        ),
        (
            "/api/tenants/ops-exec-co/master/customers",
            json!({
                "id": "C-ACME",
                "company": "US01",
                "code": "C-ACME",
                "name": "Acme Robotics",
                "currency": "USD",
                "payment_terms_days": 30,
                "billing_address": {
                    "street": "100 Main St",
                    "city": "Milwaukee",
                    "state": "WI",
                    "postal_code": "53202",
                    "country_iso2": "US"
                },
                "shipping_address": {
                    "street": "100 Main St",
                    "city": "Milwaukee",
                    "state": "WI",
                    "postal_code": "53202",
                    "country_iso2": "US"
                }
            }),
        ),
        (
            "/api/tenants/ops-exec-co/master/items",
            json!({
                "id": "RAW-BAR-6061",
                "company": "US01",
                "sku": "RAW-BAR-6061",
                "name": "6061 Aluminum Bar",
                "description": "Raw bar stock",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "12.500000",
                "default_sell_price": "20.00"
            }),
        ),
        (
            "/api/tenants/ops-exec-co/master/items",
            json!({
                "id": "FG-BRACKET",
                "company": "US01",
                "sku": "FG-BRACKET",
                "name": "Machined Bracket",
                "description": "CNC bracket assembly",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "45.000000",
                "default_sell_price": "120.00"
            }),
        ),
        (
            "/api/tenants/ops-exec-co/master/boms",
            json!({
                "id": "BOM-BRACKET",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "FG-BRACKET",
                "revision": "A",
                "base_qty": "1",
                "lines": [
                    {
                        "component_item_id": "RAW-BAR-6061",
                        "qty_per": "2",
                        "unit": "ea",
                        "component_scrap_pct": "0"
                    }
                ]
            }),
        ),
    ] {
        let (st, _, body) = send_json(
            &router,
            json_req(Method::POST, url, Some(&owner_auth), None, Some(payload)),
        )
        .await;
        assert!(
            st == StatusCode::CREATED || st == StatusCode::OK,
            "seed {url} failed ({st}): {body}"
        );
    }

    // 1. Create Draft PO -> patch line -> issue -> expedite -> reschedule -> receive stock + landed cost.
    let (st, _, po_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PO-EXEC-1",
                "company": "US01",
                "plant_id": "P100",
                "vendor_id": "V-METAL",
                "status": "draft",
                "lines": [
                    {
                        "line_no": 10,
                        "item_id": "RAW-BAR-6061",
                        "qty_ordered": 50,
                        "unit_cost": 12.50,
                        "unit": "EA"
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{po_create}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/procure/purchase-orders",
        Method::POST,
        st,
        &po_create,
    );

    let (st, _, patch_po) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/tenants/ops-exec-co/procure/purchase-orders/PO-EXEC-1/lines/10",
            Some(&owner_auth),
            None,
            Some(json!({ "unit_cost": 13.00, "reason": "Updated metal surcharge" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patch_po}");

    let (st, _, issue_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders/PO-EXEC-1/issue",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{issue_po}");

    let (st, _, expedite_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders/PO-EXEC-1/expedite",
            Some(&owner_auth),
            None,
            Some(json!({
                "vendor_ack_status": "confirmed",
                "vendor_confirmed_date": "2026-06-15",
                "carrier": "UPS Freight",
                "note": "Confirmed on track"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{expedite_po}");

    let (st, _, resched_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders/PO-EXEC-1/reschedule",
            Some(&owner_auth),
            None,
            Some(json!({ "expected_date": "2026-06-16", "reason": "Dock window" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resched_po}");

    let (st, _, recv_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders/PO-EXEC-1/receive",
            Some(&owner_auth),
            None,
            Some(json!({
                "receipt_id": "GR-EXEC-1",
                "posting_date": "2026-06-16",
                "storage_location": "MAIN",
                "lines": [{ "po_line_no": 10, "quantity_received": 50 }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{recv_po}");

    let (st, _, lc_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/landed-cost",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "plant": "P100",
                "part_id": "RAW-BAR-6061",
                "amount": "50.00",
                "storage_location": "MAIN",
                "posting_date": "2026-06-16"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{lc_resp}");

    // Cancel a second draft PO to exercise cancel_po.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PO-CANCEL-1",
                "company": "US01",
                "plant_id": "P100",
                "vendor_id": "V-METAL",
                "status": "draft",
                "lines": [{ "item_id": "RAW-BAR-6061", "qty_ordered": 5, "unit_cost": 12.00 }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _, cancel_po_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/purchase-orders/PO-CANCEL-1/cancel",
            Some(&owner_auth),
            None,
            Some(json!({ "reason": "No longer needed" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cancel_po_resp}");

    // 2. Work Order lifecycle: create -> list -> update components -> availability -> release ->
    //    kit -> remnant return -> outside process send/receive -> confirm -> complete -> costing,
    //    plus split, reschedule, cancel, and scrap-remake.
    let (st, _, wo_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-EXEC-1",
                "company": "US01",
                "plant_id": "P100",
                "item_id": "FG-BRACKET",
                "qty_ordered": 10,
                "start_date": "2026-06-17",
                "due_date": "2026-06-25",
                "quoted_total": 1200.00,
                "auto_release": false
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wo_create}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/work-orders",
        Method::POST,
        st,
        &wo_create,
    );

    let (st, _, wo_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/ops/work-orders?company=US01",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wo_list}");
    assert_eq!(wo_list["data"]["work_orders"].as_array().unwrap().len(), 1);

    let (st, _, wo_avail) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/availability?company=US01",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wo_avail}");
    assert_eq!(wo_avail["data"]["missing_count"], 0);

    let (st, _, wo_comp) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/components",
            Some(&owner_auth),
            None,
            Some(json!({
                "components": [{ "part_id": "RAW-BAR-6061", "qty_required": 20, "unit": "EA" }],
                "reason": "Confirmed bar stock allocation"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wo_comp}");

    let (st, _, wo_rel) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/release",
            Some(&owner_auth),
            None,
            Some(json!({ "release_date": "2026-06-17" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wo_rel}");

    let (st, _, wo_kit) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/kit",
            Some(&owner_auth),
            None,
            Some(json!({
                "posting_date": "2026-06-17",
                "storage_location": "MAIN",
                "lines": [{ "part_id": "RAW-BAR-6061", "qty": 20, "unit": "EA" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wo_kit}");

    let (st, _, wo_rem) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/remnant-return",
            Some(&owner_auth),
            None,
            Some(json!({
                "part_id": "RAW-BAR-6061",
                "remaining_length_in": 18.5,
                "unit_cost_per_in": 1.25,
                "rack_location": "RACK-B2",
                "return_date": "2026-06-18"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wo_rem}");

    let (st, _, op_send) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/outside-process/send",
            Some(&owner_auth),
            None,
            Some(json!({
                "vendor_id": "V-METAL",
                "op_seq": 10,
                "qty": 10,
                "posting_date": "2026-06-18"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{op_send}");

    let (st, _, op_recv) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/outside-process/receive",
            Some(&owner_auth),
            None,
            Some(json!({
                "vendor_id": "V-METAL",
                "op_seq": 10,
                "qty": 10,
                "outside_service_cost": 75.00,
                "posting_date": "2026-06-19"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{op_recv}");

    let (st, _, wo_conf) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/confirm",
            Some(&owner_auth),
            None,
            Some(json!({
                "seq": 10,
                "good_qty": 10,
                "actual_labor_minutes": 120,
                "actual_machine_minutes": 90,
                "confirmed_at": "2026-06-20"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wo_conf}");

    let (st, _, wo_comp_done) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/complete",
            Some(&owner_auth),
            None,
            Some(json!({
                "good_qty": 10,
                "storage_location": "MAIN",
                "completion_date": "2026-06-21",
                "close_when_complete": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wo_comp_done}");

    let (st, _, wo_cost) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-EXEC-1/costing?company=US01",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wo_cost}");

    // Second WO for split + scrap-remake + reschedule + cancel.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-SPLIT-1",
                "company": "US01",
                "plant_id": "P100",
                "item_id": "FG-BRACKET",
                "qty_ordered": 10,
                "release_immediately": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _, split_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-SPLIT-1/split",
            Some(&owner_auth),
            None,
            Some(json!({ "split_qty": 4, "child_wo_id": "WO-SPLIT-1A", "release_child": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{split_resp}");
    let child_wo_id = split_resp["data"]["child_work_order"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, scrap_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/scrap-remake",
            Some(&owner_auth),
            None,
            Some(json!({
                "work_order_id": child_wo_id,
                "seq": 10,
                "scrap_qty": "1",
                "reason": "Tool chatter",
                "scrap_date": "2026-06-21"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{scrap_resp}");

    let (st, _, resched_wo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-SPLIT-1/reschedule",
            Some(&owner_auth),
            None,
            Some(json!({ "due_date": "2026-07-05", "reason": "Customer pull-in" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resched_wo}");

    let (st, _, cancel_wo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders/WO-SPLIT-1/cancel",
            Some(&owner_auth),
            None,
            Some(json!({ "reason": "Consolidated into child" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cancel_wo}");

    // 3. Non-stock PR + One-Time Vendor approval/rejection + Buyer Queue + PR->PO + Receive + Trace.
    let (st, _, ns_pr) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/requisitions/non-stock",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "plant_id": "P100",
                "description": "Custom anodize fixture",
                "quantity": 1,
                "estimated_unit_cost": 250.00,
                "needed_by_date": "2026-07-01",
                "expense_account": "6100",
                "work_order_id": "WO-EXEC-1",
                "urgency": "urgent",
                "one_time_vendor": {
                    "name": "Badger Anodize LLC",
                    "email": "orders@badger.example"
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ns_pr}");
    let pr_id = ns_pr["data"]["requisition"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let otv_id = ns_pr["data"]["one_time_vendor_request"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, queue) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/procure/buyer-queue?company=US01",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{queue}");
    assert_eq!(queue["data"]["summary"]["pending_vendor_count"], 1);

    let (st, _, otv_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/procure/one-time-vendor-requests?status=pending",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{otv_list}");
    assert_eq!(otv_list["data"]["total"], 1);

    let (st, _, otv_app) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/procure/one-time-vendor-requests/{otv_id}/approve"),
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{otv_app}");

    // Standalone OTV + reject path.
    let (st, _, otv_new) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/procure/one-time-vendor-requests",
            Some(&owner_auth),
            None,
            Some(json!({ "vendor_name": "Unverified Supply Co" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{otv_new}");
    let otv_rej_id = otv_new["data"]["request"]["id"].as_str().unwrap();
    let (st, _, otv_rej) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/procure/one-time-vendor-requests/{otv_rej_id}/reject"),
            Some(&owner_auth),
            None,
            Some(json!({ "reason": "Missing W-9" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{otv_rej}");

    let (st, _, pr_conv) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/procure/requisitions/{pr_id}/convert-to-po"),
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{pr_conv}");
    let ns_po_id = pr_conv["data"]["record"]["id"].as_str().unwrap();

    let (st, _, ns_recv) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/procure/purchase-orders/{ns_po_id}/receive"),
            Some(&owner_auth),
            None,
            Some(json!({
                "posting_date": "2026-06-22",
                "lines": [{ "po_line_no": 10, "quantity_received": 1 }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ns_recv}");
    assert_eq!(ns_recv["data"]["non_stock_expensed"], true);

    let (st, _, trace) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/ops-exec-co/procure/non-stock/{pr_id}/trace"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{trace}");
    assert_eq!(trace["data"]["status_summary"]["complete"], true);

    // 4. Sales Quote Matrix -> Create Quote -> List -> PDF -> Award (with deposit) -> Ship ->
    //    MTO release -> Reschedule/Cancel -> Estimate convert.
    let (st, _, matrix) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/sales/quote-matrix",
            None,
            Some(&auditor_cookie),
            Some(json!({
                "part_id": "FG-BRACKET",
                "revision": "A",
                "material_per_pc_with_kerf": "18.00",
                "setup_hours": "2.0",
                "setup_rate_per_hr": "90.00",
                "cam_nre_flat": "150.00",
                "cycle_minutes_per_pc": "15",
                "machine_rate_per_hr": "120.00",
                "outside_process_min_lot_charge": "50.00",
                "outside_process_per_pc": "5.00",
                "material_scrap_factor": "0.03",
                "target_margin_pct": "35.0",
                "lead_days_base": 10,
                "quantities": [1, 5, 10]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{matrix}");

    let (st, _, qt_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/sales/quotes",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "QT-EXEC-1",
                "company": "US01",
                "customer_id": "C-ACME",
                "title": "Machined Bracket Production Lot",
                "lines": [
                    {
                        "line_no": 10,
                        "item_id": "FG-BRACKET",
                        "description": "Machined Bracket",
                        "qty": "5",
                        "unit": "ea",
                        "unit_price": "120.00",
                        "line_total": "600.00",
                        "taxable": true,
                        "is_configured_mto": true
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{qt_create}");

    let (st, _, qt_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/sales/quotes?company=US01",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{qt_list}");
    assert_eq!(qt_list["data"]["quotes"].as_array().unwrap().len(), 1);

    let (st, headers, pdf_bytes) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ops-exec-co/sales/quotes/QT-EXEC-1/pdf?company=US01",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert_eq!(
        headers
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );

    let (st, _, qt_award) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/sales/quotes/QT-EXEC-1/award",
            Some(&owner_auth),
            None,
            Some(json!({
                "selected_qty": 5,
                "customer_po": "CUST-PO-77",
                "deposit_pct": 25
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{qt_award}");
    let so_id = qt_award["data"]["sales_order_record"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, mto_wo) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/ops/sales-orders/{so_id}/lines/10/release-mto-wo"),
            Some(&owner_auth),
            None,
            Some(json!({ "release_immediately": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{mto_wo}");

    let (st, _, so_ship) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/sales/orders/{so_id}/ship"),
            Some(&owner_auth),
            None,
            Some(json!({
                "posting_date": "2026-06-22",
                "storage_location": "MAIN",
                "lines": [{ "line_no": 10, "quantity_shipped": 5 }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_ship}");

    let margin_path = format!("/api/tenants/ops-exec-co/sales/orders/{so_id}/margin");
    let (st, _, shipped) = send_json(
        &router, json_req(Method::GET, &margin_path, Some(&owner_auth), None, None),
    ).await;
    assert_eq!(st, StatusCode::OK, "{shipped}");
    assert_eq!(shipped["data"]["lines"][0]["unbilled"], "5");
    assert!(shipped["data"]["contribution"].is_null());
    let money = |value: &Value| value.as_str().unwrap().parse::<rust_decimal::Decimal>().unwrap();
    let cost = money(&so_ship["data"]["shipment"]["total_cogs"]["amount"]);
    assert_eq!(money(&shipped["data"]["goods_cost"]), cost);
    for (op, body) in [
        ("create", json!({
            "company":"US01", "invoice_id":"INV-ACME", "date":"2026-06-22",
            "customer_id":"C-ACME", "customer_name":"Acme Robotics", "tax_amount":"30.00",
            "lines":[{"part_id":"FG-BRACKET", "description":"Machined Bracket", "quantity":"5", "unit_price":"120.00"}]
        })),
        ("credit", json!({
            "company":"US01", "credit_id":"CR-ACME", "date":"2026-06-23",
            "customer_id":"C-ACME", "customer_name":"Acme Robotics", "apply_to_invoice_id":"INV-ACME",
            "amount":"120.00", "tax_amount":"6.00",
            "rma_restock":{"part_id":"FG-BRACKET","quantity":"1","unit_cost":"16.00"}
        })),
    ] {
        let (st, _, response) = send_json(&router, json_req(
            Method::POST, &format!("/api/tenants/ops-exec-co/books/op/books.invoices.{op}"),
            Some(&owner_auth), None, Some(body),
        )).await;
        assert_eq!(st, StatusCode::OK, "{response}");
    }
    let (st, _, billed) = send_json(
        &router, json_req(Method::POST, &margin_path, Some(&owner_auth), None, Some(json!({
            "company":"US01", "expected_version":0, "action":"link", "document_id":"INV-ACME"
        }))),
    ).await;
    assert_eq!(st, StatusCode::OK, "{billed}");
    let actual = &billed["data"];
    assert_eq!(money(&actual["invoiced"]), 600.into());
    assert_eq!(money(&actual["credits"]), 120.into());
    assert_eq!(money(&actual["return_cost_change"]), (-16).into());
    assert_eq!(money(&actual["contribution"]), rust_decimal::Decimal::from(496) - cost);
    assert_eq!(actual["can_invoice"], false);

    // A second quote -> Sales Order -> Reschedule -> Cancel.
    let (st, _, second) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/sales/quotes",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "QT-EXEC-2",
                "company": "US01",
                "customer_id": "C-ACME",
                "title": "Field commissioning bracket",
                "lines": [{
                    "line_no": 10, "item_id": "FG-BRACKET", "description": "Machined Bracket",
                    "qty": "1", "unit": "ea", "unit_price": "450.00", "line_total": "450.00"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{second}");
    let (st, _, est_conv) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/sales/quotes/QT-EXEC-2/award",
            Some(&owner_auth),
            None,
            Some(json!({ "selected_qty": 1 })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{est_conv}");
    let est_so_id = est_conv["data"]["sales_order_record"]["id"].as_str().unwrap();

    let future_req_date = (chrono::Utc::now().date_naive() + chrono::Duration::days(30)).to_string();
    let (st, _, so_resched) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/sales/orders/{est_so_id}/reschedule"),
            Some(&owner_auth),
            None,
            Some(json!({ "requested_date": future_req_date, "reason": "Site readiness" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{so_resched}");

    let (st, _, so_cancel) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ops-exec-co/sales/orders/{est_so_id}/cancel"),
            Some(&owner_auth),
            None,
            Some(json!({ "reason": "Deferred by customer" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{so_cancel}");

    // RBAC check: Auditor is blocked from mutating endpoints.
    let (st, _, denied) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ops-exec-co/ops/work-orders",
            None,
            Some(&auditor_cookie),
            Some(json!({ "item_id": "FG-BRACKET", "qty_ordered": 1 })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied}");
    let _: Value = denied;
}
