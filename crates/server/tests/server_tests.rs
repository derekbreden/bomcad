mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::header::{ORIGIN, SET_COOKIE};
use axum::http::{Method, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::{AuthService, AuthStore, CorsPolicy, SESSION_COOKIE_NAME};
use bomcad_erp_core::{CompanyCode, Role};
use bomcad_server::build_router;
use bomcad_server::{
    Access, App, ServerConfig, boot_local_workspace, openapi_json, openapi_yaml, route_table,
};
use bomcad_platform_db::TenantRegistry;
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send, send_json};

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
        let param = after[..close].trim_start_matches('*');
        match param {
            "tenant" => out.push_str(tenant),
            "project_key" => out.push_str("ENG"),
            "issue_key" => out.push_str("ENG-999"),
            "provider" => out.push_str("stripe"),
            "line_no" => out.push('1'),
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
        } else if !entry.access.is_signed_webhook() {
            assert!(
                !entry.path.contains("{tenant}"),
                "non-tenant route cannot include {{tenant}}: {}",
                entry.path
            );
        }
        if !entry.path.contains("{*") {
            expected_pairs.insert((
                entry.path.to_string(),
                entry.method.as_str().to_ascii_lowercase(),
            ));
        }
    }

    // OpenAPI JSON has an exact 1:1 set of non-wildcard (path, method) entries.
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
    let wildcard_mounts = spec_json["x-wildcard-mounts"]
        .as_array()
        .expect("x-wildcard-mounts array");
    assert_eq!(
        wildcard_mounts.len(),
        entries.iter().filter(|e| e.path.contains("{*")).count()
    );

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
    let router = build_router(app);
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
            let (st, _, raw) = send(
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
                let resp: Value = serde_json::from_slice(&raw).unwrap_or_else(|_| {
                    Value::String(String::from_utf8_lossy(&raw).into_owned())
                });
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
                    "role {role:?} (agent={is_agent}) should pass gate on {} {}, got {st}",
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

#[test]
fn contracts_openapi_yaml_matches_route_table() {
    let generated = openapi_yaml(&route_table());
    let contract_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/openapi.yaml");
    if std::env::var("BOMCAD_WRITE_OPENAPI").ok().as_deref() == Some("1") {
        if let Some(parent) = contract_path.parent() {
            std::fs::create_dir_all(parent).expect("create contracts dir");
        }
        std::fs::write(&contract_path, &generated).expect("write contracts/openapi.yaml");
    }
    let on_disk = std::fs::read_to_string(&contract_path)
        .expect("contracts/openapi.yaml should exist; regenerate with BOMCAD_WRITE_OPENAPI=1");
    assert_eq!(
        on_disk, generated,
        "contracts/openapi.yaml drifted from crates/server/src/routes.rs; run BOMCAD_WRITE_OPENAPI=1 cargo test -p bomcad-server --test server_tests contracts_openapi_yaml_matches_route_table"
    );
}

#[tokio::test]
async fn end_to_end_local_session_cors_envelopes_and_issue_tracking_workflow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = ServerConfig::local(dir.path(), 3480);
    let booted = boot_local_workspace(&config).expect("boot local workspace");
    assert_eq!(booted.data_root, dir.path().join(".bomcad"));
    assert!(dir.path().join(".bomcad").join("auth.sqlite").is_file());
    let loopback = booted.loopback_token;
    let router = build_router(booted.app);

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
    assert_eq!(body["error"]["code"], "NOT_FOUND");
    assert!(body["error"]["request_id"].is_string());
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

    // The owner sets the name they go by, and every later read carries it.
    let (st, _, renamed) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/auth/me",
            None,
            Some(&cookie_pair),
            Some(json!({ "display_name": "  Dana Whitfield " })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_matches_openapi(&spec, "/api/auth/me", Method::PATCH, st, &renamed);
    assert_eq!(renamed["data"]["display_name"], "Dana Whitfield");
    assert_eq!(renamed["data"]["user"]["display_name"], "Dana Whitfield");
    let (_, _, me) = send_json(
        &router,
        json_req(Method::GET, "/api/auth/me", None, Some(&cookie_pair), None),
    )
    .await;
    assert_eq!(me["data"]["display_name"], "Dana Whitfield");
    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::PATCH,
            "/api/auth/me",
            None,
            Some(&cookie_pair),
            Some(json!({ "display_name": "   " })),
        ),
    )
    .await;
    assert!(st.is_client_error(), "{st}");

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
    // What the agent files is recorded as the owner's agent, by id and by name.
    let owner_id = me["data"]["user_id"].as_str().expect("owner id");
    assert_eq!(eng1["data"]["issue"]["reporter_id"], format!("agent:{owner_id}"));
    let created = &eng1["data"]["activity"][0];
    assert_eq!(created["actor_id"], format!("agent:{owner_id}"));
    assert_eq!(created["actor_name"], "Dana Whitfield (Agent)");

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

    for (ver, action, agent, status) in [
        (1, "Investigate", true, StatusCode::OK),
        (2, "Record verification", true, StatusCode::FORBIDDEN),
        (2, "Record verification", false, StatusCode::OK),
    ] {
        let (st, _, _) = send_json(
            &router,
            json_req(
                Method::POST,
                "/api/tenants/volttrack/issues/ENG-1/transition",
                agent.then_some(agent_bearer.as_str()),
                (!agent).then_some(cookie_pair.as_str()),
                Some(json!({ "expected_version": ver, "action": action, "comment": "Checked the fit on Rev C" })),
            ),
        )
        .await;
        assert_eq!(st, status);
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
                "action": "Approve revision"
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
                "action": "Approve revision",
                "comment": "Signed off on Rev C print"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(closed["data"]["issue"]["status"], "closed");
    assert_eq!(closed["data"]["issue"]["resolution"], "approved");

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
async fn member_deactivation_via_http_persists_and_blocks_login_and_api_access() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(tmp.path(), 3476)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let router = build_router(booted.app);

    let (st, _, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({ "slug": "team-co", "business_profile": "smb_general" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _, invited) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/team-co/members",
            Some(&owner_auth),
            None,
            Some(json!({
                "email": "dana@team-co.test",
                "display_name": "Dana Buyer",
                "password": "DanaPassword123!",
                "role": "buyer"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{invited}");
    let dana_id = invited["data"]["member"]["user_id"]
        .as_str()
        .expect("dana user_id")
        .to_string();

    let (st, hdrs, _) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/auth/login",
            None,
            None,
            Some(json!({ "email": "dana@team-co.test", "password": "DanaPassword123!" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let dana_cookie = hdrs
        .get(SET_COOKIE)
        .expect("Set-Cookie")
        .to_str()
        .expect("utf8")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string();

    let (st, _, ok_before) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/team-co",
            None,
            Some(&dana_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_before}");

    // Deactivate Dana via PUT /members/{user_id}.
    let (st, _, patched) = send_json(
        &router,
        json_req(
            Method::PUT,
            &format!("/api/tenants/team-co/members/{dana_id}"),
            Some(&owner_auth),
            None,
            Some(json!({ "is_active": false })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["data"]["member"]["is_active"], false);

    // Reloading member shows persisted is_active == false.
    let (st, _, reloaded) = send_json(
        &router,
        json_req(
            Method::GET,
            &format!("/api/tenants/team-co/members/{dana_id}"),
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["data"]["is_active"], false);

    // Existing session cookie and fresh password login both fail closed with 401.
    let (st, _, denied_api) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/team-co",
            None,
            Some(&dana_cookie),
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{denied_api}");

    let (st, _, denied_login) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/auth/login",
            None,
            None,
            Some(json!({ "email": "dana@team-co.test", "password": "DanaPassword123!" })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{denied_login}");
}

#[tokio::test]
async fn tenant_verify_endpoint_returns_deterministic_openapi_verified_report() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(tmp.path(), 3477)).expect("boot");
    let owner_auth = format!("Bearer {}", booted.loopback_token);
    let router = build_router(booted.app);
    let spec = openapi_json(&route_table());

    let (st, _, created) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants",
            Some(&owner_auth),
            None,
            Some(json!({
                "slug": "verify-shop",
                "legal_name": "Verify Bike Shop LLC",
                "company_code": "SHOP",
                "business_profile": "smb_general",
                "currency": "USD"
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    let (st, _, posted) = send_json(
        &router,
        json_req(
            Method::POST,
            "/api/tenants/verify-shop/finance/journal",
            Some(&owner_auth),
            None,
            Some(json!({
                "company": "SHOP",
                "posting_date": "2026-03-01",
                "reference": "OPEN-1",
                "lines": [
                    { "account": "1100", "debit": "1000.00", "credit": "0.00", "memo": "Cash" },
                    { "account": "3000", "debit": "0.00", "credit": "1000.00", "memo": "Equity" }
                ]
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{posted}");

    // Anonymous requests are rejected.
    let (st, _, anon) = send_json(
        &router,
        json_req(Method::GET, "/api/tenants/verify-shop/verify", None, None, None),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{anon}");

    let (st, _, first) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/verify-shop/verify?company=SHOP",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{first}");
    assert_matches_openapi(&spec, "/api/tenants/{tenant}/verify", Method::GET, st, &first);
    assert_eq!(first["data"]["passed"], true);
    assert_eq!(first["data"]["company_code"], "SHOP");
    assert_eq!(first["data"]["company_name"], "Verify Bike Shop LLC");
    assert_eq!(first["data"]["checks"].as_array().map(|a| a.len()), Some(8));

    let (st, _, second) = send_json(
        &router,
        json_req(
            Method::GET,
            "/api/tenants/verify-shop/verify",
            Some(&owner_auth),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{second}");
    assert_eq!(
        first["data"]["audit_digest_sha256"],
        second["data"]["audit_digest_sha256"]
    );
}
