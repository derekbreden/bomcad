mod common;

use axum::http::{Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::{ServerConfig, boot_local_workspace, build_router, openapi_json, route_table};
use serde_json::json;

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn mes_shop_floor_stations_transfers_qa_genealogy_oee_and_external_erp_http() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3491)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    for path in [
        "/api/tenants/{tenant}/mes/executions",
        "/api/tenants/{tenant}/mes/clock",
        "/api/tenants/{tenant}/mes/transfers",
        "/api/tenants/{tenant}/mes/stations",
        "/api/tenants/{tenant}/mes/stations/{station_id}/session",
        "/api/tenants/{tenant}/mes/stations/{station_id}/dispatch",
        "/api/tenants/{tenant}/mes/gates",
        "/api/tenants/{tenant}/mes/qa/measure",
        "/api/tenants/{tenant}/mes/qa/unlock",
        "/api/tenants/{tenant}/mes/genealogy",
        "/api/tenants/{tenant}/mes/genealogy/bind",
        "/api/tenants/{tenant}/mes/genealogy/freeze",
        "/api/tenants/{tenant}/mes/reasons",
        "/api/tenants/{tenant}/mes/oee",
        "/api/tenants/{tenant}/mes/machine-events",
        "/api/tenants/{tenant}/mes/external/orders",
        "/api/tenants/{tenant}/mes/external/outbox",
        "/api/tenants/{tenant}/mes/external/outbox/{event_id}/ack",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing MES route '{path}'"
        );
    }

    let op_user = app
        .auth()
        .register_user("op@mes.example", "Maya Machinist", "MachPass!2026")
        .unwrap();
    let qa_user = app
        .auth()
        .register_user("qa@mes.example", "Quinn Quality", "QualPass!2026")
        .unwrap();
    let aud_user = app
        .auth()
        .register_user("aud@mes.example", "Avery Auditor", "AudPass!2026")
        .unwrap();

    let cookie = |email: &str, pw: &str| {
        let s = app.auth().authenticate_password(email, pw).unwrap();
        format!("{SESSION_COOKIE_NAME}={}", s.raw_token)
    };

    // Provision tenant + master data (plant, 2 work centers, items, 2-op routing with send-ahead, QA plan, WO).
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "mes-shop",
                "legal_name": "Northstar Precision Mfg",
                "company_code": "NP01",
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
            "mes-shop",
            vec![Role::ShopFloorOperator, Role::Planner],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &qa_user.user_id,
            "mes-shop",
            vec![Role::QualityInspector],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &aud_user.user_id,
            "mes-shop",
            vec![Role::Auditor],
            vec![],
            vec![],
        )
        .unwrap();

    let op_cookie = cookie("op@mes.example", "MachPass!2026");
    let qa_cookie = cookie("qa@mes.example", "QualPass!2026");
    let aud_cookie = cookie("aud@mes.example", "AudPass!2026");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/master/plants",
            Some(&owner_auth),
            None,
            Some(json!({
                "plant_id": "P100",
                "company": "NP01",
                "name": "Main Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    for (wc_id, name) in [("WC-MILL-1", "Haas VF-4"), ("WC-ASSY-1", "Final Bench")] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mes-shop/master/work-centers",
                Some(&owner_auth),
                None,
                Some(json!({
                    "id": wc_id,
                    "company": "NP01",
                    "plant_id": "P100",
                    "code": wc_id,
                    "name": name,
                    "daily_capacity_minutes": 480,
                    "shifts_per_day": 1,
                    "labor_rate_per_hr": "60.00",
                    "machine_overhead_rate_per_hr": "40.00"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    for (id, name, kind, cost) in [
        ("SPINDLE-500", "Precision Spindle", "manufactured", "200.000000"),
        ("BRG-6204", "Ceramic Bearing", "purchased", "25.000000"),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mes-shop/master/items",
                Some(&owner_auth),
                None,
                Some(json!({
                    "id": id,
                    "company": "NP01",
                    "sku": id,
                    "name": name,
                    "kind": kind,
                    "base_unit": "ea",
                    "revision": "A",
                    "standard_unit_cost_6dp": cost,
                    "default_sell_price": "450.00"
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
            "/api/tenants/mes-shop/quality/plans",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "NP01",
                "plant": "P100",
                "plan_id": "PLAN-BORE-10",
                "part_id": "SPINDLE-500",
                "revision": "A",
                "stage": "in_process",
                "title": "Bore Check",
                "characteristics": [{
                    "id": "BORE-ID",
                    "label": "Bearing Bore",
                    "nominal_mm": "47",
                    "tol_plus_mm": "0.05",
                    "tol_minus_mm": "0.05",
                    "unit": "mm",
                    "critical": true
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
            "/api/tenants/mes-shop/master/routings",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "RTG-SPINDLE-A",
                "company": "NP01",
                "plant_id": "P100",
                "item_id": "SPINDLE-500",
                "revision": "A",
                "ops": [
                    {
                        "op_seq": 10,
                        "name": "CNC Bore",
                        "work_center_id": "WC-MILL-1",
                        "setup_minutes": "20",
                        "run_minutes_per_unit": "10",
                        "min_send_ahead": "4",
                        "auto_release_on_confirm": false,
                        "inspection_plan_id": "PLAN-BORE-10"
                    },
                    {
                        "op_seq": 20,
                        "name": "Final Assembly",
                        "work_center_id": "WC-ASSY-1",
                        "setup_minutes": "10",
                        "run_minutes_per_unit": "15",
                        "auto_release_on_confirm": false
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/master/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-HTTP-1",
                "company": "NP01",
                "plant_id": "P100",
                "item_id": "SPINDLE-500",
                "revision": "A",
                "routing_id": "RTG-SPINDLE-A",
                "qty_ordered": "10",
                "status": "released",
                "start_date": "2026-06-01",
                "due_date": "2026-06-10",
                "components": [{
                    "part_id": "BRG-6204",
                    "description": "Ceramic Bearing",
                    "qty_required": "10",
                    "unit": "ea"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // 1. RBAC: auditor cannot create stations; operator can.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/stations",
            None,
            Some(&aud_cookie),
            Some(json!({
                "company": "NP01",
                "plant": "P100",
                "station_id": "ST-DENY",
                "work_center_id": "WC-MILL-1",
                "display_name": "Denied"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    for (st_id, wc_id, label) in [
        ("ST-MILL-1", "WC-MILL-1", "Mill Kiosk 1"),
        ("ST-ASSY-1", "WC-ASSY-1", "Assembly Bench 1"),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mes-shop/mes/stations",
                None,
                Some(&op_cookie),
                Some(json!({
                    "company": "NP01",
                    "plant": "P100",
                    "station_id": st_id,
                    "work_center_id": wc_id,
                    "display_name": label,
                    "touch_kiosk_mode": true
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
        assert_matches_openapi(
            &spec,
            "/api/tenants/{tenant}/mes/stations",
            Method::POST,
            StatusCode::CREATED,
            &r,
        );
    }

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/stations/ST-MILL-1/session",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "action": "login",
                "timestamp": "2026-06-01T08:00:00Z"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mes/stations/{station_id}/session",
        Method::POST,
        StatusCode::OK,
        &r,
    );

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/stations/ST-MILL-1/dispatch",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "routing_step_seq": 10,
                "priority": "urgent"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/mes/stations/{station_id}/dispatch",
        Method::POST,
        StatusCode::CREATED,
        &r,
    );

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/stations?company=NP01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["data"]["stations"].as_array().unwrap().len(), 2);

    // 2. Clock Op 10: start setup -> complete setup -> start run -> breakdown pause -> resume -> complete (5 good, 1 scrap).
    for body in [
        json!({
            "company": "NP01",
            "plant": "P100",
            "action": "start_setup",
            "station_id": "ST-MILL-1",
            "work_order_id": "WO-HTTP-1",
            "routing_step_seq": 10,
            "started_at": "2026-06-01T08:00:00Z"
        }),
        json!({
            "company": "NP01",
            "plant": "P100",
            "action": "complete_setup",
            "work_order_id": "WO-HTTP-1",
            "routing_step_seq": 10,
            "completed_at": "2026-06-01T08:20:00Z"
        }),
        json!({
            "company": "NP01",
            "plant": "P100",
            "action": "start_run",
            "station_id": "ST-MILL-1",
            "work_order_id": "WO-HTTP-1",
            "routing_step_seq": 10,
            "started_at": "2026-06-01T08:20:00Z"
        }),
        json!({
            "company": "NP01",
            "plant": "P100",
            "action": "pause",
            "work_order_id": "WO-HTTP-1",
            "routing_step_seq": 10,
            "paused_at": "2026-06-01T08:50:00Z",
            "reason": "Coolant pump fault",
            "category": "equipment_breakdown",
            "report_breakdown": true
        }),
        json!({
            "company": "NP01",
            "plant": "P100",
            "action": "resume",
            "work_order_id": "WO-HTTP-1",
            "routing_step_seq": 10,
            "resumed_at": "2026-06-01T09:10:00Z"
        }),
        json!({
            "company": "NP01",
            "plant": "P100",
            "action": "complete_operation",
            "work_order_id": "WO-HTTP-1",
            "routing_step_seq": 10,
            "completed_at": "2026-06-01T10:00:00Z",
            "good_qty": "5",
            "scrap_qty": "1",
            "scrap_category": "dimensional_oot",
            "scrap_reason": "Bore taper"
        }),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mes-shop/mes/clock",
                None,
                Some(&op_cookie),
                Some(body),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    // Breakdown bridge created a PM outage automatically.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/maintenance/breakdowns?company=NP01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["data"]["breakdowns"].as_array().unwrap().len(), 1);

    // 3. Failing QA measure locks gate and blocks transfer; operator cannot unlock; QA MRB + unlock clears transfer.
    let (st, _, qa_fail) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/qa/measure",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "station_id": "ST-MILL-1",
                "work_order_id": "WO-HTTP-1",
                "routing_step_seq": 10,
                "next_step_seq": 20,
                "plan_id": "PLAN-BORE-10",
                "measured_at": "2026-06-01T10:05:00Z",
                "affected_qty": "1",
                "measurements": [{
                    "characteristic_id": "BORE-ID",
                    "sample_no": 1,
                    "measured": { "value": "47.25", "unit": "mm" },
                    "gauge_id": "BG-01"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{qa_fail}");
    let ncr_id = qa_fail["data"]["ncr"]["id"].as_str().unwrap().to_string();

    let (st, _, gates) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/gates?company=NP01&blocked_only=true",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gates}");
    assert_eq!(gates["data"]["gates"].as_array().unwrap().len(), 1);

    let (st, _, blocked_tr) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/transfers",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "from_seq": 10,
                "to_seq": 20,
                "qty": "4"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{blocked_tr}");
    assert!(
        blocked_tr["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("quality inspection"),
        "{blocked_tr}"
    );

    // Operator is forbidden from unlocking QA gates.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/qa/unlock",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "routing_step_seq": 10,
                "ncr_id": ncr_id
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Quality engineer dispositions NCR and unlocks gate -> transfer 4 units -> start concurrent Op 20.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/mes-shop/quality/ncrs/{ncr_id}/disposition"),
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "NP01",
                "disposition": "use_as_is",
                "rationale": "Within bearing press allowance",
                "concession_approver": "chief-eng",
                "decided_at": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/qa/unlock",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "routing_step_seq": 10,
                "ncr_id": ncr_id,
                "unlocked_at": "2026-06-01T10:15:00Z"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    let (st, _, tr) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/transfers",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "from_seq": 10,
                "to_seq": 20,
                "qty": "4",
                "transferred_at": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{tr}");
    assert_eq!(tr["data"]["released_to_next_qty"], "4");

    // Verify enriched work-order operations snapshot & executions list.
    let (st, _, wos) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/ops/work-orders?company=NP01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wos}");
    let wo_ops = wos["data"]["work_orders"][0]["operations"].as_array().unwrap();
    assert_eq!(wo_ops.len(), 2);
    assert_eq!(wo_ops[0]["confirmed_good_qty"], "5");
    assert_eq!(wo_ops[0]["released_to_next_qty"], "4");
    assert_eq!(wo_ops[1]["input_available_qty"], "4");

    let (st, _, execs) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/executions?company=NP01&work_order_id=WO-HTTP-1",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{execs}");
    assert_eq!(execs["data"]["executions"][0]["execution_id"], "WO-HTTP-1:10");
    assert_eq!(execs["data"]["executions"][0]["released_to_next_qty"], "4");

    // 4. Genealogy bind + freeze + list.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/genealogy/bind",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "parent_serial": "SN-HTTP-001",
                "component_part": "BRG-6204",
                "child_lot_or_serial": { "kind": "lot_and_serial", "lot_id": "LOT-B1", "serial_no": "BRG-SN-01" },
                "qty": "1",
                "solid_name": "front_bearing",
                "station_id": "ST-ASSY-1",
                "routing_step_seq": 20,
                "is_wear_part": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/genealogy/freeze",
            None,
            Some(&op_cookie),
            Some(json!({
                "company": "NP01",
                "work_order_id": "WO-HTTP-1",
                "parent_serial": "SN-HTTP-001",
                "parent_lot_id": "LOT-SP-1"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, gen_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/genealogy?company=NP01&parent_serial=SN-HTTP-001",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gen_list}");
    assert_eq!(gen_list["data"]["links"].as_array().unwrap().len(), 1);
    assert_eq!(gen_list["data"]["frozen_as_built"].as_array().unwrap().len(), 1);

    // 5. Reasons catalog, idempotent machine events, and OEE report.
    let (st, _, reasons) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/reasons?company=NP01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reasons}");
    assert!(!reasons["data"]["catalog"]["scrap_reasons"].as_array().unwrap().is_empty());

    let me_body = json!({
        "company": "NP01",
        "plant": "P100",
        "event_key": "EDGE-001",
        "work_center_id": "WC-MILL-1",
        "station_id": "ST-MILL-1",
        "state": "alarm",
        "recorded_at": "2026-06-01T11:00:00Z",
        "duration_seconds": 600,
        "alarm_code": "ALM-10"
    });
    let (st, _, me1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/machine-events",
            None,
            Some(&op_cookie),
            Some(me_body.clone()),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{me1}");
    assert_eq!(me1["data"]["idempotent_replay"], false);

    let (st, _, me2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/machine-events",
            None,
            Some(&op_cookie),
            Some(me_body),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{me2}");
    assert_eq!(me2["data"]["idempotent_replay"], true);

    let (st, _, oee) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/oee?company=NP01&work_center_id=WC-MILL-1&from=2026-06-01&to=2026-06-01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{oee}");
    assert_eq!(oee["data"]["report"]["availability_pct"], "61.54");
    assert_eq!(oee["data"]["report"]["oee_pct"], "38.46");

    // 6. External-ERP idempotent order upsert, execution with suppress_local_gl, outbox + ack.
    let ext_body = json!({
        "company": "NP01",
        "plant": "P100",
        "system": "SAP-S4",
        "external_order_id": "AUFNR-77001",
        "suppress_local_gl": true,
        "item_id": "SPINDLE-500",
        "qty_ordered": "5",
        "operations": [{
            "seq": 10,
            "name": "External Op 10",
            "work_center_id": "WC-MILL-1",
            "setup_minutes": "10",
            "run_minutes_per_unit": "8"
        }]
    });
    let (st, _, ext1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/external/orders",
            None,
            Some(&op_cookie),
            Some(ext_body.clone()),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ext1}");
    let ext_wo_id = ext1["data"]["work_order"]["id"].as_str().unwrap().to_string();

    let (st, _, ext2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mes-shop/mes/external/orders",
            None,
            Some(&op_cookie),
            Some(ext_body),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ext2}");
    assert_eq!(ext2["data"]["idempotent_replay"], true);

    for body in [
        json!({
            "company": "NP01",
            "action": "start_run",
            "station_id": "ST-MILL-1",
            "work_order_id": ext_wo_id,
            "routing_step_seq": 10,
            "started_at": "2026-06-02T08:00:00Z"
        }),
        json!({
            "company": "NP01",
            "action": "complete_operation",
            "work_order_id": ext_wo_id,
            "routing_step_seq": 10,
            "completed_at": "2026-06-02T08:40:00Z",
            "good_qty": "3",
            "scrap_qty": "0"
        }),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/mes-shop/mes/clock",
                None,
                Some(&op_cookie),
                Some(body),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    let (st, _, outbox) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/external/outbox?company=NP01&system=SAP-S4&status=pending",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{outbox}");
    let entries = outbox["data"]["events"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let event_id = entries[0]["event_id"].as_str().unwrap();

    let (st, _, ack) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/mes-shop/mes/external/outbox/{event_id}/ack"),
            None,
            Some(&op_cookie),
            Some(json!({ "company": "NP01", "ack": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ack}");
    assert_eq!(ack["data"]["event"]["status"], "acked");

    let (st, _, after_ack) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mes-shop/mes/external/outbox?company=NP01&system=SAP-S4&status=pending",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{after_ack}");
    assert!(after_ack["data"]["events"].as_array().unwrap().is_empty());
}
