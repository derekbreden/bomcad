mod common;

use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, Method, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::{CompanyCode, Role};
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send, send_json};

fn assert_valid_inline_pdf(status: StatusCode, headers: &HeaderMap, bytes: &[u8], label: &str) {
    assert_eq!(
        status,
        StatusCode::OK,
        "{label}: expected 200 OK, got {status}; body={}",
        String::from_utf8_lossy(bytes)
    );
    assert!(
        bytes.starts_with(b"%PDF-"),
        "{label}: expected PDF magic header, got prefix {:?}",
        &bytes[..bytes.len().min(32)]
    );
    let ct = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(ct, "application/pdf", "{label}: wrong content-type");
    let cd = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        cd.starts_with("inline; filename=\""),
        "{label}: expected inline disposition, got '{cd}'"
    );
    let sha = headers
        .get("x-bomcad-sha256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(
        sha.len(),
        64,
        "{label}: expected 64-hex x-bomcad-sha256 header, got '{sha}'"
    );
    assert!(
        sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "{label}: expected hex checksum, got '{sha}'"
    );
}

#[tokio::test]
async fn end_to_end_white_label_pdf_and_compliance_packet_routes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let data_root = booted.data_root.clone();
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    // Confirm all 20 PDF routes are emitted into the generated OpenAPI contract.
    for path in [
        "/api/tenants/{tenant}/docs/quote",
        "/api/tenants/{tenant}/docs/invoice",
        "/api/tenants/{tenant}/docs/traveler",
        "/api/tenants/{tenant}/docs/check",
        "/api/tenants/{tenant}/docs/checks/batch",
        "/api/tenants/{tenant}/docs/fai",
        "/api/tenants/{tenant}/docs/coc",
        "/api/tenants/{tenant}/docs/cert-packet",
        "/api/tenants/{tenant}/docs/purchase-order",
        "/api/tenants/{tenant}/docs/pick-list",
        "/api/tenants/{tenant}/docs/bank-reconciliation",
        "/api/tenants/{tenant}/books/checks/{id}/pdf",
        "/api/tenants/{tenant}/ops/work-orders/{id}/pick-list.pdf",
        "/api/tenants/{tenant}/ops/work-orders/{id}/fai.pdf",
        "/api/tenants/{tenant}/ops/work-orders/{id}/coc.pdf",
        "/api/tenants/{tenant}/ops/work-orders/{id}/cert-packet.pdf",
        "/api/tenants/{tenant}/sales/orders/{id}/acknowledgement.pdf",
        "/api/tenants/{tenant}/ecm/ecos/{id}/packet.pdf",
        "/api/tenants/{tenant}/quality/ncrs/{id}/report.pdf",
        "/api/tenants/{tenant}/quality/capas/{id}/8d.pdf",
    ] {
        assert!(
            spec["paths"].get(path).is_some(),
            "OpenAPI spec missing PDF route '{path}'"
        );
    }

    let qa = app
        .auth()
        .register_user("qa@docs.example", "Quinn Inspector", "QaPass!2026")
        .unwrap();
    let auditor = app
        .auth()
        .register_user("audit@docs.example", "Audrey Auditor", "AudPass!2026")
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
                "slug": "docs-mfg",
                "legal_name": "Meridian Precision Manufacturing LLC",
                "company_code": "MP01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_t}");

    app.auth()
        .grant_membership(
            &qa.user_id,
            "docs-mfg",
            vec![Role::QualityInspector],
            vec![],
            vec![],
        )
        .unwrap();
    app.auth()
        .grant_membership(
            &auditor.user_id,
            "docs-mfg",
            vec![Role::Auditor],
            vec![],
            vec![],
        )
        .unwrap();

    let qa_cookie = login_cookie("qa@docs.example", "QaPass!2026");
    let aud_cookie = login_cookie("audit@docs.example", "AudPass!2026");

    // Update auto-seeded company with branding, then seed plant, customer, vendor, item, BOM, routing, SO, PO, and WO.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/docs-mfg/master/companies/MP01",
            Some(&owner_auth),
            None,
            Some(json!({
                "expected_version": 1,
                "company_code": "MP01",
                "legal_name": "Meridian Precision Manufacturing LLC",
                "street": "410 Aerospace Way",
                "city": "Wichita",
                "state": "KS",
                "postal_code": "67202",
                "country_iso2": "US",
                "base_currency": "USD",
                "business_profile": "enterprise_mfg",
                "tax_id": "48-1234567",
                "email": "docs@meridian.example",
                "phone": "+1-316-555-0199"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/master/accounts/apply-template",
            Some(&owner_auth),
            None,
            Some(json!({ "company": "MP01", "template": "enterprise_mfg" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/master/plants",
            Some(&owner_auth),
            None,
            Some(json!({
                "plant_id": "P100",
                "company": "MP01",
                "name": "Wichita CNC Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/master/customers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "CUST-AERO-1",
                "company": "MP01",
                "code": "ORBITAL",
                "name": "Orbital Propulsion Systems",
                "currency": "USD",
                "payment_terms_days": 30,
                "credit_limit": "500000"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/master/vendors",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "VEND-TI-1",
                "company": "MP01",
                "code": "HEARTLAND-TI",
                "name": "Heartland Titanium Forge",
                "currency": "USD",
                "payment_terms_days": 30
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    for (part_id, desc, kind, cost, sell) in [
        ("TI-BAR-100", "Ti-6Al-4V Bar Stock 2in", "purchased", "85.000000", "120.00"),
        ("IMP-AERO-9", "Machined Titanium Impeller", "manufactured", "420.000000", "1250.00"),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/docs-mfg/master/items",
                Some(&owner_auth),
                None,
                Some(json!({
                    "id": part_id,
                    "company": "MP01",
                    "sku": part_id,
                    "name": desc,
                    "kind": kind,
                    "base_unit": "ea",
                    "revision": "B",
                    "standard_unit_cost_6dp": cost,
                    "default_sell_price": sell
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
            "/api/tenants/docs-mfg/master/work-centers",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WC-CNC-5AX",
                "company": "MP01",
                "plant_id": "P100",
                "code": "WC-CNC-5AX",
                "name": "5-Axis CNC Mill",
                "daily_capacity_minutes": 480,
                "shifts_per_day": 1,
                "labor_rate_per_hr": "75.00",
                "machine_overhead_rate_per_hr": "70.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/master/routings",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "ROUTING-IMP-9",
                "company": "MP01",
                "plant_id": "P100",
                "item_id": "IMP-AERO-9",
                "revision": "B",
                "ops": [{
                    "op_seq": 10,
                    "name": "5-axis rough and finish impeller blades",
                    "work_center_id": "WC-CNC-5AX",
                    "setup_minutes": "45",
                    "run_minutes_per_unit": "90"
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
            "/api/tenants/docs-mfg/master/boms",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "BOM-IMP-9",
                "company": "MP01",
                "plant_id": "P100",
                "parent_item_id": "IMP-AERO-9",
                "revision": "B",
                "base_qty": "1",
                "lines": [{
                    "line_no": 10,
                    "component_item_id": "TI-BAR-100",
                    "qty_per": "1",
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
            "/api/tenants/docs-mfg/master/sales-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "SO-9001",
                "company": "MP01",
                "customer_id": "CUST-AERO-1",
                "plant_id": "P100",
                "customer_po": "OPS-PO-774",
                "order_date": "2026-04-10",
                "requested_date": "2026-04-28",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "IMP-AERO-9",
                    "description": "Machined Titanium Impeller",
                    "qty_ordered": "2",
                    "unit": "ea",
                    "unit_price": "1250.00",
                    "requested_date": "2026-04-28"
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
            "/api/tenants/docs-mfg/master/purchase-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PO-9001",
                "company": "MP01",
                "vendor_id": "VEND-TI-1",
                "plant_id": "P100",
                "order_date": "2026-04-08",
                "expected_date": "2026-04-18",
                "currency": "USD",
                "status": "issued",
                "lines": [{
                    "line_no": 10,
                    "item_id": "TI-BAR-100",
                    "description": "Ti-6Al-4V Bar Stock 2in",
                    "qty_ordered": "5",
                    "unit": "ea",
                    "unit_cost": "85.00"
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
            "/api/tenants/docs-mfg/master/work-orders",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "WO-9001",
                "company": "MP01",
                "plant_id": "P100",
                "item_id": "IMP-AERO-9",
                "revision": "B",
                "bom_id": "BOM-IMP-9",
                "routing_id": "ROUTING-IMP-9",
                "sales_order_id": "SO-9001",
                "qty_ordered": "2",
                "status": "released",
                "start_date": "2026-04-12",
                "due_date": "2026-04-24",
                "components": [{
                    "part_id": "TI-BAR-100",
                    "description": "Ti-6Al-4V Bar Stock 2in",
                    "qty_required": "2",
                    "unit": "ea"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // 1. Unauthenticated callers are rejected with 401 UNAUTHENTICATED.
    let (st, _, unauth_body) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/ops/work-orders/WO-9001/pick-list.pdf",
            None,
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{unauth_body}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/work-orders/{id}/pick-list.pdf",
        Method::GET,
        st,
        &unauth_body,
    );

    // 2. POST /docs/quote (branding auto-injected from master company).
    let (st, hdrs, quote_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/quote",
            None,
            Some(&aud_cookie),
            Some(json!({
                "quote_number": "QT-2026-01",
                "quote_date": "2026-04-10",
                "valid_until": "2026-05-10",
                "currency": "USD",
                "customer": {
                    "name": "Orbital Propulsion Systems",
                    "street": "900 Launch Blvd",
                    "city": "Huntsville",
                    "state": "AL",
                    "postal_code": "35801",
                    "country_iso2": "US"
                },
                "pricing": {
                    "mode": "line_items",
                    "lines": [{
                        "line_no": 1,
                        "item_code": "IMP-AERO-9",
                        "description": "Machined Titanium Impeller",
                        "quantity": "2",
                        "unit": "ea",
                        "unit_price": "1250.00",
                        "taxable": false
                    }],
                    "tax_amount": "0.00",
                    "discount_amount": "0.00"
                }
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &quote_pdf, "POST /docs/quote");

    // 3. POST /docs/invoice (standalone B2B invoice).
    let (st, hdrs, inv_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/invoice",
            Some(&owner_auth),
            None,
            Some(json!({
                "invoice_number": "INV-2026-01",
                "invoice_date": "2026-04-12",
                "due_date": "2026-05-12",
                "currency": "USD",
                "customer_name": "Orbital Propulsion Systems",
                "customer_po": "OPS-PO-774",
                "lines": [{
                    "part_id": "IMP-AERO-9",
                    "description": "Machined Titanium Impeller",
                    "quantity": "2",
                    "unit_price": "1250.00",
                    "revision": "B"
                }]
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &inv_pdf, "POST /docs/invoice");

    // 4. Write a real Books check, then verify POST /docs/check, POST /docs/checks/batch,
    //    GET /books/checks/{id}/pdf, and POST /docs/bank-reconciliation.
    let (st, _, chk_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/books/op/books.checks.write",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "bank_account_code": "1100",
                "date": "2026-04-11",
                "payee_name": "Heartland Titanium Forge",
                "memo": "Bar stock PO-9001",
                "lines": [{
                    "account_code": "5000",
                    "amount": "425.00",
                    "description": "Ti-6Al-4V material"
                }],
                "sign_off": { "confirmed": true }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{chk_resp}");
    let check_id = chk_resp["data"]["check"]["check_id"]
        .as_str()
        .or_else(|| chk_resp["data"]["check_id"].as_str())
        .expect("check_id")
        .to_string();

    let (st, hdrs, chk_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/check",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "check_id": check_id,
                "preprinted_stock": false
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &chk_pdf, "POST /docs/check");

    let (st, hdrs, batch_chk_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/checks/batch",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "check_ids": [check_id]
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &batch_chk_pdf, "POST /docs/checks/batch");

    let (st, hdrs, get_chk_pdf) = send(
        &router,
        json_req(
            Method::GET,
            &format!(
                "/api/tenants/docs-mfg/books/checks/{check_id}/pdf?company=MP01&preprinted_stock=true&offset_x_mm=1.0"
            ),
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &get_chk_pdf, "GET /books/checks/{id}/pdf");

    let (st, hdrs, recon_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/bank-reconciliation",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "account_code": "1100",
                "statement_date": "2026-04-30",
                "statement_ending_balance": "-425.00"
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &recon_pdf, "POST /docs/bank-reconciliation");

    // 5. Purchase Order PDF + PDM unreleased drawing rejection + internal_draft_preview override.
    let (st, hdrs, po_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/purchase-order",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "po_id": "PO-9001"
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &po_pdf, "POST /docs/purchase-order (live PO)");

    // Attach an unreleased drawing PDF directly in tenant_files for TI-BAR-100 to verify PDM release enforcement.
    let tenant_dir = data_root.join("tenants").join("docs-mfg");
    let vault_dir = tenant_dir.join("files");
    std::fs::create_dir_all(&vault_dir).unwrap();
    let sample_pdf_path = vault_dir.join("drw-ti-bar.pdf");
    std::fs::write(&sample_pdf_path, &quote_pdf).unwrap();
    let tdb = TenantDb::open(tenant_dir.join("workspace.sqlite")).unwrap();
    tdb.insert_tenant_file(&TenantFileRow {
        file_id: "FILE-DRW-UNREL".into(),
        company: CompanyCode::new("MP01"),
        filename: "TI-BAR-100-drawing-revB.pdf".into(),
        mime_type: "application/pdf".into(),
        size_bytes: quote_pdf.len() as u64,
        sha256: "a".repeat(64),
        storage_rel_path: "files/drw-ti-bar.pdf".into(),
        linked_entity_kind: Some("drawing".into()),
        linked_entity_id: Some("TI-BAR-100".into()),
        uploaded_by: qa.user_id.clone(),
        created_at: "2026-04-10T12:00:00Z".into(),
        pdm_state: "in_work".into(),
        doc_number: Some("DWG-TI-100".into()),
        revision: Some("B".into()),
        eco_id: None,
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: None,
    })
    .unwrap();

    let (st, _, blocked_po) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/purchase-order",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "po_id": "PO-9001",
                "include_linked_drawings": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{blocked_po}");
    assert_eq!(blocked_po["error"]["code"], "PDM_UNRELEASED_FILE");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/docs/purchase-order",
        Method::POST,
        st,
        &blocked_po,
    );

    let (st, hdrs, draft_po_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/purchase-order",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "po_id": "PO-9001",
                "include_linked_drawings": true,
                "internal_draft_preview": true
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(
        st,
        &hdrs,
        &draft_po_pdf,
        "POST /docs/purchase-order (internal_draft_preview)",
    );

    // 6. Sales Order Acknowledgement PDF.
    let (st, hdrs, so_ack_pdf) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/sales/orders/SO-9001/acknowledgement.pdf?company=MP01",
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(
        st,
        &hdrs,
        &so_ack_pdf,
        "GET /sales/orders/{id}/acknowledgement.pdf",
    );

    // 7. Traveler + Pick List (POST & GET).
    let (st, hdrs, trav_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/traveler",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "work_order_id": "WO-9001"
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &trav_pdf, "POST /docs/traveler");

    let (st, hdrs, pick_post_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/pick-list",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "work_order_id": "WO-9001"
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &pick_post_pdf, "POST /docs/pick-list");

    let (st, hdrs, pick_get_pdf) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/ops/work-orders/WO-9001/pick-list.pdf?company=MP01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(
        st,
        &hdrs,
        &pick_get_pdf,
        "GET /ops/work-orders/{id}/pick-list.pdf",
    );

    // 8. CoC before physical inspection fails closed with 422 COC_EVIDENCE_MISSING.
    let (st, _, missing_coc) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/ops/work-orders/WO-9001/coc.pdf?company=MP01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{missing_coc}");
    assert_eq!(missing_coc["error"]["code"], "COC_EVIDENCE_MISSING");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/ops/work-orders/{id}/coc.pdf",
        Method::GET,
        st,
        &missing_coc,
    );

    // 9. Register calibrated gauge, inspection plan, and passing inspection on WO-9001.
    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/quality/gauges",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "MP01",
                "gauge_id": "CMM-01",
                "name": "Zeiss Contura CMM",
                "serial_no": "SN-CMM-01",
                "calibrated_on": "2026-01-15",
                "calibration_due": "2027-06-30",
                "cert_ref": "CAL-2026-881"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    let (st, _, plan_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/quality/plans",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "MP01",
                "part_id": "IMP-AERO-9",
                "revision": "B",
                "stage": "final_fat",
                "characteristics": [{
                    "id": "BORE-1",
                    "name": "Bore Diameter",
                    "nominal": "25.000",
                    "tol_minus_mm": "0.015",
                    "tol_plus_mm": "0.015",
                    "unit": "mm",
                    "critical": true
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{plan_resp}");
    let plan_id = plan_resp["data"]["plan"]["plan_id"]
        .as_str()
        .expect("plan_id")
        .to_string();

    let (st, _, r) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/quality/inspections",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "MP01",
                "plant_id": "P100",
                "plan_id": plan_id,
                "work_order_id": "WO-9001",
                "serial_no": "SN-IMP-001",
                "inspected_at": "2026-04-14",
                "measurements": [{
                    "characteristic_id": "BORE-1",
                    "measured_value": "25.004",
                    "gauge_id": "CMM-01"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");

    // 10. FAI (POST + GET), CoC (POST + GET), and Cert Packet (POST + GET).
    let (st, hdrs, fai_post_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/fai",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "customer": {
                    "name": "Orbital Propulsion Systems",
                    "street": "900 Launch Blvd",
                    "city": "Huntsville",
                    "state": "AL",
                    "postal_code": "35801",
                    "country_iso2": "US"
                },
                "inspection_date": "2026-04-14",
                "inspector_name": "Quinn Inspector",
                "form1": {
                    "fai_report_number": "FAI-WO-9001",
                    "part_number": "IMP-AERO-9",
                    "part_name": "Machined Titanium Impeller",
                    "part_revision_level": "B",
                    "drawing_number": "DWG-IMP-9",
                    "drawing_revision_level": "B",
                    "manufacturing_process_ref": "WO-9001",
                    "prepared_by": "Quinn Inspector",
                    "prepared_date": "2026-04-14"
                },
                "form2": {
                    "materials": [],
                    "special_processes": []
                },
                "form3_characteristics": [{
                    "char_no": "1",
                    "reference_location": "Zone A1",
                    "characteristic_designator": "Critical",
                    "requirement_description": "Bore Diameter",
                    "nominal": "25.000",
                    "tolerance_plus": "0.015",
                    "tolerance_minus": "0.015",
                    "unit": "mm",
                    "measured": "25.004",
                    "gauge_id": "CMM-01",
                    "calibration_expiry": "2027-06-30"
                }]
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &fai_post_pdf, "POST /docs/fai");

    let (st, hdrs, fai_get_pdf) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/ops/work-orders/WO-9001/fai.pdf?company=MP01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &fai_get_pdf, "GET /ops/work-orders/{id}/fai.pdf");

    let coc_payload = json!({
        "company": "MP01",
        "certificate_id": "COC-WO-9001",
        "issue_date": "2026-04-14",
        "serial_no": "SN-IMP-001",
        "part_id": "IMP-AERO-9",
        "part_description": "Machined Titanium Impeller",
        "revision": "B",
        "work_order_id": "WO-9001",
        "manufacturer": {
            "name": "Meridian Precision Manufacturing LLC",
            "street": "410 Aerospace Way",
            "city": "Wichita",
            "state": "KS",
            "postal_code": "67202",
            "country_iso2": "US"
        },
        "customer": {
            "name": "Orbital Propulsion Systems",
            "street": "900 Launch Blvd",
            "city": "Huntsville",
            "state": "AL",
            "postal_code": "35801",
            "country_iso2": "US"
        },
        "as_built_genealogy": [],
        "inspections": [],
        "conformance_statement": "Certified manufactured and inspected per AS9100D.",
        "qa_sign_off": {
            "qa_engineer_name": "Quinn Inspector",
            "qa_title": "Lead Quality Inspector",
            "inspector_id": "QA-01",
            "signed_date": "2026-04-14"
        }
    });

    let (st, hdrs, coc_post_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/coc",
            Some(&owner_auth),
            None,
            Some(coc_payload.clone()),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &coc_post_pdf, "POST /docs/coc");

    let (st, hdrs, coc_get_pdf) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/ops/work-orders/WO-9001/coc.pdf?company=MP01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &coc_get_pdf, "GET /ops/work-orders/{id}/coc.pdf");

    let (st, hdrs, cert_post_pdf) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/cert-packet",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "work_order_id": "WO-9001",
                "coc": coc_payload
            })),
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &cert_post_pdf, "POST /docs/cert-packet");

    let (st, _, blocked_cert) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/docs/cert-packet",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "MP01",
                "work_order_id": "WO-9001",
                "coc": coc_payload,
                "drawing_file_ids": ["FILE-DRW-UNREL"]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{blocked_cert}");
    assert_eq!(blocked_cert["error"]["code"], "PDM_UNRELEASED_FILE");

    let (st, hdrs, cert_get_pdf) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/docs-mfg/ops/work-orders/WO-9001/cert-packet.pdf?company=MP01",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(
        st,
        &hdrs,
        &cert_get_pdf,
        "GET /ops/work-orders/{id}/cert-packet.pdf",
    );

    // 11. Quality NCR -> Spawn ECO -> CAPA -> verify all 3 quality/ECM PDFs.
    let (st, _, ncr_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/quality/ncrs",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "MP01",
                "plant_id": "P100",
                "part_id": "IMP-AERO-9",
                "work_order_id": "WO-9001",
                "severity": "major",
                "description": "Trailing edge burr exceeded 0.05 mm print note"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ncr_resp}");
    let ncr_id = ncr_resp["data"]["ncr"]["ncr_id"]
        .as_str()
        .expect("ncr_id")
        .to_string();

    let (st, _, eco_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/docs-mfg/quality/ncrs/{ncr_id}/spawn-eco"),
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "MP01",
                "title": "Add deburr callout on impeller trailing edge"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{eco_resp}");
    let eco_id = eco_resp["data"]["eco_id"]
        .as_str()
        .or_else(|| eco_resp["data"]["eco"]["eco_id"].as_str())
        .expect("eco_id")
        .to_string();

    let (st, _, capa_resp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/docs-mfg/quality/capas",
            None,
            Some(&qa_cookie),
            Some(json!({
                "company": "MP01",
                "ncr_id": ncr_id,
                "root_cause": "Missing finish deburr pass in 5-axis toolpath",
                "corrective_actions": [{
                    "action_id": "CA-1",
                    "description": "Add automated chamfer pass to CAM post-processor",
                    "action_type": "corrective"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{capa_resp}");
    let capa_id = capa_resp["data"]["capa"]["capa_id"]
        .as_str()
        .expect("capa_id")
        .to_string();

    let (st, hdrs, ncr_pdf) = send(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/docs-mfg/quality/ncrs/{ncr_id}/report.pdf?company=MP01"),
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &ncr_pdf, "GET /quality/ncrs/{id}/report.pdf");

    let (st, hdrs, eco_pdf) = send(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/docs-mfg/ecm/ecos/{eco_id}/packet.pdf?company=MP01"),
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &eco_pdf, "GET /ecm/ecos/{id}/packet.pdf");

    let (st, hdrs, capa_pdf) = send(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/docs-mfg/quality/capas/{capa_id}/8d.pdf?company=MP01"),
            None,
            Some(&aud_cookie),
            None,
        ),
    )
    .await;
    assert_valid_inline_pdf(st, &hdrs, &capa_pdf, "GET /quality/capas/{id}/8d.pdf");

    // Confirm total route count reflects the 20 new PDF routes (241 operations).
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
    assert!(op_count >= 241, "expected at least 241 OpenAPI operations, got {op_count}");
}
