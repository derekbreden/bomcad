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
use bomcad_http::{Access, App, ServerConfig, boot_local_workspace, openapi_json, route_table};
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

async fn send_json(
    router: &Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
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
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let param = &after[..close];
        match param {
            "tenant" => out.push_str(tenant),
            "project_key" => out.push_str("ENG"),
            "issue_key" => out.push_str("ENG-999"),
            _ => {
                out.push_str(param);
                out.push_str("-missing");
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

fn assert_matches_openapi(
    spec: &Value,
    path_template: &str,
    method: Method,
    status: StatusCode,
    body: &Value,
) {
    let method_key = method.as_str().to_ascii_lowercase();
    let responses = &spec["paths"][path_template][&method_key]["responses"];
    let status_key = status.as_u16().to_string();
    let resp_obj = responses
        .get(&status_key)
        .or_else(|| responses.get("default"))
        .unwrap_or_else(|| {
            panic!(
                "OpenAPI spec missing response '{status_key}' (or default) for {method} {path_template}"
            )
        });
    let schema = resp_obj
        .pointer("/content/application~1json/schema")
        .unwrap_or_else(|| {
            panic!(
                "OpenAPI spec missing application/json schema for {method} {path_template} {status_key}"
            )
        });
    let mut doc = schema.clone();
    if let Some(map) = doc.as_object_mut() {
        map.insert("components".to_string(), spec["components"].clone());
    }
    let validator = jsonschema::validator_for(&doc).unwrap_or_else(|e| {
        panic!("invalid OpenAPI JSON Schema for {method} {path_template} {status_key}: {e}")
    });
    let errors: Vec<String> = validator
        .iter_errors(body)
        .map(|e| format!("{} at {}", e, e.instance_path))
        .collect();
    assert!(
        errors.is_empty(),
        "live response for {method} {path_template} ({status_key}) drifted from /api/openapi.json:\n  {}\nbody={body}",
        errors.join("\n  ")
    );
}

fn collect_refs(value: &Value, refs: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                refs.insert(r.clone());
            }
            for child in map.values() {
                collect_refs(child, refs);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_refs(item, refs);
            }
        }
        _ => {}
    }
}

#[test]
fn route_table_and_generated_openapi_have_zero_dangling_refs_and_full_query_params() {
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
    assert_eq!(spec_json["openapi"], "3.1.0");
    let paths_obj = spec_json["paths"].as_object().expect("paths object");
    let mut json_pairs = BTreeSet::new();
    for (path, methods_val) in paths_obj {
        for method in methods_val.as_object().expect("methods object").keys() {
            json_pairs.insert((path.clone(), method.clone()));
        }
    }
    assert_eq!(json_pairs, expected_pairs);

    // Every $ref in the entire OpenAPI document resolves to a defined schema in components.schemas.
    let schemas_obj = spec_json["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    let mut refs = BTreeSet::new();
    collect_refs(&spec_json, &mut refs);
    assert!(
        refs.len() >= 30,
        "expected rich typed component refs, found {}",
        refs.len()
    );
    let mut referenced_names = BTreeSet::new();
    for r in &refs {
        let name = r
            .strip_prefix("#/components/schemas/")
            .unwrap_or_else(|| panic!("unexpected $ref target: {r}"));
        assert!(
            schemas_obj.contains_key(name),
            "dangling $ref '{r}' is missing from components.schemas"
        );
        referenced_names.insert(name.to_string());
    }
    // Every defined schema in components.schemas is referenced (zero orphan schemas).
    for schema_name in schemas_obj.keys() {
        assert!(
            referenced_names.contains(schema_name),
            "orphan schema '{schema_name}' in components.schemas"
        );
    }

    // ApiErrorBody documents details and request_id; ResponseMeta documents request_id.
    let err_props = schemas_obj["ApiErrorBody"]["properties"]
        .as_object()
        .expect("ApiErrorBody properties");
    assert!(err_props.contains_key("details"));
    assert!(err_props.contains_key("request_id"));

    // Query parameters are emitted on all query-accepting routes.
    let list_issues_params = paths_obj["/api/tenants/{tenant}/issues"]["get"]["parameters"]
        .as_array()
        .expect("list_issues parameters");
    let query_names: BTreeSet<&str> = list_issues_params
        .iter()
        .filter(|p| p["in"] == "query")
        .filter_map(|p| p["name"].as_str())
        .collect();
    for expected in [
        "project_key",
        "status",
        "status_category",
        "issue_type",
        "priority",
        "assignee_id",
        "query",
        "limit",
        "offset",
    ] {
        assert!(
            query_names.contains(expected),
            "list_issues missing query param '{expected}'"
        );
    }

    let board_params = paths_obj["/api/tenants/{tenant}/issues/projects/{project_key}/board"]["get"]
        ["parameters"]
        .as_array()
        .expect("board parameters");
    assert!(
        board_params
            .iter()
            .any(|p| p["in"] == "query" && p["name"] == "sprint_id")
    );

    let proj_params = paths_obj["/api/tenants/{tenant}/issues/projects"]["get"]["parameters"]
        .as_array()
        .expect("list_projects parameters");
    assert!(
        proj_params
            .iter()
            .any(|p| p["in"] == "query" && p["name"] == "include_archived")
    );

    // Attachment download documents arbitrary binary MIME type (*/*).
    let att_resp =
        &paths_obj["/api/tenants/{tenant}/issues/{issue_key}/attachments/{attachment_id}"]["get"]
            ["responses"]["200"]["content"];
    assert!(att_resp.get("*/*").is_some());
}

#[tokio::test]
async fn exhaustive_rbac_anonymous_forged_headers_and_cross_tenant_matrix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let auth_store = AuthStore::open_in_memory().expect("auth store");
    let auth = Arc::new(AuthService::multi_user(auth_store));
    let tenants = Arc::new(TenantRegistry::open(dir.path()).expect("registry"));
    tenants
        .create_tenant("alpha", Some("manufacturing"))
        .expect("alpha");
    tenants
        .create_tenant("beta", Some("manufacturing"))
        .expect("beta");

    // Register one user per Role on alpha, plus an outsider who only belongs to beta.
    let mut role_tokens: Vec<(Role, bool, String)> = Vec::new();
    let admin = auth
        .register_user("admin@alpha.test", "Admin", "password-admin")
        .expect("admin");
    auth.grant_membership(&admin.user_id, "alpha", vec![Role::Admin], vec![], vec![])
        .expect("grant admin");
    let admin_session = auth
        .authenticate_password("admin@alpha.test", "password-admin")
        .expect("admin session");
    let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_session.raw_token);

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
            .mint_api_token(
                &user.user_id,
                "alpha",
                "matrix",
                vec![*role],
                vec![],
                vec![],
                None,
            )
            .expect("mint role token");
        role_tokens.push((*role, false, format!("Bearer {}", tok.raw_token)));
    }

    let outsider = auth
        .register_user("outsider@beta.test", "Outsider", "password-beta")
        .expect("outsider");
    auth.grant_membership(
        &outsider.user_id,
        "beta",
        vec![Role::Admin],
        vec![],
        vec![],
    )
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

    let app = App::new(
        Arc::clone(&auth),
        Arc::clone(&tenants),
        CorsPolicy::for_local_port(3480),
        false,
    );
    let router = build_http_router(app);
    let table = route_table();

    for entry in table.entries() {
        let uri = fill_path(entry.path, "alpha");
        let body = if matches!(entry.method, Method::POST | Method::PUT | Method::PATCH) {
            Some(json!({}))
        } else {
            None
        };

        if entry.access.is_public() {
            continue;
        }

        // 1. Anonymous caller is rejected with 401 and request_id in JSON error body.
        let (st, hdrs, resp) = send_json(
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
        assert_eq!(
            resp["error"]["request_id"].as_str(),
            hdrs.get("x-request-id").and_then(|v| v.to_str().ok())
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

        if let Access::SignedIn {
            allow_agent: false,
            allow_pinned: false,
        } = entry.access
        {
            // Tenant-pinned API token and agent token are rejected at the gate with 403.
            let (_, _, api_hdr) = role_tokens
                .iter()
                .find(|(r, is_agent, _)| *r == Role::Admin && !*is_agent)
                .expect("admin api token");
            let (st, _, resp) = send_json(
                &router,
                json_req(entry.method.clone(), &uri, Some(api_hdr), None, body.clone()),
            )
            .await;
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "pinned token on {} {} must be 403, got {st} ({resp})",
                entry.method,
                entry.path
            );

            let (_, _, agent_hdr) = role_tokens
                .iter()
                .find(|(_, is_agent, _)| *is_agent)
                .expect("agent token");
            let (st, _, _) = send_json(
                &router,
                json_req(entry.method.clone(), &uri, Some(agent_hdr), None, body.clone()),
            )
            .await;
            assert_eq!(st, StatusCode::FORBIDDEN);

            // Human session cookie passes the gate (reaching validation on empty JSON body).
            let (st, _, _) = send_json(
                &router,
                json_req(
                    entry.method.clone(),
                    &uri,
                    None,
                    Some(&admin_cookie),
                    body.clone(),
                ),
            )
            .await;
            assert!(st != StatusCode::UNAUTHORIZED && st != StatusCode::FORBIDDEN);
            continue;
        }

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

    // 5. Cross-tenant token revocation: alpha admin cannot revoke beta's token ID.
    let beta_token_id = outsider_tok.record.token_id.clone();
    let (st, _, del_resp) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/alpha/tokens/{beta_token_id}"),
            None,
            Some(&admin_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_resp["data"]["deleted"], false);

    // Beta's token still authenticates on beta after alpha's attempted revocation.
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/beta/tokens",
            Some(&outsider_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Beta's own admin CAN revoke beta's token, after which it fails with 401.
    let (st, _, del_own) = send_json(
        &router,
        json_req(
            Method::DELETE,
            &format!("/api/tenants/beta/tokens/{beta_token_id}"),
            Some(&outsider_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_own["data"]["deleted"], true);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/beta/tokens",
            Some(&outsider_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn end_to_end_local_session_cors_envelopes_and_issue_tracking_workflow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = ServerConfig::local(dir.path(), 3480);
    let booted = boot_local_workspace(&config).expect("boot local workspace");
    assert_eq!(booted.data_root, dir.path().join(".bomcad"));
    assert!(dir.path().join(".bomcad").join("auth.sqlite").is_file());
    let loopback = booted.loopback_token;
    let router = build_http_router(booted.app);

    // GET /api/openapi.json returns a raw OpenAPI 3.1 JSON document (not wrapped in ApiSuccessEnvelope).
    let (st, _, spec) = send_json(
        &router,
        json_req(Method::GET, "/api/openapi.json", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(spec["openapi"], "3.1.0");
    assert!(spec.get("ok").is_none());
    assert!(spec["paths"].is_object());
    assert!(spec["components"]["schemas"]["IssueDetail"].is_object());

    // Health echoes custom X-Request-Id in both response header and JSON meta.request_id.
    let mut status_req = json_req(Method::GET, "/api/status", None, None, None);
    status_req
        .headers_mut()
        .insert("x-request-id", "trace-status-42".parse().expect("hdr"));
    let (st, hdrs, body) = send_json(&router, status_req).await;
    assert_eq!(st, StatusCode::OK);
    assert_matches_openapi(&spec, "/api/status", Method::GET, st, &body);
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["status"], "ok");
    assert_eq!(body["meta"]["request_id"], "trace-status-42");
    assert_eq!(
        hdrs.get("x-request-id").and_then(|v| v.to_str().ok()),
        Some("trace-status-42")
    );

    // 405, 404, and CORS rejections all carry request_id in error.request_id.
    let (st, hdrs, body) =
        send_json(&router, json_req(Method::DELETE, "/api/status", None, None, None)).await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["error"]["code"], "METHOD_NOT_ALLOWED");
    assert_eq!(
        body["error"]["request_id"].as_str(),
        hdrs.get("x-request-id").and_then(|v| v.to_str().ok())
    );

    let (st, hdrs, body) = send_json(
        &router,
        json_req(Method::GET, "/api/does-not-exist", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "ROUTE_NOT_FOUND");
    assert_eq!(
        body["error"]["request_id"].as_str(),
        hdrs.get("x-request-id").and_then(|v| v.to_str().ok())
    );

    let mut evil_req = json_req(Method::GET, "/api/status", None, None, None);
    evil_req
        .headers_mut()
        .insert(ORIGIN, "https://evil.example".parse().expect("origin"));
    let (st, hdrs, body) = send_json(&router, evil_req).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "ORIGIN_NOT_ALLOWED");
    assert_eq!(
        body["error"]["request_id"].as_str(),
        hdrs.get("x-request-id").and_then(|v| v.to_str().ok())
    );

    // Exchange loopback token for HttpOnly session cookie.
    let (st, hdrs, ex_body) = send_json(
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
    assert_matches_openapi(
        &spec,
        "/api/auth/loopback-exchange",
        Method::POST,
        st,
        &ex_body,
    );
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
    assert_matches_openapi(&spec, "/api/tenants", Method::POST, st, &body);
    assert_eq!(body["data"]["slug"], "volttrack");

    // Verify /api/auth/me includes the new tenant membership and matches /api/tenants.
    let (st, _, me) = send_json(
        &router,
        json_req(Method::GET, "/api/auth/me", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_matches_openapi(&spec, "/api/auth/me", Method::GET, st, &me);
    assert_eq!(me["data"]["is_local_owner"], true);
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/tokens",
        Method::POST,
        st,
        &tok_body,
    );
    let agent_bearer = format!(
        "Bearer {}",
        tok_body["data"]["token"].as_str().expect("token")
    );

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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/projects",
        Method::POST,
        st,
        &proj,
    );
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/projects/{project_key}/sprints",
        Method::POST,
        st,
        &s1,
    );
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
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/issues", Method::POST, st, &eng1);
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
                "assignee_id": "local-owner",
                "sprint_id": s1_id,
                "story_points": 3,
                "due_date": "2026-06-01"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(eng2["data"]["issue"]["key"], "ENG-2");

    // HTTP PATCH with explicit JSON null clears assignee_id and due_date while keeping story_points.
    let (st, _, eng2_patched) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/tenants/volttrack/issues/ENG-2",
            None,
            Some(&cookie_pair),
            Some(json!({
                "expected_version": 1,
                "assignee_id": null,
                "due_date": null
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/{issue_key}",
        Method::PATCH,
        st,
        &eng2_patched,
    );
    assert!(eng2_patched["data"]["issue"].get("assignee_id").is_none());
    assert!(eng2_patched["data"]["issue"].get("due_date").is_none());
    assert_eq!(eng2_patched["data"]["issue"]["story_points"], 3);
    assert_eq!(eng2_patched["data"]["issue"]["version"], 2);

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

    let (st, _, err_close) = send_json(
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/{issue_key}/transition",
        Method::POST,
        st,
        &err_close,
    );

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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/{issue_key}/attachments",
        Method::POST,
        st,
        &att,
    );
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
        att_hdrs
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/{issue_key}",
        Method::PATCH,
        st,
        &conflict,
    );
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/projects/{project_key}/sprints/{sprint_id}/complete",
        Method::POST,
        st,
        &report,
    );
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/projects/{project_key}/board",
        Method::GET,
        st,
        &board,
    );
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
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues/projects/{project_key}/metrics",
        Method::GET,
        st,
        &metrics,
    );
    assert_eq!(metrics["data"]["done_issues"], 1);
    assert_eq!(metrics["data"]["open_issues"], 1);

    // List issues validates live IssuePage against OpenAPI schema.
    let (st, _, list_body) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/volttrack/issues?project_key=ENG",
            None,
            Some(&cookie_pair),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/issues",
        Method::GET,
        st,
        &list_body,
    );
    assert_eq!(list_body["data"]["total"], 2);

    // Logout revokes the session cookie.
    let (st, _, logout) = send_json(
        &router,
        json_req(Method::POST, "/api/auth/logout", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_matches_openapi(&spec, "/api/auth/logout", Method::POST, st, &logout);
    assert_eq!(logout["data"]["revoked"], true);

    let (st, _, unauth) = send_json(
        &router,
        json_req(Method::GET, "/api/auth/me", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_matches_openapi(&spec, "/api/auth/me", Method::GET, st, &unauth);
}

#[tokio::test]
async fn end_to_end_escalations_and_crm_http_workflows_with_openapi_validation() {
    use bomcad_books::BooksWorkspace;
    use bomcad_master::{
        CompanyRecord, CustomerRecord, ItemRecord, MasterStore, PlantRecord, QuoteEstimateRecord,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let auth_store = AuthStore::open_in_memory().expect("auth store");
    let auth = Arc::new(AuthService::multi_user(auth_store));
    let tenants = Arc::new(TenantRegistry::open(dir.path()).expect("registry"));
    tenants
        .create_tenant("volt", Some("enterprise_mfg"))
        .expect("tenant");

    // Seed master records & COA in volt's TenantDb.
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

    // Register SalesRep, WarehouseOperator, and Accountant to exercise finance SOD on RMAs.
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
    let router = build_http_router(app);

    let (st, _, spec) = send_json(
        &router,
        json_req(Method::GET, "/api/openapi.json", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Escalations end-to-end with strict OpenAPI schema validation.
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

    // 2. CRM: opportunity, quote revision, RMA creation -> SalesRep 403 SOD -> Receive -> Credit.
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
            "/api/tenants/volt/crm/quotes/QT-1/revise",
            Some(&sales_tok),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rev}");
    assert_eq!(rev["data"]["quote"]["id"], "QT-1-R2");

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

    // SalesRep receives 403 BEFORE body parsing on credit-memo posting (finance SOD).
    let (st, _, sod_err) = send_json(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/tenants/volt/crm/rmas/{rma_id}/credit-memo"))
            .header(AUTHORIZATION, &sales_tok)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{invalid json"))
            .expect("req"),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{sod_err}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/crm/rmas/{id}/credit-memo",
        Method::POST,
        st,
        &sod_err,
    );

    // Accountant cannot credit before physical return receipt without explicit concession override.
    let (st, _, unrecv_err) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/crm/rmas/{rma_id}/credit-memo"),
            Some(&acct_tok),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{unrecv_err}");

    // Warehouse receives the returned goods, then Accountant posts the AR credit memo.
    let (st, _, recv) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/crm/rmas/{rma_id}/receive"),
            Some(&wh_tok),
            None,
            Some(json!({
                "bucket": "quarantine",
                "lines": [{ "item_id": "PART-1", "qty_received": 2 }]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{recv}");

    let (st, _, cm) = send_json(
        &router,
        json_req(
            Method::POST,
            &format!("/api/tenants/volt/crm/rmas/{rma_id}/credit-memo"),
            Some(&acct_tok),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{cm}");
    assert_matches_openapi(
        &spec,
        "/api/tenants/{tenant}/crm/rmas/{id}/credit-memo",
        Method::POST,
        st,
        &cm,
    );
    assert_eq!(cm["data"]["credit_memo"]["credit_total"], "200.00");
    assert_eq!(cm["data"]["rma"]["status"], "credited");
}
