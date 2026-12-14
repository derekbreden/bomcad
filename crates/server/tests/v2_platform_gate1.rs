//! Wave 1 (`S1-PLATFORM`) Gate 1 end-to-end Axum `tower::ServiceExt` verification suite.
//!
//! Covers:
//! 1. `/api/v2/health` O(1) liveness with ZERO raw host paths and ZERO tenant data.
//! 2. Fail-closed auth: anonymous requests and forged `X-Bomcad-Role`/`X-Bomcad-Actor` headers -> `401`.
//! 3. Strict CORS allowlisting: disallowed `Origin: https://evil.example` receives ZERO
//!    `Access-Control-Allow-Origin` (even when mounted onto full `build_router`!), while allowed
//!    loopback origins receive exact match + `Access-Control-Allow-Credentials: true` + `Vary: Origin`.
//! 4. Multi-user registration, login cookie (`HttpOnly; SameSite=Lax`), tenant creation
//!    (`voss-farms` with `ag_farm` COA), O(1) scrubbed health, portable `.tar.gz` backup,
//!    and strict cross-tenant isolation (`user B` gets `403` and `GET /api/v2/tenants` hides `voss-farms`).
//! 5. Scoped Agent token (`bca_...`): `GET` succeeds (`200`), while `POST`/`PUT`/`DELETE` are strictly
//!    rejected with `403 FORBIDDEN`.
//! 6. Loopback single-owner token exchange -> session cookie -> full Create -> Get -> Update
//!    (CAS OCC + `409` on stale version) -> List -> Archive -> Restore round-trip across
//!    ALL 21 master entity types + editable COA CRUD + control-account protection + auto-numbering
//!    + per-tenant SSE notification delivery.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use bomcad_auth::{AuthMode, CorsPolicy, SESSION_COOKIE_NAME, TOKEN_PREFIX_AGENT};
use bomcad_erp_core::{
    AccountCode, AccountType, BinId, CompanyCode, Currency, CustomerId, EventEnvelope, EventStore,
    FiscalPeriod, JournalEntry, JournalLine, PartId, PlantId, Revision, SerialNo, StorageLocation,
    Unit, VendorId, accounts,
};
use bomcad_master::{
    AbcClass, BankAccountKind, BankConnectionRecord, BankFeedProvider, BomLineRecord, BomRecord,
    BusinessProfile, CompanyRecord, CustomerRecord, DepreciationMethod, FixedAssetRecord,
    FixedAssetStatus, Form1099Type, ItemKind, ItemRecord, LivestockClass, LoanKind, LoanRecord,
    LoanStatus, MasterEntity, PaymentFrequency, PlannedOrderKind, PlannedOrderRecord,
    PlannedOrderStatus, PlantRecord, PostalAddress, PurchaseOrderRecord, PurchaseOrderStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, QuoteEstimateRecord, QuoteMode,
    QuoteStatus, RecurringCadence, RecurringScheduleKind, RecurringScheduleRecord, RoutingOpRecord,
    RoutingRecord, SalesOrderRecord, SalesOrderStatus, ServiceItemRecord, ServiceRateKind,
    TaxFilingFrequency, TaxProfileRecord, UpsertAccountInput, VendorRecord, WarehouseBinRecord,
    WorkCenterRecord, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_server::{AppState, ServerConfig, V2State, build_router, v2_router};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tower::ServiceExt;

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req_body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(v).expect("serialize JSON request"))
        }
        None => Body::empty(),
    };
    let req = builder.body(req_body).expect("build request");
    let resp = app.clone().oneshot(req).await.expect("oneshot router");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read response body")
        .to_vec();
    (status, resp_headers, bytes)
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Value) {
    let (status, resp_headers, bytes) = send_req(app, method, uri, headers, body).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON response for {uri} (status {status}), got parse error {e}: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, resp_headers, parsed)
}

fn extract_cookie_pair(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::SET_COOKIE)
        .expect("expected Set-Cookie header")
        .to_str()
        .expect("valid UTF-8 Set-Cookie");
    assert!(raw.contains("HttpOnly"), "cookie must be HttpOnly: {raw}");
    assert!(
        raw.contains("SameSite=Lax"),
        "cookie must be SameSite=Lax: {raw}"
    );
    let pair = raw
        .split(';')
        .next()
        .expect("cookie key=val segment")
        .trim();
    assert!(
        pair.starts_with(&format!("{SESSION_COOKIE_NAME}=")),
        "expected {SESSION_COOKIE_NAME}=... cookie, got: {pair}"
    );
    pair.to_string()
}

// ============================================================================
// Gate 1 Tests 1, 2, 3: Health hygiene, Fail-closed auth, Strict CORS
// ============================================================================

#[tokio::test]
async fn gate1_health_fail_closed_auth_and_strict_cors_on_full_router() {
    let tmp = tempdir().expect("tempdir");
    // Mount through full `build_router` to verify `/api/v2/*` NEVER inherits legacy `CorsLayer::permissive()`!
    let app_state = with_env_lock(|| {
        AppState::open(ServerConfig::new(tmp.path()).with_v2_port(3480)).expect("open AppState")
    });
    let app = build_router(app_state);

    // 1. GET /api/v2/health -> 200, ZERO raw host paths, ZERO tenant names.
    let (st, _, health) = send_json(&app, Method::GET, "/api/v2/health", &[], None).await;
    assert_eq!(st, StatusCode::OK, "{health}");
    assert_eq!(health["ok"], true);
    assert_eq!(health["data"]["status"], "ok");
    assert_eq!(health["data"]["api_version"], "v2");
    assert_eq!(health["data"]["auth_mode"], "local_single_owner");

    let health_text = serde_json::to_string(&health).expect("serialize health");
    let tmp_path_str = tmp.path().display().to_string();
    assert!(
        !health_text.contains(&tmp_path_str),
        "health leaked temp path: {health_text}"
    );
    assert!(
        !health_text.contains("/Users/")
            && !health_text.contains("/var/")
            && !health_text.contains("/tmp/")
            && !health_text.contains("workspace.sqlite")
            && !health_text.contains("tenants"),
        "health must contain ZERO host paths or tenant data: {health_text}"
    );

    // 2. Anonymous GET /api/v2/tenants -> 401 UNAUTHORIZED.
    let (st, _, anon_body) = send_json(&app, Method::GET, "/api/v2/tenants", &[], None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{anon_body}");
    assert_eq!(anon_body["ok"], false);
    assert_eq!(anon_body["error"]["code"], "UNAUTHORIZED");

    // Forged legacy headers X-Bomcad-Role: admin + X-Bomcad-Actor: spoofed -> STILL 401 UNAUTHORIZED!
    let spoof_headers = [
        ("X-Bomcad-Role", "admin"),
        ("X-Bomcad-Actor", "spoofed"),
        ("X-Bomcad-Companies", "US01"),
        ("X-Bomcad-Plants", "US-01"),
    ];
    let (st, _, spoof_body) =
        send_json(&app, Method::GET, "/api/v2/tenants", &spoof_headers, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{spoof_body}");
    assert_eq!(spoof_body["ok"], false);
    assert_eq!(spoof_body["error"]["code"], "UNAUTHORIZED");

    // Spoofed headers on tenant-scoped route -> STILL 401 UNAUTHORIZED!
    let (st, _, spoof_master) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/any-tenant/master/customers",
        &spoof_headers,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{spoof_master}");
    assert_eq!(spoof_master["error"]["code"], "UNAUTHORIZED");

    // 3. Strict CORS on `/api/v2/*`:
    //    Disallowed Origin: https://evil.example gets ZERO Access-Control-Allow-Origin header.
    let (st_evil_get, hdrs_evil_get, _) = send_json(
        &app,
        Method::GET,
        "/api/v2/health",
        &[("Origin", "https://evil.example")],
        None,
    )
    .await;
    assert_eq!(st_evil_get, StatusCode::OK);
    assert!(
        hdrs_evil_get
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none(),
        "evil origin MUST NOT receive Access-Control-Allow-Origin: {hdrs_evil_get:?}"
    );
    assert!(
        hdrs_evil_get
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .is_none(),
        "evil origin MUST NOT receive Access-Control-Allow-Credentials"
    );

    // Disallowed OPTIONS preflight -> 403 FORBIDDEN + ZERO Access-Control-Allow-Origin.
    let (st_evil_opt, hdrs_evil_opt, evil_opt_body) = send_json(
        &app,
        Method::OPTIONS,
        "/api/v2/tenants",
        &[
            ("Origin", "https://evil.example"),
            ("Access-Control-Request-Method", "POST"),
        ],
        None,
    )
    .await;
    assert_eq!(st_evil_opt, StatusCode::FORBIDDEN, "{evil_opt_body}");
    assert_eq!(evil_opt_body["error"]["code"], "FORBIDDEN");
    assert!(
        hdrs_evil_opt
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none(),
        "evil preflight MUST NOT receive Access-Control-Allow-Origin"
    );

    // Allowed loopback Origin: http://127.0.0.1:3480 gets exact match + credentials + Vary: Origin.
    let (st_ok_get, hdrs_ok_get, _) = send_json(
        &app,
        Method::GET,
        "/api/v2/health",
        &[("Origin", "http://127.0.0.1:3480")],
        None,
    )
    .await;
    assert_eq!(st_ok_get, StatusCode::OK);
    assert_eq!(
        hdrs_ok_get
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("http://127.0.0.1:3480")
    );
    assert_eq!(
        hdrs_ok_get
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert!(
        hdrs_ok_get
            .get(header::VARY)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("Origin")),
        "expected Vary: Origin header: {hdrs_ok_get:?}"
    );

    // Allowed OPTIONS preflight -> 204 No Content + exact origin match.
    let (st_ok_opt, hdrs_ok_opt, _) = send_req(
        &app,
        Method::OPTIONS,
        "/api/v2/tenants",
        &[
            ("Origin", "http://localhost:3480"),
            ("Access-Control-Request-Method", "POST"),
        ],
        None,
    )
    .await;
    assert_eq!(st_ok_opt, StatusCode::NO_CONTENT);
    assert_eq!(
        hdrs_ok_opt
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:3480")
    );

    // Canonical v2 JSON 404 and 405 envelopes.
    let (st_404, _, body_404) =
        send_json(&app, Method::GET, "/api/v2/does-not-exist", &[], None).await;
    assert_eq!(st_404, StatusCode::NOT_FOUND, "{body_404}");
    assert_eq!(body_404["ok"], false);
    assert_eq!(body_404["error"]["code"], "NOT_FOUND");

    let (st_405, hdrs_405, body_405) =
        send_json(&app, Method::DELETE, "/api/v2/health", &[], None).await;
    assert_eq!(st_405, StatusCode::METHOD_NOT_ALLOWED, "{body_405}");
    assert_eq!(body_405["ok"], false);
    assert_eq!(body_405["error"]["code"], "METHOD_NOT_ALLOWED");
    assert!(
        hdrs_405.get(header::ALLOW).is_some(),
        "405 response must include Allow header"
    );
}

// ============================================================================
// Gate 1 Tests 4 & 5: Multi-user isolation + Scoped Agent token RBAC
// ============================================================================

#[tokio::test]
async fn gate1_multi_user_tenant_isolation_backup_and_agent_token_rbac() {
    let tmp = tempdir().expect("tempdir");
    let state = Arc::new(
        V2State::open_with_cors(
            tmp.path(),
            Some(AuthMode::MultiUser),
            CorsPolicy::for_local_port(3480),
        )
        .expect("open multi-user V2State"),
    );
    let app = v2_router(state.clone());

    // Confirm /api/v2/health reports multi_user and loopback_enabled == false.
    let (st, _, health) = send_json(&app, Method::GET, "/api/v2/health", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["data"]["auth_mode"], "multi_user");
    assert_eq!(health["data"]["loopback_enabled"], false);

    // Register User A (Voss Farms owner) and User B (unrelated tenant user).
    let (st, _, reg_a) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/register",
        &[],
        Some(&json!({
            "email": "alice@vossfarms.example",
            "display_name": "Alice Voss",
            "password": "harvest-password-2026"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg_a}");
    let reg_a_text = serde_json::to_string(&reg_a).unwrap();
    assert!(!reg_a_text.contains("$argon2id$"), "must never leak password hash");

    // Duplicate registration returns 409 CONFLICT.
    let (st_dup, _, dup_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/register",
        &[],
        Some(&json!({
            "email": "alice@vossfarms.example",
            "display_name": "Alice Dup",
            "password": "another-password-2026"
        })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::CONFLICT, "{dup_body}");
    assert_eq!(dup_body["error"]["code"], "CONFLICT");

    let (st, _, reg_b) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/register",
        &[],
        Some(&json!({
            "email": "bob@otherco.example",
            "display_name": "Bob Other",
            "password": "bob-secret-password-2026"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg_b}");

    // Wrong password -> 401 UNAUTHORIZED.
    let (st_bad_pw, _, bad_pw) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/login",
        &[],
        Some(&json!({
            "email": "alice@vossfarms.example",
            "password": "wrong-password"
        })),
    )
    .await;
    assert_eq!(st_bad_pw, StatusCode::UNAUTHORIZED, "{bad_pw}");
    assert_eq!(bad_pw["error"]["code"], "UNAUTHORIZED");

    // Login User A -> HttpOnly SameSite=Lax cookie.
    let (st, hdrs_a, login_a) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/login",
        &[],
        Some(&json!({
            "email": "alice@vossfarms.example",
            "password": "harvest-password-2026"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{login_a}");
    let cookie_a = extract_cookie_pair(&hdrs_a);

    // Login User B -> HttpOnly SameSite=Lax cookie.
    let (st, hdrs_b, login_b) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/login",
        &[],
        Some(&json!({
            "email": "bob@otherco.example",
            "password": "bob-secret-password-2026"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{login_b}");
    let cookie_b = extract_cookie_pair(&hdrs_b);

    // User A creates tenant `voss-farms` with `ag_farm` COA template!
    let (st, _, created_tenant) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "slug": "voss-farms",
            "legal_name": "Voss Family Farms LLC",
            "company_code": "VF01",
            "business_profile": "ag_farm",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_tenant}");
    assert_eq!(created_tenant["data"]["slug"], "voss-farms");
    assert!(
        created_tenant["data"]["coa_accounts_seeded"]
            .as_u64()
            .unwrap()
            >= 40,
        "ag_farm COA template should seed Schedule F accounts: {created_tenant}"
    );
    assert!(
        created_tenant["data"]["health"]["db_path"].is_null(),
        "db_path MUST be scrubbed to null"
    );

    // User A can inspect `GET /api/v2/tenants/voss-farms` (O(1) stats, db_path scrubbed to null!).
    let (st, _, tenant_info) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms",
        &[("Cookie", &cookie_a)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tenant_info}");
    assert_eq!(tenant_info["data"]["tenant_slug"], "voss-farms");
    assert_eq!(tenant_info["data"]["business_profile"], "ag_farm");
    assert!(tenant_info["data"]["db_path"].is_null());
    let tenant_info_str = serde_json::to_string(&tenant_info).unwrap();
    assert!(
        !tenant_info_str.contains(&tmp.path().display().to_string()),
        "tenant health leaked host path: {tenant_info_str}"
    );

    // User A sees `voss-farms` in GET /api/v2/tenants and GET /api/v2/auth/me.
    let (st, _, list_a) =
        send_json(&app, Method::GET, "/api/v2/tenants", &[("Cookie", &cookie_a)], None).await;
    assert_eq!(st, StatusCode::OK, "{list_a}");
    assert_eq!(list_a["data"]["tenants"].as_array().unwrap().len(), 1);
    assert_eq!(list_a["data"]["tenants"][0]["slug"], "voss-farms");

    // Cross-tenant isolation: User B gets 403 FORBIDDEN on `voss-farms` and NEVER sees it in lists!
    let (st_b_get, _, body_b_get) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms",
        &[("Cookie", &cookie_b)],
        None,
    )
    .await;
    assert_eq!(st_b_get, StatusCode::FORBIDDEN, "{body_b_get}");
    assert_eq!(body_b_get["error"]["code"], "FORBIDDEN");

    let (st_b_master, _, body_b_master) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/master/accounts",
        &[("Cookie", &cookie_b)],
        None,
    )
    .await;
    assert_eq!(st_b_master, StatusCode::FORBIDDEN, "{body_b_master}");
    assert_eq!(body_b_master["error"]["code"], "FORBIDDEN");

    let (st_b_backup, _, body_b_backup) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/backup",
        &[("Cookie", &cookie_b)],
        None,
    )
    .await;
    assert_eq!(st_b_backup, StatusCode::FORBIDDEN, "{body_b_backup}");

    let (st_b_list, _, list_b) =
        send_json(&app, Method::GET, "/api/v2/tenants", &[("Cookie", &cookie_b)], None).await;
    assert_eq!(st_b_list, StatusCode::OK, "{list_b}");
    assert!(
        list_b["data"]["tenants"].as_array().unwrap().is_empty(),
        "voss-farms MUST be hidden from User B: {list_b}"
    );

    let (st_b_me, _, me_b) =
        send_json(&app, Method::GET, "/api/v2/auth/me", &[("Cookie", &cookie_b)], None).await;
    assert_eq!(st_b_me, StatusCode::OK, "{me_b}");
    assert!(
        me_b["data"]["tenants"].as_array().unwrap().is_empty(),
        "GET /api/v2/auth/me MUST hide voss-farms from User B: {me_b}"
    );

    // User A downloads SHA-256 verified portable `.tar.gz` backup of `voss-farms`.
    let (st_bak, hdrs_bak, bak_bytes) = send_req(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/backup",
        &[("Cookie", &cookie_a)],
        None,
    )
    .await;
    assert_eq!(st_bak, StatusCode::OK);
    assert_eq!(
        hdrs_bak
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/gzip")
    );
    let expected_sha = hdrs_bak
        .get("x-bomcad-sha256")
        .and_then(|v| v.to_str().ok())
        .expect("X-Bomcad-Sha256 header");
    assert_eq!(sha256_hex_bytes(&bak_bytes), expected_sha);
    assert!(bak_bytes.starts_with(&[0x1f, 0x8b]), "valid GZIP header");

    // User A creates a Customer so the Agent token has something to read.
    let customer = CustomerRecord {
        id: CustomerId::new("CUST-COOP-01"),
        company: CompanyCode::new("VF01"),
        code: "COOP-01".into(),
        name: "Heartland Grain Co-op".into(),
        email: Some("grain@heartland.example".into()),
        phone: None,
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(d("50000.00")),
        tax_exempt: true,
        exemption_cert_no: Some("IA-AG-991".into()),
        saved_payment_ref: None,
        properties: vec![],
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let (st_cust, _, created_cust) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farms/master/customers",
        &[("Cookie", &cookie_a)],
        Some(&serde_json::to_value(&customer).unwrap()),
    )
    .await;
    assert_eq!(st_cust, StatusCode::CREATED, "{created_cust}");

    // 5. Mint a scoped Agent token (`is_agent: true`) — even if caller attempts to request `admin`,
    //    `is_agent: true` MUST strictly force `Role::Agent` and `bca_` prefix!
    let (st_tok, _, minted_agent) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/tokens",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "tenant_slug": "voss-farms",
            "label": "farm-copilot",
            "is_agent": true,
            "roles": ["admin"]
        })),
    )
    .await;
    assert_eq!(st_tok, StatusCode::CREATED, "{minted_agent}");
    let agent_raw = minted_agent["data"]["token"]
        .as_str()
        .expect("raw agent token");
    let agent_token_id = minted_agent["data"]["record"]["token_id"]
        .as_str()
        .expect("token_id");
    assert!(agent_raw.starts_with(TOKEN_PREFIX_AGENT));
    assert_eq!(minted_agent["data"]["record"]["is_agent"], true);
    assert_eq!(minted_agent["data"]["record"]["roles"], json!(["agent"]));

    let agent_auth = format!("Bearer {agent_raw}");

    // Agent token CAN GET master entities (200) & COA accounts (200).
    let (st_ag_list, _, ag_list) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/master/customers",
        &[("Authorization", &agent_auth)],
        None,
    )
    .await;
    assert_eq!(st_ag_list, StatusCode::OK, "{ag_list}");
    assert_eq!(ag_list["data"]["items"].as_array().unwrap().len(), 1);

    let (st_ag_get, _, ag_get) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/master/customers/CUST-COOP-01",
        &[("Authorization", &agent_auth)],
        None,
    )
    .await;
    assert_eq!(st_ag_get, StatusCode::OK, "{ag_get}");

    let (st_ag_coa, _, ag_coa) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/master/accounts?company=VF01",
        &[("Authorization", &agent_auth)],
        None,
    )
    .await;
    assert_eq!(st_ag_coa, StatusCode::OK, "{ag_coa}");
    assert!(ag_coa["data"]["accounts"].as_array().unwrap().len() >= 40);

    // Agent token is STRICTLY REJECTED with 403 FORBIDDEN on POST / PUT / DELETE!
    let mut cust_mut = customer.clone();
    cust_mut.id = CustomerId::new("CUST-AGENT-BLOCK");
    let (st_ag_post, _, ag_post) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farms/master/customers",
        &[("Authorization", &agent_auth)],
        Some(&serde_json::to_value(&cust_mut).unwrap()),
    )
    .await;
    assert_eq!(st_ag_post, StatusCode::FORBIDDEN, "{ag_post}");
    assert_eq!(ag_post["error"]["code"], "FORBIDDEN");

    let mut cust_upd = customer.clone();
    cust_upd.name = "Agent Tampered".into();
    let (st_ag_put, _, ag_put) = send_json(
        &app,
        Method::PUT,
        "/api/v2/tenants/voss-farms/master/customers/CUST-COOP-01?expected_version=1",
        &[("Authorization", &agent_auth)],
        Some(&serde_json::to_value(&cust_upd).unwrap()),
    )
    .await;
    assert_eq!(st_ag_put, StatusCode::FORBIDDEN, "{ag_put}");
    assert_eq!(ag_put["error"]["code"], "FORBIDDEN");

    let (st_ag_del, _, ag_del) = send_json(
        &app,
        Method::DELETE,
        "/api/v2/tenants/voss-farms/master/customers/CUST-COOP-01?expected_version=1",
        &[("Authorization", &agent_auth)],
        None,
    )
    .await;
    assert_eq!(st_ag_del, StatusCode::FORBIDDEN, "{ag_del}");
    assert_eq!(ag_del["error"]["code"], "FORBIDDEN");

    let (st_ag_seq, _, ag_seq) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farms/master/sequences/next",
        &[("Authorization", &agent_auth)],
        Some(&json!({ "company": "VF01", "prefix": "PO" })),
    )
    .await;
    assert_eq!(st_ag_seq, StatusCode::FORBIDDEN, "{ag_seq}");

    // Token listing, ownership-enforced revocation, and immediate 401 after revoke.
    let (st_tlist, _, tlist) = send_json(
        &app,
        Method::GET,
        "/api/v2/auth/tokens?tenant=voss-farms",
        &[("Cookie", &cookie_a)],
        None,
    )
    .await;
    assert_eq!(st_tlist, StatusCode::OK, "{tlist}");
    assert_eq!(tlist["data"]["tokens"].as_array().unwrap().len(), 1);
    assert!(
        !serde_json::to_string(&tlist).unwrap().contains(agent_raw),
        "list tokens must never return raw token secret"
    );

    // User B cannot revoke User A's token -> 404 NOT_FOUND.
    let (st_b_rev, _, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v2/auth/tokens/{agent_token_id}"),
        &[("Cookie", &cookie_b)],
        None,
    )
    .await;
    assert_eq!(st_b_rev, StatusCode::NOT_FOUND);

    // User A revokes agent token -> subsequent agent GET fails closed with 401!
    let (st_a_rev, _, a_rev) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v2/auth/tokens/{agent_token_id}"),
        &[("Cookie", &cookie_a)],
        None,
    )
    .await;
    assert_eq!(st_a_rev, StatusCode::OK, "{a_rev}");
    assert_eq!(a_rev["data"]["revoked"], true);

    let (st_ag_after, _, _) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farms/master/customers",
        &[("Authorization", &agent_auth)],
        None,
    )
    .await;
    assert_eq!(st_ag_after, StatusCode::UNAUTHORIZED);

    // Logout immediately revokes User A's session cookie!
    let (st_out, hdrs_out, out_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/logout",
        &[("Cookie", &cookie_a)],
        None,
    )
    .await;
    assert_eq!(st_out, StatusCode::OK, "{out_body}");
    assert!(
        hdrs_out
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.contains("Max-Age=0")),
        "logout must clear cookie"
    );
    let (st_post_logout, _, _) =
        send_json(&app, Method::GET, "/api/v2/auth/me", &[("Cookie", &cookie_a)], None).await;
    assert_eq!(st_post_logout, StatusCode::UNAUTHORIZED);
}

// ============================================================================
// Gate 1 Test 6: Loopback Exchange -> ALL 21 Master Entities + COA + Sequences
// ============================================================================

async fn roundtrip_entity_over_http<T: MasterEntity>(
    app: &Router,
    cookie: &str,
    tenant: &str,
    slug: &str,
    initial: &T,
    updated: &T,
) {
    let base = format!("/api/v2/tenants/{tenant}/master/{slug}");
    let id = initial.entity_id();
    let item_url = format!("{base}/{id}");

    // 1. CREATE -> 201 Created, version == 1.
    let (st_c, _, created) = send_json(
        app,
        Method::POST,
        &base,
        &[("Cookie", cookie)],
        Some(&serde_json::to_value(initial).expect("serialize initial")),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED, "create {slug}/{id}: {created}");
    assert_eq!(created["ok"], true);
    assert_eq!(created["data"]["version"], 1);
    assert_eq!(created["data"]["id"], id);

    // Duplicate CREATE -> 409 CONFLICT.
    let (st_dup, _, dup) = send_json(
        app,
        Method::POST,
        &base,
        &[("Cookie", cookie)],
        Some(&serde_json::to_value(initial).expect("serialize dup")),
    )
    .await;
    assert_eq!(st_dup, StatusCode::CONFLICT, "dup create {slug}/{id}: {dup}");
    assert_eq!(dup["error"]["code"], "CONFLICT");

    // 2. GET -> 200 OK.
    let (st_g, _, fetched) =
        send_json(app, Method::GET, &item_url, &[("Cookie", cookie)], None).await;
    assert_eq!(st_g, StatusCode::OK, "get {slug}/{id}: {fetched}");
    assert_eq!(fetched["data"]["id"], id);
    assert_eq!(fetched["data"]["version"], 1);

    // 3. UPDATE with STALE expected_version (99) -> 409 CONFLICT!
    let mut stale_payload = serde_json::to_value(updated).expect("serialize updated");
    stale_payload
        .as_object_mut()
        .expect("object")
        .insert("expected_version".to_string(), json!(99));
    let (st_stale, _, stale_resp) = send_json(
        app,
        Method::PUT,
        &item_url,
        &[("Cookie", cookie)],
        Some(&stale_payload),
    )
    .await;
    assert_eq!(
        st_stale,
        StatusCode::CONFLICT,
        "stale update {slug}/{id}: {stale_resp}"
    );
    assert_eq!(stale_resp["error"]["code"], "CONFLICT");
    assert_eq!(stale_resp["error"]["details"]["expected"], 99);
    assert_eq!(stale_resp["error"]["details"]["actual"], 1);

    // 4. UPDATE with valid expected_version (1) -> 200 OK, version == 2.
    let mut valid_payload = serde_json::to_value(updated).expect("serialize updated");
    valid_payload
        .as_object_mut()
        .expect("object")
        .insert("expected_version".to_string(), json!(1));
    let (st_u, _, upd_resp) = send_json(
        app,
        Method::PUT,
        &item_url,
        &[("Cookie", cookie)],
        Some(&valid_payload),
    )
    .await;
    assert_eq!(st_u, StatusCode::OK, "update {slug}/{id}: {upd_resp}");
    assert_eq!(upd_resp["data"]["version"], 2);

    // 5. LIST with ?company=&limit= -> includes updated record.
    let list_url = format!("{base}?company={}&limit=100", initial.company_code());
    let (st_l, _, list_resp) =
        send_json(app, Method::GET, &list_url, &[("Cookie", cookie)], None).await;
    assert_eq!(st_l, StatusCode::OK, "list {slug}: {list_resp}");
    assert!(
        list_resp["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == id && row["version"] == 2),
        "list {slug} should include {id} at v2: {list_resp}"
    );

    // 6. ARCHIVE with stale version (1) -> 409 CONFLICT.
    let (st_d_stale, _, d_stale) = send_json(
        app,
        Method::DELETE,
        &format!("{item_url}?expected_version=1"),
        &[("Cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(
        st_d_stale,
        StatusCode::CONFLICT,
        "stale archive {slug}/{id}: {d_stale}"
    );

    // 7. ARCHIVE with valid version (2) -> 200 OK, version == 3, excluded from active list.
    let (st_d, _, del_resp) = send_json(
        app,
        Method::DELETE,
        &format!("{item_url}?expected_version=2"),
        &[("Cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(st_d, StatusCode::OK, "archive {slug}/{id}: {del_resp}");
    assert_eq!(del_resp["data"]["status"], "archived");
    assert_eq!(del_resp["data"]["version"], 3);

    let (st_l2, _, list_after) =
        send_json(app, Method::GET, &list_url, &[("Cookie", cookie)], None).await;
    assert_eq!(st_l2, StatusCode::OK);
    assert!(
        list_after["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != id),
        "archived {slug}/{id} should be excluded from active list"
    );
}

#[tokio::test]
async fn gate1_loopback_exchange_all_21_master_entities_coa_sequences_and_sse() {
    let tmp = tempdir().expect("tempdir");
    let state = Arc::new(with_env_lock(|| {
        V2State::open_with_cors(tmp.path(), None, CorsPolicy::for_local_port(3480))
            .expect("open LocalSingleOwner V2State")
    }));
    let raw_loopback = state
        .loopback_token()
        .expect("loopback token minted")
        .to_string();
    let app = v2_router(state.clone());

    // Wrong loopback token -> 401 UNAUTHORIZED.
    let (st_bad, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/loopback-exchange",
        &[],
        Some(&json!({ "token": "bcl_wrong_token" })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::UNAUTHORIZED);

    // Valid loopback exchange -> HttpOnly SameSite=Lax session cookie!
    let (st_ex, hdrs_ex, ex_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/loopback-exchange",
        &[],
        Some(&json!({ "token": raw_loopback })),
    )
    .await;
    assert_eq!(st_ex, StatusCode::OK, "{ex_body}");
    let cookie = extract_cookie_pair(&hdrs_ex);

    // Provision a local tenant via exchanged session cookie.
    let tenant = "gate1-factory";
    let (st_t, _, t_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &[("Cookie", &cookie)],
        Some(&json!({
            "slug": tenant,
            "legal_name": "Gate 1 Precision Mfg LLC",
            "company_code": "US01",
            "business_profile": "cnc_job_shop",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st_t, StatusCode::CREATED, "{t_body}");

    // Subscribe to per-tenant SSE channel to verify live write fan-out.
    let mut sse_rx = state.subscribe_tenant_sse(tenant);

    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");

    // 1. companies
    let co1 = CompanyRecord {
        company_code: CompanyCode::new("US02"),
        legal_name: "Gate 1 Sub Entity LLC".into(),
        business_profile: BusinessProfile::SmbGeneral,
        base_currency: Currency::USD,
        fiscal_year_start_month: 1,
        tax_id: "12-3456789".into(),
        street: "100 Main St".into(),
        city: "Columbus".into(),
        state: "OH".into(),
        postal_code: "43215".into(),
        country_iso2: "US".into(),
        phone: None,
        email: None,
        website: None,
        remit_to_note: None,
        logo_base64: None,
        show_barcode: false,
        multi_entity_group_id: None,
    };
    let mut co2 = co1.clone();
    co2.legal_name = "Gate 1 Sub Entity Holdings LLC".into();
    roundtrip_entity_over_http(&app, &cookie, tenant, "companies", &co1, &co2).await;

    // Verify SSE notification fired for the master write!
    let sse_ev = sse_rx
        .try_recv()
        .expect("expected live SSE notification on master write");
    assert_eq!(sse_ev["event"], "master.changed");
    assert_eq!(sse_ev["tenant"], tenant);
    assert_eq!(sse_ev["entity_kind"], "company");

    // 2. plants
    let pl1 = PlantRecord {
        plant_id: plant.clone(),
        company: co.clone(),
        name: "Columbus Shop".into(),
        address: PostalAddress::default(),
        country_iso2: "US".into(),
        timezone: "America/New_York".into(),
        calendar_code: "US-5DAY".into(),
    };
    let mut pl2 = pl1.clone();
    pl2.name = "Columbus Shop 1".into();
    roundtrip_entity_over_http(&app, &cookie, tenant, "plants", &pl1, &pl2).await;

    // 3. bins
    let bin1 = WarehouseBinRecord {
        id: "BIN-A01".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        sloc: StorageLocation::new("RAW"),
        zone: "RACK-A".into(),
        bin_code: BinId::new("A-01-01"),
        barcode: Some("BC-A01".into()),
        max_weight_kg: Some(d("1200.00")),
        abc_class: Some(AbcClass::A),
        active: true,
    };
    let mut bin2 = bin1.clone();
    bin2.zone = "RACK-A-NORTH".into();
    roundtrip_entity_over_http(&app, &cookie, tenant, "bins", &bin1, &bin2).await;

    // 4. customers
    let cust1 = CustomerRecord {
        id: CustomerId::new("CUST-01"),
        company: co.clone(),
        code: "C-01".into(),
        name: "Apex Robotics".into(),
        email: Some("ap@apex.example".into()),
        phone: None,
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(d("50000.00")),
        tax_exempt: false,
        exemption_cert_no: None,
        saved_payment_ref: None,
        properties: vec![],
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let mut cust2 = cust1.clone();
    cust2.payment_terms_days = 15;
    roundtrip_entity_over_http(&app, &cookie, tenant, "customers", &cust1, &cust2).await;

    // 5. vendors
    let vend1 = VendorRecord {
        id: VendorId::new("VEND-01"),
        company: co.clone(),
        code: "V-01".into(),
        name: "Midwest Metals".into(),
        email: None,
        phone: None,
        address: None,
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: Some("31-0000001".into()),
        legal_entity_type: Some("LLC".into()),
        track_1099: true,
        form_1099_type: Form1099Type::Nec,
        default_expense_account: None,
        is_subcontractor: true,
        intercompany_partner: None,
    };
    let mut vend2 = vend1.clone();
    vend2.payment_terms_days = 45;
    roundtrip_entity_over_http(&app, &cookie, tenant, "vendors", &vend1, &vend2).await;

    // 6. items
    let item1 = ItemRecord {
        id: PartId::new("ITEM-AL6061"),
        company: co.clone(),
        sku: "AL6061-2X144".into(),
        name: "6061-T6 Bar Stock".into(),
        description: "2 inch round bar".into(),
        kind: ItemKind::RawBarStock,
        base_unit: Unit::In,
        uom_conversions: vec![],
        standard_unit_cost_6dp: d("1.450000"),
        default_sell_price: d("2.95"),
        revenue_account: Some(AccountCode::new(accounts::PRODUCT_REVENUE)),
        cogs_account: Some(AccountCode::new(accounts::COGS)),
        inventory_account: Some(AccountCode::new(accounts::INVENTORY_RAW)),
        service_tax_category: None,
        cad_part_id: None,
        cad_file: None,
        cad_digest: None,
        min_remaining_shelf_life_days: None,
        total_shelf_life_days: None,
        valuation_method: None,
        plant_mrp: BTreeMap::new(),
        revision: None,
        material_status: None,
        purchasing_group: None,
        procurement_type: None,
    };
    let mut item2 = item1.clone();
    item2.standard_unit_cost_6dp = d("1.525000");
    roundtrip_entity_over_http(&app, &cookie, tenant, "items", &item1, &item2).await;

    // 7. service-items
    let svc1 = ServiceItemRecord {
        id: "SVC-CNC-PROG".into(),
        company: co.clone(),
        code: "CAM-SETUP".into(),
        name: "5-Axis CAM Programming".into(),
        description: "Fixture & toolpath programming".into(),
        rate_kind: ServiceRateKind::Hourly,
        rate: d("145.00"),
        unit: Unit::Ea,
        default_crew_duration_minutes: Some(60),
        taxable_by_default: false,
        service_tax_category: None,
        revenue_account: Some(AccountCode::new("4300")),
    };
    let mut svc2 = svc1.clone();
    svc2.rate = d("160.00");
    roundtrip_entity_over_http(&app, &cookie, tenant, "service-items", &svc1, &svc2).await;

    // 8. boms
    let bom1 = BomRecord {
        id: "BOM-HUB-01".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        parent_item_id: PartId::new("ITEM-HUB"),
        revision: Revision::new("A"),
        alt_bom: "01".into(),
        valid_from: Some(date(2026, 1, 1)),
        valid_to: None,
        base_qty: d("1"),
        lines: vec![BomLineRecord {
            component_item_id: PartId::new("ITEM-AL6061"),
            qty_per: d("4.25"),
            unit: Unit::In,
            component_scrap_pct: d("2.0"),
            is_phantom: false,
            operation_seq: Some(10),
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }],
    };
    let mut bom2 = bom1.clone();
    bom2.revision = Revision::new("B");
    roundtrip_entity_over_http(&app, &cookie, tenant, "boms", &bom1, &bom2).await;

    // 9. routings
    let rtg1 = RoutingRecord {
        id: "RTG-HUB-01".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("ITEM-HUB"),
        revision: Revision::new("A"),
        ops: vec![RoutingOpRecord {
            op_seq: 10,
            name: "5-Axis Mill".into(),
            work_center_id: "WC-UMC750".into(),
            setup_minutes: d("45"),
            run_minutes_per_unit: d("12.5"),
            is_outside_process: false,
            subcontract_vendor_id: None,
            outside_min_lot_charge: None,
            outside_per_unit_charge: None,
            inspection_plan_id: None,
        }],
    };
    let mut rtg2 = rtg1.clone();
    rtg2.revision = Revision::new("B");
    roundtrip_entity_over_http(&app, &cookie, tenant, "routings", &rtg1, &rtg2).await;

    // 10. work-centers
    let wc1 = WorkCenterRecord {
        id: "WC-UMC750".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        code: "UMC750".into(),
        name: "Haas UMC-750".into(),
        daily_capacity_minutes: 960,
        shifts_per_day: 2,
        machine_count: 1,
        labor_rate_per_hr: d("42.00"),
        machine_overhead_rate_per_hr: d("95.00"),
        setup_rate_per_hr: None,
        alternate_wc_id: None,
        equipment_ids: vec!["EQ-01".into()],
    };
    let mut wc2 = wc1.clone();
    wc2.machine_overhead_rate_per_hr = d("105.00");
    roundtrip_entity_over_http(&app, &cookie, tenant, "work-centers", &wc1, &wc2).await;

    // 11. sales-orders
    let so1 = SalesOrderRecord {
        id: "SO-2026-0001".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        customer_id: CustomerId::new("CUST-01"),
        customer_po: Some("PO-CUST-1".into()),
        order_date: date(2026, 3, 10),
        requested_date: Some(date(2026, 3, 25)),
        currency: Currency::USD,
        payment_terms_days: 30,
        bill_to: None,
        ship_to: None,
        status: SalesOrderStatus::Confirmed,
        lines: vec![],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };
    let mut so2 = so1.clone();
    so2.status = SalesOrderStatus::InProduction;
    roundtrip_entity_over_http(&app, &cookie, tenant, "sales-orders", &so1, &so2).await;

    // 12. quotes
    let qt1 = QuoteEstimateRecord {
        id: "QT-2026-0001".into(),
        company: co.clone(),
        customer_id: CustomerId::new("CUST-01"),
        quote_date: date(2026, 3, 1),
        valid_until: Some(date(2026, 3, 31)),
        title: "Bearing Hub Quote".into(),
        mode: QuoteMode::MutuallyExclusiveQtyBreaks,
        lines: vec![],
        qty_options: vec![],
        tax_amount: d("0.00"),
        status: QuoteStatus::Sent,
        converted_invoice_ids: vec![],
        converted_so_id: None,
        approval_token: None,
        approved_at: None,
        notes: None,
    };
    let mut qt2 = qt1.clone();
    qt2.status = QuoteStatus::Approved;
    roundtrip_entity_over_http(&app, &cookie, tenant, "quotes", &qt1, &qt2).await;

    // 13. work-orders
    let wo1 = WorkOrderRecord {
        id: "WO-2026-0001".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("ITEM-HUB"),
        revision: Revision::new("A"),
        qty_ordered: d("25"),
        qty_completed: d("0"),
        qty_scrapped: d("0"),
        qty_remake: d("0"),
        sales_order_id: Some("SO-2026-0001".into()),
        wbs_id: None,
        bom_id: Some("BOM-HUB-01".into()),
        routing_id: Some("RTG-HUB-01".into()),
        start_date: date(2026, 3, 11),
        due_date: date(2026, 3, 20),
        status: WorkOrderStatus::Released,
        cad_commit: None,
        quoted_total: Some(d("2100.00")),
        actual_material_cost: d("0"),
        actual_labor_cost: d("0"),
        actual_overhead_cost: d("0"),
        actual_outside_cost: d("0"),
        actual_scrap_cost: d("0"),
        priority: "normal".to_string(),
        is_rush: false,
        components: Vec::new(),
    };
    let mut wo2 = wo1.clone();
    wo2.status = WorkOrderStatus::InProgress;
    roundtrip_entity_over_http(&app, &cookie, tenant, "work-orders", &wo1, &wo2).await;

    // 14. purchase-orders
    let po1 = PurchaseOrderRecord {
        id: "PO-2026-0001".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        vendor_id: VendorId::new("VEND-01"),
        order_date: date(2026, 3, 5),
        expected_date: Some(date(2026, 3, 12)),
        currency: Currency::USD,
        is_subcontract: false,
        parent_wo_id: None,
        status: PurchaseOrderStatus::Issued,
        lines: vec![],
        landed_cost_charges: vec![],
        required_date: None,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };
    let mut po2 = po1.clone();
    po2.status = PurchaseOrderStatus::Received;
    roundtrip_entity_over_http(&app, &cookie, tenant, "purchase-orders", &po1, &po2).await;

    // 15. requisitions
    let pr1 = PurchaseRequisitionRecord {
        id: "PR-2026-0001".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("ITEM-AL6061"),
        qty: d("144"),
        unit: Unit::In,
        needed_date: date(2026, 3, 15),
        source_planned_order_id: None,
        preferred_vendor_id: Some(VendorId::new("VEND-01")),
        buyer: Some("owner".into()),
        status: PurchaseRequisitionStatus::Open,
        converted_po_id: None,
        item_category: "stock".to_string(),
        description: None,
        expense_account: None,
        cost_center: None,
        work_order_id: None,
        estimated_unit_cost: None,
        currency: None,
    };
    let mut pr2 = pr1.clone();
    pr2.status = PurchaseRequisitionStatus::Approved;
    roundtrip_entity_over_http(&app, &cookie, tenant, "requisitions", &pr1, &pr2).await;

    // 16. planned-orders
    let plo1 = PlannedOrderRecord {
        id: "PLO-2026-0001".into(),
        company: co.clone(),
        plant_id: plant.clone(),
        part_id: PartId::new("ITEM-HUB"),
        segment: None,
        kind: PlannedOrderKind::Make,
        qty: d("25"),
        start_date: date(2026, 3, 10),
        due_date: date(2026, 3, 18),
        firmed: false,
        root_pegging_ref: Some("SO-2026-0001".into()),
        source_plant: None,
        status: PlannedOrderStatus::Planned,
        converted_ref: None,
    };
    let mut plo2 = plo1.clone();
    plo2.firmed = true;
    plo2.status = PlannedOrderStatus::Firmed;
    roundtrip_entity_over_http(&app, &cookie, tenant, "planned-orders", &plo1, &plo2).await;

    // 17. fixed-assets
    let fa1 = FixedAssetRecord {
        id: "FA-CNC-01".into(),
        company: co.clone(),
        asset_tag: "TAG-UMC750".into(),
        name: "Haas UMC-750 Mill".into(),
        category: "CNC Machinery".into(),
        serial_no: Some(SerialNo::new("SN-750-001")),
        in_service_date: date(2026, 1, 15),
        cost_basis: d("185000.00"),
        salvage_value: d("25000.00"),
        accumulated_depreciation: d("0.00"),
        asset_account: AccountCode::new("1500"),
        accum_depr_account: AccountCode::new("1590"),
        depr_expense_account: AccountCode::new("6450"),
        depreciation_method: DepreciationMethod::Macrs7,
        livestock_class: LivestockClass::None,
        enterprise_tag: None,
        disposed_date: None,
        disposal_proceeds: None,
        status: FixedAssetStatus::InService,
    };
    let mut fa2 = fa1.clone();
    fa2.accumulated_depreciation = d("12000.00");
    roundtrip_entity_over_http(&app, &cookie, tenant, "fixed-assets", &fa1, &fa2).await;

    // 18. loans
    let ln1 = LoanRecord {
        id: "LN-CNC-01".into(),
        company: co.clone(),
        lender_vendor_id: None,
        name: "CNC Equipment Term Loan".into(),
        kind: LoanKind::TermLoan,
        liability_account: AccountCode::new("2500"),
        interest_expense_account: AccountCode::new("6440"),
        original_principal: d("150000.00"),
        current_balance: d("142500.00"),
        credit_limit: None,
        annual_interest_rate_pct: d("6.75"),
        origination_date: date(2026, 1, 15),
        maturity_date: Some(date(2031, 1, 15)),
        payment_frequency: PaymentFrequency::Monthly,
        status: LoanStatus::Active,
    };
    let mut ln2 = ln1.clone();
    ln2.current_balance = d("140000.00");
    roundtrip_entity_over_http(&app, &cookie, tenant, "loans", &ln1, &ln2).await;

    // 19. tax-profiles
    let tax1 = TaxProfileRecord {
        id: "TAX-US01".into(),
        company: co.clone(),
        nexus_states: vec!["OH".into()],
        filing_frequency: TaxFilingFrequency::Quarterly,
        default_origin_state: "OH".into(),
        default_origin_zip: "43215".into(),
        custom_rate_overrides: vec![],
        service_taxability_overrides: BTreeMap::new(),
        exemption_certs: vec![],
    };
    let mut tax2 = tax1.clone();
    tax2.filing_frequency = TaxFilingFrequency::Monthly;
    roundtrip_entity_over_http(&app, &cookie, tenant, "tax-profiles", &tax1, &tax2).await;

    // 20. recurring-schedules
    let rec1 = RecurringScheduleRecord {
        id: "REC-01".into(),
        company: co.clone(),
        schedule_kind: RecurringScheduleKind::Bill,
        name: "Monthly Shop Lease".into(),
        customer_id: None,
        property_id: None,
        vendor_id: Some(VendorId::new("VEND-01")),
        cadence: RecurringCadence::Monthly,
        day_of_week_or_month: 1,
        next_run_date: date(2026, 4, 1),
        end_date: None,
        auto_send: false,
        auto_charge: false,
        template_json: json!({ "amount": "4500.00" }),
        active: true,
    };
    let mut rec2 = rec1.clone();
    rec2.auto_charge = true;
    roundtrip_entity_over_http(&app, &cookie, tenant, "recurring-schedules", &rec1, &rec2).await;

    // 21. bank-connections
    let bank1 = BankConnectionRecord {
        id: "BANK-01".into(),
        company: co.clone(),
        account_code: AccountCode::new(accounts::CASH),
        institution_name: "Huntington Business Bank".into(),
        account_mask: "8812".into(),
        account_kind: BankAccountKind::Checking,
        provider: BankFeedProvider::ManualCsvOfx,
        invert_ofx_signs: false,
        last_synced_cursor: None,
        last_synced_at: None,
        payee_rules: vec![],
    };
    let mut bank2 = bank1.clone();
    bank2.institution_name = "Huntington Commercial Bank".into();
    roundtrip_entity_over_http(&app, &cookie, tenant, "bank-connections", &bank1, &bank2).await;

    // ---- Editable COA CRUD + Industry Template + Control Account Protection ----
    let (st_tpl, _, tpl_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{tenant}/master/accounts/apply-template"),
        &[("Cookie", &cookie)],
        Some(&json!({
            "company": "US01",
            "business_profile": "ag_farm"
        })),
    )
    .await;
    assert_eq!(st_tpl, StatusCode::OK, "{tpl_body}");
    assert!(tpl_body["data"]["count"].as_u64().unwrap() >= 50);

    // Custom sub-account upsert with parent_code + tax_line_hint + role.
    let custom_acct = UpsertAccountInput {
        code: AccountCode::new("6265"),
        company: co.clone(),
        name: "Cover Crop Seed".into(),
        account_type: AccountType::Expense,
        parent_code: Some(AccountCode::new("6000")),
        role: Some("expense".into()),
        tax_line_hint: Some("Schedule F Line 26".into()),
        is_control: false,
        is_active: true,
    };
    let (st_up, _, up_acct) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{tenant}/master/accounts"),
        &[("Cookie", &cookie)],
        Some(&serde_json::to_value(&custom_acct).unwrap()),
    )
    .await;
    assert_eq!(st_up, StatusCode::CREATED, "{up_acct}");
    assert_eq!(up_acct["data"]["code"], "6265");

    // Deactivate unused custom account -> 200 OK.
    let (st_deact, _, deact_body) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v2/tenants/{tenant}/master/accounts/6265?company=US01"),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(st_deact, StatusCode::OK, "{deact_body}");
    assert_eq!(deact_body["data"]["is_active"], false);

    // Post a balanced GL journal hitting Accounts Receivable (1200, control account) so its balance != 0,
    // then verify DELETE /master/accounts/1200 is strictly BLOCKED (422 VALIDATION_ERROR)!
    let db = state.open_tenant(tenant).expect("open tenant");
    let je = JournalEntry {
        id: "JE-CTRL-1".into(),
        company: co.clone(),
        posting_date: date(2026, 4, 10),
        document_date: date(2026, 4, 10),
        period: FiscalPeriod::new(2026, 4).expect("period"),
        reference: "Open AR balance".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::ACCOUNTS_RECEIVABLE, d("500.00"), Currency::USD, "AR"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, d("500.00"), Currency::USD, "Rev"),
        ],
        posted_by: "local-owner".into(),
    };
    let je_ev = EventEnvelope::new(
        "US01",
        None,
        "local-owner",
        "test",
        "journal",
        "JE-CTRL-1",
        "journal.posted",
        serde_json::to_value(&je).unwrap(),
    );
    db.append(&[je_ev]).expect("append balanced GL journal");

    let (st_blk, _, blk_body) = send_json(
        &app,
        Method::DELETE,
        &format!(
            "/api/v2/tenants/{tenant}/master/accounts/{}?company=US01",
            accounts::ACCOUNTS_RECEIVABLE
        ),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(st_blk, StatusCode::UNPROCESSABLE_ENTITY, "{blk_body}");
    assert_eq!(blk_body["error"]["code"], "VALIDATION_ERROR");

    // ---- Auto-Numbering Sequences ----
    let (st_s1, _, s1) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{tenant}/master/sequences/next"),
        &[("Cookie", &cookie)],
        Some(&json!({ "company": "US01", "prefix": "PO", "year": 2026 })),
    )
    .await;
    assert_eq!(st_s1, StatusCode::OK, "{s1}");
    assert_eq!(s1["data"]["number"], "PO-2026-0001");

    let (st_s2, _, s2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{tenant}/master/sequences/next"),
        &[("Cookie", &cookie)],
        Some(&json!({ "company": "US01", "prefix": "PO", "year": 2026 })),
    )
    .await;
    assert_eq!(st_s2, StatusCode::OK, "{s2}");
    assert_eq!(s2["data"]["number"], "PO-2026-0002");

    // Verify default year sequence without explicit `year` works cleanly too.
    let (st_s3, _, s3) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{tenant}/master/sequences/next"),
        &[("Cookie", &cookie)],
        Some(&json!({ "company": "US01", "prefix": "INV" })),
    )
    .await;
    assert_eq!(st_s3, StatusCode::OK, "{s3}");
    let inv_num = s3["data"]["number"].as_str().expect("sequence number");
    assert!(
        inv_num.starts_with("INV-") && inv_num.ends_with("-0001"),
        "unexpected sequence format: {inv_num}"
    );
}

// ============================================================================
// Wave 4 Hardening Regressions: Restart Persistence, Strict CORS, Loopback Env,
// Host-Path Confinement, and Missing /api/v2 Routes
// ============================================================================

static ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_env_lock<T>(f: impl FnOnce() -> T) -> T {
    let _g = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var_os(key);
        // SAFETY: serialized via `ENV_TEST_LOCK` in tests.
        unsafe { std::env::set_var(key, val) };
        Self { key, prev }
    }

    fn unset(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        // SAFETY: serialized via `ENV_TEST_LOCK` in tests.
        unsafe { std::env::remove_var(key) };
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        // SAFETY: serialized via `ENV_TEST_LOCK` in tests.
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

#[tokio::test]
async fn p0_fresh_workspace_restart_persistence_survives_drop_and_reopen() {
    let tmp = tempdir().expect("fresh workspace tempdir");
    let ws_path = tmp.path().to_path_buf();

    // Launch #1 on brand-new empty workspace (NO server.sqlite, NO ledger/events/, NO .bomcad/).
    {
        let app_state = with_env_lock(|| {
            let _unset_data = EnvVarGuard::unset("BOMCAD_DATA_DIR");
            let _unset_tok = EnvVarGuard::unset("BOMCAD_LOOPBACK_TOKEN");
            AppState::open(ServerConfig::new(&ws_path).with_v2_port(3480)).expect("open #1")
        });
        let loopback = app_state
            .inner
            .v2
            .loopback_token()
            .expect("loopback token #1")
            .to_string();
        let app = build_router(app_state);

        let (st_ex, hdrs_ex, _) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/loopback-exchange",
            &[],
            Some(&json!({ "token": loopback })),
        )
        .await;
        assert_eq!(st_ex, StatusCode::OK);
        let cookie = extract_cookie_pair(&hdrs_ex);

        let (st_ct, _, ct_body) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Cookie", &cookie)],
            Some(&json!({
                "slug": "restart-persist-co",
                "legal_name": "Restart Persistence Machining LLC",
                "company_code": "RPC1",
                "business_profile": "cnc_job_shop",
                "currency": "USD",
            })),
        )
        .await;
        assert_eq!(st_ct, StatusCode::CREATED, "{ct_body}");

        let (st_je, _, je_body) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restart-persist-co/finance/journal",
            &[("Cookie", &cookie)],
            Some(&json!({
                "company": "RPC1",
                "entry_id": "JE-PERSIST-001",
                "date": "2026-06-05",
                "memo": "Opening capital deposit",
                "lines": [
                    { "account_code": "1100", "debit": "12500.00", "credit": "0.00", "memo": "Cash" },
                    { "account_code": "3000", "debit": "0.00", "credit": "12500.00", "memo": "Equity" }
                ]
            })),
        )
        .await;
        assert_eq!(st_je, StatusCode::CREATED, "{je_body}");
    }

    // Verify durable tenant database file survived Drop of AppState #1.
    assert!(
        ws_path
            .join(".bomcad/v2/tenants/restart-persist-co/workspace.sqlite")
            .is_file(),
        "v2 tenant workspace.sqlite MUST persist durably across server drop"
    );

    // Launch #2 on the EXACT same workspace path: tenant + journal MUST survive!
    {
        let app_state2 = with_env_lock(|| {
            let _unset_data = EnvVarGuard::unset("BOMCAD_DATA_DIR");
            let _unset_tok = EnvVarGuard::unset("BOMCAD_LOOPBACK_TOKEN");
            AppState::open(ServerConfig::new(&ws_path).with_v2_port(3480)).expect("open #2")
        });
        let loopback2 = app_state2
            .inner
            .v2
            .loopback_token()
            .expect("loopback token #2")
            .to_string();
        let app2 = build_router(app_state2);

        let (st_ex2, hdrs_ex2, _) = send_json(
            &app2,
            Method::POST,
            "/api/v2/auth/loopback-exchange",
            &[],
            Some(&json!({ "token": loopback2 })),
        )
        .await;
        assert_eq!(st_ex2, StatusCode::OK);
        let cookie2 = extract_cookie_pair(&hdrs_ex2);

        let (st_list, _, list_body) = send_json(
            &app2,
            Method::GET,
            "/api/v2/tenants",
            &[("Cookie", &cookie2)],
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_body}");
        let tenants = list_body["data"]["tenants"].as_array().expect("tenants array");
        assert!(
            tenants
                .iter()
                .any(|t| t["slug"] == "restart-persist-co"),
            "created tenant MUST survive restart: {list_body}"
        );

        let (st_tb, _, tb_body) = send_json(
            &app2,
            Method::GET,
            "/api/v2/tenants/restart-persist-co/finance/trial-balance?company=RPC1&as_of=2026-06-30",
            &[("Cookie", &cookie2)],
            None,
        )
        .await;
        assert_eq!(st_tb, StatusCode::OK, "{tb_body}");
        let tb_text = serde_json::to_string(&tb_body).expect("serialize tb");
        assert!(
            tb_text.contains("12500"),
            "posted journal balance MUST survive restart: {tb_body}"
        );
    }

    // Also prove a bare read-only CAD Git repo writes ZERO bytes inside the repo while STILL
    // persisting durably via deterministic app-data path across restarts!
    let cad_tmp = tempdir().expect("cad repo tempdir");
    let fake_home = tempdir().expect("fake home tempdir");
    std::fs::write(cad_tmp.path().join("parts.json"), "{}").expect("seed parts.json");
    {
        {
            let s1 = with_env_lock(|| {
                let _unset_data = EnvVarGuard::unset("BOMCAD_DATA_DIR");
                let _unset_tok = EnvVarGuard::unset("BOMCAD_LOOPBACK_TOKEN");
                let _home_guard = EnvVarGuard::set("HOME", fake_home.path().to_str().unwrap());
                AppState::open(ServerConfig::new(cad_tmp.path()).with_v2_port(3480))
                    .expect("open bare CAD repo #1")
            });
            let tok1 = s1.inner.v2.loopback_token().unwrap().to_string();
            let app1 = build_router(s1);
            let (_, h1, _) = send_json(
                &app1,
                Method::POST,
                "/api/v2/auth/loopback-exchange",
                &[],
                Some(&json!({ "token": tok1 })),
            )
            .await;
            let c1 = extract_cookie_pair(&h1);
            let (st, _, body) = send_json(
                &app1,
                Method::POST,
                "/api/v2/tenants",
                &[("Cookie", &c1)],
                Some(&json!({
                    "slug": "cad-readonly-co",
                    "legal_name": "CAD ReadOnly Co",
                    "company_code": "CAD1",
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{body}");
        }
        assert!(
            !cad_tmp.path().join(".bomcad").exists(),
            "bare CAD repo MUST remain 100% untouched (zero bytes written inside CAD folder)"
        );

        let s2 = with_env_lock(|| {
            let _unset_data = EnvVarGuard::unset("BOMCAD_DATA_DIR");
            let _unset_tok = EnvVarGuard::unset("BOMCAD_LOOPBACK_TOKEN");
            let _home_guard = EnvVarGuard::set("HOME", fake_home.path().to_str().unwrap());
            AppState::open(ServerConfig::new(cad_tmp.path()).with_v2_port(3480))
                .expect("open bare CAD repo #2")
        });
        let tok2 = s2.inner.v2.loopback_token().unwrap().to_string();
        let app2 = build_router(s2);
        let (_, h2, _) = send_json(
            &app2,
            Method::POST,
            "/api/v2/auth/loopback-exchange",
            &[],
            Some(&json!({ "token": tok2 })),
        )
        .await;
        let c2 = extract_cookie_pair(&h2);
        let (st, _, list2) = send_json(
            &app2,
            Method::GET,
            "/api/v2/tenants",
            &[("Cookie", &c2)],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{list2}");
        assert!(
            list2["data"]["tenants"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["slug"] == "cad-readonly-co"),
            "bare CAD repo tenant MUST survive restart via durable app-data dir: {list2}"
        );
    }
}

#[tokio::test]
async fn p0_strict_cors_blocks_evil_origin_on_both_v2_and_legacy_routes() {
    let tmp = tempdir().expect("tempdir");
    let app_state = with_env_lock(|| {
        AppState::open(ServerConfig::new(tmp.path()).with_v2_port(3480)).expect("open AppState")
    });
    let app = build_router(app_state);

    // 1. Evil cross-origin GET on BOTH `/api/v2/health` AND legacy `/api/health` + `/api/overview`:
    //    MUST NOT receive `Access-Control-Allow-Origin` (never `*`, never echoed evil origin!).
    for uri in ["/api/v2/health", "/api/health", "/api/overview"] {
        let (_st, hdrs, _) = send_req(
            &app,
            Method::GET,
            uri,
            &[("Origin", "https://evil.example")],
            None,
        )
        .await;
        assert!(
            hdrs.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none(),
            "evil origin received Access-Control-Allow-Origin on {uri}: {hdrs:?}"
        );
        assert!(
            hdrs.get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS).is_none(),
            "evil origin received Access-Control-Allow-Credentials on {uri}: {hdrs:?}"
        );

        let (st_opt, hdrs_opt, _) = send_req(
            &app,
            Method::OPTIONS,
            uri,
            &[
                ("Origin", "https://evil.example"),
                ("Access-Control-Request-Method", "GET"),
            ],
            None,
        )
        .await;
        assert_eq!(
            st_opt,
            StatusCode::FORBIDDEN,
            "evil OPTIONS preflight on {uri} must be rejected 403"
        );
        assert!(
            hdrs_opt.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none(),
            "evil preflight on {uri} must not emit ACAO"
        );
    }

    // 2. Subdomain spoof `http://localhost.evil.example` must ALSO be rejected on legacy `/api/health`.
    let (_, hdrs_spoof, _) = send_req(
        &app,
        Method::GET,
        "/api/health",
        &[("Origin", "http://localhost.evil.example")],
        None,
    )
    .await;
    assert!(
        hdrs_spoof.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none(),
        "localhost suffix spoof must NOT receive ACAO: {hdrs_spoof:?}"
    );

    // 3. Explicit loopback & Tauri origins succeed with exact echo (never `*`).
    for (uri, origin) in [
        ("/api/health", "http://127.0.0.1:3480"),
        ("/api/health", "http://localhost:5173"),
        ("/api/health", "tauri://localhost"),
        ("/api/health", "https://tauri.localhost"),
        ("/api/v2/health", "http://127.0.0.1:3480"),
        ("/api/v2/health", "tauri://localhost"),
    ] {
        let (st, hdrs, _) = send_req(&app, Method::GET, uri, &[("Origin", origin)], None).await;
        assert_eq!(st, StatusCode::OK, "GET {uri} with {origin}");
        let acao = hdrs
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok());
        assert_eq!(acao, Some(origin), "expected exact origin on {uri}");
        assert_ne!(acao, Some("*"), "wildcard * is strictly forbidden");
    }
}

#[tokio::test]
async fn p0_tauri_env_loopback_token_honored_and_short_secret_rejected() {
    let tmp = tempdir().expect("tempdir");

    // 1. Short/weak BOMCAD_LOOPBACK_TOKEN (< 32 chars) fails closed without echoing secret!
    with_env_lock(|| {
        let _weak = EnvVarGuard::set("BOMCAD_LOOPBACK_TOKEN", "too-short-secret");
        let err = match V2State::open(tmp.path(), None, 3480) {
            Ok(_) => panic!("short BOMCAD_LOOPBACK_TOKEN must fail closed"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("too-short-secret"),
            "error message MUST NEVER log loopback token secret: {msg}"
        );
    });

    // 2. Valid 68-char Tauri secret is honored by V2State::open and succeeds in loopback-exchange!
    let tauri_secret = "bcl_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let v2 = Arc::new(with_env_lock(|| {
        let _tok_guard = EnvVarGuard::set("BOMCAD_LOOPBACK_TOKEN", tauri_secret);
        V2State::open(tmp.path(), None, 3480).expect("open V2State with env token")
    }));
    assert_eq!(v2.loopback_token(), Some(tauri_secret));
    let app = v2_router(v2);

    // Wrong token fails closed with 401.
    let (st_bad, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/loopback-exchange",
        &[],
        Some(&json!({ "token": "bcl_wrong00000000000000000000000000000000000000000000000000000000" })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::UNAUTHORIZED);

    // Exact Tauri BOMCAD_LOOPBACK_TOKEN exchanges cleanly for an HttpOnly session cookie!
    let (st_ok, hdrs_ok, ok_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/loopback-exchange",
        &[],
        Some(&json!({ "token": tauri_secret })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "{ok_body}");
    let cookie = extract_cookie_pair(&hdrs_ok);

    let (st_me, _, me_body) = send_json(
        &app,
        Method::GET,
        "/api/v2/auth/me",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(st_me, StatusCode::OK, "{me_body}");
}

#[tokio::test]
async fn p0_host_path_confinement_blocks_escapes_for_humans_and_agents() {
    let tmp = tempdir().expect("tempdir");
    let app_state = with_env_lock(|| {
        AppState::open(ServerConfig::new(tmp.path()).with_v2_port(3480)).expect("open AppState")
    });
    let loopback = app_state
        .inner
        .v2
        .loopback_token()
        .expect("loopback")
        .to_string();
    let v2_state = app_state.inner.v2.clone();
    let app = build_router(app_state);

    let (_, hdrs_ex, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/loopback-exchange",
        &[],
        Some(&json!({ "token": loopback })),
    )
    .await;
    let human_cookie = extract_cookie_pair(&hdrs_ex);

    let (st_ct, _, ct_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &[("Cookie", &human_cookie)],
        Some(&json!({
            "slug": "confined-shop",
            "legal_name": "Confined Security Shop LLC",
            "company_code": "CSF1",
        })),
    )
    .await;
    assert_eq!(st_ct, StatusCode::CREATED, "{ct_body}");

    // Mint a scoped Role::Agent token (`bca_...`).
    let (st_tok, _, tok_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/tokens",
        &[("Cookie", &human_cookie)],
        Some(&json!({
            "tenant_slug": "confined-shop",
            "label": "security-test-agent",
            "is_agent": true,
        })),
    )
    .await;
    assert_eq!(st_tok, StatusCode::CREATED, "{tok_body}");
    let agent_token = tok_body["data"]["token"].as_str().expect("agent token");
    assert!(agent_token.starts_with(TOKEN_PREFIX_AGENT));
    let agent_auth = format!("Bearer {agent_token}");

    // Plant an escaping symlink inside the tenant directory pointing to /etc/passwd!
    #[cfg(unix)]
    let symlink_attack_path = {
        let tenant_dir = v2_state
            .tenants
            .tenant_dir("confined-shop")
            .expect("tenant dir");
        let sym = tenant_dir.join("escape_link.mesh");
        std::os::unix::fs::symlink("/etc/passwd", &sym).expect("create escaping symlink");
        sym.to_string_lossy().to_string()
    };

    let mut evil_paths = vec![
        "/etc/passwd".to_string(),
        "../../etc/passwd".to_string(),
    ];
    #[cfg(unix)]
    evil_paths.push(symlink_attack_path);

    let assert_400_or_403 = |st: StatusCode, ctx: &str, body: &Value| {
        assert!(
            st == StatusCode::BAD_REQUEST || st == StatusCode::FORBIDDEN,
            "expected 400 or 403 for {ctx}, got {st}: {body}"
        );
    };

    for evil in &evil_paths {
        // 1. POST /cad/sync (human & agent)
        for (who, hdrs) in [
            ("human", vec![("Cookie", human_cookie.as_str())]),
            ("agent", vec![("Authorization", agent_auth.as_str())]),
        ] {
            let (st, _, body) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/confined-shop/cad/sync",
                &hdrs,
                Some(&json!({ "project_root": evil })),
            )
            .await;
            assert_400_or_403(st, &format!("cad/sync ({who}) path={evil}"), &body);

            // 2. POST /cad/cnc-analyze (human & agent)
            let (st, _, body) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/confined-shop/cad/cnc-analyze",
                &hdrs,
                Some(&json!({ "cad_path": evil })),
            )
            .await;
            assert_400_or_403(st, &format!("cad/cnc-analyze ({who}) path={evil}"), &body);

            // 3. POST /cad/nc-analyze (human & agent)
            let (st, _, body) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/confined-shop/cad/nc-analyze",
                &hdrs,
                Some(&json!({ "nc_path": evil })),
            )
            .await;
            assert_400_or_403(st, &format!("cad/nc-analyze ({who}) path={evil}"), &body);

            // 4. POST /proposals (human & agent)
            let (st, _, body) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/confined-shop/proposals",
                &hdrs,
                Some(&json!({
                    "area": "engineering",
                    "kind": "eco_proposal",
                    "title": "Host escape probe",
                    "summary": "Host escape probe",
                    "fit_scene_path": evil,
                    "payload": { "part_id": "P-1" }
                })),
            )
            .await;
            assert_400_or_403(st, &format!("proposals ({who}) path={evil}"), &body);

            // 5. POST /analyzers/shortage (human & agent)
            let (st, _, body) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/confined-shop/analyzers/shortage",
                &hdrs,
                Some(&json!({
                    "company": "CSF1",
                    "substitute_candidates": [{
                        "substitute_part_id": "SUB-EVIL",
                        "replaces_part_id": "ORIG-1",
                        "vendor_id": "V-1",
                        "unit_cost": "10.00",
                        "lead_days": 5,
                        "cad_path": evil
                    }]
                })),
            )
            .await;
            assert_400_or_403(st, &format!("analyzers/shortage ({who}) path={evil}"), &body);
        }
    }

    // 6. Direct access to internal auth.sqlite inside workspace `.bomcad/` is ALSO rejected 403!
    let auth_db_path = tmp.path().join(".bomcad/auth.sqlite");
    let (st_auth_db, _, auth_db_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/confined-shop/cad/nc-analyze",
        &[("Cookie", &human_cookie)],
        Some(&json!({ "nc_path": auth_db_path.to_string_lossy() })),
    )
    .await;
    assert_eq!(
        st_auth_db,
        StatusCode::FORBIDDEN,
        "auth.sqlite must NEVER be readable via host path: {auth_db_body}"
    );
}

#[tokio::test]
async fn p1_missing_v2_routes_overview_consolidation_breakdowns_and_pdfs() {
    let tmp = tempdir().expect("tempdir");
    let state = Arc::new(
        V2State::open_with_cors(
            tmp.path(),
            Some(AuthMode::MultiUser),
            CorsPolicy::for_local_port(3480),
        )
        .expect("open MultiUser V2State"),
    );
    let app = v2_router(state.clone());

    // Register User A (owns voss-farm-co + voss-land-co) and User B (owns secret-other).
    for (email, name) in [
        ("owner-a@voss.example", "Owner A"),
        ("owner-b@other.example", "Owner B"),
    ] {
        let (st, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/register",
            &[],
            Some(&json!({
                "email": email,
                "display_name": name,
                "password": "StrongPassword!2026"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
    }

    let (_, h_a, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/login",
        &[],
        Some(&json!({ "email": "owner-a@voss.example", "password": "StrongPassword!2026" })),
    )
    .await;
    let cookie_a = extract_cookie_pair(&h_a);

    let (_, h_b, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/login",
        &[],
        Some(&json!({ "email": "owner-b@other.example", "password": "StrongPassword!2026" })),
    )
    .await;
    let cookie_b = extract_cookie_pair(&h_b);

    // Provision tenants.
    for (cookie, slug, legal, code) in [
        (&cookie_a, "voss-farm-co", "Voss Farm Operations LLC", "FARM"),
        (&cookie_a, "voss-land-co", "Voss Land Holdings LLC", "LAND"),
        (&cookie_b, "secret-other", "Secret Other LLC", "OTH1"),
    ] {
        let (st, _, body) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Cookie", cookie)],
            Some(&json!({
                "slug": slug,
                "legal_name": legal,
                "company_code": code,
                "business_profile": "ag_farm",
                "currency": "USD",
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
    }

    // Mint an Agent token on `voss-farm-co` to verify human-only enforcement on breakdowns.
    let (st_ag, _, ag_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/tokens",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "tenant_slug": "voss-farm-co",
            "label": "maint-agent",
            "is_agent": true,
        })),
    )
    .await;
    assert_eq!(st_ag, StatusCode::CREATED, "{ag_body}");
    let agent_bearer = format!("Bearer {}", ag_body["data"]["token"].as_str().unwrap());

    // Post balanced journals across Farm & Land including matched $15,000 intercompany AR(1250)/AP(2300)!
    let (st_j1, _, j1) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/finance/journal",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "company": "FARM",
            "entry_id": "JE-FARM-1",
            "date": "2026-06-01",
            "memo": "Farm cash + intercompany receivable from Land",
            "lines": [
                { "account_code": "1100", "debit": "40000.00", "credit": "0.00", "memo": "Cash" },
                { "account_code": "1250", "debit": "15000.00", "credit": "0.00", "memo": "Due from Land" },
                { "account_code": "3000", "debit": "0.00", "credit": "55000.00", "memo": "Equity" }
            ]
        })),
    )
    .await;
    assert_eq!(st_j1, StatusCode::CREATED, "{j1}");

    let (st_j2, _, j2) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-land-co/finance/journal",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "company": "LAND",
            "entry_id": "JE-LAND-1",
            "date": "2026-06-01",
            "memo": "Land fixed asset + intercompany payable to Farm",
            "lines": [
                { "account_code": "1500", "debit": "100000.00", "credit": "0.00", "memo": "Farmland" },
                { "account_code": "2300", "debit": "0.00", "credit": "15000.00", "memo": "Due to Farm" },
                { "account_code": "3000", "debit": "0.00", "credit": "85000.00", "memo": "Equity" }
            ]
        })),
    )
    .await;
    assert_eq!(st_j2, StatusCode::CREATED, "{j2}");

    // 1. POST /finance/consolidation across authorized Farm + Land eliminates $15k intercompany AR/AP!
    let (st_con, _, con_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/finance/consolidation",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "tenant_slugs": ["voss-farm-co", "voss-land-co"],
            "as_of": "2026-06-30",
            "reporting_currency": "USD"
        })),
    )
    .await;
    assert_eq!(st_con, StatusCode::OK, "{con_body}");
    let cbs = &con_body["data"]["combined_balance_sheet"];
    assert_eq!(cbs["is_balanced"], true);
    assert_eq!(d(cbs["intercompany_arap_eliminated"].as_str().unwrap()), d("15000.00"));
    assert_eq!(d(cbs["total_assets"].as_str().unwrap()), d("140000.00"));
    assert_eq!(d(cbs["total_liabilities"].as_str().unwrap()), d("0.00"));
    assert_eq!(d(cbs["total_equity"].as_str().unwrap()), d("140000.00"));

    // Cross-tenant consolidation attempting to include unauthorized `secret-other` -> 403 FORBIDDEN!
    let (st_unauth_con, _, unauth_con_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/finance/consolidation",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "tenant_slugs": ["voss-farm-co", "secret-other"],
            "as_of": "2026-06-30"
        })),
    )
    .await;
    assert_eq!(st_unauth_con, StatusCode::FORBIDDEN, "{unauth_con_body}");

    // 2. Maintenance breakdowns: Agent forbidden (403); Human reports & resolves with live SSE!
    let mut sse_rx = state.subscribe_tenant_sse("voss-farm-co");

    let (st_ag_bd, _, ag_bd) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/maintenance/breakdowns",
        &[("Authorization", &agent_bearer)],
        Some(&json!({
            "company": "FARM",
            "work_center_id": "WC-COMBINE-01",
            "equipment_id": "EQ-COMBINE-S780",
            "description": "Agent must not report breakdown directly"
        })),
    )
    .await;
    assert_eq!(st_ag_bd, StatusCode::FORBIDDEN, "{ag_bd}");

    let (st_bd, _, bd_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/maintenance/breakdowns",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "company": "FARM",
            "plant": "FARM-01",
            "order_id": "PM-BD-FARM-1",
            "work_center_id": "WC-COMBINE-01",
            "equipment_id": "EQ-COMBINE-S780",
            "description": "Hydraulic pump seal blown during harvest",
            "reported_date": "2026-06-10",
            "estimated_repair_end": "2026-06-12",
            "estimated_downtime_minutes": 480
        })),
    )
    .await;
    assert_eq!(st_bd, StatusCode::CREATED, "{bd_body}");
    assert_eq!(bd_body["data"]["order_id"], "PM-BD-FARM-1");
    assert_eq!(bd_body["data"]["active"], true);

    let sse_ev1 = sse_rx.try_recv().expect("expected SSE pm.breakdown_reported");
    assert_eq!(sse_ev1["event"], "pm.breakdown_reported");

    // 3. GET /overview reflects live cash ($40,000), active breakdown (1), health & master counts!
    let (st_ov, _, ov_body) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/voss-farm-co/overview?company=FARM&as_of=2026-06-30",
        &[("Cookie", &cookie_a)],
        None,
    )
    .await;
    assert_eq!(st_ov, StatusCode::OK, "{ov_body}");
    assert!(ov_body["data"]["health"]["db_path"].is_null());
    assert_eq!(ov_body["data"]["maintenance"]["active_breakdowns_count"], 1);
    assert_eq!(d(ov_body["data"]["books"]["cash_balance"].as_str().unwrap()), d("40000.00"));
    assert_eq!(ov_body["data"]["books"]["ledger_balanced"], true);

    // Resolve breakdown (Agent -> 403, Human -> 200 + SSE, repeat -> 409 CONFLICT).
    let (st_ag_res, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/maintenance/breakdowns/PM-BD-FARM-1/resolve",
        &[("Authorization", &agent_bearer)],
        Some(&json!({ "company": "FARM" })),
    )
    .await;
    assert_eq!(st_ag_res, StatusCode::FORBIDDEN);

    let (st_res, _, res_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/maintenance/breakdowns/PM-BD-FARM-1/resolve",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "company": "FARM",
            "resolved_date": "2026-06-11",
            "actual_downtime_minutes": 360,
            "root_cause": "Worn O-ring replaced"
        })),
    )
    .await;
    assert_eq!(st_res, StatusCode::OK, "{res_body}");
    assert_eq!(res_body["data"]["active"], false);
    let sse_ev2 = sse_rx.try_recv().expect("expected SSE pm.breakdown_resolved");
    assert_eq!(sse_ev2["event"], "pm.breakdown_resolved");

    let (st_res_again, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/maintenance/breakdowns/PM-BD-FARM-1/resolve",
        &[("Cookie", &cookie_a)],
        Some(&json!({ "company": "FARM" })),
    )
    .await;
    assert_eq!(st_res_again, StatusCode::CONFLICT);

    // 4. POST /docs/traveler using live MasterStore WorkOrder -> valid %PDF- bytes!
    let (st_wo, _, wo_body) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/master/work-orders",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "id": "WO-TRAV-101",
            "company": "FARM",
            "plant_id": "FARM-01",
            "item_id": "AUGER-DRIVE-01",
            "revision": "B",
            "qty_ordered": "5",
            "start_date": "2026-06-15",
            "due_date": "2026-06-20",
            "status": "released"
        })),
    )
    .await;
    assert_eq!(st_wo, StatusCode::CREATED, "{wo_body}");

    let (st_trav, hdrs_trav, bytes_trav) = send_req(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/docs/traveler",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "company": "FARM",
            "work_order_id": "WO-TRAV-101",
            "mes_base_url": "http://127.0.0.1:3480"
        })),
    )
    .await;
    assert_eq!(st_trav, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes_trav));
    assert_eq!(
        hdrs_trav.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );
    assert!(bytes_trav.starts_with(b"%PDF-"), "expected PDF header");
    assert_eq!(
        hdrs_trav.get("x-bomcad-sha256").and_then(|v| v.to_str().ok()),
        Some(sha256_hex_bytes(&bytes_trav).as_str())
    );

    // 5. POST /docs/invoice (standalone white-label B2B PDF) -> valid %PDF- bytes!
    let (st_inv, hdrs_inv, bytes_inv) = send_req(
        &app,
        Method::POST,
        "/api/v2/tenants/voss-farm-co/docs/invoice",
        &[("Cookie", &cookie_a)],
        Some(&json!({
            "company": "FARM",
            "invoice_number": "INV-FARM-2026-009",
            "invoice_date": "2026-06-15",
            "due_date": "2026-07-15",
            "customer_name": "Heartland Grain Elevator Co-op",
            "customer_po": "PO-HGE-4401",
            "lines": [
                {
                    "part_id": "CORN-NO2",
                    "description": "No. 2 Yellow Corn Delivery (Bushels)",
                    "quantity": "1000",
                    "unit_price": "4.85"
                }
            ]
        })),
    )
    .await;
    assert_eq!(st_inv, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes_inv));
    assert_eq!(
        hdrs_inv.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );
    assert!(bytes_inv.starts_with(b"%PDF-"), "expected PDF header");
    assert_eq!(
        hdrs_inv.get("x-bomcad-sha256").and_then(|v| v.to_str().ok()),
        Some(sha256_hex_bytes(&bytes_inv).as_str())
    );
}
