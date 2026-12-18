mod common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::{AuthService, AuthStore, CorsPolicy};
use bomcad_books::BooksWorkspace;
use bomcad_erp_core::{CompanyCode, Role};
use bomcad_server::App;
use bomcad_server::build_router;
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, MasterStore, PlantRecord, QuoteEstimateRecord,
};
use bomcad_platform_db::TenantRegistry;
use serde_json::json;

use common::{assert_matches_openapi, json_req, send, send_json};

#[tokio::test]
async fn end_to_end_escalations_and_crm_http_workflows_with_openapi_validation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let auth_store = AuthStore::open_in_memory().expect("auth store");
    let auth = Arc::new(AuthService::multi_user(auth_store));
    let tenants = Arc::new(TenantRegistry::open(dir.path()).expect("registry"));
    tenants
        .create_tenant("volt", Some("enterprise_mfg"))
        .expect("tenant");

    let db = tenants.open_tenant("volt").expect("open volt");
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let co: CompanyRecord = serde_json::from_value(json!({
            "company_code": "US01",
            "legal_name": "VoltTrack Mfg",
            "business_profile": "enterprise_mfg",
            "base_currency": "USD"
        }))
        .expect("company");
        MasterStore::create(tx, &co)?;
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Detroit Plant",
            "country_iso2": "US",
            "timezone": "America/Detroit",
            "calendar_code": "US-5D"
        }))
        .expect("plant");
        MasterStore::create(tx, &plant)?;
        let cust: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-1",
            "company": "US01",
            "code": "ACME",
            "name": "Acme Hydraulics",
            "email": "orders@acme.test",
            "phone": "+1 313-555-0100",
            "payment_terms_days": 30
        }))
        .expect("customer");
        MasterStore::create(tx, &cust)?;
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-1",
            "company": "US01",
            "sku": "VLV-1",
            "name": "Check Valve",
            "kind": "manufactured",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "40.000000",
            "default_sell_price": "100.00"
        }))
        .expect("item");
        MasterStore::create(tx, &item)?;
        let quote: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": "QT-1",
            "company": "US01",
            "customer_id": "CUST-1",
            "quote_date": "2026-04-01",
            "valid_until": "2030-12-31",
            "title": "Valve Batch",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-1",
                "description": "Check Valve",
                "qty": "5",
                "unit": "ea",
                "unit_price": "100.00",
                "line_total": "500.00",
                "taxable": false
            }],
            "tax_amount": "0.00",
            "status": "draft"
        }))
        .expect("quote");
        MasterStore::create(tx, &quote)?;
        Ok(())
    })
    .expect("seed master");
    let att_dir = tenants.tenant_dir("volt").expect("dir").join("attachments");
    BooksWorkspace::open_on_tenant_db(Arc::clone(&db), CompanyCode::new("US01"), att_dir, None)
        .expect("books workspace");

    let sales = auth
        .register_user("shari@volt.test", "Shari Sales", "PassSales!2026")
        .expect("sales");
    let wh = auth
        .register_user("walt@volt.test", "Walt Warehouse", "PassWh!2026")
        .expect("wh");
    let acct = auth
        .register_user("ada@volt.test", "Ada Accountant", "PassAcct!2026")
        .expect("acct");
    for (uid, role) in [
        (&sales.user_id, Role::SalesRep),
        (&wh.user_id, Role::WarehouseOperator),
        (&acct.user_id, Role::Accountant),
    ] {
        auth.grant_membership(uid, "volt", vec![role], vec![], vec![])
            .expect("grant");
    }
    let sales_tok = format!(
        "Bearer {}",
        auth.mint_api_token(&sales.user_id, "volt", "sales", vec![Role::SalesRep], vec![], vec![], None)
            .expect("sales tok")
            .raw_token
    );
    let wh_tok = format!(
        "Bearer {}",
        auth.mint_api_token(
            &wh.user_id,
            "volt",
            "wh",
            vec![Role::WarehouseOperator],
            vec![],
            vec![],
            None
        )
        .expect("wh tok")
        .raw_token
    );
    let acct_tok = format!(
        "Bearer {}",
        auth.mint_api_token(&acct.user_id, "volt", "acct", vec![Role::Accountant], vec![], vec![], None)
            .expect("acct tok")
            .raw_token
    );

    let app = App::new(auth, tenants, CorsPolicy::for_local_port(3480), false);
    let router = build_router(app);

    let (st, _, spec) = send_json(
        &router,
        json_req(Method::GET, "/api/openapi.json", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, esc) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volt/escalations",
            Some(&sales_tok),
            None,
            Some(json!({
                "company": "US01",
                "department": "engineering",
                "title": "Confirm torque spec for Acme order",
                "priority": "high",
                "customer_id": "CUST-1"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{esc}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/escalations", Method::POST, st, &esc);
    let esc_id = esc["data"]["id"].as_str().expect("esc id").to_string();

    let (st, _, esc_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volt/escalations?department=engineering",
            Some(&sales_tok),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{esc_list}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/escalations", Method::GET, st, &esc_list);
    assert_eq!(esc_list["data"]["total"], 1);

    let (st, _, esc_comment) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/escalations/{esc_id}/comments"),
            Some(&acct_tok),
            None,
            Some(json!({ "body": "Torque confirmed at 45 Nm" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{esc_comment}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/escalations/{id}/comments",
        Method::POST,
        st,
        &esc_comment,
    );

    let (st, _, esc_resolved) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/escalations/{esc_id}/resolve"),
            Some(&sales_tok),
            None,
            Some(json!({ "resolution_note": "Customer confirmed drawing rev C" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{esc_resolved}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/escalations/{id}/resolve",
        Method::POST,
        st,
        &esc_resolved,
    );
    assert_eq!(esc_resolved["data"]["status"], "resolved");

    let (st, _, opp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volt/crm/opportunities",
            Some(&sales_tok),
            None,
            Some(json!({
                "company": "US01",
                "title": "Acme Annual Valves",
                "customer_id": "CUST-1",
                "stage": "proposal",
                "amount": "20000.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{opp}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/crm/opportunities", Method::POST, st, &opp);

    let (st, _, rev) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volt/sales/quotes/QT-1/revise",
            Some(&sales_tok),
            None,
            Some(json!({ "company": "US01" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rev}");
    assert_eq!(rev["data"]["quote"]["id"], "QT-1");
    assert_eq!(rev["data"]["quote"]["revision"], 2);

    let (st, _, rma) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volt/crm/rmas",
            Some(&sales_tok),
            None,
            Some(json!({
                "company": "US01",
                "customer_id": "CUST-1",
                "reason": "Bent flange",
                "lines": [{ "item_id": "PART-1", "qty_authorized": 2, "unit_price": "100.00" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rma}");
    let rma_id = rma["data"]["id"].as_str().expect("rma id").to_string();

    // A sales rep may authorize a return but not credit it.
    let (st, _, sod_err) = send_json(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/tenants/volt/crm/rmas/{rma_id}/credit"))
            .header(AUTHORIZATION, &sales_tok)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{invalid json"))
            .expect("req"),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{sod_err}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/crm/rmas/{id}/credit",
        Method::POST,
        st,
        &sod_err,
    );

    // Nothing is credited before the goods come back.
    let credit = json!({ "credit_id": "CR-100", "date": "2026-06-12" });
    let (st, _, unrecv_err) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/crm/rmas/{rma_id}/credit"),
            Some(&acct_tok),
            None,
            Some(credit.clone()),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{unrecv_err}");

    let (st, _, recv) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/crm/rmas/{rma_id}/receive"),
            Some(&wh_tok),
            None,
            Some(json!({
                "posting_date": "2026-06-10",
                "lines": [{ "item_id": "PART-1", "qty_received": 2, "unit_cost": "40.00" }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{recv}");
    assert_eq!(recv["data"]["goods"][0]["destination"], "quarantine");
    assert_eq!(recv["data"]["goods"][0]["plant"], "US-01");

    let (st, _, cm) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/crm/rmas/{rma_id}/credit"),
            Some(&acct_tok),
            None,
            Some(credit),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cm}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/crm/rmas/{id}/credit",
        Method::POST,
        st,
        &cm,
    );
    assert_eq!(cm["data"]["rma"]["status"], "credited");
    assert_eq!(cm["data"]["rma"]["credit_id"], "CR-100");
    assert_eq!(cm["data"]["rma"]["credit_total"], "200.00");
    assert_eq!(cm["data"]["credit"]["rma_id"], rma_id.as_str());
    assert_eq!(cm["data"]["credit"]["status"], "credit_open");
}

#[tokio::test]
async fn end_to_end_master_migrations_and_tenant_backup_workflows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let auth_store = AuthStore::open_in_memory().expect("auth store");
    let auth = Arc::new(AuthService::multi_user(auth_store));
    let tenants = Arc::new(TenantRegistry::open(dir.path()).expect("registry"));
    tenants
        .create_tenant("mfg", Some("enterprise_mfg"))
        .expect("tenant");

    let admin = auth
        .register_user("admin@mfg.test", "Admin", "PassAdmin!2026")
        .expect("admin");
    let eng = auth
        .register_user("eng@mfg.test", "Engineer", "PassEng!2026")
        .expect("eng");
    let sales = auth
        .register_user("sales@mfg.test", "Sales", "PassSales!2026")
        .expect("sales");
    for (uid, role) in [
        (&admin.user_id, Role::Admin),
        (&eng.user_id, Role::Engineer),
        (&sales.user_id, Role::SalesRep),
    ] {
        auth.grant_membership(uid, "mfg", vec![role], vec![], vec![])
            .expect("grant");
    }
    let admin_tok = format!(
        "Bearer {}",
        auth.mint_api_token(&admin.user_id, "mfg", "admin", vec![Role::Admin], vec![], vec![], None)
            .expect("admin tok")
            .raw_token
    );
    let eng_tok = format!(
        "Bearer {}",
        auth.mint_api_token(&eng.user_id, "mfg", "eng", vec![Role::Engineer], vec![], vec![], None)
            .expect("eng tok")
            .raw_token
    );
    let sales_tok = format!(
        "Bearer {}",
        auth.mint_api_token(&sales.user_id, "mfg", "sales", vec![Role::SalesRep], vec![], vec![], None)
            .expect("sales tok")
            .raw_token
    );

    let app = App::new(auth, tenants, CorsPolicy::for_local_port(3480), false);
    let router = build_router(app);
    let (st, _, spec) = send_json(
        &router,
        json_req(Method::GET, "/api/openapi.json", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Tenant health/profile & member roster inspection + update.
    let (st, _, tenant_info) = send_json(
        &router,
        json_req(Method::GET, "/api/tenants/mfg", Some(&sales_tok), None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tenant_info}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}", Method::GET, st, &tenant_info);
    assert_eq!(tenant_info["data"]["default_area"], "engineering");
    assert!(tenant_info["data"].get("db_path").is_none() || tenant_info["data"]["db_path"].is_null());

    let (st, _, members) = send_json(
        &router,
        json_req(Method::GET, "/api/tenants/mfg/members", Some(&admin_tok), None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{members}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/members", Method::GET, st, &members);
    assert_eq!(members["data"]["members"].as_array().expect("members array").len(), 3);

    let (st, _, updated_member) = send_json(
        &router,
        json_req(
            Method::PUT,
            &format!("/api/tenants/mfg/members/{}", eng.user_id),
            Some(&admin_tok),
            None,
            Some(json!({ "roles": ["engineer", "quality_inspector"] })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated_member}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/members/{user_id}",
        Method::PUT,
        st,
        &updated_member,
    );
    assert_eq!(
        updated_member["data"]["member"]["roles"]
            .as_array()
            .expect("roles")
            .len(),
        2
    );

    // Seed company, plant, items, and released BOM.
    let (st, _, co) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/companies",
            Some(&admin_tok),
            None,
            Some(json!({
                "company_code": "US01",
                "legal_name": "MFG Corp",
                "business_profile": "enterprise_mfg",
                "base_currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{co}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/master/{kind}", Method::POST, st, &co);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/plants",
            Some(&admin_tok),
            None,
            Some(json!({
                "plant_id": "US-01",
                "company": "US01",
                "name": "Main Plant",
                "country_iso2": "US",
                "timezone": "America/Detroit",
                "calendar_code": "US-5D"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _, err_sales_item) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/items",
            Some(&sales_tok),
            None,
            Some(json!({
                "id": "NOPE",
                "company": "US01",
                "sku": "N1",
                "name": "Blocked",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "1.000000",
                "default_sell_price": "2.00"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_sales_item}");

    for item in [
        json!({
            "id": "PUMP-100",
            "company": "US01",
            "sku": "P100",
            "name": "Pump 100",
            "kind": "manufactured",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "100.000000",
            "default_sell_price": "250.00",
            "revision": "A"
        }),
        json!({
            "id": "SEAL-01",
            "company": "US01",
            "sku": "S01",
            "name": "Viton Seal",
            "kind": "purchased",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "2.500000",
            "default_sell_price": "5.00",
            "material_status": "01"
        }),
    ] {
        let (st, _, res) = send_json(
            &router,
            json_req(Method::POST, "/api/tenants/mfg/master/items", Some(&eng_tok), None, Some(item)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{res}");
    }

    let (st, _, bom_a) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/boms",
            Some(&eng_tok),
            None,
            Some(json!({
                "id": "BOM-P100-A",
                "company": "US01",
                "plant_id": "US-01",
                "parent_item_id": "PUMP-100",
                "revision": "A",
                "base_qty": "1",
                "lines": [{
                    "component_item_id": "SEAL-01",
                    "qty_per": "2",
                    "unit": "ea",
                    "component_scrap_pct": "0"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{bom_a}");

    // Editing released Rev A BOM directly returns 409 CONFLICT.
    let (st, _, rel_conflict) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/mfg/master/boms/BOM-P100-A",
            Some(&eng_tok),
            None,
            Some(json!({
                "expected_version": 1,
                "data": {
                    "id": "BOM-P100-A",
                    "company": "US01",
                    "plant_id": "US-01",
                    "parent_item_id": "PUMP-100",
                    "revision": "A",
                    "base_qty": "1",
                    "lines": [{
                        "component_item_id": "SEAL-01",
                        "qty_per": "3",
                        "unit": "ea",
                        "component_scrap_pct": "0"
                    }]
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{rel_conflict}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/master/{kind}/{id}",
        Method::PUT,
        st,
        &rel_conflict,
    );

    let (st, _, wu) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/mfg/master/items/S01/where-used?company=US01",
            Some(&sales_tok),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wu}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/master/items/{id}/where-used",
        Method::GET,
        st,
        &wu,
    );
    assert_eq!(wu["data"]["total_parents"], 1);
    assert_eq!(wu["data"]["parents"][0]["parent_part_id"], "PUMP-100");

    let (st, _, tpl) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/accounts/apply-template",
            Some(&admin_tok),
            None,
            Some(json!({ "company": "US01", "business_profile": "enterprise_mfg" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tpl}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/master/accounts/apply-template",
        Method::POST,
        st,
        &tpl,
    );

    let (st, _, acct) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/accounts",
            Some(&admin_tok),
            None,
            Some(json!({
                "company": "US01",
                "code": "6950",
                "name": "Shop Consumables",
                "account_type": "expense",
                "is_control": false
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{acct}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/master/accounts",
        Method::POST,
        st,
        &acct,
    );

    let (st, _, seq) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/master/sequences/next",
            Some(&eng_tok),
            None,
            Some(json!({ "company": "US01", "prefix": "ECO", "year": 2026 })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{seq}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/master/sequences/next",
        Method::POST,
        st,
        &seq,
    );
    assert_eq!(seq["data"]["number"], "ECO-2026-0001");

    // Migrations: SAP LTMC dry-run with SalesRep denied before handler execution.
    let sap_payload = json!({
        "company": "US01",
        "plant": "US-01",
        "commit": false,
        "tables": {
            "MARA.csv": "MATNR,MAKTX,MTART,MEINS,STPRS\nSAP-PART-1,SAP Imported Bracket,FERT,EA,15.50\n"
        }
    });
    let (st, _, err_sales_mig) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/migrations/sap",
            Some(&sales_tok),
            None,
            Some(sap_payload.clone()),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_sales_mig}");

    let (st, _, sap_dry) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/migrations/sap",
            Some(&admin_tok),
            None,
            Some(sap_payload),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sap_dry}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/migrations/sap",
        Method::POST,
        st,
        &sap_dry,
    );
    assert_eq!(sap_dry["data"]["committed"], false);

    // Backup download (gzip + X-Bomcad-Sha256) and Admin-only restore round-trip.
    let (st, _, err_sales_backup) = send_json(
        &router,
        json_req(Method::GET, "/api/tenants/mfg/backup", Some(&sales_tok), None, None),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_sales_backup}");

    let (st, hdrs, archive_bytes) = send(
        &router,
        json_req(Method::GET, "/api/tenants/mfg/backup", Some(&admin_tok), None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(archive_bytes.len() > 20, "expected non-empty gzip archive");
    let sha = hdrs
        .get("x-bomcad-sha256")
        .and_then(|v| v.to_str().ok())
        .expect("x-bomcad-sha256 header");
    assert_eq!(sha.len(), 64);

    let restore_body = json!({ "archive_base64": BASE64.encode(&archive_bytes) });
    let (st, _, err_eng_restore) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/backups/restore",
            Some(&eng_tok),
            None,
            Some(restore_body.clone()),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_eng_restore}");

    let (st, _, restored) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/mfg/backups/restore",
            Some(&admin_tok),
            None,
            Some(restore_body),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{restored}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/backups/restore",
        Method::POST,
        st,
        &restored,
    );
    assert_eq!(restored["data"]["restored"], true);
}

#[tokio::test]
async fn end_to_end_sample_workspaces_overview_sse_and_odata_bridge() {
    let dir = tempfile::tempdir().expect("tempdir");
    let auth_store = AuthStore::open_in_memory().expect("auth store");
    let auth = Arc::new(AuthService::multi_user(auth_store));
    let tenants = Arc::new(TenantRegistry::open(dir.path()).expect("registry"));

    let owner = auth
        .register_user("owner@samples.test", "Owner", "PassOwner!2026")
        .expect("owner");
    let sess = auth
        .authenticate_password("owner@samples.test", "PassOwner!2026")
        .expect("session");
    let cookie = format!("{}={}", bomcad_auth::SESSION_COOKIE_NAME, sess.raw_token);

    let app = App::new(auth.clone(), tenants, CorsPolicy::for_local_port(3480), false);
    let router = build_router(app);
    let (st, _, spec) = send_json(
        &router,
        json_req(Method::GET, "/api/openapi.json", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Seed a real hardware_d2c workspace and verify reuse_existing works.
    let (st, _, seeded) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/seed-sample",
            None,
            Some(&cookie),
            Some(json!({ "sample": "hardware_d2c", "slug": "sunpulse-test" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{seeded}");
    assert_matches_openapi(&spec, "/api/tenants/seed-sample", Method::POST, st, &seeded);
    assert_eq!(seeded["data"]["slug"], "sunpulse-test");
    assert_eq!(seeded["data"]["company_code"], "SP01");

    // Reusing an existing sample tenant returns 200 OK instead of 201 Created.
    let (st, _, reused) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/seed-sample",
            None,
            Some(&cookie),
            Some(json!({
                "sample": "hardware_d2c",
                "slug": "sunpulse-test",
                "reuse_existing": true
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reused}");
    assert_matches_openapi(&spec, "/api/tenants/seed-sample", Method::POST, st, &reused);
    assert_eq!(reused["data"]["reused"], true);

    // Cross-domain overview reflects live Books balances and pending proposal count.
    let (st, _, overview) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/sunpulse-test/overview",
            None,
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{overview}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/overview",
        Method::GET,
        st,
        &overview,
    );
    assert_eq!(overview["data"]["pending_proposals"], 1);
    assert_eq!(overview["data"]["books"]["ledger_balanced"], true);

    // SSE stream emits initial connected event immediately.
    let (st, hdrs, sse_first) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/sunpulse-test/events",
            None,
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ct = hdrs
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.starts_with("text/event-stream"), "got content-type {ct}");
    let sse_text = String::from_utf8_lossy(&sse_first);
    assert!(sse_text.contains("event: connected"), "sse={sse_text}");
    assert!(sse_text.contains("sunpulse-test"), "sse={sse_text}");

    // OData v4 bridge: $metadata XML, live A_Product list, and Agent rejected on POST A_SalesOrder.
    let (st, _, meta_bytes) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/sunpulse-test/odata/$metadata",
            None,
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&meta_bytes).contains("A_Product"));

    let (st, _, products) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/sunpulse-test/odata/API_PRODUCT_SRV/A_Product?$top=2",
            None,
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{products}");
    assert_eq!(products["value"].as_array().expect("value array").len(), 2);

    let agent_tok = format!(
        "Bearer {}",
        auth.mint_agent_token(&owner.user_id, "sunpulse-test", "odata-agent", vec![], vec![], None)
            .expect("agent tok")
            .raw_token
    );
    let (st, _, err_agent) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/sunpulse-test/odata/API_SALES_ORDER_SRV/A_SalesOrder",
            Some(&agent_tok),
            None,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_agent}");
}
