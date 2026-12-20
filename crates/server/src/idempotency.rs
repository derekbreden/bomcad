//! HTTP `Idempotency-Key` enforcement for mutating tenant routes.
//!
//! Runs immediately after caller authorization inside [`crate::router::RouteTable::route`]:
//! - Identical replays return the persisted response with `Idempotency-Replayed: true`.
//! - Reusing a key with a different request payload returns `409 Conflict`.
//! - Concurrent identical retries while the first execution is in flight return `409 Conflict`.
//! - Server errors (`>= 500`) or cancelled futures release the slot so retries succeed cleanly.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, HeaderName};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::sha256_hex;
use bomcad_platform_db::{HttpIdempotencyClaim, HttpIdempotencyScope, TenantDb};

use crate::envelope::ApiError;

pub const HEADER_IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
pub const HEADER_IDEMPOTENCY_REPLAYED: HeaderName = HeaderName::from_static("idempotency-replayed");
const MAX_IDEMPOTENCY_KEY_LEN: usize = 256;
const MAX_BUFFERED_BODY_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn is_mutating_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

pub(crate) fn extract_idempotency_key(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(raw) = headers.get(&HEADER_IDEMPOTENCY_KEY) else {
        return Ok(None);
    };
    let s = raw
        .to_str()
        .map_err(|_| {
            ApiError::custom(
                StatusCode::BAD_REQUEST,
                "INVALID_IDEMPOTENCY_KEY",
                "Idempotency-Key header must be printable ASCII",
                None,
            )
        })?
        .trim();
    if s.is_empty()
        || s.len() > MAX_IDEMPOTENCY_KEY_LEN
        || !s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
    {
        return Err(ApiError::custom(
            StatusCode::BAD_REQUEST,
            "INVALID_IDEMPOTENCY_KEY",
            "Idempotency-Key header must be 1..=256 printable ASCII characters",
            None,
        ));
    }
    Ok(Some(s.to_string()))
}

struct InFlightGuard {
    db: Arc<TenantDb>,
    scope: HttpIdempotencyScope,
    active: bool,
}

impl InFlightGuard {
    fn defuse(&mut self) {
        self.active = false;
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = self.db.abort_http_idempotency(&self.scope);
        }
    }
}

pub(crate) async fn run_idempotent<F>(
    db: Arc<TenantDb>,
    actor_id: String,
    key: String,
    req: Request<Body>,
    invoke: F,
) -> Response
where
    F: FnOnce(Request<Body>) -> Pin<Box<dyn Future<Output = Response> + Send>>,
{
    let (parts, body) = req.into_parts();
    let req_bytes = match to_bytes(body, MAX_BUFFERED_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError::custom(
                StatusCode::BAD_REQUEST,
                "REQUEST_BODY_TOO_LARGE",
                "request body exceeds idempotency buffer limit",
                None,
            )
            .into_response();
        }
    };
    let request_sha256 = sha256_hex(&BASE64.encode(&req_bytes));
    let path_query = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| parts.uri.path().to_string());
    let scope = HttpIdempotencyScope {
        actor_id,
        method: parts.method.as_str().to_string(),
        path_query,
        key,
    };

    match db.begin_http_idempotency(&scope, &request_sha256) {
        Ok(HttpIdempotencyClaim::Replay(cached)) => {
            let status = StatusCode::from_u16(cached.status).unwrap_or(StatusCode::OK);
            let mut resp = Response::builder().status(status);
            if let Some(ct) = cached.content_type
                && let Ok(val) = HeaderValue::from_str(&ct)
            {
                resp = resp.header(CONTENT_TYPE, val);
            }
            resp = resp.header(HEADER_IDEMPOTENCY_REPLAYED, HeaderValue::from_static("true"));
            return resp
                .body(Body::from(cached.body))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
        Ok(HttpIdempotencyClaim::PayloadMismatch) => {
            return ApiError::conflict(
                "IDEMPOTENCY_PAYLOAD_MISMATCH",
                "Idempotency-Key was already used with a different request payload",
            )
            .into_response();
        }
        Ok(HttpIdempotencyClaim::InFlight) => {
            return ApiError::conflict(
                "IDEMPOTENCY_KEY_IN_FLIGHT",
                "a request with this Idempotency-Key is already in progress",
            )
            .into_response();
        }
        Ok(HttpIdempotencyClaim::Acquired) => {}
        Err(err) => return ApiError::from(err).into_response(),
    }

    let mut guard = InFlightGuard {
        db: Arc::clone(&db),
        scope: scope.clone(),
        active: true,
    };

    let rebuilt_req = Request::from_parts(parts, Body::from(req_bytes));
    let response = invoke(rebuilt_req).await;
    let status = response.status();
    if status.is_server_error() {
        let _ = db.abort_http_idempotency(&scope);
        guard.defuse();
        return response;
    }

    let (mut resp_parts, resp_body) = response.into_parts();
    let resp_bytes = match to_bytes(resp_body, MAX_BUFFERED_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            let _ = db.abort_http_idempotency(&scope);
            guard.defuse();
            return ApiError::internal("failed to buffer idempotent response").into_response();
        }
    };
    let content_type = resp_parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);

    if let Err(err) = db.finish_http_idempotency(
        &scope,
        status.as_u16(),
        content_type.as_deref(),
        &resp_bytes,
    ) {
        let _ = db.abort_http_idempotency(&scope);
        guard.defuse();
        return ApiError::from(err).into_response();
    }
    guard.defuse();
    resp_parts.headers.insert(
        HEADER_IDEMPOTENCY_REPLAYED,
        HeaderValue::from_static("false"),
    );
    Response::from_parts(resp_parts, Body::from(resp_bytes))
}
