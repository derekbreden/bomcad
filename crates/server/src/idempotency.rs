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
use std::task::{Context, Poll};

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, HeaderName};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::sha256_hex;
use bomcad_erp_core::{EventStore, JournalEntry};
use bomcad_platform_db::{
    ActiveHttpIdempotency, DEFAULT_IN_FLIGHT_LEASE_SECS, HttpIdempotencyClaim,
    HttpIdempotencyCommittedRecord, HttpIdempotencyScope, TenantDb, enter_http_idempotency_scope,
};
use serde_json::json;
use uuid::Uuid;

use crate::envelope::{ApiCreated, ApiError, ApiOk};

struct WithIdempotencyScope<F: ?Sized> {
    inner: Pin<Box<F>>,
    active: ActiveHttpIdempotency,
}

impl<F: Future + ?Sized> Future for WithIdempotencyScope<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let _guard = enter_http_idempotency_scope(self.active.clone());
        self.inner.as_mut().poll(cx)
    }
}

fn tenant_slug_from_path(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/tenants/")?;
    let slug = rest.split('/').next()?;
    if slug.is_empty() { None } else { Some(slug) }
}

async fn recover_committed_response(
    db: &TenantDb,
    scope: &HttpIdempotencyScope,
    rec: HttpIdempotencyCommittedRecord,
) -> Response {
    let mut events = Vec::with_capacity(rec.event_ids.len());
    for eid in &rec.event_ids {
        if let Ok(Some(ev)) = db.get(*eid) {
            events.push(ev);
        }
    }

    let tenant = tenant_slug_from_path(&scope.path_query);
    let is_books_op = scope.path_query.contains("/books/op/");
    let response = if is_books_op {
        let domain_ev = events
            .iter()
            .find(|e| {
                matches!(
                    e.event_type.as_str(),
                    "books.invoice_recorded"
                        | "books.customer_deposit_recorded"
                        | "books.customer_deposit_recognized"
                        | "books.bill_recorded"
                        | "books.check_written"
                        | "books.depreciation_posted"
                        | "books.loan_registered"
                        | "books.fixed_asset_registered"
                )
            })
            .or_else(|| {
                events
                    .iter()
                    .find(|e| e.event_type.starts_with("books."))
            })
            .or_else(|| events.iter().find(|e| e.event_type != "journal.posted"))
            .or_else(|| events.first());
        let recovered_from_live = |ev: &bomcad_erp_core::EventEnvelope| -> Option<serde_json::Value> {
            let db_path = db.path()?;
            let ro_db = Arc::new(TenantDb::open_read_only(db_path).ok()?);
            let ws = bomcad_books::BooksWorkspace::open_read_only(ro_db, ev.company.clone()).ok()?;
            match ev.event_type.as_str() {
                "books.invoice_recorded" => {
                    let inv_id = ev.payload.get("invoice_id").and_then(|v| v.as_str())?;
                    let report =
                        bomcad_books::list_customer_invoices(&ws, chrono::NaiveDate::MAX).ok()?;
                    let inv = report.invoices.into_iter().find(|i| i.invoice_id == inv_id)?;
                    serde_json::to_value(inv).ok()
                }
                "books.customer_deposit_recorded" | "books.customer_deposit_recognized" => {
                    let dep_id = ev.payload.get("deposit_id").and_then(|v| v.as_str())?;
                    let deps = bomcad_books::list_customer_deposits(&ws).ok()?;
                    let dep = deps.into_iter().find(|d| d.deposit_id == dep_id)?;
                    serde_json::to_value(dep).ok()
                }
                "books.bill_recorded" => {
                    let bill_id = ev.payload.get("internal_bill_id").and_then(|v| v.as_str())?;
                    let report =
                        bomcad_books::list_vendor_bills(&ws, chrono::NaiveDate::MAX).ok()?;
                    let bill = report
                        .bills
                        .into_iter()
                        .find(|b| b.internal_bill_id == bill_id)?;
                    serde_json::to_value(bill).ok()
                }
                _ => None,
            }
        };
        let payload = if let Some(ev) = domain_ev {
            if let Some(live) = recovered_from_live(ev) {
                live
            } else if ev.event_type == "books.customer_deposit_recorded" {
                let mut obj = ev.payload.clone();
                if let Some(map) = obj.as_object_mut() {
                    let orig = map
                        .get("original_amount")
                        .cloned()
                        .unwrap_or_else(|| json!("0"));
                    map.entry("recognized_amount").or_insert_with(|| json!("0"));
                    map.entry("remaining_amount").or_insert(orig);
                    map.entry("status").or_insert_with(|| json!("open"));
                    map.entry("recognitions").or_insert_with(|| json!([]));
                }
                obj
            } else if ev.event_type == "journal.posted"
                && let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload.clone())
            {
                json!({
                    "entry": entry,
                    "event_id": ev.id,
                    "recovered": true,
                })
            } else {
                ev.payload.clone()
            }
        } else {
            json!({
                "recovered": true,
                "aggregate_type": rec.aggregate_type,
                "aggregate_id": rec.aggregate_id,
                "event_ids": rec.event_ids,
            })
        };
        let ok = ApiOk::ok(payload);
        let ok = match tenant {
            Some(slug) => ok.with_tenant(slug),
            None => ok,
        };
        ok.into_response()
    } else if rec.aggregate_type.as_deref() == Some("wo")
        && let Some(wo_id_str) = rec.aggregate_id.as_deref()
        && let Some(company) = events.first().map(|e| e.company.clone())
        && let Ok(ops) =
            bomcad_ops::service::hydration::hydrate_ops_engine(db, &company, "idempotency-recovery")
        && let Some(order) = ops.work_order(&bomcad_ops::WorkOrderId::new(wo_id_str))
    {
        let master_rec = db
            .with_reader(|conn| {
                bomcad_master::MasterStore::get::<bomcad_master::WorkOrderRecord>(conn, wo_id_str)
            })
            .ok()
            .flatten()
            .map(|r| r.data);
        let journal_entries: Vec<JournalEntry> = events
            .iter()
            .filter(|e| e.event_type == "journal.posted")
            .filter_map(|e| serde_json::from_value::<JournalEntry>(e.payload.clone()).ok())
            .collect();
        let payload = json!({
            "work_order": order,
            "record": master_rec,
            "journal_entries": journal_entries,
            "event_ids": rec.event_ids,
        });
        let is_create = events.iter().any(|e| e.event_type == "wo.created");
        if is_create && scope.method == "POST" {
            let created = ApiCreated::new(payload);
            let created = match tenant {
                Some(slug) => created.with_tenant(slug),
                None => created,
            };
            created.into_response()
        } else {
            let ok = ApiOk::ok(payload);
            let ok = match tenant {
                Some(slug) => ok.with_tenant(slug),
                None => ok,
            };
            ok.into_response()
        }
    } else if rec.aggregate_type.as_deref() == Some("journal")
        && let Some(ev) = events.iter().find(|e| e.event_type == "journal.posted")
        && let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload.clone())
    {
        let payload = json!({
            "entry": entry,
            "event_id": ev.id,
        });
        let created = ApiCreated::new(payload);
        let created = match tenant {
            Some(slug) => created.with_tenant(slug),
            None => created,
        };
        created.into_response()
    } else {
        let payload = json!({
            "recovered": true,
            "aggregate_type": rec.aggregate_type,
            "aggregate_id": rec.aggregate_id,
            "event_ids": rec.event_ids,
            "events": events,
        });
        if scope.method == "POST" {
            let created = ApiCreated::new(payload);
            let created = match tenant {
                Some(slug) => created.with_tenant(slug),
                None => created,
            };
            created.into_response()
        } else {
            let ok = ApiOk::ok(payload);
            let ok = match tenant {
                Some(slug) => ok.with_tenant(slug),
                None => ok,
            };
            ok.into_response()
        }
    };

    let (mut parts, body) = response.into_parts();
    let bytes = to_bytes(body, MAX_BUFFERED_BODY_BYTES)
        .await
        .unwrap_or_default();
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let _ = db.finish_http_idempotency(
        scope,
        None,
        parts.status.as_u16(),
        content_type.as_deref(),
        &bytes,
    );
    parts.headers.insert(
        HEADER_IDEMPOTENCY_REPLAYED,
        HeaderValue::from_static("true"),
    );
    Response::from_parts(parts, Body::from(bytes))
}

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
    attempt_id: String,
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
            let _ = self.db.abort_http_idempotency(&self.scope, &self.attempt_id);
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

    let attempt_id = Uuid::now_v7().to_string();
    match db.begin_http_idempotency_attempt(
        &scope,
        &request_sha256,
        &attempt_id,
        DEFAULT_IN_FLIGHT_LEASE_SECS,
    ) {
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
        Ok(HttpIdempotencyClaim::CommittedRecovery(rec)) => {
            return recover_committed_response(&db, &scope, rec).await;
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
        attempt_id: attempt_id.clone(),
        active: true,
    };

    let rebuilt_req = Request::from_parts(parts, Body::from(req_bytes));
    let response = WithIdempotencyScope {
        inner: invoke(rebuilt_req),
        active: ActiveHttpIdempotency {
            scope: scope.clone(),
            attempt_id: attempt_id.clone(),
        },
    }
    .await;
    let status = response.status();
    if status.is_server_error() {
        let _ = db.abort_http_idempotency(&scope, &attempt_id);
        guard.defuse();
        return response;
    }

    let (mut resp_parts, resp_body) = response.into_parts();
    let resp_bytes = match to_bytes(resp_body, MAX_BUFFERED_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            let _ = db.abort_http_idempotency(&scope, &attempt_id);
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
        Some(&attempt_id),
        status.as_u16(),
        content_type.as_deref(),
        &resp_bytes,
    ) {
        let _ = db.abort_http_idempotency(&scope, &attempt_id);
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
