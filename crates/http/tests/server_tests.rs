use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::{AuthService, AuthStore, CorsPolicy, SESSION_COOKIE_NAME};
use bomcad_erp_core::{CompanyCode, Role};
use bomcad_http::routes::build_http_router;
use bomcad_http::{
    ServerApp, ServerConfig, boot_local_workspace, openapi_json, openapi_yaml, route_table,
    typescript_manifest,
};
use bomcad_platform_db::TenantRegistry;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = router
        .clone()
        .oneshot(req)
        .await
        .expect("router oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes()
        .to_vec();
    (status, headers, bytes)
}

async fn send_json(router: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let (status, headers, bytes) = send(router, req).await;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON body (status {status}): {e}; raw={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, headers, body)
}

fn json_req(
    method: Method,
    uri: &str,
    auth_header: Option<&str>,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(a) = auth_header {
        builder = builder.header(AUTHORIZATION, a);
    }
    if let Some(c) = cookie {
        builder = builder.header(COOKIE, c);
    }
    match body {
        Some(v) => builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    }
}

fn fill_path(template: &str, tenant: &str) -> String {
    template
        .replace("{tenant}", tenant)
        .replace("{project_key}", "ENG")
        .replace("{sprint_id}", "sprint-missing")
        .replace("{issue_key}", "ENG-999")
        .replace("{link_id}", "link-missing")
        .replace("{attachment_id}", "att-missing")
        .replace("{user_id}", "user-missing")
        .replace("{token_id}", "tok-missing")
}

#[test]
fn route_table_invariants_and_contract_generation_stay_in_sync() {
    let table = route_table();
    let entries = table.entries();
    assert!(!entries.is_empty());

    let mut op_ids = BTreeSet::new();
    let mut expected_pairs = BTreeSet::new();

    for entry in entries {
        assert!(
            entry.path.starts_with("/api/"),
            "all API routes live under /api/: {}",
            entry.path
        );
        assert!(
            op_ids.insert(entry.doc.operation_id),
            "duplicate operation_id: {}",
            entry.doc.operation_id
        );
        if entry.access.is_tenant_scoped() {
            assert!(
                entry.path.contains("{tenant}"),
                "tenant route must include {{tenant}}: {}",
                entry.path
            );
        } else {
            assert!(
                !entry.path.contains("{tenant}"),
                "non-tenant route cannot include {{tenant}}: {}",
                entry.path
            );
        }
        expected_pairs.insert((
            entry.path.to_string(),
            entry.method.as_str().to_ascii_lowercase(),
        ));
    }

    // OpenAPI JSON has an exact 1:1 set of (path, method) entries.
    let spec_json = openapi_json(&table);
    let paths_obj = spec_json["paths"].as_object().expect("paths object");
    let mut json_pairs = BTreeSet::new();
    for (path, methods_val) in paths_obj {
        for method in methods_val.as_object().expect("methods object").keys() {
            json_pairs.insert((path.clone(), method.clone()));
        }
    }
    assert_eq!(json_pairs, expected_pairs);

    // OpenAPI YAML lists every path from the route table with zero extras.
    let spec_yaml = openapi_yaml(&table);
    let expected_paths: BTreeSet<&str> = entries.iter().map(|e| e.path).collect();
    let mut yaml_paths = BTreeSet::new();
    let mut in_paths = false;
    for line in spec_yaml.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            in_paths = line.starts_with("paths:");
            continue;
        }
        if in_paths
            && let Some(rest) = line.strip_prefix("  /")
            && let Some(path_part) = rest.strip_suffix(':')
        {
            yaml_paths.insert(format!("/{path_part}"));
        }
    }
    let expected_path_strings: BTreeSet<String> =
        expected_paths.into_iter().map(ToString::to_string).collect();
    assert_eq!(yaml_paths, expected_path_strings);

    // TypeScript manifest lists every operation id.
    let ts = typescript_manifest(&table);
    for op in &op_ids {
        assert!(ts.contains(op), "TS manifest missing operation {op}");
    }
}

#[tokio::test]
async fn exhaustive_rbac_anonymous_forged_headers_and_cross_tenant_matrix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let auth_store = AuthStore::open_in_memory().expect("auth store");
    let auth = Arc::new(AuthService::multi_user(auth_store));
    let tenants = Arc::new(TenantRegistry::open(dir.path()).expect("registry"));
    tenants.create_tenant("alpha", Some("manufacturing")).expect("alpha");
    tenants.create_tenant("beta", Some("manufacturing")).expect("beta");

    // Register one user per Role on alpha, plus an outsider who only belongs to beta.
    let mut role_tokens: Vec<(Role, bool, String)> = Vec::new();
    let admin = auth
        .register_user("admin@alpha.test", "Admin", "password-admin")
        .expect("admin");
    auth.grant_membership(&admin.user_id, "alpha", vec![Role::Admin], vec![], vec![])
        .expect("grant admin");

    for role in Role::ALL {
        if *role == Role::Agent {
            let tok = auth
                .mint_agent_token(&admin.user_id, "alpha", "agent-matrix", vec![], vec![], None)
                .expect("agent token");
            role_tokens.push((Role::Agent, true, format!("Bearer {}", tok.raw_token)));
            continue;
        }
        let email = format!("{role:?}@alpha.test").to_ascii_lowercase();
        let user = if *role == Role::Admin {
            admin.clone()
        } else {
            let u = auth
                .register_user(&email, &format!("{role:?}"), "password-12345")
                .expect("reg role user");
            auth.grant_membership(&u.user_id, "alpha", vec![*role], vec![], vec![])
                .expect("grant role");
            u
        };
        let tok = auth
            .mint_api_token(&user.user_id, "alpha", "matrix", vec![*role], vec![], vec![], None)
            .expect("mint role token");
        role_tokens.push((*role, false, format!("Bearer {}", tok.raw_token)));
    }

    let outsider = auth
        .register_user("outsider@beta.test", "Outsider", "password-beta")
        .expect("outsider");
    auth.grant_membership(&outsider.user_id, "beta", vec![Role::Admin], vec![], vec![])
        .expect("grant outsider");
    let outsider_tok = auth
        .mint_api_token(
            &outsider.user_id,
            "beta",
            "beta-admin",
            vec![Role::Admin],
            vec![],
            vec![],
            None,
        )
        .expect("outsider token");
    let outsider_auth = format!("Bearer {}", outsider_tok.raw_token);

    let app = ServerApp::new(
        Arc::clone(&auth),
        Arc::clone(&tenants),
        CorsPolicy::for_local_port(3480),
        dir.path(),
        false,
    );
    let router = build_http_router(app);
    let table = route_table();

    for entry in table.entries() {
        let uri = fill_path(entry.path, "alpha");
        let body = if matches!(entry.method, Method::POST | Method::PATCH | Method::PUT) {
            Some(json!({}))
        } else {
            None
        };

        if entry.access.is_public() {
            continue;
        }

        // 1. Anonymous caller is rejected with 401.
        let (st, _, resp) = send_json(
            &router,
            json_req(entry.method.clone(), &uri, None, None, body.clone()),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "anonymous {} {} must be 401, got {st} ({resp})",
            entry.method,
            entry.path
        );

        // 2. Forged X-Bomcad-Role header without real credentials is rejected with 401.
        let mut forged = json_req(entry.method.clone(), &uri, None, None, body.clone());
        forged
            .headers_mut()
            .insert("x-bomcad-role", "admin".parse().expect("hdr"));
        forged
            .headers_mut()
            .insert("x-bomcad-actor", "root".parse().expect("hdr"));
        let (st, _, _) = send_json(&router, forged).await;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "forged role header on {} {} must be 401",
            entry.method,
            entry.path
        );

        if !entry.access.is_tenant_scoped() {
            continue;
        }

        // 3. Authenticated user from another tenant is rejected with 403.
        let (st, _, resp) = send_json(
            &router,
            json_req(
                entry.method.clone(),
                &uri,
                Some(&outsider_auth),
                None,
                body.clone(),
            ),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "cross-tenant {} {} must be 403, got {st} ({resp})",
            entry.method,
            entry.path
        );

        // 4. Every role in Role::ALL matches entry.access.allows_role exactly.
        for (role, is_agent, auth_hdr) in &role_tokens {
            let (st, _, resp) = send_json(
                &router,
                json_req(
                    entry.method.clone(),
                    &uri,
                    Some(auth_hdr),
                    None,
                    body.clone(),
                ),
            )
            .await;
            let allowed = entry.access.allows_role(*role, *is_agent);
            if !allowed {
                assert_eq!(
                    st,
                    StatusCode::FORBIDDEN,
                    "role {role:?} (agent={is_agent}) should be 403 on {} {}, got {st} ({resp})",
                    entry.method,
                    entry.path
                );
            } else {
                assert!(
                    st != StatusCode::UNAUTHORIZED && st != StatusCode::FORBIDDEN,
                    "role {role:?} (agent={is_agent}) should pass gate on {} {}, got {st} ({resp})",
                    entry.method,
                    entry.path
                );
            }
        }
    }
}

#[tokio::test]
async fn end_to_end_local_session_cors_envelopes_and_issue_tracking_workflow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = ServerConfig::local(dir.path(), 3480);
    let booted = boot_local_workspace(&config).expect("boot local workspace");
    let loopback = booted.loopback_token.expect("loopback token");
    let router = build_http_router(booted.app);

    // Health, OpenAPI, 404, 405, and strict CORS.
    let (st, hdrs, body) = send_json(&router, json_req(Method::GET, "/api/status", None, None, None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["status"], "ok");
    assert!(hdrs.contains_key("x-request-id"));

    let (st, _, _) = send_json(
        &router,
        json_req(Method::GET, "/api/openapi.json", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, body) = send_json(&router, json_req(Method::DELETE, "/api/status", None, None, None)).await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["error"]["code"], "METHOD_NOT_ALLOWED");

    let (st, _, body) = send_json(&router, json_req(Method::GET, "/api/does-not-exist", None, None, None)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "ROUTE_NOT_FOUND");

    let mut evil_req = json_req(Method::GET, "/api/status", None, None, None);
    evil_req
        .headers_mut()
        .insert(ORIGIN, "https://evil.example".parse().expect("origin"));
    let (st, _, body) = send_json(&router, evil_req).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "ORIGIN_NOT_ALLOWED");

    // Exchange loopback token for HttpOnly session cookie.
    let (st, hdrs, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/auth/loopback-exchange",
            None,
            None,
            Some(json!({ "token": loopback })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let set_cookie = hdrs
        .get(SET_COOKIE)
        .expect("Set-Cookie")
        .to_str()
        .expect("cookie utf8");
    assert!(set_cookie.contains("HttpOnly"));
    let cookie_pair = set_cookie.split(';').next().expect("cookie pair").to_string();
    assert!(cookie_pair.starts_with(SESSION_COOKIE_NAME));

    // Create tenant vault via authenticated session.
    let (st, _, body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            None,
            Some(&cookie_pair),
            Some(json!({ "slug": "volttrack", "business_profile": "manufacturing" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(body["data"]["slug"], "volttrack");

    // Verify /api/auth/me includes the new tenant membership.
    let (st, _, me) = send_json(
        &router,
        json_req(Method::GET, "/api/auth/me", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(me["data"]["memberships"][0]["tenant_slug"], "volttrack");

    // Mint a draft-only agent token for volttrack.
    let (st, _, tok_body) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/tokens",
            None,
            Some(&cookie_pair),
            Some(json!({ "label": "cad-agent", "is_agent": true })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let agent_bearer = format!("Bearer {}", tok_body["data"]["token"].as_str().expect("token"));

    // Create an EngineeringQuality issue project (human-only).
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/projects",
            Some(&agent_bearer),
            None,
            Some(json!({
                "key": "ENG",
                "name": "Valve Assembly Engineering",
                "company": "US01",
                "board_kind": "scrum",
                "workflow_preset": "engineering_quality"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, proj) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/projects",
            None,
            Some(&cookie_pair),
            Some(json!({
                "key": "ENG",
                "name": "Valve Assembly Engineering",
                "company": CompanyCode::new("US01"),
                "board_kind": "scrum",
                "workflow_preset": "engineering_quality"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(proj["data"]["key"], "ENG");

    // Create & start Sprint 1, and create planned Sprint 2.
    let (st, _, s1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/projects/ENG/sprints",
            None,
            Some(&cookie_pair),
            Some(json!({ "name": "Sprint 1", "goal": "Rev C sign-off" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let s1_id = s1["data"]["id"].as_str().expect("s1 id").to_string();

    let (st, _, s2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/projects/ENG/sprints",
            None,
            Some(&cookie_pair),
            Some(json!({ "name": "Sprint 2" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let s2_id = s2["data"]["id"].as_str().expect("s2 id").to_string();

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volttrack/issues/projects/ENG/sprints/{s1_id}/start"),
            None,
            Some(&cookie_pair),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Agent files ENG-1 linked to ECO-2026-004 and ENG-2 (stays open for rollover).
    let (st, _, eng1) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues",
            Some(&agent_bearer),
            None,
            Some(json!({
                "project_key": "ENG",
                "issue_type": "bug",
                "title": "Housing gasket pinch point",
                "priority": "highest",
                "sprint_id": s1_id,
                "story_points": 5,
                "labels": ["eco-blocker"],
                "initial_links": [{
                    "kind": "domain_entity",
                    "entity_kind": "eco",
                    "entity_id": "ECO-2026-004"
                }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(eng1["data"]["issue"]["key"], "ENG-1");

    let (st, _, eng2) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues",
            None,
            Some(&cookie_pair),
            Some(json!({
                "project_key": "ENG",
                "issue_type": "task",
                "title": "Update CNC fixture drawing",
                "priority": "medium",
                "sprint_id": s1_id,
                "story_points": 3
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(eng2["data"]["issue"]["key"], "ENG-2");

    // Agent moves ENG-1 triage -> investigating -> verification, then gets 403 trying to close.
    for (ver, to) in [(1, "investigating"), (2, "verification")] {
        let (st, _, _) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/volttrack/issues/ENG-1/transition",
                Some(&agent_bearer),
                None,
                Some(json!({ "expected_version": ver, "to_status": to })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/ENG-1/transition",
            Some(&agent_bearer),
            None,
            Some(json!({
                "expected_version": 3,
                "to_status": "closed",
                "resolution": "fixed"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Human uploads attachment, downloads binary, and closes ENG-1.
    let (st, _, att) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/ENG-1/attachments",
            None,
            Some(&cookie_pair),
            Some(json!({
                "filename": "fit-check.txt",
                "content_type": "text/plain",
                "content_base64": BASE64.encode(b"clearance=1.5mm")
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let att_id = att["data"]["id"].as_str().expect("att id");

    let (st, att_hdrs, att_bytes) = send(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/volttrack/issues/ENG-1/attachments/{att_id}"),
            None,
            Some(&cookie_pair),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(att_bytes, b"clearance=1.5mm");
    assert_eq!(
        att_hdrs.get("x-content-type-options").and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );

    let (st, _, closed) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/volttrack/issues/ENG-1/transition",
            None,
            Some(&cookie_pair),
            Some(json!({
                "expected_version": 3,
                "to_status": "closed",
                "resolution": "fixed",
                "comment": "Signed off on Rev C print"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(closed["data"]["issue"]["status"], "closed");

    // Stale CAS version on PATCH returns 409 CONCURRENCY_CONFLICT.
    let (st, _, conflict) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/tenants/volttrack/issues/ENG-1",
            None,
            Some(&cookie_pair),
            Some(json!({ "expected_version": 1, "title": "Stale" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(conflict["error"]["code"], "CONCURRENCY_CONFLICT");

    // Complete Sprint 1 rolling ENG-2 into Sprint 2.
    let (st, _, report) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volttrack/issues/projects/ENG/sprints/{s1_id}/complete"),
            None,
            Some(&cookie_pair),
            Some(json!({ "rollover_sprint_id": s2_id })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(report["data"]["completed_issues"], 1);
    assert_eq!(report["data"]["rolled_over_keys"], json!(["ENG-2"]));

    // Board & metrics endpoints answer cleanly.
    let (st, _, board) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/volttrack/issues/projects/ENG/board?sprint_id={s2_id}"),
            None,
            Some(&cookie_pair),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(board["data"]["total_story_points"], 3);

    let (st, _, metrics) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack/issues/projects/ENG/metrics",
            None,
            Some(&cookie_pair),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(metrics["data"]["done_issues"], 1);
    assert_eq!(metrics["data"]["open_issues"], 1);

    // Logout revokes the session cookie.
    let (st, _, logout) = send_json(
        &router,
        json_req(Method::POST, "/api/auth/logout", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(logout["data"]["revoked"], true);

    let (st, _, _) = send_json(
        &router,
        json_req(Method::GET, "/api/auth/me", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
