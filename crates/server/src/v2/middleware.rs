//! Canonical `/api/v2/*` JSON envelopes, fail-closed authentication/authorization helpers,
//! and strict exact-match CORS middleware.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bomcad_auth::{
    AuthMethod, AuthMode, AuthenticatedPrincipal, UserRecord, constant_time_eq,
    extract_bearer_token, extract_session_cookie, sha256_hex,
};
use bomcad_erp_core::ErpError;
use chrono::Utc;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::v2::state::V2State;

/// Canonical `/api/v2/*` handler return type.
pub type ApiV2Result = Result<Response, ApiV2Err>;

/// Canonical `/api/v2/*` error matching `contracts/error_envelope.json`.
#[derive(Debug, Clone)]
pub struct ApiV2Err {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub details: Value,
}

impl ApiV2Err {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "BAD_REQUEST",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "UNAUTHORIZED",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "FORBIDDEN",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "NOT_FOUND",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn method_not_allowed(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code: "METHOD_NOT_ALLOWED",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "CONFLICT",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn conflict_with_details(message: impl Into<String>, details: Value) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "CONFLICT",
            message: message.into(),
            details,
        }
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "VALIDATION_ERROR",
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "INTERNAL_ERROR",
            message: message.into(),
            details: Value::Null,
        }
    }
}

impl IntoResponse for ApiV2Err {
    fn into_response(self) -> Response {
        let body = json!({
            "ok": false,
            "error": {
                "code": self.code,
                "message": sanitize_public_error_message(&self.message),
                "details": self.details,
            }
        });
        (self.status, Json(body)).into_response()
    }
}

/// Builds a canonical `200 OK` v2 JSON success envelope `{ "ok": true, "data": ... }`.
pub fn ok_v2<T: Serialize>(data: T) -> ApiV2Result {
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "data": data,
        })),
    )
        .into_response())
}

/// Builds a canonical `201 Created` v2 JSON success envelope `{ "ok": true, "data": ... }`.
pub fn created_v2<T: Serialize>(data: T) -> ApiV2Result {
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "data": data,
        })),
    )
        .into_response())
}

/// Builds a canonical v2 JSON success envelope with custom status and response headers.
pub fn json_v2_with_headers<T: Serialize>(
    status: StatusCode,
    headers: HeaderMap,
    data: T,
) -> ApiV2Result {
    Ok((
        status,
        headers,
        Json(json!({
            "ok": true,
            "data": data,
        })),
    )
        .into_response())
}

/// Removes any raw host filesystem path suffix (e.g. ` at '/abs/path/...'`) from diagnostic text.
pub fn sanitize_public_error_message(raw: &str) -> String {
    if let Some((prefix, _)) = raw.split_once(" at '") {
        return prefix.trim().to_string();
    }
    if let Some((prefix, _)) = raw.split_once(": '/") {
        return prefix.trim().to_string();
    }
    raw.to_string()
}

/// Maps domain [`ErpError`] values into canonical `/api/v2/*` HTTP statuses and error codes
/// without ever leaking host filesystem paths or SQLite internals.
pub fn map_erp_err_v2(err: ErpError) -> ApiV2Err {
    match err {
        ErpError::Unauthorized { permission, .. } => {
            ApiV2Err::forbidden(format!("insufficient permission: {permission}"))
        }
        ErpError::NotFound(msg) => ApiV2Err::not_found(sanitize_public_error_message(&msg)),
        ErpError::ConcurrencyConflict {
            aggregate,
            expected,
            actual,
        } => ApiV2Err::conflict_with_details(
            format!(
                "optimistic concurrency conflict on {aggregate}: expected version {expected}, actual {actual}"
            ),
            json!({
                "aggregate": aggregate,
                "expected": expected,
                "actual": actual,
            }),
        ),
        ErpError::Validation(msg) => {
            let clean = sanitize_public_error_message(&msg);
            if clean.to_ascii_lowercase().contains("already exists") {
                ApiV2Err::conflict(clean)
            } else {
                ApiV2Err::validation(clean)
            }
        }
        ErpError::InvalidCurrency(_)
        | ErpError::CurrencyMismatch { .. }
        | ErpError::DimensionMismatch { .. }
        | ErpError::UnknownUnit(_)
        | ErpError::UnbalancedJournal { .. }
        | ErpError::ClosedPeriod { .. }
        | ErpError::MissingFxRate { .. } => ApiV2Err::validation(err.to_string()),
        ErpError::Io(_)
        | ErpError::Serialization(_)
        | ErpError::Storage(_)
        | ErpError::Sqlite(_) => ApiV2Err::internal("internal storage error"),
    }
}

/// Parses a JSON request body after auth/RBAC checks, returning `422 VALIDATION_ERROR` on failure.
pub fn parse_json_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiV2Err> {
    if body.is_empty() {
        return Err(ApiV2Err::validation("request body must not be empty"));
    }
    serde_json::from_slice::<T>(body)
        .map_err(|e| ApiV2Err::validation(format!("invalid JSON request body: {e}")))
}

/// Authenticated user identity for non-tenant-scoped routes (`/auth/me`, `/tenants`, `/auth/tokens`).
#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub user: UserRecord,
    pub auth_method: AuthMethod,
    pub is_local_owner: bool,
    pub is_agent: bool,
    /// When authenticated via a tenant-pinned API/agent token, restricts access to this tenant only.
    pub pinned_tenant: Option<String>,
    /// Raw session cookie token when authenticated via `HttpOnly` cookie (used by logout).
    pub raw_session_token: Option<String>,
}

struct RawCredentials<'a> {
    session_cookie: Option<&'a str>,
    bearer: Option<&'a str>,
}

/// Extracts ONLY `Cookie` (`bomcad_session`) or `Authorization: Bearer <token>`.
///
/// **Hard security invariant**: completely ignores legacy `X-Bomcad-Role`, `X-Bomcad-Actor`,
/// `X-Bomcad-Companies`, and `X-Bomcad-Plants` headers.
fn extract_raw_credentials(headers: &HeaderMap) -> Result<RawCredentials<'_>, ApiV2Err> {
    let bearer = match headers.get(header::AUTHORIZATION) {
        Some(val) => {
            let raw = val
                .to_str()
                .map_err(|_| ApiV2Err::unauthorized("malformed Authorization header"))?;
            let token = extract_bearer_token(raw)
                .ok_or_else(|| ApiV2Err::unauthorized("invalid Authorization Bearer header"))?;
            Some(token)
        }
        None => None,
    };

    let mut session_cookie = None;
    for val in headers.get_all(header::COOKIE) {
        if let Ok(raw) = val.to_str()
            && let Some(tok) = extract_session_cookie(raw)
        {
            session_cookie = Some(tok);
            break;
        }
    }

    if bearer.is_none() && session_cookie.is_none() {
        return Err(ApiV2Err::unauthorized("authentication required"));
    }

    Ok(RawCredentials {
        session_cookie,
        bearer,
    })
}

/// Fail-closed credential verification for tenant-scoped `/api/v2/tenants/{tenant}/*` routes.
///
/// - Reads ONLY `Cookie` (`bomcad_session`) or `Authorization: Bearer <token>`.
/// - Completely ignores `X-Bomcad-*` headers.
/// - Missing or invalid credentials -> `HTTP 401 UNAUTHORIZED`.
/// - Valid credentials lacking membership in `tenant_slug` -> `HTTP 403 FORBIDDEN`.
pub fn authenticate_for_tenant(
    state: &V2State,
    headers: &HeaderMap,
    tenant_slug: &str,
) -> Result<AuthenticatedPrincipal, ApiV2Err> {
    let creds = extract_raw_credentials(headers)?;

    if bomcad_platform_db::validate_tenant_slug(tenant_slug).is_err() {
        // Verify credentials first so unauthenticated callers always receive 401.
        let _ = authenticate_user(state, headers)?;
        return Err(ApiV2Err::validation(format!(
            "invalid tenant slug '{tenant_slug}'"
        )));
    }

    match state
        .auth
        .verify_credentials(creds.session_cookie, creds.bearer, tenant_slug)
    {
        Ok(principal) => Ok(principal),
        Err(ErpError::Unauthorized { permission, .. }) => {
            if matches!(
                permission.as_str(),
                "tenant_access" | "company_scope" | "plant_scope"
            ) {
                Err(ApiV2Err::forbidden(format!(
                    "access denied for tenant '{tenant_slug}'"
                )))
            } else {
                Err(ApiV2Err::unauthorized("invalid or expired credentials"))
            }
        }
        Err(other) => Err(map_erp_err_v2(other)),
    }
}

/// Fail-closed credential verification for user-level `/api/v2/auth/*` and `/api/v2/tenants` routes.
///
/// Reads ONLY `Cookie` (`bomcad_session`) or `Authorization: Bearer <token>`, completely ignoring
/// all `X-Bomcad-*` headers.
pub fn authenticate_user(
    state: &V2State,
    headers: &HeaderMap,
) -> Result<AuthenticatedUser, ApiV2Err> {
    let creds = extract_raw_credentials(headers)?;

    if let Some(bearer) = creds.bearer {
        // 1. Local single-owner per-launch loopback token.
        if let AuthMode::LocalSingleOwner {
            loopback_token_hash,
            owner_user_id,
            owner_display_name,
        } = state.auth.mode()
        {
            let candidate_hash = sha256_hex(bearer);
            if constant_time_eq(candidate_hash.as_bytes(), loopback_token_hash.as_bytes()) {
                let user = match state
                    .auth
                    .store()
                    .get_user_by_id(owner_user_id)
                    .map_err(map_erp_err_v2)?
                {
                    Some(u) if u.is_active => u,
                    Some(_) => {
                        return Err(ApiV2Err::unauthorized("account is disabled"));
                    }
                    None => UserRecord {
                        user_id: owner_user_id.clone(),
                        email: format!("{owner_user_id}@localhost.local"),
                        display_name: owner_display_name.clone(),
                        password_hash: String::new(),
                        is_active: true,
                        created_at: Utc::now(),
                    },
                };
                return Ok(AuthenticatedUser {
                    user,
                    auth_method: AuthMethod::LoopbackToken,
                    is_local_owner: true,
                    is_agent: false,
                    pinned_tenant: None,
                    raw_session_token: None,
                });
            }
        }

        // 2. Scoped API or Agent bearer token.
        if let Some(tok) = state
            .auth
            .store()
            .find_api_token_by_raw(bearer)
            .map_err(map_erp_err_v2)?
        {
            let now = Utc::now();
            if tok.revoked || tok.expires_at.is_some_and(|exp| exp <= now) {
                return Err(ApiV2Err::unauthorized("token is expired or revoked"));
            }
            let Some(user) = state
                .auth
                .store()
                .get_user_by_id(&tok.user_id)
                .map_err(map_erp_err_v2)?
            else {
                return Err(ApiV2Err::unauthorized("invalid credentials"));
            };
            if !user.is_active {
                return Err(ApiV2Err::unauthorized("account is disabled"));
            }
            let is_local_owner = matches!(
                state.auth.mode(),
                AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user.user_id
            );
            return Ok(AuthenticatedUser {
                user,
                auth_method: if tok.is_agent {
                    AuthMethod::AgentToken
                } else {
                    AuthMethod::ApiToken
                },
                is_local_owner,
                is_agent: tok.is_agent,
                pinned_tenant: Some(tok.tenant_slug),
                raw_session_token: None,
            });
        }

        return Err(ApiV2Err::unauthorized("invalid or expired bearer token"));
    }

    // 3. HttpOnly session cookie.
    if let Some(raw_session) = creds.session_cookie {
        let Some(session) = state
            .auth
            .store()
            .find_session_by_token(raw_session)
            .map_err(map_erp_err_v2)?
        else {
            return Err(ApiV2Err::unauthorized("invalid session"));
        };
        if session.revoked || session.expires_at <= Utc::now() {
            return Err(ApiV2Err::unauthorized("session is expired or revoked"));
        }
        let Some(user) = state
            .auth
            .store()
            .get_user_by_id(&session.user_id)
            .map_err(map_erp_err_v2)?
        else {
            return Err(ApiV2Err::unauthorized("invalid session"));
        };
        if !user.is_active {
            return Err(ApiV2Err::unauthorized("account is disabled"));
        }
        let is_local_owner = matches!(
            state.auth.mode(),
            AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user.user_id
        );
        return Ok(AuthenticatedUser {
            user,
            auth_method: AuthMethod::SessionCookie,
            is_local_owner,
            is_agent: false,
            pinned_tenant: None,
            raw_session_token: Some(raw_session.to_string()),
        });
    }

    Err(ApiV2Err::unauthorized("authentication required"))
}

/// Returns ONLY the tenant slugs that `auth_user` is explicitly authorized to see.
///
/// Never enumerates unauthorized tenants in `MultiUser` mode or for tenant-pinned tokens.
pub fn authorized_tenant_slugs(
    state: &V2State,
    auth_user: &AuthenticatedUser,
) -> Result<Vec<String>, ApiV2Err> {
    if let Some(ref pinned) = auth_user.pinned_tenant {
        let allowed = auth_user.is_local_owner
            || state
                .auth
                .store()
                .get_membership(&auth_user.user.user_id, pinned)
                .map_err(map_erp_err_v2)?
                .is_some();
        return Ok(if allowed {
            vec![pinned.clone()]
        } else {
            Vec::new()
        });
    }

    let explicit = state
        .auth
        .list_user_tenants(&auth_user.user.user_id)
        .map_err(map_erp_err_v2)?;

    if auth_user.is_local_owner {
        let mut set: BTreeSet<String> = explicit.into_iter().collect();
        if let Ok(local_tenants) = state.tenants.list_tenants() {
            for t in local_tenants {
                set.insert(t.slug);
            }
        }
        return Ok(set.into_iter().collect());
    }

    Ok(explicit)
}

const ALLOWED_METHODS_HEADER: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
const ALLOWED_HEADERS_HEADER: &str =
    "Authorization, Content-Type, If-Match, X-Request-Id, Idempotency-Key";

/// Strict exact-match CORS middleware for all `/api/v2/*` routes.
///
/// - Checks `Origin` strictly against [`bomcad_auth::CorsPolicy::is_origin_allowed`] (never `*`).
/// - Emits `Access-Control-Allow-Origin: <exact-origin>` + `Access-Control-Allow-Credentials: true`
///   + `Vary: Origin` ONLY for allowlisted origins.
/// - Omits all `Access-Control-Allow-*` headers for disallowed origins (and rejects disallowed
///   `OPTIONS` preflight with `403 FORBIDDEN`).
pub async fn v2_cors_middleware(
    State(state): State<Arc<V2State>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let origin_raw = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let allowed_origin_header: Option<HeaderValue> = origin_raw.as_deref().and_then(|origin| {
        if state.cors.is_origin_allowed(origin) {
            HeaderValue::from_str(origin).ok()
        } else {
            None
        }
    });

    if *req.method() == Method::OPTIONS {
        if let Some(origin_val) = allowed_origin_header {
            let mut resp = StatusCode::NO_CONTENT.into_response();
            let headers = resp.headers_mut();
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin_val);
            if state.cors.allow_credentials() {
                headers.insert(
                    header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                    HeaderValue::from_static("true"),
                );
            }
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static(ALLOWED_METHODS_HEADER),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(ALLOWED_HEADERS_HEADER),
            );
            headers.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("600"),
            );
            headers.insert(
                header::VARY,
                HeaderValue::from_static(
                    "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
                ),
            );
            return resp;
        }

        if origin_raw.is_some() {
            let mut resp = ApiV2Err::forbidden("origin not allowed").into_response();
            resp.headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Origin"));
            return resp;
        }

        let mut resp = StatusCode::NO_CONTENT.into_response();
        resp.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Origin"));
        return resp;
    }

    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.remove(header::ACCESS_CONTROL_ALLOW_ORIGIN);
    headers.remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    ensure_vary_origin(headers);

    if let Some(origin_val) = allowed_origin_header {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin_val);
        if state.cors.allow_credentials() {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            );
        }
    }

    resp
}

fn ensure_vary_origin(headers: &mut HeaderMap) {
    let vary_name: HeaderName = header::VARY;
    let existing = headers
        .get(&vary_name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    match existing {
        Some(val)
            if val
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("origin")) => {}
        Some(val) if !val.trim().is_empty() => {
            if let Ok(merged) = HeaderValue::from_str(&format!("{val}, Origin")) {
                headers.insert(vary_name, merged);
            }
        }
        _ => {
            headers.insert(vary_name, HeaderValue::from_static("Origin"));
        }
    }
}

/// Canonical v2 JSON `404 NOT_FOUND` fallback handler for unmatched `/api/v2/*` routes.
pub async fn v2_not_found_handler() -> ApiV2Err {
    ApiV2Err::not_found("v2 route not found")
}

/// Canonical v2 JSON `405 METHOD_NOT_ALLOWED` handler (Axum preserves the `Allow` header).
pub async fn v2_method_not_allowed_handler() -> ApiV2Err {
    ApiV2Err::method_not_allowed("HTTP method not allowed for this endpoint")
}

/// Confines a caller-supplied host filesystem path strictly inside one of `allowed_roots`.
///
/// Security invariants (enforced identically for humans and `Role::Agent`):
/// - Rejects empty strings, NUL bytes, and any `..` (`Component::ParentDir`) traversal with `400 BAD_REQUEST`.
/// - Canonicalizes every allowed root and resolves symlinks on the target; any path or symlink
///   whose canonical target escapes all allowed roots is rejected with `403 FORBIDDEN`.
/// - Supports relative paths resolved against each allowed root in order, and canonicalized
///   absolute paths strictly within an allowed root.
pub fn confine_host_path(allowed_roots: &[PathBuf], raw: &str) -> Result<PathBuf, ApiV2Err> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ApiV2Err::bad_request(
            "invalid host path: path must be non-empty and contain no NUL bytes",
        ));
    }

    let raw_path = Path::new(trimmed);
    for comp in raw_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ApiV2Err::bad_request(
                "invalid host path: parent directory traversal ('..') is forbidden",
            ));
        }
    }

    let canon_roots: Vec<PathBuf> = allowed_roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Err(ApiV2Err::forbidden(
            "host path access denied: no confined workspace root is available",
        ));
    }

    if raw_path.is_absolute() {
        match std::fs::canonicalize(raw_path) {
            Ok(canon_target) => {
                if canon_roots.iter().any(|root| canon_target.starts_with(root)) {
                    return Ok(canon_target);
                }
                return Err(ApiV2Err::forbidden(
                    "host path is outside the allowed tenant/workspace boundary",
                ));
            }
            Err(_) => {
                if std::fs::symlink_metadata(raw_path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    return Err(ApiV2Err::forbidden(
                        "symlink path escaping or invalid within workspace boundary is forbidden",
                    ));
                }
                let lexically_within = allowed_roots
                    .iter()
                    .chain(canon_roots.iter())
                    .any(|root| raw_path.starts_with(root));
                if !lexically_within {
                    return Err(ApiV2Err::forbidden(
                        "host path is outside the allowed tenant/workspace boundary",
                    ));
                }
                return Err(ApiV2Err::not_found("referenced host path not found"));
            }
        }
    }

    for root in &canon_roots {
        let candidate = root.join(raw_path);
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                let canon_target = std::fs::canonicalize(&candidate).map_err(|_| {
                    if meta.file_type().is_symlink() {
                        ApiV2Err::forbidden(
                            "symlink path escaping or invalid within workspace boundary is forbidden",
                        )
                    } else {
                        ApiV2Err::not_found("referenced host path not found")
                    }
                })?;
                if !canon_target.starts_with(root) {
                    return Err(ApiV2Err::forbidden(
                        "symlink target escapes allowed tenant/workspace boundary",
                    ));
                }
                return Ok(canon_target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(ApiV2Err::forbidden(
                    "host path is inaccessible within workspace boundary",
                ));
            }
        }
    }

    Err(ApiV2Err::not_found(
        "referenced host path not found inside tenant/workspace directory",
    ))
}
