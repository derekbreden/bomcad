mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE};
use axum::http::{Method, Request, StatusCode};
use bomcad_auth::SESSION_COOKIE_NAME;
use bomcad_erp_core::Role;
use bomcad_http::routes::build_http_router;
use bomcad_http::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send, send_json};

#[tokio::test]
async fn end_to_end_finance_books_op_bridge_cpa_exports_and_multi_tenant_consolidation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_http_router(app.clone());
    let spec = openapi_json(&route_table());

    // 1. Create two tenants (`farm-a` ag_farm and `llc-b` manufacturing) and users across roles.
    for (slug, legal_name, co, profile) in [
        ("farm-a", "Callahan Family Farm LLC", "FA01", "ag_farm"),
        ("llc-b", "Callahan Grain Storage LLC", "LB01", "enterprise_mfg"),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants",
                Some(&owner_auth),
                None,
                Some(json!({
                    "slug": slug,
                    "legal_name": legal_name,
                    "company_code": co,
                    "business_profile": profile,
                    "currency": "USD"
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");

        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                &format!("/api/tenants/{slug}/master/companies"),
                Some(&owner_auth),
                None,
                Some(json!({
                    "company_code": co,
                    "legal_name": legal_name,
                    "country_iso2": "US",
                    "base_currency": "USD",
                    "business_profile": profile
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");
    }

    let acct_user = app
        .auth()
        .register_user("cpa@farm.example", "Clara Accountant", "AcctPass!2026")
        .unwrap();
    let sales_user = app
        .auth()
        .register_user("sam@farm.example", "Sam Sales", "SalesPass!2026")
        .unwrap();
    let auditor_user = app
        .auth()
        .register_user("aud@farm.example", "Alex Auditor", "AudPass!2026")
        .unwrap();

    // Accountant belongs to both tenants; SalesRep and Auditor belong only to `farm-a`.
    app.auth()
        .grant_membership(&acct_user.user_id, "farm-a", vec![Role::Accountant], vec![], vec![])
        .unwrap();
    app.auth()
        .grant_membership(&acct_user.user_id, "llc-b", vec![Role::Accountant], vec![], vec![])
        .unwrap();
    app.auth()
        .grant_membership(&sales_user.user_id, "farm-a", vec![Role::SalesRep], vec![], vec![])
        .unwrap();
    app.auth()
        .grant_membership(&auditor_user.user_id, "farm-a", vec![Role::Auditor], vec![], vec![])
        .unwrap();

    let acct_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("cpa@farm.example", "AcctPass!2026")
            .unwrap()
            .raw_token
    );
    let sales_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("sam@farm.example", "SalesPass!2026")
            .unwrap()
            .raw_token
    );
    let auditor_cookie = format!(
        "{SESSION_COOKIE_NAME}={}",
        app.auth()
            .authenticate_password("aud@farm.example", "AudPass!2026")
            .unwrap()
            .raw_token
    );
    let pinned_acct_tok = app
        .auth()
        .mint_api_token(
            &acct_user.user_id,
            "farm-a",
            "farm-a-only",
            vec![Role::Accountant],
            vec![],
            vec![],
            None,
        )
        .unwrap();
    let pinned_acct_auth = format!("Bearer {}", pinned_acct_tok.raw_token);
    let agent_tok = app
        .auth()
        .mint_agent_token(&acct_user.user_id, "farm-a", "copilot", vec![], vec![], None)
        .unwrap();
    let agent_auth = format!("Bearer {}", agent_tok.raw_token);

    // 2. Manual journal posting, listing, trial balance, statements, Schedule F, dimension P&L, and reversal.
    let (st, _, r_je) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/journal",
            None,
            Some(&acct_cookie),
            Some(json!({
                "company": "FA01",
                "date": "2026-03-15",
                "memo": "Corn crop sale proceeds",
                "lines": [
                    { "account": "1000", "debit": "12500.00", "credit": "0.00", "dimensions": { "enterprise": "Corn" } },
                    { "account": "4000", "debit": "0.00", "credit": "12500.00", "dimensions": { "enterprise": "Corn" } }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_je}");
    let posted_entry_id = r_je["data"]["entry"]["id"].as_str().unwrap().to_string();
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/journal",
        Method::POST,
        st,
        &r_je,
    );

    // Seed a balancing journal in `llc-b` for multi-LLC consolidation.
    let (st, _, r_b_je) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/llc-b/finance/journal",
            None,
            Some(&acct_cookie),
            Some(json!({
                "company": "LB01",
                "date": "2026-03-16",
                "memo": "Grain bin lease cash deposit",
                "lines": [
                    { "account": "1000", "debit": "5000.00", "credit": "0.00" },
                    { "account": "4000", "debit": "0.00", "credit": "5000.00" }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_b_je}");

    let (st, _, r_jlist) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/journal?company=FA01&limit=20",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_jlist}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/journal",
        Method::GET,
        st,
        &r_jlist,
    );

    let (st, _, r_tb) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/trial-balance?company=FA01&as_of=2026-03-31",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_tb}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/trial-balance",
        Method::GET,
        st,
        &r_tb,
    );

    let (st, _, r_stmt) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/statements?company=FA01&basis=cash&tax_year=2026",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_stmt}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/statements",
        Method::GET,
        st,
        &r_stmt,
    );

    let (st, _, r_sf) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/schedule-f?company=FA01&tax_year=2026",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_sf}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/schedule-f",
        Method::GET,
        st,
        &r_sf,
    );

    let (st, _, r_dim) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/dimension-pnl?company=FA01&dimension=enterprise&tax_year=2026",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_dim}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/dimension-pnl",
        Method::GET,
        st,
        &r_dim,
    );

    // Post a small temporary entry and reverse it so we keep the main entry live for consolidation.
    let (st, _, r_tmp) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/journal",
            None,
            Some(&acct_cookie),
            Some(json!({
                "company": "FA01",
                "date": "2026-03-18",
                "memo": "Temp accrual to reverse",
                "lines": [
                    { "account": "1000", "debit": "100.00", "credit": "0.00" },
                    { "account": "4000", "debit": "0.00", "credit": "100.00" }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_tmp}");
    let tmp_id = r_tmp["data"]["entry"]["id"].as_str().unwrap().to_string();
    assert_ne!(tmp_id, posted_entry_id);

    let (st, _, r_rev) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/farm-a/finance/journal/{tmp_id}/reverse"),
            None,
            Some(&acct_cookie),
            Some(json!({
                "company": "FA01",
                "date": "2026-03-19",
                "reason": "Duplicate entry"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_rev}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/journal/{id}/reverse",
        Method::POST,
        st,
        &r_rev,
    );

    // 3. Period close and reopen.
    let (st, _, r_close) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/periods/2026-01/close",
            None,
            Some(&acct_cookie),
            Some(json!({ "company": "FA01", "require_bank_reconciliation": false })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_close}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/periods/{period}/close",
        Method::POST,
        st,
        &r_close,
    );

    let (st, _, r_reopen) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/periods/2026-01/reopen",
            None,
            Some(&acct_cookie),
            Some(json!({ "company": "FA01", "reason": "Late fuel receipt" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_reopen}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/periods/{period}/reopen",
        Method::POST,
        st,
        &r_reopen,
    );

    // 4. Statutory 1099 summary, payroll filing summary, and 1099-IRIS export.
    let (st, _, r_1099) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/1099-summary?company=FA01&year=2026",
            None,
            Some(&auditor_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_1099}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/1099-summary",
        Method::GET,
        st,
        &r_1099,
    );

    let (st, _, r_pay) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/finance/payroll-filing-summary?company=FA01&year=2026",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_pay}");
    assert_eq!(r_pay["data"]["year"], 2026);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/payroll-filing-summary",
        Method::GET,
        st,
        &r_pay,
    );

    // Blank payer EIN fails closed with 422 PAYER_EIN_MISSING unless preview=true.
    let (st, _, r_iris_err) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/1099-iris",
            None,
            Some(&acct_cookie),
            Some(json!({ "company": "FA01", "tax_year": 2026, "format": "csv" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{r_iris_err}");
    assert_eq!(r_iris_err["error"]["code"], "PAYER_EIN_MISSING");

    let (st, _, r_iris_prev) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/1099-iris",
            None,
            Some(&acct_cookie),
            Some(json!({ "company": "FA01", "tax_year": 2026, "format": "xml", "preview": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_iris_prev}");
    assert_eq!(r_iris_prev["data"]["format"], "xml");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/1099-iris",
        Method::POST,
        st,
        &r_iris_prev,
    );

    // 5. Accountant ZIP download (real binary ZIP + X-Bomcad-Sha256) and CPA adjustments import (JSON + text/csv).
    let (st, hdrs, zip_bytes) = send(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/farm-a/exports/accountant/download?company=FA01&tax_year=2026",
            None,
            Some(&acct_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/zip")
    );
    assert!(
        hdrs.get("x-bomcad-sha256")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.len() == 64),
        "expected 64-hex x-bomcad-sha256 header"
    );
    assert!(zip_bytes.starts_with(b"PK\x03\x04"), "expected valid ZIP magic bytes");

    let csv_json = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo\n\
                    2026-04-01,CPA-ADJ-1,1000,250.00,0.00,Corn,CPA adjustment\n\
                    2026-04-01,CPA-ADJ-1,4000,0.00,250.00,Corn,CPA adjustment\n";
    let (st, _, r_cpa_json) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/exports/accountant/adjustments",
            None,
            Some(&acct_cookie),
            Some(json!({ "company": "FA01", "csv_text": csv_json })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r_cpa_json}");
    assert_eq!(r_cpa_json["data"]["posted_count"], 1);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/exports/accountant/adjustments",
        Method::POST,
        st,
        &r_cpa_json,
    );

    let csv_raw = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo\n\
                   2026-04-02,CPA-ADJ-2,1000,125.00,0.00,Corn,Raw CSV adjustment\n\
                   2026-04-02,CPA-ADJ-2,4000,0.00,125.00,Corn,Raw CSV adjustment\n";
    let raw_req = Request::builder()
        .method(Method::POST)
        .uri("/api/tenants/farm-a/exports/accountant/adjustments")
        .header(COOKIE, &acct_cookie)
        .header(CONTENT_TYPE, "text/csv; charset=utf-8")
        .body(Body::from(csv_raw))
        .unwrap();
    let (st, _, body_bytes) = send(&router, raw_req).await;
    let r_cpa_raw: Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(st, StatusCode::CREATED, "{r_cpa_raw}");
    assert_eq!(r_cpa_raw["data"]["posted_count"], 1);

    // 6. Books op-bridge: overview, schedule_f, host-path blocking, and per-op RBAC enforcement.
    let (st, _, r_ov) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/books/op/books.overview",
            None,
            Some(&acct_cookie),
            Some(json!({ "company": "FA01", "tax_year": 2026 })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_ov}");
    assert_eq!(r_ov["data"]["tax_year"], 2026);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/books/op/{op}",
        Method::POST,
        st,
        &r_ov,
    );

    let (st, _, r_blocked) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/books/op/books.vault.create",
            None,
            Some(&acct_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r_blocked}");

    // Sensitive export op inside books/op blocks SalesRep and Agent, allows Auditor.
    for (label, auth, cookie) in [
        ("sales", None, Some(sales_cookie.as_str())),
        ("agent", Some(agent_auth.as_str()), None),
    ] {
        let (st, _, r) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/farm-a/books/op/books.1099.summary",
                auth,
                cookie,
                Some(json!({ "company": "FA01", "year": 2026 })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{label} must be blocked: {r}");
    }

    let (st, _, r_aud_1099) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/books/op/books.1099.summary",
            None,
            Some(&auditor_cookie),
            Some(json!({ "company": "FA01", "year": 2026 })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_aud_1099}");

    // Mutating op blocks Agent and Auditor.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/books/op/books.journal.post",
            Some(&agent_auth),
            None,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/books/op/books.journal.post",
            None,
            Some(&auditor_cookie),
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 7. Multi-LLC balance sheet consolidation: succeeds for authorized dual-tenant session,
    // fails closed for single-tenant member and tenant-pinned API token.
    let (st, _, r_cons) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/consolidation",
            None,
            Some(&acct_cookie),
            Some(json!({
                "tenant_slugs": ["farm-a", "llc-b"],
                "as_of": "2026-04-30"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r_cons}");
    assert_eq!(r_cons["data"]["tenant_slugs"], json!(["farm-a", "llc-b"]));
    assert_eq!(r_cons["data"]["companies"], json!(["FA01", "LB01"]));
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/finance/consolidation",
        Method::POST,
        st,
        &r_cons,
    );

    // Unauthorized cross-tenant consolidation fails closed with 403.
    let (st, _, r_cons_forb) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/farm-a/finance/consolidation",
            None,
            Some(&sales_cookie),
            Some(json!({ "tenant_slugs": ["farm-a", "llc-b"] })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r_cons_forb}");

    // Tenant-pinned API token cannot attach a second tenant slug.
    let pinned_req = Request::builder()
        .method(Method::POST)
        .uri("/api/tenants/farm-a/finance/consolidation")
        .header(AUTHORIZATION, &pinned_acct_auth)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({ "tenant_slugs": ["farm-a", "llc-b"] })).unwrap(),
        ))
        .unwrap();
    let (st, _, _) = send(&router, pinned_req).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}
