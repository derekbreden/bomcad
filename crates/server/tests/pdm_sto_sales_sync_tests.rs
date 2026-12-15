mod common;

use axum::http::{Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::json;

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn eco_pdm_cutover_sto_sod_sales_event_sync_and_mrp_clamping() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3481)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    let eng = app
        .auth()
        .register_user("eng.cutover@controls.example", "Elena Engineer", "EngPass!2026")
        .expect("register engineer");
    let eng_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("eng.cutover@controls.example", "EngPass!2026")
            .expect("auth engineer")
            .raw_token
    );
    let planner = app
        .auth()
        .register_user("plan.sod@controls.example", "Pat Planner", "PlanPass!2026")
        .expect("register planner");
    let planner_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("plan.sod@controls.example", "PlanPass!2026")
            .expect("auth planner")
            .raw_token
    );

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({ "slug": "cutover-co", "business_profile": "enterprise_mfg" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    for (uid, role) in [(&eng.user_id, Role::Engineer), (&planner.user_id, Role::Planner)] {
        let (st, _, body) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/cutover-co/members",
                Some(&owner_auth),
                None,
                Some(json!({
                    "user_id": uid,
                    "roles": [role],
                    "allowed_companies": [],
                    "allowed_plants": []
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
    }

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/companies",
            Some(&owner_auth),
            None,
            Some(json!({
                "company_code": "US01",
                "legal_name": "Cutover Manufacturing LLC",
                "base_currency": "USD",
                "fiscal_year_start_month": 1,
                "business_profile": "enterprise_mfg",
                "country_iso2": "US"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/accounts/apply-template",
            Some(&owner_auth),
            None,
            Some(json!({ "company": "US01", "business_profile": "enterprise_mfg" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for (pid, pname) in [("P100", "Milwaukee"), ("P200", "Austin")] {
        let (st, _, body) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/cutover-co/master/plants",
                Some(&owner_auth),
                None,
                Some(json!({
                    "plant_id": pid,
                    "company": "US01",
                    "name": pname,
                    "country_iso2": "US",
                    "calendar_code": "US-STD",
                    "timezone": "America/Chicago"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
    }

    let (st, _, cust) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/customers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "CUST-CUT",
                "company": "US01",
                "code": "CUT",
                "name": "Beacon Dynamics",
                "currency": "USD",
                "payment_terms_days": 30,
                "shipping_address": {
                    "street": "200 Industrial Pkwy",
                    "city": "Madison",
                    "state": "WI",
                    "postal_code": "53703",
                    "country_iso2": "US"
                },
                "billing_address": {
                    "street": "200 Industrial Pkwy",
                    "city": "Madison",
                    "state": "WI",
                    "postal_code": "53703",
                    "country_iso2": "US"
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cust}");

    // 1. ECM after_file_id validation and CAD pointer cutover on implement.
    let (st, _, cad_a_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "US01",
                "filename": "VALVE-CUT_RevA.step",
                "content_base64": "U1RFUC1SRVZBLQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-CUT"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cad_a_res}");
    let cad_a_id = cad_a_res["data"]["file_id"].as_str().unwrap().to_string();
    let cad_a_sha = cad_a_res["data"]["sha256"].as_str().unwrap().to_string();

    let (st, _, obs_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "US01",
                "filename": "VALVE-CUT_Obs.step",
                "content_base64": "U1RFUC1PQlMt",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-CUT"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{obs_res}");
    let obs_id = obs_res["data"]["file_id"].as_str().unwrap().to_string();

    for target_state in ["pending_approval", "released"] {
        let (auth_hdr, cookie_hdr, body) = if target_state == "released" {
            let (st_block, _, block_res) = send_json(
                &router,
                json_req(
                    Method::POST,
                    &format!("/api/tenants/cutover-co/files/{cad_a_id}/transition"),
                    None,
                    Some(&eng_cookie),
                    Some(json!({ "company": "US01", "to_state": "released" })),
                ),
            )
            .await;
            assert_eq!(st_block, StatusCode::UNPROCESSABLE_ENTITY, "{block_res}");
            assert_eq!(block_res["error"]["code"], "PDM_ECO_REQUIRED_FOR_RELEASE");
            (
                Some(owner_auth.as_str()),
                None,
                json!({
                    "company": "US01",
                    "to_state": target_state,
                    "admin_override": true,
                    "note": "Initial baseline CAD release"
                }),
            )
        } else {
            (
                None,
                Some(eng_cookie.as_str()),
                json!({ "company": "US01", "to_state": target_state }),
            )
        };
        let (st, _, res) = send_json(
            &router,
            json_req(
                Method::POST,
                &format!("/api/tenants/cutover-co/files/{cad_a_id}/transition"),
                auth_hdr,
                cookie_hdr,
                Some(body),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{res}");
    }
    for target_state in ["pending_approval", "released", "obsolete"] {
        let (auth_hdr, cookie_hdr, body) = if target_state == "released" {
            (
                Some(owner_auth.as_str()),
                None,
                json!({
                    "company": "US01",
                    "to_state": target_state,
                    "admin_override": true,
                    "note": "Baseline release prior to obsolescence"
                }),
            )
        } else {
            (
                None,
                Some(eng_cookie.as_str()),
                json!({ "company": "US01", "to_state": target_state }),
            )
        };
        let (st, _, res) = send_json(
            &router,
            json_req(
                Method::POST,
                &format!("/api/tenants/cutover-co/files/{obs_id}/transition"),
                auth_hdr,
                cookie_hdr,
                Some(body),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{res}");
    }

    let (st, _, pdf_b_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "US01",
                "filename": "VALVE-CUT_RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-CUT"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{pdf_b_res}");
    let pdf_b_id = pdf_b_res["data"]["file_id"].as_str().unwrap().to_string();

    let (st, _, cad_b_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "US01",
                "filename": "VALVE-CUT_RevB.step",
                "content_base64": "U1RFUC1SRVZCLQ==",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-CUT"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cad_b_res}");
    let cad_b_id = cad_b_res["data"]["file_id"].as_str().unwrap().to_string();
    let cad_b_sha = cad_b_res["data"]["sha256"].as_str().unwrap().to_string();

    let (st, _, item_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "VALVE-CUT",
                "company": "US01",
                "sku": "VALVE-CUT",
                "name": "Cutover Valve",
                "description": "High-pressure valve body",
                "kind": "manufactured",
                "base_unit": "ea",
                "revision": "A",
                "cad_file": cad_a_id,
                "cad_digest": cad_a_sha,
                "standard_unit_cost_6dp": "45.000000",
                "default_sell_price": "150.00",
                "plant_mrp": {
                    "P100": {
                        "lead_time_days": 5,
                        "safety_stock": "4",
                        "lot_sizing": "EX"
                    }
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{item_res}");

    let (st, _, sub_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/items",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "VALVE-SUB",
                "company": "US01",
                "sku": "VALVE-SUB",
                "name": "Substitute Valve",
                "description": "Catalog substitute valve",
                "kind": "purchased",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "40.000000",
                "default_sell_price": "140.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{sub_res}");

    for (label, payload) in [
        (
            "same_before_and_after",
            json!({
                "company": "US01",
                "part_id": "VALVE-CUT",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Duplicate before/after",
                "before_file_id": cad_a_id,
                "after_file_id": cad_a_id
            }),
        ),
        (
            "drawing_pdf_as_after",
            json!({
                "company": "US01",
                "part_id": "VALVE-CUT",
                "from_rev": "A",
                "to_rev": "B",
                "title": "PDF as after_file_id",
                "after_file_id": pdf_b_id
            }),
        ),
        (
            "released_from_rev_as_after",
            json!({
                "company": "US01",
                "part_id": "VALVE-CUT",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Released Rev A as after_file_id",
                "after_file_id": cad_a_id
            }),
        ),
        (
            "obsolete_as_after",
            json!({
                "company": "US01",
                "part_id": "VALVE-CUT",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Obsolete file as after_file_id",
                "after_file_id": obs_id
            }),
        ),
    ] {
        let (st, _, res) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/cutover-co/ecm/ecos",
                Some(&owner_auth),
                None,
                Some(payload),
            ),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label} should return 422: {res}"
        );
    }

    let (st, _, wf_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ecm/workflows",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "US01",
                "name": "CAD Cutover Workflow",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wf_res}");
    let wf_id = wf_res["data"]["workflow"]["workflow_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, eco_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ecm/ecos",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "eco_id": "ECO-CUT-1",
                "part_id": "VALVE-CUT",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Cut over valve CAD pointer",
                "workflow_id": wf_id,
                "before_file_id": cad_a_id
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{eco_res}");

    for (label, patch_body) in [
        ("patch_pdf", json!({ "company": "US01", "after_file_id": pdf_b_id })),
        ("patch_same_as_before", json!({ "company": "US01", "after_file_id": cad_a_id })),
        ("patch_obsolete", json!({ "company": "US01", "after_file_id": obs_id })),
    ] {
        let (st, _, res) = send_json(
            &router,
            json_req(
                Method::PATCH,
                "/api/tenants/cutover-co/ecm/ecos/ECO-CUT-1",
                Some(&owner_auth),
                None,
                Some(patch_body),
            ),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label} should return 422: {res}"
        );
    }

    let (st, _, patch_ok) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/tenants/cutover-co/ecm/ecos/ECO-CUT-1",
            Some(&owner_auth),
            None,
            Some(json!({ "company": "US01", "after_file_id": cad_b_id })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patch_ok}");

    let (st, _, sub_eco) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ecm/ecos/ECO-CUT-1/submit",
            Some(&owner_auth),
            None,
            Some(json!({ "company": "US01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sub_eco}");

    let (st, _, sign_eco) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ecm/ecos/ECO-CUT-1/signoff",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "US01",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sign_eco}");

    let (st, _, imp_eco) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ecm/ecos/ECO-CUT-1/implement",
            None,
            Some(&eng_cookie),
            Some(json!({ "company": "US01", "bump_item_rev": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{imp_eco}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ecm/ecos/{id}/implement",
        Method::POST,
        st,
        &imp_eco,
    );

    let (st, _, item_after) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cutover-co/master/items/VALVE-CUT",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{item_after}");
    assert_eq!(item_after["data"]["data"]["revision"], "B");
    assert_eq!(item_after["data"]["data"]["cad_file"], cad_b_id);
    assert_eq!(item_after["data"]["data"]["cad_digest"], cad_b_sha);

    // 2. Multi-plant stock subtracts safety_stock and expedite transfer enforces PostStock SoD.
    for (plant, sloc, part, qty) in [
        ("P100", "WH-MKE", "VALVE-CUT", "10"),
        ("P200", "WH-AUS", "VALVE-CUT", "25"),
        ("P100", "WH-MKE", "VALVE-SUB", "12"),
    ] {
        let (st, _, mv) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/cutover-co/ledger/movements",
                Some(&owner_auth),
                None,
                Some(json!({
                    "company": "US01",
                    "plant": plant,
                    "storage_location": sloc,
                    "movement_type": "101",
                    "part_id": part,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": "40.00",
                    "posting_date": "2026-06-01"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{mv}");
    }

    let (st, _, mps) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cutover-co/ops/multi-plant-stock?company=US01&part_id=VALVE-CUT",
            None,
            Some(&planner_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mps}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/multi-plant-stock",
        Method::GET,
        st,
        &mps,
    );
    let p100_row = mps["data"]["parts"][0]["by_plant"]
        .as_array()
        .expect("by_plant")
        .iter()
        .find(|p| p["plant_id"].as_str() == Some("P100"))
        .expect("P100 plant row");
    assert_eq!(p100_row["safety_stock"], "4");
    assert_eq!(p100_row["available"], "10");
    assert_eq!(p100_row["net_atp"], "6");

    let (st, _, forbid_dispatch) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ops/transfers/expedite",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "US01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "VALVE-CUT",
                "qty": "5",
                "dispatch_now": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{forbid_dispatch}");

    let (st, _, queued_sto) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/ops/transfers/expedite",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "US01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "VALVE-CUT",
                "qty": "5"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{queued_sto}");
    assert_eq!(queued_sto["data"]["dispatched"], false);
    assert_eq!(queued_sto["data"]["sto"]["status"], "open");

    // 3. Sales order partial ship + child backorder split transitions parent to shipped,
    // swap-sku persists into EventStore for subsequent /ship, and synthetic local-owner is excluded.
    let (st, _, so_sync) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-SYNC-1",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-CUT",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "payment_terms_days": 30,
                "status": "confirmed",
                "lines": [{
                    "line_no": 1,
                    "item_id": "VALVE-CUT",
                    "description": "Cutover Valve",
                    "qty_ordered": "10",
                    "qty_shipped": "0",
                    "unit": "ea",
                    "unit_price": "150.00"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_sync}");

    let (st, _, ship_part) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/sales/orders/SO-SYNC-1/ship",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "posting_date": "2026-06-05",
                "lines": [{ "line_no": 1, "quantity_shipped": "4" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ship_part}");

    let (st, _, split_close) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/sales/orders/SO-SYNC-1/split-line",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "line_no": 1,
                "ship_now_qty": "4",
                "backorder_requested_date": "2026-07-01",
                "split_to_new_order": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{split_close}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/{id}/split-line",
        Method::POST,
        st,
        &split_close,
    );
    assert_eq!(split_close["data"]["split_summary"]["parent_status"], "shipped");
    assert_eq!(
        split_close["data"]["split_summary"]["parent_status_transitioned_to_shipped"],
        true
    );
    assert_eq!(split_close["data"]["sales_order"]["status"], "shipped");

    let (st, _, so_swap) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-SWAP-1",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-CUT",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "payment_terms_days": 30,
                "status": "confirmed",
                "lines": [
                    {
                        "line_no": 1,
                        "item_id": "VALVE-CUT",
                        "description": "Cutover Valve",
                        "qty_ordered": "2",
                        "qty_shipped": "0",
                        "unit": "ea",
                        "unit_price": "150.00"
                    },
                    {
                        "line_no": 2,
                        "item_id": "VALVE-CUT",
                        "description": "Cutover Valve",
                        "qty_ordered": "2",
                        "qty_shipped": "0",
                        "unit": "ea",
                        "unit_price": "150.00"
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_swap}");

    // Hydrate SO-SWAP-1 into EventStore by shipping line 1 first.
    let (st, _, ship_l1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/sales/orders/SO-SWAP-1/ship",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "posting_date": "2026-06-06",
                "lines": [{ "line_no": 1, "quantity_shipped": "2" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ship_l1}");

    // Swap line 2 to VALVE-SUB and ship line 2; EventStore sync must pick up VALVE-SUB.
    let (st, _, swap_res) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/sales/orders/SO-SWAP-1/lines/2/swap-sku",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "substitute_item_id": "VALVE-SUB",
                "reason": "Ship available catalog substitute"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{swap_res}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/swap-sku",
        Method::POST,
        st,
        &swap_res,
    );

    let (st, _, ship_l2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/sales/orders/SO-SWAP-1/ship",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "US01",
                "posting_date": "2026-06-07",
                "lines": [{ "line_no": 2, "quantity_shipped": "2" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ship_l2}");
    assert_eq!(ship_l2["data"]["sales_order"]["status"], "shipped");
    assert_eq!(
        ship_l2["data"]["sales_order"]["lines"][1]["part_id"],
        "VALVE-SUB"
    );

    // Credit-held order diagnostics falls back to Credit & Finance Team instead of Workspace Owner.
    let (st, _, so_credit) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-CRED-1",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-CUT",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "payment_terms_days": 30,
                "status": "confirmed",
                "delivery_block": "credit_hold",
                "lines": [{
                    "line_no": 1,
                    "item_id": "VALVE-SUB",
                    "description": "Substitute Valve",
                    "qty_ordered": "1",
                    "qty_shipped": "0",
                    "unit": "ea",
                    "unit_price": "140.00"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{so_credit}");

    let (st, _, diag_credit) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cutover-co/sales/orders/SO-CRED-1/diagnostics?company=US01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{diag_credit}");
    let blockers = diag_credit["data"]["blockers"]
        .as_array()
        .expect("blockers");
    let fin_blocker = blockers
        .iter()
        .find(|b| b["department"].as_str() == Some("Finance"))
        .expect("finance blocker");
    assert_eq!(fin_blocker["owner_name"], "Credit & Finance Team");

    // 4. MRP planned order reschedule clamps start_date >= planning_date even for future orders.
    let (st, _, fut_plo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/master/planned-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PLO-CLAMP-1",
                "company": "US01",
                "plant_id": "P100",
                "part_id": "VALVE-CUT",
                "kind": "make",
                "qty": "8",
                "start_date": "2026-06-20",
                "due_date": "2026-06-25",
                "firmed": false,
                "status": "planned"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{fut_plo}");

    let (st, _, clamped) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cutover-co/mrp/exceptions/execute",
            None,
            Some(&planner_cookie),
            Some(json!({
                "company": "US01",
                "reference_id": "PLO-CLAMP-1",
                "action": "reschedule",
                "planning_date": "2026-06-10",
                "target_date": "2026-06-12"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{clamped}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mrp/exceptions/execute",
        Method::POST,
        st,
        &clamped,
    );
    assert_eq!(clamped["data"]["planned_order"]["start_date"], "2026-06-10");
    assert_eq!(clamped["data"]["planned_order"]["due_date"], "2026-06-17");
    assert_eq!(clamped["data"]["planned_order"]["qty"], "8");
}
