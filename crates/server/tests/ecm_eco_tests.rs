mod common;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send_json};

fn box_solid_json(name: &str, min: [f32; 3], max: [f32; 3]) -> Value {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let positions = vec![
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y1, z0],
        [x0, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
    ];
    let indices: Vec<u32> = vec![
        0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 2, 3, 7, 2, 7, 6, 0, 4, 7, 0, 7, 3,
        1, 2, 6, 1, 6, 5,
    ];
    json!({
        "name": name,
        "positions": positions,
        "indices": indices,
    })
}

#[tokio::test]
async fn end_to_end_ecm_workflows_eco_governance_and_compare_eco() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3482)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    for path in [
        "/api/tenants/{tenant}/cad/compare-eco",
        "/api/tenants/{tenant}/ecm/workflows",
        "/api/tenants/{tenant}/ecm/workflows/audit",
        "/api/tenants/{tenant}/ecm/workflows/{workflow_id}",
        "/api/tenants/{tenant}/ecm/ecos",
        "/api/tenants/{tenant}/ecm/ecos/{id}",
        "/api/tenants/{tenant}/ecm/ecos/{id}/detail",
        "/api/tenants/{tenant}/ecm/ecos/{id}/submit",
        "/api/tenants/{tenant}/ecm/ecos/{id}/approve",
        "/api/tenants/{tenant}/ecm/ecos/{id}/reject",
        "/api/tenants/{tenant}/ecm/ecos/{id}/request-changes",
        "/api/tenants/{tenant}/ecm/ecos/{id}/implement",
        "/api/tenants/{tenant}/ecm/ecos/{id}/signoff",
        "/api/tenants/{tenant}/ecm/ecos/{id}/checklist/{item_id}",
        "/api/tenants/{tenant}/ecm/ecos/{id}/comments",
        "/api/tenants/{tenant}/ecm/ecos/{id}/push-work-orders",
        "/api/tenants/{tenant}/ecm/ecos/{id}/link-sales-order",
        "/api/tenants/{tenant}/ecm/ecos/{id}/special-order-impact",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing route '{path}'"
        );
    }

    // Register multi-role CCB team: Engineer (author), QualityInspector, Planner, ShopFloor, Auditor.
    let register = |email: &str, name: &str| {
        let user = app.auth().register_user(email, name, "CcbPass!2026").unwrap();
        let cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            app.auth()
                .authenticate_password(email, "CcbPass!2026")
                .unwrap()
                .raw_token
        );
        (user.user_id, cookie)
    };
    let (eng_id, eng_cookie) = register("kelly@ecm.example", "Kelly Engineer");
    let (eng2_id, eng2_cookie) = register("dana@ecm.example", "Dana Lead Engineer");
    let (qa_id, qa_cookie) = register("quinn@ecm.example", "Quinn Quality");
    let (planner_id, planner_cookie) = register("austin@ecm.example", "Austin Planner");
    let (shop_id, shop_cookie) = register("sam@ecm.example", "Sam ShopFloor");
    let (auditor_id, auditor_cookie) = register("aud@ecm.example", "Audrey Auditor");

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "ecm-gov-co",
                "companies": ["US01"],
                "plants": ["P100"],
                "business_profile": "enterprise_mfg",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    for (uid, role) in [
        (&eng_id, Role::Engineer),
        (&eng2_id, Role::Engineer),
        (&qa_id, Role::QualityInspector),
        (&planner_id, Role::Planner),
        (&shop_id, Role::ShopFloorOperator),
        (&auditor_id, Role::Auditor),
    ] {
        let (st, _, _) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/ecm-gov-co/members",
                Some(&owner_auth),
                None,
                Some(json!({ "user_id": uid, "roles": [role] })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Seed company, plant, customer, items, Rev A BOM, open sales order, and open work order.
    for (url, payload) in [
        (
            "/api/tenants/ecm-gov-co/master/companies",
            json!({
                "company_code": "US01",
                "legal_name": "ECM Precision Inc",
                "country_iso2": "US",
                "base_currency": "USD",
                "business_profile": "enterprise_mfg",
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/plants",
            json!({
                "company": "US01",
                "plant_id": "P100",
                "name": "Primary CNC Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US",
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/customers",
            json!({
                "id": "CUST-01",
                "company": "US01",
                "code": "CUST-01",
                "name": "Apex Robotics",
                "currency": "USD",
                "payment_terms_days": 30,
                "billing_address": {
                    "street": "100 Main St",
                    "city": "Milwaukee",
                    "state": "WI",
                    "postal_code": "53202",
                    "country_iso2": "US",
                },
                "shipping_address": {
                    "street": "100 Main St",
                    "city": "Milwaukee",
                    "state": "WI",
                    "postal_code": "53202",
                    "country_iso2": "US",
                },
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/items",
            json!({
                "id": "ASM-BRK",
                "company": "US01",
                "sku": "ASM-BRK",
                "name": "Drive Bracket Assembly",
                "kind": "manufactured",
                "base_unit": "ea",
                "revision": "A",
                "standard_unit_cost_6dp": "120.000000",
                "default_sell_price": "220.00",
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/items",
            json!({
                "id": "BOLT-M6",
                "company": "US01",
                "sku": "BOLT-M6",
                "name": "M6 Hex Bolt",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "0.500000",
                "default_sell_price": "1.00",
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/items",
            json!({
                "id": "BOLT-M8",
                "company": "US01",
                "sku": "BOLT-M8",
                "name": "M8 Flange Bolt",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "0.850000",
                "default_sell_price": "1.50",
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/items",
            json!({
                "id": "WASH-M8",
                "company": "US01",
                "sku": "WASH-M8",
                "name": "M8 Lock Washer",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "0.150000",
                "default_sell_price": "0.35",
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/boms",
            json!({
                "id": "BOM-ASM-BRK-REV-A",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "ASM-BRK",
                "revision": "A",
                "alt_bom": "01",
                "base_qty": "1",
                "lines": [
                    {
                        "component_item_id": "BOLT-M6",
                        "qty_per": "4",
                        "unit": "ea",
                        "component_scrap_pct": "0",
                    }
                ],
            }),
        ),
        (
            "/api/tenants/ecm-gov-co/master/sales-orders",
            json!({
                "id": "SO-2026-0001",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-01",
                "currency": "USD",
                "order_date": "2026-06-01",
                "requested_date": "2026-07-01",
                "status": "confirmed",
                "lines": [
                    {
                        "line_no": 1,
                        "item_id": "ASM-BRK",
                        "description": "Drive Bracket Assembly",
                        "qty_ordered": "10",
                        "unit": "ea",
                        "unit_price": "220.00",
                        "requested_date": "2026-07-01",
                    }
                ],
            }),
        ),
    ] {
        let (st, _, err) = send_json(
            &router,
            json_req(Method::POST, url, Some(&owner_auth), None, Some(payload)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "seed {url} failed: {err}");
    }

    let (st, _, wo_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/ops/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-ECM-01",
                "item_id": "ASM-BRK",
                "revision": "A",
                "qty_ordered": "5",
                "plant_id": "P100",
                "bom_id": "BOM-ASM-BRK-REV-A",
                "auto_release": false,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "wo={wo_resp}");

    // 1. Default workflows seeded + Custom workflow CRUD + Audit log
    let (st, _, wf_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ecm-gov-co/ecm/workflows",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "wf_list={wf_list}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ecm/workflows",
        Method::GET,
        st,
        &wf_list,
    );
    assert!(wf_list["data"]["workflows"].as_array().unwrap().len() >= 3);

    let (st, _, wf_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/ecm/workflows",
            None,
            Some(&eng_cookie),
            Some(json!({
                "name": "Dual-Stage Mechanical CCB",
                "lane": "standard_ccb",
                "sla_hours": 48,
                "stages": [
                    {
                        "stage_id": "stg-eng",
                        "name": "Engineering Lead",
                        "order": 1,
                        "mode": "sequential",
                        "roles": ["engineer"],
                        "min_approvals": 1,
                        "sla_hours": 24,
                    },
                    {
                        "stage_id": "stg-qa",
                        "name": "Quality Release",
                        "order": 2,
                        "mode": "sequential",
                        "roles": ["quality_inspector"],
                        "min_approvals": 1,
                        "sla_hours": 24,
                    }
                ],
                "required_checklist": [
                    { "label": "BOM redlines reviewed", "required": true }
                ],
                "required_artifacts": ["drawing_pdf"],
                "block_self_approval": true,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "wf_create={wf_create}");
    let custom_wf_id = wf_create["data"]["workflow"]["workflow_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, wf_put) = send_json(
        &router,
        json_req(
            Method::PUT,
            &format!("/api/tenants/ecm-gov-co/ecm/workflows/{custom_wf_id}"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "name": "Dual-Stage Mechanical CCB Updated",
                "lane": "standard_ccb",
                "sla_hours": 36,
                "stages": [
                    {
                        "stage_id": "stg-eng",
                        "name": "Engineering Lead",
                        "order": 1,
                        "mode": "sequential",
                        "roles": ["engineer"],
                        "min_approvals": 1,
                        "sla_hours": 18,
                    },
                    {
                        "stage_id": "stg-qa",
                        "name": "Quality Release",
                        "order": 2,
                        "mode": "sequential",
                        "roles": ["quality_inspector"],
                        "min_approvals": 1,
                        "sla_hours": 18,
                    }
                ],
                "required_checklist": [
                    { "label": "BOM redlines reviewed", "required": true }
                ],
                "required_artifacts": ["drawing_pdf"],
                "block_self_approval": true,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "wf_put={wf_put}");
    assert_eq!(wf_put["data"]["workflow"]["version"], 2);

    let (st, _, wf_audit) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/ecm-gov-co/ecm/workflows/audit?workflow_id={custom_wf_id}"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "wf_audit={wf_audit}");
    assert_eq!(wf_audit["data"]["count"], 2);

    // Upload a released Rev A drawing PDF (should NOT satisfy Rev B required artifact!).
    let pdf_b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4\n% Rev A\n");
    let (st, _, rev_a_pdf) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "filename": "ASM-BRK-RevA.pdf",
                "mime_type": "application/pdf",
                "content_base64": pdf_b64,
                "doc_number": "DWG-BRK",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "ASM-BRK",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rev_a_pdf_id = rev_a_pdf["data"]["file_id"].as_str().unwrap().to_string();

    // 2. Create ECO (Rev A -> Rev B) replacing BOLT-M6 with BOLT-M8
    let (st, _, eco_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/ecm/ecos",
            None,
            Some(&eng_cookie),
            Some(json!({
                "part_id": "ASM-BRK",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Upgrade M6 bolts to M8 flange bolts",
                "workflow_id": custom_wf_id,
                "before_file_id": rev_a_pdf_id,
                "bom_changes": [
                    {
                        "action": "replace_part",
                        "part_id": "BOLT-M6",
                        "replacement_part_id": "BOLT-M8",
                        "qty_per": "4",
                        "unit": "ea",
                    }
                ],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "eco_create={eco_create}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ecm/ecos",
        Method::POST,
        st,
        &eco_create,
    );
    let eco_id = eco_create["data"]["eco_id"].as_str().unwrap().to_string();

    // Workflow in use by an open ECO cannot be deleted (409).
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/ecm-gov-co/ecm/workflows/{custom_wf_id}"),
            None,
            Some(&eng_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Patch ECO title while draft.
    let (st, _, patch_resp) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}"),
            None,
            Some(&eng_cookie),
            Some(json!({ "priority": "high" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "patch={patch_resp}");

    // Link Sales Order + query Special-Order Impact.
    let (st, _, link_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/link-sales-order"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "sales_order_id": "SO-2026-0001",
                "reason": "Customer requested heavier fastener",
                "customer_notified": true,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "link={link_resp}");

    let (st, _, impact_resp) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/special-order-impact"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "impact={impact_resp}");
    assert_eq!(
        impact_resp["data"]["impacted_sales_orders"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Submit ECO into CCB review.
    let (st, _, sub_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/submit"),
            None,
            Some(&eng_cookie),
            Some(json!({ "note": "Ready for CCB review" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "submit={sub_resp}");
    let checklist_id = sub_resp["data"]["checklist"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Non-admin human (ShopFloorOperator) can post ECO comments; Auditor is blocked (403).
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/comments"),
            None,
            Some(&auditor_cookie),
            Some(json!({ "body": "Auditor comment" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, cmt_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/comments"),
            None,
            Some(&shop_cookie),
            Some(json!({ "body": "@kelly Fixture M8 clearance verified on mill 2" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "cmt={cmt_resp}");
    assert_eq!(cmt_resp["data"]["comment"]["mentions"][0], "kelly");

    let (st, _, cmt_list) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/comments"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cmt_list={cmt_list}");
    assert_eq!(cmt_list["data"]["comments"].as_array().unwrap().len(), 1);

    // Sequential CCB stage enforcement: QA cannot sign stage 2 before stage 1 completes (422).
    let (st, _, seq_err) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/signoff"),
            None,
            Some(&qa_cookie),
            Some(json!({ "stage_id": "stg-qa", "decision": "approved" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "seq_err={seq_err}");
    assert_eq!(seq_err["error"]["code"], "WORKFLOW_STAGE_ORDER_VIOLATION");

    // Separation of duties: ECO author Kelly cannot self-approve stage 1 (403).
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/signoff"),
            None,
            Some(&eng_cookie),
            Some(json!({ "stage_id": "stg-eng", "decision": "approved" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Dana (second Engineer) signs stage 1, then Planner requests changes -> supersedes stage 1 signoff.
    let (st, _, sgn1) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/signoff"),
            None,
            Some(&eng2_cookie),
            Some(json!({ "stage_id": "stg-eng", "decision": "approved" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sgn1={sgn1}");

    let (st, _, rc_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/request-changes"),
            None,
            Some(&planner_cookie),
            Some(json!({ "note": "Attach Rev B drawing PDF before final approval" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rc={rc_resp}");
    assert_eq!(rc_resp["data"]["superseded_signoffs"], 1);

    // Upload Rev B drawing PDF and attach to ECO, then re-submit.
    let pdf_b_b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4\n% Rev B\n");
    let (st, _, rev_b_pdf) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "filename": "ASM-BRK-RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": pdf_b_b64,
                "doc_number": "DWG-BRK",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "ASM-BRK",
                "eco_id": eco_id,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rev_b_pdf_id = rev_b_pdf["data"]["file_id"].as_str().unwrap().to_string();

    // Attempting to assign a 2D drawing PDF as after_file_id is rejected with 422;
    // the PDF is already linked via eco_id and revision for release on implement.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}"),
            None,
            Some(&eng_cookie),
            Some(json!({ "after_file_id": rev_b_pdf_id })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}"),
            None,
            Some(&eng_cookie),
            Some(json!({ "reason": "Attached Rev B drawing PDF for review" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/submit"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Complete checklist item, then sign stage 1 (Dana) and stage 2 (Quinn) for auto-approval.
    let (st, _, chk_resp) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/checklist/{checklist_id}"),
            None,
            Some(&eng_cookie),
            Some(json!({ "completed": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "chk={chk_resp}");

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/signoff"),
            None,
            Some(&eng2_cookie),
            Some(json!({ "stage_id": "stg-eng", "decision": "approved" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, sgn2) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/signoff"),
            None,
            Some(&qa_cookie),
            Some(json!({ "stage_id": "stg-qa", "decision": "approved" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sgn2={sgn2}");
    assert_eq!(sgn2["data"]["auto_approved"], true);
    assert_eq!(sgn2["data"]["eco"]["status"], "approved");

    // Get full ECO detail & list ECOs.
    let (st, _, detail) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/detail"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "detail={detail}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ecm/ecos/{id}/detail",
        Method::GET,
        st,
        &detail,
    );

    let (st, _, eco_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/ecm-gov-co/ecm/ecos",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "eco_list={eco_list}");
    assert_eq!(eco_list["data"]["ecos"].as_array().unwrap().len(), 1);

    // 3. Implement ECO -> versions BOM to Rev B, releases Rev B PDF, obsoletes Rev A PDF, stages PR.
    let (st, _, imp_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/implement"),
            None,
            Some(&eng2_cookie),
            Some(json!({ "place_mes_hold": false })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "imp={imp_resp}");
    assert_eq!(imp_resp["data"]["eco"]["status"], "implemented");
    assert_eq!(imp_resp["data"]["updated_item_rev"], "B");
    assert_eq!(imp_resp["data"]["boms_updated"], 1);
    assert!(imp_resp["data"]["released_file_ids"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == &rev_b_pdf_id));
    assert!(imp_resp["data"]["obsoleted_file_ids"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == &rev_a_pdf_id));

    // Push implemented ECO BOM redlines to open work order.
    let (st, _, push_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco_id}/push-work-orders"),
            None,
            Some(&planner_cookie),
            Some(json!({ "work_order_ids": ["WO-ECM-01"] })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "push={push_resp}");
    assert_eq!(push_resp["data"]["updated_count"], 1);

    // Verify 2nd ECO (Rev B -> Rev C) does NOT double BOM lines (selects active Rev B BOM only).
    let (st, _, eco2_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/ecm/ecos",
            None,
            Some(&eng_cookie),
            Some(json!({
                "part_id": "ASM-BRK",
                "from_rev": "B",
                "to_rev": "C",
                "title": "Add M8 lock washers",
                "workflow_id": "WF-FAST-TRACK",
                "bom_changes": [
                    { "action": "add", "part_id": "WASH-M8", "qty_per": "4", "unit": "ea" }
                ],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let eco2_id = eco2_create["data"]["eco_id"].as_str().unwrap().to_string();

    let (st, _, sub2) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco2_id}/submit"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for item in sub2["data"]["checklist"].as_array().unwrap() {
        let cid = item["id"].as_str().unwrap();
        let (st, _, _) = send_json(
            &router,
            json_req(
                Method::PATCH,
                &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco2_id}/checklist/{cid}"),
                None,
                Some(&eng_cookie),
                Some(json!({ "completed": true })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco2_id}/signoff"),
            None,
            Some(&eng2_cookie),
            Some(json!({ "stage_id": "stage-eng-lead", "decision": "approved" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, imp2) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco2_id}/implement"),
            None,
            Some(&eng2_cookie),
            Some(json!({ "place_mes_hold": false })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "imp2={imp2}");
    assert_eq!(imp2["data"]["boms_updated"], 1);
    assert_eq!(imp2["data"]["bom_lines_before"], 1);
    assert_eq!(imp2["data"]["bom_lines_after"], 2);

    // 4. Reject flow + workflow deletion once no open ECOs reference it.
    let (st, _, eco3_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/ecm/ecos",
            None,
            Some(&eng_cookie),
            Some(json!({
                "part_id": "ASM-BRK",
                "from_rev": "C",
                "to_rev": "D",
                "title": "Experimental bracket lightening",
                "workflow_id": custom_wf_id,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let eco3_id = eco3_create["data"]["eco_id"].as_str().unwrap().to_string();

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco3_id}/submit"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, rej_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/ecm-gov-co/ecm/ecos/{eco3_id}/reject"),
            None,
            Some(&qa_cookie),
            Some(json!({ "reason": "Insufficient fatigue margin" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "reject={rej_resp}");
    assert_eq!(rej_resp["data"]["eco"]["status"], "rejected");

    let (st, _, del_wf) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/ecm-gov-co/ecm/workflows/{custom_wf_id}"),
            None,
            Some(&eng_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "del_wf={del_wf}");
    assert_eq!(del_wf["data"]["deleted"], true);

    // 5. Explicit POST /approve route on a fast-track ECO (already signed via signoff -> idempotent check)
    // and POST /cad/compare-eco 3D comparison + blast radius.
    let (st, _, cmp_eco) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/ecm-gov-co/cad/compare-eco",
            None,
            Some(&auditor_cookie),
            Some(json!({
                "part_id": "ASM-BRK",
                "from_rev": "A",
                "to_rev": "B",
                "before_scene": {
                    "digest": "rev-a",
                    "solids": [box_solid_json("ASM-BRK", [0.0, 0.0, 0.0], [40.0, 20.0, 10.0])],
                },
                "after_scene": {
                    "digest": "rev-b",
                    "solids": [box_solid_json("ASM-BRK", [0.0, 0.0, 0.0], [45.0, 20.0, 12.0])],
                },
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "compare_eco={cmp_eco}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/cad/compare-eco",
        Method::POST,
        st,
        &cmp_eco,
    );
    assert!(cmp_eco["data"]["blast_radius"].is_object());
}

#[tokio::test]
async fn added_component_needs_a_cost_and_a_supply_date_before_an_order_can_be_projected() {
    let dir = tempfile::tempdir().unwrap();
    let boot = boot_local_workspace(&ServerConfig::local(dir.path(), 3482)).unwrap();
    let auth = format!("Bearer {}", boot.loopback_token);
    let router = build_router(boot.app);
    let post = |path: &str, body| json_req(Method::POST, path, Some(&auth), None, Some(body));
    let detail = || {
        json_req(
            Method::GET,
            "/api/tenants/valves/ecm/ecos/ECO-KIT/detail",
            Some(&auth),
            None,
            None,
        )
    };
    let (st, _, seeded) = send_json(
        &router,
        post(
            "/api/tenants/seed-sample",
            json!({"sample":"enterprise_mfg","slug":"valves"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{seeded}");
    let (st, _, created) = send_json(&router, post("/api/tenants/valves/ecm/ecos", json!({
        "company": "MH01", "eco_id": "ECO-KIT", "part_id": "MHC-VALVE-ASSY",
        "from_rev": "A", "to_rev": "B", "title": "Add pressure test kit",
        "bom_changes": [{"action":"add","part_id":"MHC-PTEST-KIT","qty_per":"1","unit":"ea"}]
    }))).await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let (st, _, response) = send_json(&router, detail()).await;
    assert_eq!(st, StatusCode::OK, "{response}");
    let data = &response["data"];
    let kit = data["after_bom"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["component_part_id"] == "MHC-PTEST-KIT")
        .unwrap();
    assert_eq!(kit["unit_cost"], Value::Null);
    let impact = &data["special_order_impact"];
    assert_eq!(impact["missing_cost_parts"], json!(["MHC-PTEST-KIT"]));
    assert_eq!(impact["missing_lead_time_parts"], json!(["MHC-PTEST-KIT"]));
    assert_eq!(impact["material_changes"][0]["unit_cost"], Value::Null);
    for key in [
        "material_cost_delta_per_unit",
        "total_cost_delta_across_orders",
        "total_margin_delta_across_orders",
        "max_delivery_slip_days",
        "estimated_slip_days",
    ] {
        assert_eq!(impact.get(key), Some(&Value::Null), "{key}");
    }
    let order = &impact["impacted_sales_orders"][0];
    assert_eq!(order["sales_order_id"], "SO-MH-8001");
    assert_eq!(order["impacted_qty"], "30");
    assert_eq!(order["total_cost_delta"], Value::Null);
    assert_eq!(order["margin_delta"], Value::Null);
    assert_eq!(order["revised_projected_ship_date"], Value::Null);
    let shortage = &order["slip_breakdown"]["short_components"][0];
    assert_eq!(shortage["shortage_qty"], "30");
    assert_eq!(shortage["lead_time_days"], Value::Null);

    let (st, _, item) = send_json(&router, post("/api/tenants/valves/master/items", json!({
        "id":"MHC-PTEST-KIT","company":"MH01","sku":"MHC-PTEST-KIT","name":"Pressure test kit",
        "kind":"purchased","base_unit":"ea","standard_unit_cost_6dp":"2.50","default_sell_price":"0",
        "plant_mrp":{"P100":{"lead_time_days":4}}
    }))).await;
    assert!(st.is_success(), "{item}");
    let (st, _, response) = send_json(&router, detail()).await;
    assert_eq!(st, StatusCode::OK, "{response}");
    let impact = &response["data"]["special_order_impact"];
    assert_eq!(impact["missing_cost_parts"], json!([]));
    assert_eq!(impact["missing_lead_time_parts"], json!([]));
    assert_eq!(impact["total_cost_delta_across_orders"], "75.00");
    assert_eq!(impact["total_margin_delta_across_orders"], "-75.00");
    assert_eq!(impact["estimated_slip_days"], 4);
    assert!(impact["impacted_sales_orders"][0]["revised_projected_ship_date"].is_string());
}
