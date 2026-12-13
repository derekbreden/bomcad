//! Fail-closed `/api/v2/auth/*` authentication, session, loopback-exchange, and scoped token routes.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use bomcad_auth::{
    format_clear_session_cookie, format_session_set_cookie,
};
use bomcad_erp_core::{CompanyCode, ErpError, PlantId, Role};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;

use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, authenticate_user, authorized_tenant_slugs,
    created_v2, json_v2_with_headers, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

#[derive(Debug, Deserialize)]
struct RegisterRequest {
    email: String,
    display_name: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct LoopbackExchangeRequest {
    #[serde(alias = "loopback_secret")]
    token: String,
}

#[derive(Debug, Deserialize)]
struct CreateTokenRequest {
    #[serde(alias = "tenant_id")]
    tenant_slug: String,
    #[serde(alias = "name")]
    label: String,
    #[serde(default)]
    is_agent: bool,
    #[serde(default)]
    roles: Vec<Role>,
    #[serde(default)]
    allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    allowed_plants: Vec<PlantId>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    expires_in_days: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ListTokensQuery {
    #[serde(default, alias = "tenant_slug")]
    pub tenant: Option<String>,
}

/// `POST /api/v2/auth/register` — registers a new Argon2id-hashed user account and immediately
/// sets an `HttpOnly; SameSite=Lax` session cookie so first-time onboarding completes in one step.
pub async fn auth_register(State(state): State<Arc<V2State>>, body: Bytes) -> ApiV2Result {
    let req: RegisterRequest = parse_json_body(&body)?;
    let user = state
        .auth
        .register_user(&req.email, &req.display_name, &req.password)
        .map_err(map_erp_err_v2)?;

    let session = state
        .auth
        .authenticate_password(&req.email, &req.password)
        .map_err(map_erp_err_v2)?;

    let set_cookie = format_session_set_cookie(
        &session.raw_token,
        state.auth.session_ttl_secs(),
        state.secure_cookies,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&set_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding session cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::CREATED,
        headers,
        json!({
            "user": user,
            "tenants": [],
            "expires_at": session.expires_at,
        }),
    )
}

/// `POST /api/v2/auth/login` — verifies email + Argon2id password and sets `HttpOnly; SameSite=Lax` cookie.
pub async fn auth_login(State(state): State<Arc<V2State>>, body: Bytes) -> ApiV2Result {
    let req: LoginRequest = parse_json_body(&body)?;
    let session = state
        .auth
        .authenticate_password(&req.email, &req.password)
        .map_err(|err| match err {
            ErpError::Unauthorized { .. } => ApiV2Err::unauthorized("invalid email or password"),
            other => map_erp_err_v2(other),
        })?;

    let user = state
        .auth
        .store()
        .get_user_by_id(&session.user_id)
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::internal("authenticated user record missing"))?;
    let tenants = state
        .auth
        .list_user_tenants(&session.user_id)
        .map_err(map_erp_err_v2)?;

    let set_cookie = format_session_set_cookie(
        &session.raw_token,
        state.auth.session_ttl_secs(),
        state.secure_cookies,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&set_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding session cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::OK,
        headers,
        json!({
            "user": user,
            "tenants": tenants,
            "expires_at": session.expires_at,
        }),
    )
}

/// `POST /api/v2/auth/loopback-exchange` — exchanges the per-launch single-owner loopback token
/// for an `HttpOnly; SameSite=Lax` session cookie. Fails closed in `MultiUser` mode.
pub async fn auth_loopback_exchange(
    State(state): State<Arc<V2State>>,
    body: Bytes,
) -> ApiV2Result {
    let req: LoopbackExchangeRequest = parse_json_body(&body)?;
    let session = state
        .auth
        .exchange_loopback_token(&req.token)
        .map_err(|err| match err {
            ErpError::Unauthorized { .. } => {
                ApiV2Err::unauthorized("invalid loopback token or loopback mode disabled")
            }
            other => map_erp_err_v2(other),
        })?;

    let user = state
        .auth
        .store()
        .get_user_by_id(&session.user_id)
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::internal("local owner user record missing"))?;

    let mut tenants_set: BTreeSet<String> = state
        .auth
        .list_user_tenants(&session.user_id)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .collect();
    if let Ok(local_tenants) = state.tenants.list_tenants() {
        for t in local_tenants {
            tenants_set.insert(t.slug);
        }
    }
    let tenants: Vec<String> = tenants_set.into_iter().collect();

    let set_cookie = format_session_set_cookie(
        &session.raw_token,
        state.auth.session_ttl_secs(),
        state.secure_cookies,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&set_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding session cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::OK,
        headers,
        json!({
            "user": user,
            "tenants": tenants,
            "expires_at": session.expires_at,
            "auth_mode": state.auth_mode_label(),
        }),
    )
}

/// `POST /api/v2/auth/logout` — revokes the active session token and clears the session cookie.
pub async fn auth_logout(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if let Some(raw_session) = auth_user.raw_session_token.as_deref() {
        let _ = state
            .auth
            .logout_session(raw_session)
            .map_err(map_erp_err_v2)?;
    }

    let clear_cookie = format_clear_session_cookie(state.secure_cookies);
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding clear cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::OK,
        resp_headers,
        json!({
            "logged_out": true,
        }),
    )
}

/// `GET /api/v2/auth/me` — returns the authenticated user and ONLY their authorized tenant slugs.
pub async fn auth_me(State(state): State<Arc<V2State>>, headers: HeaderMap) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    let tenants = authorized_tenant_slugs(&state, &auth_user)?;
    let tenant_set: BTreeSet<&str> = tenants.iter().map(String::as_str).collect();

    let memberships: Vec<_> = state
        .auth
        .store()
        .list_user_memberships(&auth_user.user.user_id)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .filter(|m| tenant_set.contains(m.tenant_slug.as_str()))
        .collect();

    ok_v2(json!({
        "user": auth_user.user,
        "user_id": auth_user.user.user_id,
        "email": auth_user.user.email,
        "display_name": auth_user.user.display_name,
        "auth_method": auth_user.auth_method,
        "is_agent": auth_user.is_agent,
        "tenants": tenants,
        "memberships": memberships,
    }))
}

/// `POST /api/v2/auth/tokens` — mints a scoped API (`bct_...`) or Agent (`bca_...`) token.
///
/// Requires `Role::Admin` (or local owner) on the target tenant. When `is_agent: true`,
/// strictly forces `Role::Agent` regardless of any requested roles.
pub async fn auth_create_token(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    // Authenticate caller first so anonymous requests always fail closed with 401.
    let caller = authenticate_user(&state, &headers)?;
    if caller.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot mint new tokens"));
    }

    let req: CreateTokenRequest = parse_json_body(&body)?;
    let principal = authenticate_for_tenant(&state, &headers, &req.tenant_slug)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot mint new tokens"));
    }
    if !principal.actor.roles.contains(&Role::Admin) {
        return Err(ApiV2Err::forbidden(
            "minting API or agent tokens requires Admin role on the target tenant",
        ));
    }

    let expires_at = match (req.expires_at, req.expires_in_days) {
        (Some(dt), _) => Some(dt),
        (None, Some(days)) => {
            if !(1..=365).contains(&days) {
                return Err(ApiV2Err::validation(
                    "expires_in_days must be between 1 and 365",
                ));
            }
            let delta = Duration::try_days(days)
                .ok_or_else(|| ApiV2Err::validation("expires_in_days out of range"))?;
            Some(Utc::now() + delta)
        }
        (None, None) => None,
    };

    let minted = if req.is_agent {
        // Hard security invariant: agent tokens ALWAYS force Role::Agent and `bca_` prefix.
        state
            .auth
            .mint_agent_token(
                &principal.user_id,
                &principal.tenant_slug,
                &req.label,
                req.allowed_companies,
                req.allowed_plants,
                expires_at,
            )
            .map_err(map_erp_err_v2)?
    } else {
        if req.roles.is_empty() {
            return Err(ApiV2Err::validation(
                "roles must specify at least one role for non-agent API tokens",
            ));
        }
        state
            .auth
            .mint_api_token(
                &principal.user_id,
                &principal.tenant_slug,
                &req.label,
                req.roles,
                req.allowed_companies,
                req.allowed_plants,
                expires_at,
            )
            .map_err(map_erp_err_v2)?
    };

    created_v2(json!({
        "token": minted.raw_token,
        "raw_token": minted.raw_token,
        "record": minted.record,
    }))
}

/// `GET /api/v2/auth/tokens` — lists caller's API/agent token metadata (never returns secrets).
pub async fn auth_list_tokens(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    Query(query): Query<ListTokensQuery>,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if auth_user.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot enumerate API tokens"));
    }

    let requested_tenant = query
        .tenant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let effective_tenant = match (&auth_user.pinned_tenant, requested_tenant) {
        (Some(pinned), Some(req)) if pinned != req => {
            return Err(ApiV2Err::forbidden(
                "scoped token cannot list tokens for another tenant",
            ));
        }
        (Some(pinned), _) => Some(pinned.as_str()),
        (None, req) => req,
    };

    let tokens = state
        .auth
        .list_api_tokens(&auth_user.user.user_id, effective_tenant)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "tokens": tokens,
    }))
}

/// `DELETE /api/v2/auth/tokens/{token_id}` — permanently revokes a caller-owned API/agent token.
pub async fn auth_revoke_token(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(token_id): AxumPath<String>,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if auth_user.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot revoke API tokens"));
    }

    let owned_tokens = state
        .auth
        .list_api_tokens(&auth_user.user.user_id, auth_user.pinned_tenant.as_deref())
        .map_err(map_erp_err_v2)?;
    if !owned_tokens.iter().any(|t| t.token_id == token_id) {
        return Err(ApiV2Err::not_found(format!("token '{token_id}' not found")));
    }

    let revoked = state
        .auth
        .revoke_api_token(&token_id)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "token_id": token_id,
        "revoked": revoked,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};
    use serde_json::Value;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    #[tokio::test]
    async fn register_sets_session_cookie_atomically_and_allows_subsequent_login() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let app = v2_router(state);

        let reg_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/auth/register")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "email": "founder@sunpulse.example",
                    "display_name": "Dana Founder",
                    "password": "StrongPassword!2026"
                }))
                .unwrap(),
            ))
            .unwrap();
        let reg_resp = app.clone().oneshot(reg_req).await.unwrap();
        assert_eq!(reg_resp.status(), StatusCode::CREATED);
        let set_cookie = reg_resp
            .headers()
            .get(header::SET_COOKIE)
            .expect("register must set session cookie")
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Lax"));
        let cookie_pair = set_cookie.split(';').next().unwrap().trim().to_string();
        assert!(cookie_pair.starts_with(&format!("{SESSION_COOKIE_NAME}=")));

        let reg_bytes = to_bytes(reg_resp.into_body(), usize::MAX).await.unwrap();
        let reg_json: Value = serde_json::from_slice(&reg_bytes).unwrap();
        assert_eq!(reg_json["ok"], true);
        assert_eq!(reg_json["data"]["user"]["email"], "founder@sunpulse.example");
        assert_eq!(reg_json["data"]["tenants"], json!([]));
        assert!(reg_json["data"]["expires_at"].is_string());

        // Returned cookie authenticates GET /api/v2/auth/me immediately without a separate login call.
        let me_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v2/auth/me")
            .header(header::COOKIE, &cookie_pair)
            .body(Body::empty())
            .unwrap();
        let me_resp = app.clone().oneshot(me_req).await.unwrap();
        assert_eq!(me_resp.status(), StatusCode::OK);

        // Calling /auth/login right afterward still succeeds cleanly.
        let login_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "email": "founder@sunpulse.example",
                    "password": "StrongPassword!2026"
                }))
                .unwrap(),
            ))
            .unwrap();
        let login_resp = app.oneshot(login_req).await.unwrap();
        assert_eq!(login_resp.status(), StatusCode::OK);
    }
}
