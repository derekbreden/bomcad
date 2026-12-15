mod common;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send, send_json};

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
        0, 2, 1, 0, 3, 2, // bottom
        4, 5, 6, 4, 6, 7, // top
        0, 1, 5, 0, 5, 4, // front
        2, 3, 7, 2, 7, 6, // back
        0, 4, 7, 0, 7, 3, // left
        1, 2, 6, 1, 6, 5, // right
    ];
    json!({
        "name": name,
        "positions": positions,
        "indices": indices,
    })
}

fn minimal_ascii_stl_bytes() -> Vec<u8> {
    let stl = "\
solid bracket
  facet normal 0 0 -1
    outer loop
      vertex 0 0 0
      vertex 20 10 0
      vertex 20 0 0
    endloop
  endfacet
  facet normal 0 0 -1
    outer loop
      vertex 0 0 0
      vertex 0 10 0
      vertex 20 10 0
    endloop
  endfacet
  facet normal 0 0 1
    outer loop
      vertex 0 0 5
      vertex 20 0 5
      vertex 20 10 5
    endloop
  endfacet
  facet normal 0 0 1
    outer loop
      vertex 0 0 5
      vertex 20 10 5
      vertex 0 10 5
    endloop
  endfacet
endsolid bracket
";
    stl.as_bytes().to_vec()
}

#[tokio::test]
async fn end_to_end_cad_pdm_geometry_and_eto() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3481)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    for path in [
        "/api/tenants/{tenant}/files",
        "/api/tenants/{tenant}/files/{file_id}",
        "/api/tenants/{tenant}/files/{file_id}/checkout",
        "/api/tenants/{tenant}/files/{file_id}/checkin",
        "/api/tenants/{tenant}/files/{file_id}/undo-checkout",
        "/api/tenants/{tenant}/files/{file_id}/force-unlock",
        "/api/tenants/{tenant}/files/{file_id}/revise",
        "/api/tenants/{tenant}/files/{file_id}/transition",
        "/api/tenants/{tenant}/files/{file_id}/history",
        "/api/tenants/{tenant}/files/{file_id}/references",
        "/api/tenants/{tenant}/files/{file_id}/balloons",
        "/api/tenants/{tenant}/files/{file_id}/balloons/{balloon_id}",
        "/api/tenants/{tenant}/files/{file_id}/redlines",
        "/api/tenants/{tenant}/files/{file_id}/redlines/{redline_id}",
        "/api/tenants/{tenant}/cad/drawings/compare",
        "/api/tenants/{tenant}/cad/sync",
        "/api/tenants/{tenant}/cad/cnc-analyze",
        "/api/tenants/{tenant}/cad/nc-analyze",
        "/api/tenants/{tenant}/cad/models/{file_id}",
        "/api/tenants/{tenant}/cad/fit",
        "/api/tenants/{tenant}/cad/clash-scan",
        "/api/tenants/{tenant}/cad/fit-rules",
        "/api/tenants/{tenant}/cad/fit-rules/{rule_id}",
        "/api/tenants/{tenant}/cad/fit-rules/run",
        "/api/tenants/{tenant}/cad/fit-runs",
        "/api/tenants/{tenant}/cad/print",
        "/api/tenants/{tenant}/cad/materials-stock-overlay",
        "/api/tenants/{tenant}/eto/projects",
        "/api/tenants/{tenant}/eto/projects/{id}/phase",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing route '{path}'"
        );
    }

    let eng = app
        .auth()
        .register_user("kelly@cad.example", "Kelly Engineer", "EngPass!2026")
        .unwrap();
    let eng_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("kelly@cad.example", "EngPass!2026")
            .unwrap()
            .raw_token
    );
    let qa = app
        .auth()
        .register_user("quinn@cad.example", "Quinn Quality", "QaPass!2026")
        .unwrap();
    let qa_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("quinn@cad.example", "QaPass!2026")
            .unwrap()
            .raw_token
    );
    let auditor = app
        .auth()
        .register_user("aud@cad.example", "Audrey Auditor", "AudPass!2026")
        .unwrap();
    let auditor_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("aud@cad.example", "AudPass!2026")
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
                "slug": "cad-pdm-co",
                "companies": ["US01"],
                "plants": ["US01-01"],
                "business_profile": "enterprise_mfg",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    for (uid, role) in [
        (&eng.user_id, Role::Engineer),
        (&qa.user_id, Role::QualityInspector),
        (&auditor.user_id, Role::Auditor),
    ] {
        let (st, _, _) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/cad-pdm-co/members",
                Some(&owner_auth),
                None,
                Some(json!({
                    "user_id": uid,
                    "roles": [role],
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    let (st, _, co_err) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/master/companies",
            Some(&owner_auth),
            None,
            Some(json!({
                "company_code": "US01",
                "legal_name": "CadPdm Manufacturing LLC",
                "base_currency": "USD",
                "country_iso2": "US",
                "business_profile": "enterprise_mfg",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "company={co_err}");

    let (st, _, pl_err) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/master/plants",
            Some(&owner_auth),
            None,
            Some(json!({
                "plant_id": "US01-01",
                "company": "US01",
                "name": "Main Fabrication",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "plant={pl_err}");

    // 1. PDM vault upload, list, download, checkout/conflict/undo/force-unlock/checkin/revise/transition
    let pdf_bytes = b"%PDF-1.4\n% minimal test drawing rev A\n";
    let pdf_b64 = base64::engine::general_purpose::STANDARD.encode(pdf_bytes);

    // Auditor is blocked from uploading.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/files",
            None,
            Some(&auditor_cookie),
            Some(json!({
                "filename": "DWG-100.pdf",
                "mime_type": "application/pdf",
                "content_base64": pdf_b64,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Direct upload into released state is rejected for regular engineering drawings.
    let (st, _, err_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "filename": "DWG-100.pdf",
                "mime_type": "application/pdf",
                "content_base64": pdf_b64,
                "pdm_state": "released",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "body={err_body}");
    assert_eq!(err_body["error"]["code"], "PDM_DIRECT_RELEASE_FORBIDDEN");

    // QA-certified MTR PDF direct upload into released succeeds.
    let (st, _, mtr_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/files",
            None,
            Some(&qa_cookie),
            Some(json!({
                "filename": "MTR-HEAT-4140.pdf",
                "mime_type": "application/pdf",
                "content_base64": pdf_b64,
                "doc_kind": "mtr",
                "linked_entity_kind": "lot",
                "linked_entity_id": "LOT-4140",
                "pdm_state": "released",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "mtr={mtr_body}");
    assert_eq!(mtr_body["data"]["pdm_state"], "released");

    // Upload engineering drawing in_work.
    let (st, _, upload_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "filename": "DWG-100.pdf",
                "mime_type": "application/pdf",
                "content_base64": pdf_b64,
                "doc_number": "DWG-100",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "BRK-100",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "upload={upload_body}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/files",
        Method::POST,
        st,
        &upload_body,
    );
    let file_id = upload_body["data"]["file_id"].as_str().unwrap().to_string();
    assert_eq!(upload_body["data"]["pdm_state"], "in_work");
    assert_eq!(upload_body["data"]["uploaded_by"], eng.user_id);

    // List files.
    let (st, _, list_body) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cad-pdm-co/files?doc_number=DWG-100",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list={list_body}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/files",
        Method::GET,
        st,
        &list_body,
    );
    assert_eq!(list_body["data"]["files"].as_array().unwrap().len(), 1);

    // Download raw bytes.
    let (st, headers, dl_bytes) = send(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dl_bytes, pdf_bytes);
    assert!(headers.contains_key("x-bomcad-sha256"));

    // Checkout by engineer, conflict by QA, undo via CAD alias.
    let (st, _, co_body) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/checkout"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "checkout={co_body}");
    assert_eq!(co_body["data"]["file"]["checked_out_by_name"], "Kelly Engineer");

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/checkout"),
            None,
            Some(&qa_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _, undo_body) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/undo-checkout"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "undo={undo_body}");

    // Re-checkout, verify engineer cannot force-unlock, admin can.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/checkout"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/force-unlock"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, unlock_body) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/force-unlock"),
            Some(&owner_auth),
            None,
            Some(json!({ "reason": "Engineer out of office" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "force-unlock={unlock_body}");

    // Checkout again and checkin with new bytes.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/checkout"),
            None,
            Some(&eng_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let pdf_rev_b64 = base64::engine::general_purpose::STANDARD
        .encode(b"%PDF-1.4\n% updated drawing rev A.1\n");
    let (st, _, ci_body) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/checkin"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "content_base64": pdf_rev_b64,
                "note": "Added hole callout",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "checkin={ci_body}");
    let file_id = ci_body["data"]["file"]["file_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Transition in_work -> pending_approval -> released.
    let (st, _, tr1) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/transition"),
            None,
            Some(&eng_cookie),
            Some(json!({ "to_state": "pending_approval" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tr1={tr1}");

    let (st, _, tr_blocked) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/transition"),
            None,
            Some(&eng_cookie),
            Some(json!({ "to_state": "released" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "tr_blocked={tr_blocked}");
    assert_eq!(tr_blocked["error"]["code"], "PDM_ECO_REQUIRED_FOR_RELEASE");

    let (st, _, tr2) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/transition"),
            Some(&owner_auth),
            None,
            Some(json!({
                "to_state": "released",
                "admin_override": true,
                "note": "Initial baseline drawing release"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tr2={tr2}");
    assert_eq!(tr2["data"]["file"]["pdm_state"], "released");

    // Revise released file -> Rev B (201).
    let (st, _, rev_body) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{file_id}/revise"),
            None,
            Some(&eng_cookie),
            Some(json!({ "note": "Update flange thickness" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "revise={rev_body}");
    let rev_b_id = rev_body["data"]["file"]["file_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(rev_body["data"]["file"]["revision"], "B");

    // History & references (both primary and CAD alias).
    let (st, _, hist_body) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/history"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "history={hist_body}");
    assert!(hist_body["data"]["history"].as_array().unwrap().len() >= 2);

    let (st, _, ref_body) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/references"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "refs={ref_body}");

    // 2. Balloons, Redlines & Drawing Compare
    let (st, _, bal_body) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/balloons"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "balloon_no": 1,
                "page": 1,
                "x_pct": 0.42,
                "y_pct": 0.35,
                "label": "Ø12.00 ±0.05",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "balloon={bal_body}");
    let balloon_id = bal_body["data"]["balloon"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, bal_list) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/balloons"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "balloons={bal_list}");
    assert_eq!(bal_list["data"]["balloons"].as_array().unwrap().len(), 1);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/balloons/{balloon_id}"),
            None,
            Some(&eng_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, rl_create) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/redlines"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "kind": "callout",
                "page": 1,
                "x": 0.5,
                "y": 0.6,
                "label": "R1",
                "text": "Increase fillet to R2.0",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "redline={rl_create}");
    let redline_id = rl_create["data"]["redline"]["redline_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(rl_create["data"]["redline"]["author_name"], "Kelly Engineer");

    let (st, _, rl_patch) = send_json(
        &router,
        json_req(
            Method::PATCH,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/redlines/{redline_id}"),
            None,
            Some(&qa_cookie),
            Some(json!({
                "status": "resolved",
                "resolution_note": "Verified on drawing sheet 1",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "redline_patch={rl_patch}");
    assert_eq!(rl_patch["data"]["redline"]["status"], "resolved");
    assert_eq!(
        rl_patch["data"]["redline"]["resolved_by_name"],
        "Quinn Quality"
    );

    let (st, _, rl_list) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/redlines"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "redlines={rl_list}");
    assert_eq!(rl_list["data"]["redlines"].as_array().unwrap().len(), 1);

    let (st, _, cmp_body) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!(
                "/api/tenants/cad-pdm-co/cad/drawings/compare?before_file_id={file_id}&after_file_id={rev_b_id}"
            ),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "compare={cmp_body}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/cad/drawings/compare",
        Method::GET,
        st,
        &cmp_body,
    );

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/cad-pdm-co/files/{rev_b_id}/redlines/{redline_id}"),
            None,
            Some(&eng_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. 3D STL Upload -> .mesh payload, CNC, NC, Fit, Clash Scan, Fit Rules/Runs, Print, Stock Overlay
    let stl_b64 = base64::engine::general_purpose::STANDARD.encode(minimal_ascii_stl_bytes());
    let (st, _, stl_upload) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/files",
            None,
            Some(&eng_cookie),
            Some(json!({
                "filename": "BRK-100.stl",
                "mime_type": "model/stl",
                "content_base64": stl_b64,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "stl_upload={stl_upload}");
    let stl_file_id = stl_upload["data"]["file_id"].as_str().unwrap().to_string();

    let (st, mesh_headers, mesh_bytes) = send(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/cad-pdm-co/cad/models/{stl_file_id}"),
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!mesh_bytes.is_empty());
    assert!(mesh_headers.contains_key("x-bomcad-sha256"));
    assert!(mesh_headers.contains_key("cache-control"));

    let two_box_scene = json!({
        "digest": "test-two-box",
        "solids": [
            box_solid_json("Housing", [0.0, 0.0, 0.0], [20.0, 20.0, 20.0]),
            box_solid_json("Cover", [25.0, 0.0, 0.0], [35.0, 20.0, 20.0]),
        ]
    });

    let (st, _, cnc_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/cnc-analyze",
            None,
            Some(&auditor_cookie),
            Some(json!({ "scene": two_box_scene })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cnc={cnc_body}");

    let (st, _, nc_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/nc-analyze",
            None,
            Some(&auditor_cookie),
            Some(json!({
                "source": "G21 G90\nT1 M6\nS3000 M3\nG0 X0 Y0 Z10\nG1 Z-2 F150\nG1 X40 Y0 F300\nG0 Z10\nM30\n",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "nc={nc_body}");

    let (st, _, fit_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/fit",
            None,
            Some(&auditor_cookie),
            Some(json!({
                "scene": two_box_scene,
                "part_a": "Housing",
                "part_b": "Cover",
                "min_clearance_mm": 2.0,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fit={fit_body}");
    assert_eq!(fit_body["data"]["passed"], true);

    let (st, _, clash_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/clash-scan",
            None,
            Some(&eng_cookie),
            Some(json!({
                "scene": two_box_scene,
                "part_id": "ASM-100",
                "clearance_threshold_mm": 1.0,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "clash={clash_body}");
    assert_eq!(clash_body["data"]["passed"], true);

    let (st, _, rule_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/fit-rules",
            None,
            Some(&eng_cookie),
            Some(json!({
                "part_id": "ASM-100",
                "name": "Housing-to-Cover Clearance",
                "solid_a": "Housing",
                "solid_b": "Cover",
                "min_clearance_mm": 2.0,
                "gate_eco": true,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "rule={rule_body}");
    let rule_id = rule_body["data"]["rule"]["rule_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _, rules_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cad-pdm-co/cad/fit-rules?part_id=ASM-100",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rules_list={rules_list}");
    assert_eq!(rules_list["data"]["rules"].as_array().unwrap().len(), 1);

    let (st, _, run_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/fit-rules/run",
            None,
            Some(&eng_cookie),
            Some(json!({
                "part_id": "ASM-100",
                "scene": two_box_scene,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "run_rules={run_body}");
    assert_eq!(run_body["data"]["passed"], true);

    let (st, _, runs_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cad-pdm-co/cad/fit-runs?part_id=ASM-100",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fit_runs={runs_list}");
    assert!(runs_list["data"]["runs"].as_array().unwrap().len() >= 2);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/cad-pdm-co/cad/fit-rules/{rule_id}"),
            None,
            Some(&eng_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, print_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/print",
            None,
            Some(&auditor_cookie),
            Some(json!({
                "scene": two_box_scene,
                "material": "PETG",
                "parts_per_bed": 2,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "print={print_body}");
    assert!(print_body["data"]["filament_grams"].as_f64().unwrap() > 0.0);

    let (st, _, overlay_body) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cad-pdm-co/cad/materials-stock-overlay",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "overlay={overlay_body}");

    // Path traversal outside allowed roots is rejected by cad/sync.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/cad/sync",
            None,
            Some(&eng_cookie),
            Some(json!({ "project_root": "/etc" })),
        ),
    )
    .await;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::UNPROCESSABLE_ENTITY,
        "unexpected status for confined path: {st}"
    );

    // 4. ETO Projects & Progressive BOM Freeze
    let (st, _, eto_create) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/cad-pdm-co/eto/projects",
            None,
            Some(&eng_cookie),
            Some(json!({
                "name": "Custom Turbine Skid",
                "contract_value": "250000.00",
                "progressive_bom_lines": [
                    {
                        "line_no": 1,
                        "part_id": "SKID-FRAME",
                        "description": "Welded Steel Skid Frame",
                        "qty": "1",
                        "unit": "ea",
                        "unit_estimated_cost": "18500.00",
                        "lead_days": 30,
                        "maturity": "provisional_long_lead",
                    }
                ],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "eto_create={eto_create}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/eto/projects",
        Method::POST,
        st,
        &eto_create,
    );
    let project_id = eto_create["data"]["project"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        eto_create["data"]["project"]["bom_maturity_summary"]["is_fully_frozen"],
        false
    );

    let (st, _, eto_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/cad-pdm-co/eto/projects",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "eto_list={eto_list}");
    assert_eq!(eto_list["data"]["projects"].as_array().unwrap().len(), 1);

    let (st, _, eto_phase) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/cad-pdm-co/eto/projects/{project_id}/phase"),
            None,
            Some(&eng_cookie),
            Some(json!({
                "phase": "engineering",
                "status": "completed",
                "bom_action": "freeze_bom",
                "git_commit": "abc123def456",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "eto_phase={eto_phase}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/eto/projects/{id}/phase",
        Method::POST,
        st,
        &eto_phase,
    );
    assert_eq!(eto_phase["data"]["bom_frozen"], true);
    assert_eq!(
        eto_phase["data"]["project"]["bom_maturity_summary"]["is_fully_frozen"],
        true
    );
}
