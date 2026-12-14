mod common;

use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, Request, StatusCode};
use bomcad_erp_core::Role;
use bomcad_server::build_router;
use bomcad_server::{ServerConfig, boot_local_workspace, openapi_json, route_table};
use bomcad_integrations::adapters::commerce_shipping_comms::sign_shopify_webhook;
use bomcad_integrations::adapters::payments::sign_stripe_webhook;
use chrono::Utc;
use serde_json::json;

use common::{assert_matches_openapi, json_req, send, send_json};

#[tokio::test]
async fn end_to_end_proposals_lifecycle_and_analyzers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    // Seed a sample manufacturing tenant with items, BOMs, vendors, POs, and open sales orders.
    let (st, _, seeded) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/seed-sample",
            Some(&owner_auth),
            None,
            Some(json!({ "sample": "enterprise_mfg", "slug": "pilot-mfg" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{seeded}");
    let company = seeded["data"]["company_code"]
        .as_str()
        .expect("seeded company_code")
        .to_string();

    // Fetch two active COA account codes from the seeded tenant.
    let (st, _, accts) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/pilot-mfg/master/accounts?company={company}"),
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{accts}");
    let acct_codes: Vec<String> = accts["data"]["accounts"]
        .as_array()
        .or_else(|| accts["data"].as_array())
        .expect("accounts array")
        .iter()
        .filter_map(|a| {
            a["data"]["code"]
                .as_str()
                .or_else(|| a["code"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    let dr_acct = acct_codes.first().expect("debit account").clone();
    let cr_acct = acct_codes.get(1).expect("credit account").clone();

    // Mint an agent bearer token on pilot-mfg.
    let (st, _, tok) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/tokens",
            Some(&owner_auth),
            None,
            Some(json!({ "label": "planner-agent", "is_agent": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{tok}");
    let agent_auth = format!("Bearer {}", tok["data"]["token"].as_str().expect("token"));

    // 1. Agent stages a journal proposal (allowed via WriteDraft).
    let (st, _, staged) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals",
            Some(&agent_auth),
            None,
            Some(json!({
                "id": "PROP-ACC-001",
                "area": "books",
                "kind": "journal",
                "company": company,
                "title": "Accrue tooling expense",
                "summary": "Month-end accrual",
                "payload": {
                    "date": "2026-06-15",
                    "description": "Tooling accrual",
                    "currency": "USD",
                    "lines": [
                        { "account": dr_acct, "debit": "250.00", "credit": "0" },
                        { "account": cr_acct, "debit": "0", "credit": "250.00" }
                    ]
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{staged}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/proposals", Method::POST, st, &staged);
    assert_eq!(staged["data"]["proposal"]["id"], "PROP-ACC-001");
    assert_eq!(staged["data"]["proposal"]["source"], "external_agent");
    assert!(staged["data"]["deep_link"].is_object(), "{staged}");

    // 2. Agent is rejected (403) on approve, reject, execute, and batch endpoints.
    for uri in [
        "/api/tenants/pilot-mfg/proposals/PROP-ACC-001/approve",
        "/api/tenants/pilot-mfg/proposals/PROP-ACC-001/reject",
        "/api/tenants/pilot-mfg/proposals/PROP-ACC-001/execute",
        "/api/tenants/pilot-mfg/proposals/batch-approve",
        "/api/tenants/pilot-mfg/proposals/batch-approve-and-execute",
    ] {
        let (st, _, err) = send_json(
            &router,
            json_req(
                Method::POST,
                uri,
                Some(&agent_auth),
                None,
                Some(json!({ "proposal_ids": ["PROP-ACC-001"], "reason": "nope" })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "agent must get 403 on {uri}: {err}");
    }

    // 3. List proposals includes the staged proposal and summary.
    let (st, _, list_body) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/pilot-mfg/proposals?area=books",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_body}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/proposals", Method::GET, st, &list_body);
    assert!(list_body["data"]["count"].as_u64().unwrap_or(0) >= 1);

    // 4. Human approves and executes the proposal; repeat execution yields 409 Conflict.
    let (st, _, approved) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals/PROP-ACC-001/approve",
            Some(&owner_auth),
            None,
            Some(json!({ "note": "Verified against invoice" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["data"]["proposal"]["status"], "approved");

    let (st, _, executed) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals/PROP-ACC-001/execute",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{executed}");
    assert_eq!(executed["data"]["proposal"]["status"], "executed");

    let (st, _, conflict) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals/PROP-ACC-001/execute",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{conflict}");

    // 5. Stage a second proposal and reject it cleanly.
    let (st, _, staged2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PROP-REJ-001",
                "area": "books",
                "kind": "journal",
                "company": company,
                "title": "Duplicate entry",
                "payload": {
                    "date": "2026-06-16",
                    "description": "Duplicate",
                    "currency": "USD",
                    "lines": [
                        { "account": dr_acct, "debit": "50.00", "credit": "0" },
                        { "account": cr_acct, "debit": "0", "credit": "50.00" }
                    ]
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{staged2}");

    let (st, _, rejected) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals/PROP-REJ-001/reject",
            Some(&owner_auth),
            None,
            Some(json!({ "reason": "Duplicate accrual" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["data"]["proposal"]["status"], "rejected");

    // 6. Stage a third proposal and run batch-approve-and-execute.
    let (st, _, staged3) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals",
            Some(&owner_auth),
            None,
            Some(json!({
                "id": "PROP-BATCH-001",
                "area": "books",
                "kind": "journal",
                "company": company,
                "title": "Batch accrual",
                "payload": {
                    "date": "2026-06-17",
                    "description": "Batch accrual",
                    "currency": "USD",
                    "lines": [
                        { "account": dr_acct, "debit": "100.00", "credit": "0" },
                        { "account": cr_acct, "debit": "0", "credit": "100.00" }
                    ]
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{staged3}");

    let (st, _, batch_exec) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/proposals/batch-approve-and-execute",
            Some(&owner_auth),
            None,
            Some(json!({ "proposal_ids": ["PROP-BATCH-001"] })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{batch_exec}");
    assert_eq!(batch_exec["data"]["approved_count"], 1);
    assert_eq!(batch_exec["data"]["executed_count"], 1);

    // 7. Run Shortage Analyzer over live enterprise_mfg data.
    let (st, _, shortage) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/analyzers/shortage",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": company,
                "planning_date": "2026-06-01",
                "lead_time_delta_days": 5,
                "stage_proposals": false
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{shortage}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/analyzers/shortage",
        Method::POST,
        st,
        &shortage,
    );
    assert_eq!(shortage["data"]["analyzer"], "shortage_and_3d_fit");

    // 8. Run Invoice-Match Analyzer with a JSON invoice payload (unlinked PO -> blocked).
    let (st, _, inv_match) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/analyzers/invoice-match",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": company,
                "format": "json",
                "invoice_json": {
                    "invoice_id": "INV-TEST-99",
                    "po_id": "PO-NONEXISTENT-99",
                    "vendor_id": "V-APEX",
                    "total": "450.00"
                }
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv_match}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/analyzers/invoice-match",
        Method::POST,
        st,
        &inv_match,
    );
    assert_eq!(inv_match["data"]["blocked_count"], 1);

    // 9. Run SAP Shadow Audit Analyzer over live tenant state.
    let (st, _, sap_audit) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/pilot-mfg/analyzers/sap-audit",
            Some(&owner_auth),
            None,
            Some(json!({ "company": company, "stage_proposals": false })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sap_audit}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/analyzers/sap-audit",
        Method::POST,
        st,
        &sap_audit,
    );
    assert_eq!(sap_audit["data"]["analyzer"], "sap_shadow_audit");
}

#[tokio::test]
async fn end_to_end_integrations_vault_nacha_nexus_1099_and_signed_webhooks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let app = booted.app;
    let router = build_router(app.clone());
    let spec = openapi_json(&route_table());

    // Seed a D2C hardware sample tenant for realistic Books + Nexus + 1099 state.
    let (st, _, seeded) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/seed-sample",
            Some(&owner_auth),
            None,
            Some(json!({ "sample": "hardware_d2c", "slug": "d2c-shop" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{seeded}");

    // 1. Adapter status catalog lists adapters cleanly.
    let (st, _, status_body) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/d2c-shop/integrations/status",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{status_body}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/integrations/status",
        Method::GET,
        st,
        &status_body,
    );
    assert!(status_body["data"]["adapter_count"].as_u64().unwrap_or(0) > 0);

    // 2. Payment link & sync fail closed with 422 INTEGRATION_NOT_CONFIGURED when unconfigured.
    let (st, _, not_cfg) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/integrations/payments/link",
            Some(&owner_auth),
            None,
            Some(json!({
                "provider": "stripe",
                "invoice_id": "INV-100",
                "amount": "99.00",
                "currency": "USD",
                "description": "Valve order",
                "success_url": "https://app.example.com/paid",
                "cancel_url": "https://app.example.com/cancel",
                "idempotency_key": "idem-link-100"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{not_cfg}");
    assert_eq!(not_cfg["error"]["code"], "INTEGRATION_NOT_CONFIGURED");

    let (st, _, sync_not_cfg) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/integrations/sync/plaid",
            Some(&owner_auth),
            None,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{sync_not_cfg}");
    assert_eq!(sync_not_cfg["error"]["code"], "INTEGRATION_NOT_CONFIGURED");

    // 3. Store Stripe & Shopify webhook secrets in encrypted tenant vault (never returned in plaintext).
    let stripe_secret = "whsec_live_test_secret_123456";
    let (st, _, put_stripe) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/d2c-shop/integrations/credentials/stripe",
            Some(&owner_auth),
            None,
            Some(json!({ "webhook_secret": stripe_secret })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{put_stripe}");
    assert_eq!(put_stripe["data"]["configured"], true);
    assert!(!put_stripe.to_string().contains(stripe_secret));

    let shopify_secret = "shpss_test_secret_abcdef";
    let (st, _, put_shopify) = send_json(
        &router,
        json_req(
            Method::PUT,
            "/api/tenants/d2c-shop/integrations/credentials/shopify",
            Some(&owner_auth),
            None,
            Some(json!({ "webhook_secret": shopify_secret })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{put_shopify}");

    let (st, _, creds_list) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/d2c-shop/integrations/credentials",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{creds_list}");
    assert_eq!(creds_list["data"]["credentials"].as_array().map(Vec::len), Some(2));
    assert!(!creds_list.to_string().contains(stripe_secret));
    assert!(!creds_list.to_string().contains(shopify_secret));

    // 4. Signed Stripe webhook: unsigned -> 401; valid HMAC -> 200 (processed); replay -> duplicate: true.
    let stripe_payload = json!({
        "id": "evt_test_001",
        "type": "payment_intent.succeeded",
        "created": Utc::now().timestamp(),
        "data": {
            "object": {
                "amount_received": 12500,
                "customer_email": "buyer@example.com",
                "metadata": { "tenant": "d2c-shop" }
            }
        }
    });
    let stripe_bytes = serde_json::to_vec(&stripe_payload).expect("stripe bytes");

    let (st, _, _) = send_json(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/tenants/d2c-shop/webhooks/stripe")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(stripe_bytes.clone()))
            .expect("req"),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let now_ts = Utc::now().timestamp();
    let sig_hdr = sign_stripe_webhook(stripe_secret, now_ts, &stripe_bytes).expect("sign stripe");

    let (st, _, wh_ok) = send_json(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/tenants/d2c-shop/webhooks/stripe")
            .header(CONTENT_TYPE, "application/json")
            .header("stripe-signature", &sig_hdr)
            .body(Body::from(stripe_bytes.clone()))
            .expect("req"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wh_ok}");
    assert_eq!(wh_ok["data"]["verified"], true);
    assert_eq!(wh_ok["data"]["duplicate"], false);

    // Replay same Stripe event -> atomic deduplication via webhook_idempotency.
    let (st, _, wh_dup) = send_json(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/webhooks/stripe")
            .header(CONTENT_TYPE, "application/json")
            .header("stripe-signature", &sig_hdr)
            .body(Body::from(stripe_bytes))
            .expect("req"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wh_dup}");
    assert_eq!(wh_dup["data"]["duplicate"], true);

    // Signed Shopify webhook routed via global /api/webhooks/shopify by vault signature matching.
    let shopify_payload = json!({
        "id": 9001,
        "name": "#1001",
        "created_at": "2026-06-15T12:00:00Z",
        "total_price": "199.50",
        "total_tax": "12.00",
        "email": "shopper@example.com",
        "financial_status": "paid"
    });
    let shopify_bytes = serde_json::to_vec(&shopify_payload).expect("shopify bytes");
    let shopify_hmac = sign_shopify_webhook(shopify_secret, &shopify_bytes).expect("sign shopify");
    let (st, _, shop_wh) = send_json(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/webhooks/shopify")
            .header(CONTENT_TYPE, "application/json")
            .header("x-shopify-hmac-sha256", &shopify_hmac)
            .header("x-shopify-topic", "orders/paid")
            .body(Body::from(shopify_bytes))
            .expect("req"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{shop_wh}");
    assert_eq!(shop_wh["data"]["verified"], true);
    assert_eq!(shop_wh["data"]["tenant"], "d2c-shop");

    // 5. Delete Stripe credential and confirm deleted == true.
    let (st, _, del_body) = send_json(
        &router,
        json_req(
            Method::DELETE,
            "/api/tenants/d2c-shop/integrations/credentials/stripe",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del_body}");
    assert_eq!(del_body["data"]["deleted"], true);

    // 6. Generate NACHA ACH batch in JSON and file download modes.
    let nacha_req = json!({
        "immediate_destination": "021000021",
        "immediate_origin": "1234567890",
        "immediate_destination_name": "FIRST BANK",
        "immediate_origin_name": "SOLAR D2C LLC",
        "file_creation_datetime": "2026-06-18T10:30:00",
        "batches": [
            {
                "sec_code": "PPD",
                "company_name": "SOLAR D2C LLC",
                "company_id": "1234567890",
                "company_entry_description": "VENDORPAY",
                "effective_entry_date": "2026-06-20",
                "originating_dfi_id": "02100002",
                "entries": [
                    {
                        "transaction_code": "checking_credit",
                        "receiving_dfi_routing": "021000021",
                        "dfi_account_number": "9876543210",
                        "amount": "250.00",
                        "individual_id": "V-001",
                        "individual_name": "ACME PARTS"
                    }
                ]
            }
        ]
    });
    let (st, _, nacha_json) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/integrations/nacha?format=json",
            Some(&owner_auth),
            None,
            Some(nacha_req.clone()),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{nacha_json}");
    assert_eq!(nacha_json["data"]["entry_count"], 1);

    let (st, hdrs, nacha_bytes) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/integrations/nacha?download=true",
            Some(&owner_auth),
            None,
            Some(nacha_req),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs.contains_key("x-bomcad-sha256"));
    assert!(!nacha_bytes.is_empty());

    // 7. 50-state Nexus summary & explicit evaluation.
    let (st, _, nexus) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/d2c-shop/integrations/nexus/summary?year=2026",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{nexus}");
    assert_eq!(nexus["data"]["states_evaluated"], 51);

    let (st, _, nexus_eval) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/integrations/nexus/evaluate",
            Some(&owner_auth),
            None,
            Some(json!({
                "as_of": "2026-06-18",
                "sales": [
                    {
                        "state": "CA",
                        "date": "2026-05-01",
                        "amount": "550000.00",
                        "transaction_count": 10
                    }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{nexus_eval}");

    // 8. 1099 IRIS live Books export via canonical /finance/1099-iris (CSV JSON + XML download)
    // and RBAC enforcement (read-only user + agent token both receive 403; removed duplicate path returns 404).
    let (st, _, removed_iris) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/integrations/1099/iris?format=csv",
            Some(&owner_auth),
            None,
            Some(json!({ "tax_year": 2026 })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{removed_iris}");

    let operator = app
        .auth()
        .register_user("operator@d2c.test", "Shop Operator", "OpPass123!")
        .expect("register operator");
    app.auth()
        .grant_membership(
            &operator.user_id,
            "d2c-shop",
            vec![Role::ShopFloorOperator],
            vec![],
            vec![],
        )
        .expect("grant shop floor operator");
    let op_tok = app
        .auth()
        .mint_api_token(
            &operator.user_id,
            "d2c-shop",
            "op-tok",
            vec![Role::ShopFloorOperator],
            vec![],
            vec![],
            None,
        )
        .expect("operator token");
    let op_auth = format!("Bearer {}", op_tok.raw_token);
    let (st, _, op_denied) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/finance/1099-iris?format=csv",
            Some(&op_auth),
            None,
            Some(json!({ "tax_year": 2026, "preview": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{op_denied}");

    let agent_tok = app
        .auth()
        .mint_agent_token("local-owner", "d2c-shop", "iris-bot", vec![], vec![], None)
        .expect("agent token");
    let agent_auth = format!("Bearer {}", agent_tok.raw_token);
    let (st, _, agent_denied) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/finance/1099-iris?format=csv",
            Some(&agent_auth),
            None,
            Some(json!({ "tax_year": 2026, "preview": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{agent_denied}");

    let (st, _, iris_csv) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/finance/1099-iris?format=csv",
            Some(&owner_auth),
            None,
            Some(json!({ "tax_year": 2026, "preview": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{iris_csv}");
    assert_eq!(iris_csv["data"]["format"], "csv");

    let (st, hdrs, iris_xml) = send(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/d2c-shop/finance/1099-iris?format=xml&download=true",
            Some(&owner_auth),
            None,
            Some(json!({ "tax_year": 2026, "preview": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs.contains_key("x-bomcad-sha256"));
    assert!(String::from_utf8_lossy(&iris_xml).contains("<IRSubmission"));
}
