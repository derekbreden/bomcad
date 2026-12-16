mod common;

use axum::http::{Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::{CompanyCode, EventFilter, EventStore, PartId, Role};
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb, TenantFileRow};
use bomcad_quality::service::load_quality_artifact_evidence_for_eco;
use serde_json::json;

use common::{assert_matches_openapi, json_req, send_json};

#[tokio::test]
async fn end_to_end_quality_management_planner_governance_and_live_overview() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let data_root = booted.data_root.clone();
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    let eng = app
        .auth()
        .register_user("kelly@qm.example", "Kelly Engineer", "EngPass!2026")
        .unwrap();
    let qa = app
        .auth()
        .register_user("quinn@qm.example", "Quinn QA", "QaPass!2026")
        .unwrap();
    let planner = app
        .auth()
        .register_user("pat@qm.example", "Pat Planner", "PlanPass!2026")
        .unwrap();
    let auditor = app
        .auth()
        .register_user("aud@qm.example", "Audrey Auditor", "AudPass!2026")
        .unwrap();

    let login_cookie = |email: &str, pw: &str| {
        let sess = app.auth().authenticate_password(email, pw).unwrap();
        format!("{SESSION_COOKIE_NAME}={}", sess.raw_token)
    };

    let (st, _, created_t) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "qm-fresh",
                "legal_name": "QM Fresh Corp",
                "company_code": "QM01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_t}");

    app.auth()
        .grant_membership(&eng.user_id, "qm-fresh", vec![Role::Engineer], vec![], vec![])
        .unwrap();
    app.auth()
        .grant_membership(
            &qa.user_id,
            "qm-fresh",
            vec![Role::QualityInspector],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &planner.user_id,
            "qm-fresh",
            vec![Role::Planner],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &auditor.user_id,
            "qm-fresh",
            vec![Role::Auditor],
            vec![],
            vec![],
        )
        .unwrap();

    let eng_cookie = login_cookie("kelly@qm.example", "EngPass!2026");
    let qa_cookie = login_cookie("quinn@qm.example", "QaPass!2026");
    let planner_cookie = login_cookie("pat@qm.example", "PlanPass!2026");
    let aud_cookie = login_cookie("aud@qm.example", "AudPass!2026");

    assert_eq!(created_t["data"]["company"]["id"], "QM01");

    // 1. Seed Plant, Item, SalesOrder, and WorkOrder via Master API.

    let (st, _, r_pl) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/master/plants",
            Some(&owner_auth),
            None,
            Some(json!({
                "plant_id": "QM01-01",
                "company": "QM01",
                "name": "Houston Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_pl}");

    let (st, _, r_item) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/master/items",
            None,
            Some(&eng_cookie),
            Some(json!({
                "id": "VALVE-BODY-10",
                "company": "QM01",
                "sku": "VALVE-BODY-10",
                "name": "Valve Body",
                "kind": "manufactured",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "120.000000",
                "default_sell_price": "240.00",
                "plant_mrp": {
                    "QM01-01": {
                        "mrp_type": "PD",
                        "safety_stock": "5",
                        "lead_time_days": 10
                    }
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_item}");
    let item_ver = r_item["data"]["version"].as_u64().unwrap();

    // 2. Planner item governance: planning params allowed, engineering/valuation blocked.
    let mut planner_ok_payload = r_item["data"]["data"].clone();
    planner_ok_payload["plant_mrp"]["QM01-01"]["safety_stock"] = json!("8");
    let (st, _, r_plan_ok) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/qm-fresh/master/items/VALVE-BODY-10",
            None,
            Some(&planner_cookie),
            Some(json!({
                "expected_version": item_ver,
                "data": planner_ok_payload
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_plan_ok}");
    let item_ver2 = r_plan_ok["data"]["version"].as_u64().unwrap();

    let mut planner_bad_payload = r_plan_ok["data"]["data"].clone();
    planner_bad_payload["standard_unit_cost_6dp"] = json!("999.000000");
    planner_bad_payload["revision"] = json!("B");
    let (st, _, r_plan_bad) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/qm-fresh/master/items/VALVE-BODY-10",
            None,
            Some(&planner_cookie),
            Some(json!({
                "expected_version": item_ver2,
                "data": planner_bad_payload
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r_plan_bad}");

    // 3. Live Overview planning exception count aligns with MRP + resolved triage.
    let (st, _, r_so) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-QM-1",
                "company": "QM01",
                "plant_id": "QM01-01",
                "customer_id": "CUST-QM-1",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-05",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "VALVE-BODY-10",
                    "description": "Valve Body",
                    "qty_ordered": "12",
                    "unit": "ea",
                    "unit_price": "240.00",
                    "requested_date": "2026-06-05"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_so}");

    let (st, _, ov) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/qm-fresh/overview?company=QM01&as_of=2026-06-01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ov}");
    let open_exc = ov["data"]["open_planning_exceptions"].as_u64().unwrap();
    assert!(open_exc >= 1, "expected live MRP exception in overview: {ov}");
    assert_eq!(ov["data"]["md07_exceptions"], json!(open_exc));
    assert_eq!(ov["data"]["mrp"]["open_planning_exceptions"], json!(open_exc));

    let (st, _, r_wo) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/master/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-9001",
                "company": "QM01",
                "plant_id": "QM01-01",
                "item_id": "VALVE-BODY-10",
                "revision": "A",
                "qty_ordered": "5",
                "unit": "ea",
                "start_date": "2026-06-01",
                "due_date": "2026-06-20",
                "status": "released"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_wo}");

    // 4. Gauges CRUD + expired / out_of_service calibration checks.
    let (st, _, r_g1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/gauges",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "gauge_id": "MIC-101",
                "name": "Mitutoyo 0-25mm Micrometer",
                "serial_no": "SN-MIC-101",
                "calibrated_on": "2026-01-01",
                "calibration_due": "2027-01-01",
                "cert_ref": "NIST-2026-101"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_g1}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/gauges",
        Method::POST,
        st,
        &r_g1,
    );

    let (st, _, r_g_exp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/gauges",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "gauge_id": "MIC-OLD",
                "name": "Expired Bore Gauge",
                "serial_no": "SN-OLD-01",
                "calibration_due": "2025-01-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_g_exp}");

    let (st, _, r_g_upd) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/qm-fresh/quality/gauges/MIC-101",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "cert_ref": "NIST-2026-101-R1"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_g_upd}");
    assert_eq!(r_g_upd["data"]["gauge"]["cert_ref"], "NIST-2026-101-R1");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/gauges/{id}",
        Method::PUT,
        st,
        &r_g_upd,
    );

    let (st, _, r_g_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/qm-fresh/quality/gauges?company=QM01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_g_list}");
    assert_eq!(r_g_list["data"]["gauges"].as_array().unwrap().len(), 2);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/gauges",
        Method::GET,
        st,
        &r_g_list,
    );

    // 5. Drawing balloon auto-import on Inspection Plan creation.
    let db = TenantDb::open(
        data_root
            .join("tenants")
            .join("qm-fresh")
            .join("workspace.sqlite"),
    )
    .expect("open tenant db");
    let company = CompanyCode::new("QM01");
    db.insert_tenant_file(&TenantFileRow {
        file_id: "DWG-VALVE-01".to_string(),
        company: company.clone(),
        filename: "VALVE-BODY-10-RevA.pdf".to_string(),
        mime_type: "application/pdf".to_string(),
        sha256: "deadbeef".to_string(),
        size_bytes: 128,
        storage_rel_path: "files/deadbeef".to_string(),
        linked_entity_kind: Some("item".to_string()),
        linked_entity_id: Some("VALVE-BODY-10".to_string()),
        uploaded_by: eng.user_id.clone(),
        created_at: "2026-06-01T00:00:00Z".to_string(),
        doc_number: Some("DWG-01".to_string()),
        revision: Some("A".to_string()),
        pdm_state: "released".to_string(),
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: None,
        eco_id: None,
    })
    .unwrap();
    db.upsert_drawing_balloon(&DrawingBalloonRow {
        id: "BAL-1".to_string(),
        company: company.clone(),
        file_id: "DWG-VALVE-01".to_string(),
        plan_id: None,
        page: 1,
        balloon_no: 1,
        x_pct: 40.0,
        y_pct: 50.0,
        label: "Ø25.00 ±0.05 mm Critical Bore".to_string(),
        characteristic_id: Some("BORE-1".to_string()),
        created_at: "2026-06-01T00:00:00Z".to_string(),
    })
    .unwrap();

    let inspect = |body| json_req(Method::POST, "/api/tenants/qm-fresh/quality/inspections",
        None, Some(&qa_cookie), Some(body));
    let read_inspections = || json_req(Method::GET, "/api/tenants/qm-fresh/quality/inspections?company=QM01",
        None, Some(&qa_cookie), None);
    let certificate = |pdf: &str| json_req(Method::GET,
        &format!("/api/tenants/qm-fresh/ops/work-orders/WO-9001/{pdf}.pdf?company=QM01"),
        None, Some(&qa_cookie), None);
    let (_, _, before) = send_json(&router, read_inspections()).await;
    let sheet = &before["data"]["certificates"]["WO-9001"];
    assert_eq!(sheet["ready"], false);
    assert_eq!(sheet["drawing_plan"]["characteristics"][0]["id"], "BORE-1");
    for measurements in [json!([]), json!([{
        "characteristic_id":"BORE-1", "measured_value":"25.02", "gauge_id":"MIC-101"
    }]), json!([{
        "characteristic_id":"BORE-1", "measured_value":"25.02", "nominal_mm":"25", "tol_plus_mm":"0.05"
    }])] {
        let (status, _, response) = send_json(&router, inspect(json!({
            "company":"QM01", "work_order_id":"WO-9001", "measurements":measurements
        }))).await;
        assert!(status.is_client_error(), "{response}");
    }
    let (st, _, other) = send_json(&router, inspect(json!({
        "company":"QM01", "work_order_id":"WO-9001", "inspected_at":"2026-06-02",
        "measurements":[{"characteristic_id":"BORE-1", "gauge_id":"MIC-101",
            "measured_value":"25.08", "nominal_mm":"25", "tol_plus_mm":"0.1"}]
    }))).await;
    assert_eq!(st, StatusCode::CREATED, "{other}");
    assert_eq!(other["data"]["inspection"]["passed"], true);
    for pdf in ["coc", "cert-packet"] {
        let (st, _, response) = send_json(&router, certificate(pdf)).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
        assert_eq!(response["error"]["code"], "COC_EVIDENCE_MISSING");
        assert!(response["error"]["message"].as_str().unwrap().contains("#1"));
    }

    let limits = &sheet["drawing_plan"]["characteristics"][0]["limits"];
    assert_eq!(limits, &json!({"minimum":"24.95","maximum":"25.05","unit":"mm"}));
    for (reading, passed) in [("25.06", false), ("25.04", true)] {
        let (status, _, result) = send_json(&router, inspect(json!({
            "company":"QM01", "work_order_id":"WO-9001", "inspected_at":"2026-06-02",
            "plan_id":sheet["drawing_plan"]["plan_id"],
            "measurements":[{"characteristic_id":"BORE-1", "gauge_id":"MIC-101", "measured_value":reading}]
        }))).await;
        assert_eq!(status, StatusCode::CREATED, "{result}");
        assert_eq!(result["data"]["inspection"]["passed"], passed);
        let (_, _, status) = send_json(&router, read_inspections()).await;
        let summary = &status["data"]["certificates"]["WO-9001"];
        assert_eq!(summary["ready"], passed, "{summary}");
        assert_eq!(summary["measurement_count"], 2);
    }

    let (st, _, r_plan) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/plans",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "QM01",
                "part_id": "VALVE-BODY-10",
                "revision": "A",
                "stage": "final_fat"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_plan}");
    assert_eq!(r_plan["data"]["imported_balloon_count"], 1);
    let plan_id = r_plan["data"]["plan"]["plan_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/plans",
        Method::POST,
        st,
        &r_plan,
    );

    let (st, _, r_plans) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/qm-fresh/quality/plans?company=QM01&part_id=VALVE-BODY-10",
            None,
            Some(&qa_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_plans}");
    assert_eq!(r_plans["data"]["plans"].as_array().unwrap().len(), 3);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/plans",
        Method::GET,
        st,
        &r_plans,
    );

    // 6. Inspections: expired gauge blocked (422), calibrated gauge passes (201).
    let (st, _, r_insp_bad) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/inspections",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "plan_id": plan_id,
                "work_order_id": "WO-9001",
                "inspected_at": "2026-06-02",
                "measurements": [{
                    "characteristic_id": "BORE-1",
                    "gauge_id": "MIC-OLD",
                    "measured_value": "25.01"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{r_insp_bad}");
    assert_eq!(r_insp_bad["error"]["code"], "GAUGE_CALIBRATION_EXPIRED");

    let (st, _, r_insp_ok) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/inspections",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "plan_id": plan_id,
                "work_order_id": "WO-9001",
                "inspected_at": "2026-06-02",
                "measurements": [{
                    "characteristic_id": "BORE-1",
                    "gauge_id": "MIC-101",
                    "measured_value": "25.02"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_insp_ok}");
    assert_eq!(r_insp_ok["data"]["inspection"]["passed"], true);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/inspections",
        Method::POST,
        st,
        &r_insp_ok,
    );

    let (st, _, r_insp_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/qm-fresh/quality/inspections?company=QM01&work_order_id=WO-9001",
            None,
            Some(&qa_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_insp_list}");
    assert_eq!(
        r_insp_list["data"]["inspections"].as_array().unwrap().len(),
        4
    );
    assert_eq!(r_insp_list["data"]["certificates"]["WO-9001"]["ready"], true);
    for pdf in ["coc", "cert-packet"] {
        let (st, _, data) = common::send(&router, certificate(pdf)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&data));
        assert!(data.starts_with(b"%PDF-"));
    }
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/inspections",
        Method::GET,
        st,
        &r_insp_list,
    );

    // 7. NCR open (places WO-9001 on hold + resolves human display name), MRB disposition, spawn ECO.
    let (st, _, r_ncr) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/ncrs",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "part_id": "VALVE-BODY-10",
                "work_order_id": "WO-9001",
                "severity": "major",
                "description": "Bore oversize by 0.04 mm"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_ncr}");
    assert_eq!(r_ncr["data"]["ncr"]["opened_by_name"], "Quinn QA");
    assert_eq!(r_ncr["data"]["work_order_quality_hold_placed"], true);
    let (_, _, held) = send_json(&router, read_inspections()).await;
    assert_eq!(held["data"]["certificates"]["WO-9001"]["ready"], false);
    for pdf in ["coc", "cert-packet"] {
        let (st, _, response) = send_json(&router, certificate(pdf)).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
        assert_eq!(response["error"]["code"], "COC_QUALITY_HOLD");
    }
    let ncr_id = r_ncr["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/ncrs",
        Method::POST,
        st,
        &r_ncr,
    );

    let (st, _, r_disp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/ncrs/{ncr_id}/disposition"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "QM01",
                "disposition": "rework",
                "rationale": "Re-ream bore with new fixture"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_disp}");
    assert_eq!(r_disp["data"]["work_order_hold_released"], true);
    assert_eq!(r_disp["data"]["restored_work_order_status"], "released");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/ncrs/{id}/disposition",
        Method::POST,
        st,
        &r_disp,
    );

    let (st, _, r_ncr_eco) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/ncrs/{ncr_id}/spawn-eco"),
            None,
            Some(&eng_cookie),
            Some(json!({ "company": "QM01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_ncr_eco}");
    let ncr_eco_id = r_ncr_eco["data"]["eco_id"].as_str().unwrap().to_string();
    assert_eq!(r_ncr_eco["data"]["workflow_version"], 1);
    assert_eq!(r_ncr_eco["data"]["ncr"]["linked_eco_id"], ncr_eco_id);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/ncrs/{id}/spawn-eco",
        Method::POST,
        st,
        &r_ncr_eco,
    );

    let snap_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".to_string()),
            aggregate_id: Some(ncr_eco_id.clone()),
            event_type: Some("eco.workflow_snapshot_captured".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(snap_events.len(), 1);
    assert_eq!(snap_events[0].payload["workflow_id"], "WF-CAPA-FIX");

    let (st, _, r_ncrs) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/qm-fresh/quality/ncrs?company=QM01&work_order_id=WO-9001",
            None,
            Some(&qa_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_ncrs}");
    assert_eq!(r_ncrs["data"]["ncrs"][0]["opened_by_name"], "Quinn QA");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/ncrs",
        Method::GET,
        st,
        &r_ncrs,
    );

    // 8. CAPA open, complete action, 8D PATCH + PUT, spawn ECO, ECO-gated verify-close & /close.
    let (st, _, r_capa) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/qm-fresh/quality/capas",
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "QM01",
                "ncr_id": ncr_id,
                "root_cause": "Worn boring bar insert",
                "corrective_actions": [
                    {
                        "action_id": "CA-1",
                        "description": "Replace boring bar insert and inspect lot",
                        "action_type": "corrective"
                    },
                    {
                        "action_id": "PA-1",
                        "description": "Add tool-life alarm at 500 cycles",
                        "action_type": "preventive"
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_capa}");
    assert_eq!(r_capa["data"]["capa"]["opened_by_name"], "Kelly Engineer");
    let capa_id = r_capa["data"]["capa"]["capa_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/capas",
        Method::POST,
        st,
        &r_capa,
    );

    let (st, _, r_act1) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/actions/CA-1/complete"),
            None,
            Some(&eng_cookie),
            Some(json!({ "company": "QM01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_act1}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/capas/{id}/actions/{action_id}/complete",
        Method::POST,
        st,
        &r_act1,
    );

    let (st, _, r_act2) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/actions/PA-1/complete"),
            None,
            Some(&eng_cookie),
            Some(json!({ "company": "QM01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_act2}");

    let (st, _, r_8d_patch) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/8d"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "QM01",
                "d1_team": "Kelly, Quinn",
                "d4_root_cause_method": "5-Why"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_8d_patch}");
    assert_eq!(
        r_8d_patch["data"]["capa"]["disciplines_8d"]["d1_team"],
        "Kelly, Quinn"
    );
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/capas/{id}/8d",
        Method::PATCH,
        st,
        &r_8d_patch,
    );

    let (st, _, r_8d_merge) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/8d"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "QM01",
                "d7_preventive_measures": "SPC control chart on bore"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_8d_merge}");
    assert_eq!(
        r_8d_merge["data"]["capa"]["disciplines_8d"]["d7_preventive_measures"],
        "SPC control chart on bore"
    );
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/capas/{id}/8d",
        Method::PATCH,
        st,
        &r_8d_merge,
    );

    let (st, _, duplicate) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/spawn-eco"),
            None,
            Some(&eng_cookie),
            Some(json!({ "company": "QM01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{duplicate}");
    let path = format!("/api/tenants/qm-fresh/ecm/ecos/{ncr_eco_id}/link-quality");
    let link = |cookie: &str, body| json_req(Method::POST, &path, None, Some(cookie), Some(body));
    let body = json!({ "company": "QM01", "capa_id": capa_id });
    let (st, _, _) = send_json(&router, link(&aud_cookie, body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = send_json(&router, link(&qa_cookie, json!({
        "company": "QM01", "capa_id": "CAPA-MISSING"
    }))).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, linked) = send_json(&router, link(&qa_cookie, body)).await;
    assert_eq!(st, StatusCode::OK, "{linked}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ecm/ecos/{id}/link-quality",
        Method::POST,
        st,
        &linked,
    );
    let capa_eco_id = ncr_eco_id;
    let detail = db.get_eco(&capa_eco_id).unwrap().unwrap();
    let eco: serde_json::Value = serde_json::from_str(&detail.payload_json).unwrap();
    assert_eq!(eco["source_ncr_id"], ncr_id);
    assert_eq!(eco["source_capa_id"], capa_id);

    let (st, _, blocked) = send_json(
        &router,
        json_req(Method::POST, "/api/tenants/qm-fresh/quality/capas", None, Some(&eng_cookie),
            Some(json!({ "company": "QM01", "plant": "QM01-01", "capa_id": "CAPA-CONFLICT",
                "root_cause": "Worn insert", "corrective_action": "Replace insert", "linked_eco_id": capa_eco_id
            }))),
    ).await;
    assert_eq!(st, StatusCode::CONFLICT, "{blocked}");
    assert!(db.query(&EventFilter {
        aggregate_type: Some("capa".into()), aggregate_id: Some("CAPA-CONFLICT".into()),
        ..Default::default()
    }).unwrap().is_empty());

    let ev = load_quality_artifact_evidence_for_eco(
        &db,
        &company,
        &capa_eco_id,
        &PartId::new("VALVE-BODY-10"),
        Some(&ncr_id),
        Some(&capa_id),
    )
    .unwrap();
    assert!(ev.has_linked_ncr);
    assert!(ev.has_linked_capa);
    assert!(ev.has_inspection_plan);

    // Engineer is blocked from CAPA verify-close (403); QA is blocked while linked ECO is Draft (409).
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/verify-close"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "company": "QM01",
                "method": "3-lot audit",
                "notes": "Zero defects"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, r_vc_409) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/verify-close"),
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "method": "3-lot audit",
                "notes": "Zero defects"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{r_vc_409}");
    assert_eq!(r_vc_409["error"]["code"], "CAPA_LINKED_ECO_NOT_IMPLEMENTED");

    // Mark the spawned ECO implemented in TenantDb and close the CAPA via QA Inspector.
    let mut eco_row = db.get_eco(&capa_eco_id).unwrap().unwrap();
    eco_row.status = "implemented".to_string();
    db.upsert_eco(&eco_row).unwrap();

    let (st, _, r_vc_ok) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/verify-close"),
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "QM01",
                "method": "3-lot audit",
                "notes": "Zero defects across 3 lots"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_vc_ok}");
    assert_eq!(r_vc_ok["data"]["capa"]["status"], "closed");
    assert_eq!(r_vc_ok["data"]["capa"]["verification"]["verified_by"], "Quinn QA");
    assert_eq!(r_vc_ok["data"]["closed_ncrs"], json!([ncr_id]));
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/capas/{id}/verify-close",
        Method::POST,
        st,
        &r_vc_ok,
    );

    // Exercise GET /quality/capas and POST /verify-close validation error (400).
    let (st, _, r_capas) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/qm-fresh/quality/capas?company=QM01&ncr_id={ncr_id}"),
            None,
            Some(&qa_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_capas}");
    assert_eq!(r_capas["data"]["capas"].as_array().unwrap().len(), 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/quality/capas",
        Method::GET,
        st,
        &r_capas,
    );

    let (st, _, r_close_400) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/qm-fresh/quality/capas/{capa_id}/verify-close"),
            None,
            Some(&qa_cookie),
            Some(json!({ "company": "QM01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{r_close_400}");
    assert_eq!(r_close_400["error"]["code"], "CAPA_VERIFICATION_REQUIRED");
}
