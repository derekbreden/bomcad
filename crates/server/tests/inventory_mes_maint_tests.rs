mod common;

use axum::http::{Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn end_to_end_ledger_remnants_transfers_wms_mes_and_maintenance() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    for path in [
        "/api/tenants/{tenant}/ledger/stock",
        "/api/tenants/{tenant}/ledger/movements",
        "/api/tenants/{tenant}/ledger/reconcile",
        "/api/tenants/{tenant}/ledger/remnants",
        "/api/tenants/{tenant}/ledger/remnants/receive",
        "/api/tenants/{tenant}/ledger/remnants/cut",
        "/api/tenants/{tenant}/ops/multi-plant-stock",
        "/api/tenants/{tenant}/ops/transfers/expedite",
        "/api/tenants/{tenant}/ops/transfers/{id}/receive",
        "/api/tenants/{tenant}/wms/bins",
        "/api/tenants/{tenant}/wms/waves/pick",
        "/api/tenants/{tenant}/mes/executions",
        "/api/tenants/{tenant}/mes/clock",
        "/api/tenants/{tenant}/maintenance/breakdowns",
        "/api/tenants/{tenant}/maintenance/breakdowns/{id}/resolve",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing route '{path}'"
        );
    }

    let op_user = app
        .auth()
        .register_user("ops@inv.example", "Owen Operator", "OpsPass!2026")
        .unwrap();
    let auditor = app
        .auth()
        .register_user("aud@inv.example", "Audrey Auditor", "AudPass!2026")
        .unwrap();

    let login_cookie = |email: &str, pw: &str| {
        let sess = app.auth().authenticate_password(email, pw).unwrap();
        format!("{SESSION_COOKIE_NAME}={}", sess.raw_token)
    };

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "inv-ops",
                "legal_name": "Apex Precision Works LLC",
                "company_code": "AP01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    app.auth()
        .grant_membership(
            &op_user.user_id,
            "inv-ops",
            vec![
                Role::WarehouseOperator,
                Role::Planner,
                Role::ShopFloorOperator,
            ],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &auditor.user_id,
            "inv-ops",
            vec![Role::Auditor],
            vec![],
            vec![],
        )
        .unwrap();

    let ops_cookie = login_cookie("ops@inv.example", "OpsPass!2026");
    let aud_cookie = login_cookie("aud@inv.example", "AudPass!2026");

    assert_eq!(r["data"]["company"]["id"], "AP01");

    // Seed two plants, work center, routing, items, and a work order.

    for (pid, name) in [("P100", "Austin Main"), ("P200", "Tulsa Assembly")] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/inv-ops/master/plants",
                Some(&owner_auth),
                None,
                Some(json!({
                    "plant_id": pid,
                    "company": "AP01",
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

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/master/work-centers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WC-MILL-1",
                "company": "AP01",
                "plant_id": "P100",
                "code": "WC-MILL-1",
                "name": "Haas VF-4 Mill",
                "daily_capacity_minutes": 480,
                "shifts_per_day": 1,
                "labor_rate_per_hr": "65.00",
                "machine_overhead_rate_per_hr": "45.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    for (part_id, desc, kind, cost) in [
        ("BOLT-M8", "M8 Titanium Flange Bolt", "purchased", "4.500000"),
        ("AL6061-BAR", "6061-T6 2in Round Bar", "raw_bar_stock", "1.500000"),
        ("HOUSING-9", "Machined Gearbox Housing", "manufactured", "190.000000"),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/inv-ops/master/items",
                Some(&owner_auth),
                None,
                Some(json!({
                    "id": part_id,
                    "company": "AP01",
                    "sku": part_id,
                    "name": desc,
                    "kind": kind,
                    "base_unit": "ea",
                    "revision": "A",
                    "standard_unit_cost_6dp": cost,
                    "default_sell_price": "250.00"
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
            "/api/tenants/inv-ops/master/routings",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "ROUTING-HOUSING-9",
                "company": "AP01",
                "plant_id": "P100",
                "item_id": "HOUSING-9",
                "revision": "A",
                "ops": [{
                    "op_seq": 10,
                    "name": "CNC Mill Housing",
                    "work_center_id": "WC-MILL-1",
                    "setup_minutes": "30",
                    "run_minutes_per_unit": "20"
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
            "/api/tenants/inv-ops/master/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-5001",
                "company": "AP01",
                "plant_id": "P100",
                "item_id": "HOUSING-9",
                "revision": "A",
                "routing_id": "ROUTING-HOUSING-9",
                "qty_ordered": "4",
                "status": "released",
                "start_date": "2026-05-01",
                "due_date": "2026-05-10"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // Seed a Tulsa WO requiring 10 BOLT-M8 so multi-plant stock computes a real transfer recommendation.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/master/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-5002",
                "company": "AP01",
                "plant_id": "P200",
                "item_id": "HOUSING-9",
                "revision": "A",
                "qty_ordered": "2",
                "status": "released",
                "start_date": "2026-05-01",
                "due_date": "2026-05-10",
                "components": [{
                    "part_id": "BOLT-M8",
                    "description": "M8 Titanium Flange Bolt",
                    "qty_required": "10",
                    "unit": "ea"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // 1. Auditor cannot post stock movements (403).
    let (st, _, r_aud_deny) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ledger/movements",
            None,
            Some(&aud_cookie),
            Some(json!({
                "movement_type": "101",
                "company": "AP01",
                "plant": "P100",
                "part_id": "BOLT-M8",
                "qty": "50",
                "unit_cost": "4.50"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r_aud_deny}");

    // 2. Post stock receipt (101), inspect stock/movements/reconcile, then test 102 reversal.
    let (st, _, mvt1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ledger/movements",
            None,
            Some(&ops_cookie),
            Some(json!({
                "movement_type": "101",
                "company": "AP01",
                "plant": "P100",
                "storage_location": "MAIN",
                "part_id": "BOLT-M8",
                "qty": "50",
                "unit": "ea",
                "unit_cost": "4.50",
                "posting_date": "2026-05-01",
                "reference": "GR-BOLT-001"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{mvt1}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ledger/movements",
        Method::POST,
        st,
        &mvt1,
    );

    let (st, _, mvt_extra) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ledger/movements",
            None,
            Some(&ops_cookie),
            Some(json!({
                "movement_type": "101",
                "company": "AP01",
                "plant": "P100",
                "storage_location": "MAIN",
                "part_id": "BOLT-M8",
                "qty": "5",
                "unit": "ea",
                "unit_cost": "4.50",
                "posting_date": "2026-05-01",
                "reference": "GR-BOLT-EXTRA"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{mvt_extra}");
    let extra_ev_id = mvt_extra["data"]["stock_event_id"]
        .as_str()
        .expect("stock_event_id")
        .to_string();

    let (st, _, rev_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ledger/movements",
            None,
            Some(&ops_cookie),
            Some(json!({
                "movement_type": "102",
                "company": "AP01",
                "plant": "P100",
                "reverses_event_id": extra_ev_id,
                "posting_date": "2026-05-01",
                "reason": "Duplicate scan"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rev_resp}");

    let (st, _, stock_resp) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/ledger/stock?company=AP01&plant=P100&part_id=BOLT-M8",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stock_resp}");
    assert_eq!(stock_resp["data"]["positions"][0]["on_hand"], "50");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ledger/stock",
        Method::GET,
        st,
        &stock_resp,
    );

    let (st, _, mvts_resp) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/ledger/movements?company=AP01&limit=10",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mvts_resp}");
    assert!(mvts_resp["data"]["count"].as_u64().unwrap() >= 3);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ledger/movements",
        Method::GET,
        st,
        &mvts_resp,
    );

    let (st, _, rec_resp) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/ledger/reconcile?company=AP01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rec_resp}");
    assert_eq!(rec_resp["data"]["verified"], true);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ledger/reconcile",
        Method::GET,
        st,
        &rec_resp,
    );

    // 3. Discrete bar-stock remnants: receive, cut, and list.
    let (st, _, rcv_rem) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ledger/remnants/receive",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "plant": "P100",
                "remnant_id": "BAR-6061-01",
                "part_id": "AL6061-BAR",
                "alloy": "6061-T6",
                "cross_section": { "shape": "round", "diameter_in": "2.0" },
                "original_length_in": "144.0",
                "min_usable_length_in": "6.0",
                "saw_kerf_in": "0.125",
                "unit_cost_per_in": "1.500000",
                "heat_number": "HT-9921",
                "rack_location": "RACK-A1"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rcv_rem}");

    let (st, _, cut_rem) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ledger/remnants/cut",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "remnant_id": "BAR-6061-01",
                "order_id": "WO-5001",
                "blank_count": 4,
                "blank_length_in": "10.0"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cut_rem}");

    let (st, _, list_rem) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/ledger/remnants?company=AP01&available_only=true",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_rem}");
    assert_eq!(list_rem["data"]["count"], 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ledger/remnants",
        Method::GET,
        st,
        &list_rem,
    );

    // 4. Multi-plant stock matrix + expedite transfer + receive transfer + conflict on re-receive.
    let (st, _, mp_resp) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/ops/multi-plant-stock?company=AP01&part_id=BOLT-M8&shortages_only=true",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mp_resp}");
    assert_eq!(mp_resp["data"]["parts"].as_array().unwrap().len(), 1);
    assert_eq!(
        mp_resp["data"]["parts"][0]["transfer_recommendations"][0]["from_plant_id"],
        "P100"
    );
    assert_eq!(
        mp_resp["data"]["parts"][0]["transfer_recommendations"][0]["to_plant_id"],
        "P200"
    );
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/multi-plant-stock",
        Method::GET,
        st,
        &mp_resp,
    );

    let (st, _, exp_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/ops/transfers/expedite",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "from_plant_id": "P100",
                "to_plant_id": "P200",
                "part_id": "BOLT-M8",
                "qty": "10",
                "priority": "expedite",
                "dispatch_now": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{exp_resp}");
    assert_eq!(exp_resp["data"]["dispatched"], true);
    let transfer_id = exp_resp["data"]["transfer_id"]
        .as_str()
        .expect("transfer_id")
        .to_string();

    let (st, _, rcv_sto) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/inv-ops/ops/transfers/{transfer_id}/receive"),
            None,
            Some(&ops_cookie),
            Some(json!({ "company": "AP01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rcv_sto}");
    assert_eq!(rcv_sto["data"]["status"], "received");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/transfers/{id}/receive",
        Method::POST,
        st,
        &rcv_sto,
    );

    let (st, _, dup_sto) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/inv-ops/ops/transfers/{transfer_id}/receive"),
            None,
            Some(&ops_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{dup_sto}");

    // 5. WMS bins & FEFO pick wave planning.
    let (st, _, bins_resp) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/wms/bins?company=AP01&plant=P100",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bins_resp}");
    assert!(bins_resp["data"]["bin_count"].as_u64().unwrap() >= 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/wms/bins",
        Method::GET,
        st,
        &bins_resp,
    );

    let (st, _, wave_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/wms/waves/pick",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "plant": "P100",
                "strategy": "fefo",
                "persist_wave": true,
                "demands": [{
                    "source_kind": "sales_order",
                    "order_id": "SO-ALPHA",
                    "part_id": "BOLT-M8",
                    "qty": "5",
                    "unit": "ea"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wave_resp}");
    assert_eq!(wave_resp["data"]["pick_count"], 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/wms/waves/pick",
        Method::POST,
        st,
        &wave_resp,
    );

    // 6. Shop-floor MES clocking lifecycle + executions read.
    let (st, _, c1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/mes/clock",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "action": "start_setup",
                "station_id": "ST-CNC-A",
                "work_order_id": "WO-5001",
                "routing_step_seq": 10,
                "started_at": "2026-05-01T08:00:00Z"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c1}");

    let (st, _, c2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/mes/clock",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "action": "complete_setup",
                "work_order_id": "WO-5001",
                "routing_step_seq": 10,
                "completed_at": "2026-05-01T08:30:00Z"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c2}");

    let (st, _, c3) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/mes/clock",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "action": "start_run",
                "station_id": "ST-CNC-A",
                "work_order_id": "WO-5001",
                "routing_step_seq": 10,
                "started_at": "2026-05-01T08:30:00Z"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c3}");

    let (st, _, c4) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/mes/clock",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "action": "complete_operation",
                "work_order_id": "WO-5001",
                "routing_step_seq": 10,
                "completed_at": "2026-05-01T09:50:00Z",
                "good_qty": "4",
                "scrap_qty": "0"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c4}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mes/clock",
        Method::POST,
        st,
        &c4,
    );

    let (st, _, execs) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/mes/executions?company=AP01&work_order_id=WO-5001",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{execs}");
    assert_eq!(execs["data"]["executions"].as_array().unwrap().len(), 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mes/executions",
        Method::GET,
        st,
        &execs,
    );

    // 7. Plant Maintenance breakdowns: report, list, resolve, and conflict on re-resolve.
    let (st, _, bd_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/inv-ops/maintenance/breakdowns",
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "plant": "P100",
                "work_center_id": "WC-MILL-1",
                "description": "Spindle coolant pump pressure fault",
                "reported_date": "2026-05-02",
                "estimated_repair_end": "2026-05-02",
                "estimated_downtime_minutes": 180
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{bd_create}");
    let bd_id = bd_create["data"]["order_id"]
        .as_str()
        .expect("order_id")
        .to_string();
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/maintenance/breakdowns",
        Method::POST,
        st,
        &bd_create,
    );

    let (st, _, bd_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/inv-ops/maintenance/breakdowns?company=AP01&active_only=true",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bd_list}");
    assert_eq!(bd_list["data"]["breakdowns"].as_array().unwrap().len(), 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/maintenance/breakdowns",
        Method::GET,
        st,
        &bd_list,
    );

    let (st, _, bd_res) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/inv-ops/maintenance/breakdowns/{bd_id}/resolve"),
            None,
            Some(&ops_cookie),
            Some(json!({
                "company": "AP01",
                "actual_downtime_minutes": 150,
                "root_cause": "Clogged intake strainer",
                "resolution": "Replaced strainer and bled lines"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bd_res}");
    assert_eq!(bd_res["data"]["active"], false);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/maintenance/breakdowns/{id}/resolve",
        Method::POST,
        st,
        &bd_res,
    );

    let (st, _, bd_dup) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/inv-ops/maintenance/breakdowns/{bd_id}/resolve"),
            None,
            Some(&ops_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{bd_dup}");

    // Confirm OpenAPI operation count reached 258.
    let op_count: usize = spec["paths"]
        .as_object()
        .map(|paths| {
            paths
                .values()
                .filter_map(Value::as_object)
                .map(|methods| methods.len())
                .sum()
        })
        .unwrap_or(0);
    assert!(
        op_count >= 258,
        "expected at least 258 OpenAPI operations, got {op_count}"
    );
}

#[tokio::test]
async fn counted_stock_matches_only_the_selected_location_and_lot_and_rejects_a_stale_balance() {
    let dir = tempfile::tempdir().unwrap();
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).unwrap();
    let auth = format!("Bearer {}", booted.loopback_token);
    let router = build_router(booted.app);
    let call =
        |method, path, body| send_json(&router, json_req(method, path, Some(&auth), None, body));
    let (status, _, response) = call(
        Method::POST,
        "/api/tenants",
        Some(json!({
            "slug": "garage", "legal_name": "Garage", "company_code": "US01",
            "business_profile": "enterprise_mfg", "currency": "USD"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    let post = |lot: &str, qty: &str, on_hand: &str, reserved: &str| {
        call(
            Method::POST,
            "/api/tenants/garage/ledger/movements",
            Some(json!({
                "company": "US01", "plant": "P100", "storage_location": "Blue crate",
                "part_id": "M8", "lot_id": lot, "unit": "ea", "unit_cost": "0.25",
                "movement_type": if qty.starts_with('-') { "702" } else { "701" },
                "qty": qty, "expected_on_hand": on_hand, "expected_reserved": reserved
            })),
        )
    };
    for lot in ["A", "B"] {
        let (status, _, response) = post(lot, "45", "0", "0").await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
    }
    let (status, _, response) = post("A", "-5", "45.00", "0").await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    for (on_hand, reserved) in [("45", "0"), ("40", "3"), ("90", "0")] {
        let (status, _, response) = post("A", "-5", on_hand, reserved).await;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
        assert!(response.to_string().contains("Stock changed"));
    }
    let (status, _, response) = call(
        Method::GET,
        "/api/tenants/garage/ledger/stock?plant=P100&part_id=M8",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let rows = response["data"]["positions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (lot, expected) in [("A", "40"), ("B", "45")] {
        let row = rows.iter().find(|p| p["lot_id"] == lot).unwrap();
        assert_eq!(row["on_hand"], expected);
    }
    let (_, _, history) = call(Method::GET, "/api/tenants/garage/ledger/movements", None).await;
    assert_eq!(history["data"]["count"], 3);
}
