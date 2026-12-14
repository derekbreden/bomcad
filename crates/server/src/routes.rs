use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bomcad_auth::CorsPolicy;
use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, Currency, ErpError, ErpOrigin, EventEnvelope, EventFilter,
    FiscalPeriod, JournalEntry, PartId, Permission, PlantId, accounts,
};
use bomcad_eto::earned_value;
use bomcad_field::{preview_spare_from_3d_pick, resolve_spare_from_3d_pick_with_fx};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{
    InventoryReconciliation, PartStockSummary, StockBucket, StockEventPayload, StockLedger,
    StockPosition, ValuationMethod,
};
use bomcad_mrp::{run_mrp, schedule_finite_capacity};
use chrono::{NaiveDate, Utc};
use futures_util::stream::{self, Stream};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tower_http::services::{ServeDir, ServeFile};

use crate::odata_rbac::odata_rbac_middleware;
use crate::ops_api::{
    AtpRequest, WhatIfRequest, build_scoped_aps_config, compute_overview_for_actor,
    filter_sap_audit_value_for_actor, list_configurator_families, run_cpq_configure,
    run_hsm_reconciliation, run_multi_plant_atp_for_actor, run_what_if_for_actor,
    safe_join_under, scope_mrp_input_for_actor, validate_compliance_bytes_with_hint,
};
use crate::phase2_routes::attach_phase2_routes;
use crate::phase3_routes::{attach_phase3_routes, live_purchase_orders_for_actor};
use crate::rbac::{
    authorize, authorize_any_company, extract_actor_for_state, is_agent_or_auditor_only,
    write_permission_for_aggregate,
};
use crate::state::{AppState, CpqCacheDirStatus, verify_confined_real_dir};
use crate::workspace::{detect_hsm_root, normalize_compliance_rel};

mod embedded_web_dist {
    include!(concat!(env!("OUT_DIR"), "/embedded_web_dist.rs"));
}

/// Standard API envelope: `{ "ok": true, "data": ... }` or `{ "ok": false, "error": "..." }`.
pub type ApiResult = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

pub(crate) fn ok_json<T: Serialize>(data: T) -> ApiResult {
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "data": data,
        })),
    ))
}

pub(crate) fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({
            "ok": false,
            "error": msg.into(),
        })),
    )
}

fn map_erp_err(err: ErpError) -> (StatusCode, Json<Value>) {
    let status = match &err {
        ErpError::Unauthorized { .. } => StatusCode::FORBIDDEN,
        ErpError::NotFound(_) => StatusCode::NOT_FOUND,
        ErpError::ConcurrencyConflict { .. } => StatusCode::CONFLICT,
        ErpError::Validation(_)
        | ErpError::InvalidCurrency(_)
        | ErpError::CurrencyMismatch { .. }
        | ErpError::DimensionMismatch { .. }
        | ErpError::UnknownUnit(_)
        | ErpError::UnbalancedJournal { .. }
        | ErpError::ClosedPeriod { .. }
        | ErpError::MissingFxRate { .. } => StatusCode::BAD_REQUEST,
        ErpError::Io(_) | ErpError::Serialization(_) | ErpError::Storage(_) | ErpError::Sqlite(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    err_json(status, err.to_string())
}

fn map_rbac_err((status, msg): (StatusCode, String)) -> (StatusCode, Json<Value>) {
    err_json(status, msg)
}

fn ensure_company_wide_plant_scope(
    state: &AppState,
    actor: &Actor,
    company: &CompanyCode,
    action_label: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    if !state.has_company_wide_plant_scope(actor, company) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            format!(
                "unauthorized: plant-restricted actor '{}' does not hold full company-wide plant scope for '{}' to {action_label}",
                actor.id, company
            ),
        ));
    }
    Ok(())
}

fn parse_opt_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, (StatusCode, Json<Value>)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| err_json(StatusCode::BAD_REQUEST, format!("invalid {field} date '{s}'; expected YYYY-MM-DD"))),
    }
}

/// Builds the complete Horizon 4 BOMCAD ERP HTTP + SSE Axum [`Router`].
pub fn build_router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/api/health", get(api_health))
        .route("/api/overview", get(api_overview))
        .route("/api/stream", get(api_stream))
        .route("/api/events", get(api_events).post(api_post_event))
        .route("/api/ledger/stock", get(api_ledger_stock))
        .route("/api/finance/trial-balance", get(api_finance_trial_balance))
        .route("/api/finance/statements", get(api_finance_statements))
        .route("/api/finance/consolidation", get(api_finance_consolidation))
        .route("/api/mrp/md04", get(api_mrp_md04))
        .route("/api/mrp/what-if", post(api_mrp_what_if))
        .route("/api/ops/work-orders", get(api_ops_work_orders))
        .route("/api/procure/orders", get(api_procure_orders))
        .route("/api/procure/homesodamachine", get(api_procure_hsm))
        .route("/api/configurator/families", get(api_configurator_families))
        .route("/api/configurator/configure", post(api_configurator_configure))
        .route("/api/ecm/ecos", get(api_ecm_ecos))
        .route("/api/eto/projects", get(api_eto_projects))
        .route("/api/sales/orders", get(api_sales_orders))
        .route("/api/sales/atp", post(api_sales_atp))
        .route("/api/field/assets", get(api_field_assets))
        .route("/api/field/pick-spare", post(api_field_pick_spare))
        .route("/api/sap/audit", get(api_sap_audit))
        .route("/api/compliance/artifacts", get(api_compliance_artifacts))
        .route("/api/compliance/artifact/{id}/xml", get(api_compliance_artifact_xml))
        .route("/api/compliance/validate", post(api_compliance_validate))
        .route("/api/migrate/graduate", post(api_migrate_graduate))
        .route("/cad/{file}", get(serve_cad_file))
        .route("/step/{file}", get(serve_step_asset));

    router = attach_phase2_routes(router);
    router = attach_phase3_routes(router);
    router = crate::books_routes::attach_books_routes(router);
    router = crate::engineering::attach(router);

    let odata = bomcad_wire::odata_router(state.inner.odata_dataset.clone()).layer(
        middleware::from_fn_with_state(state.clone(), odata_rbac_middleware),
    );
    let serve_assets = state.inner.serve_assets;
    let web_viewer_dir = state.inner.web_viewer_dir.clone();
    let web_erp_dir = state.inner.web_erp_dir.clone();
    let use_embedded_spa =
        serve_assets && web_erp_dir.is_none() && embedded_web_dist::has_embedded();

    if web_erp_dir.is_none() && !use_embedded_spa {
        router = router.route("/", get(fallback_status_page));
    } else {
        router = router
            .route("/erp", get(|| async { Redirect::temporary("/") }))
            .route("/erp/", get(|| async { Redirect::temporary("/") }));
    }

    let v2_state = state.inner.v2.clone();
    let mut app = router.with_state(state).merge(odata);

    if let Some(viewer_dir) = web_viewer_dir {
        app = app.nest_service("/viewer", ServeDir::new(viewer_dir));
    }

    if let Some(erp_dir) = web_erp_dir {
        let index_path = erp_dir.join("index.html");
        if index_path.is_file() {
            app = app
                .fallback_service(ServeDir::new(erp_dir).fallback(ServeFile::new(index_path)));
        } else {
            app = app.fallback_service(ServeDir::new(erp_dir));
        }
    } else if use_embedded_spa {
        app = app.fallback(serve_embedded_web_asset);
    }

    // Enforce strict exact-origin CORS matching `bomcad_auth::CorsPolicy` across ALL routes
    // (loopback origins, Tauri webview origins, and `BOMCAD_CORS_ORIGINS` — NEVER wildcard `*`).
    let cors_policy = std::sync::Arc::new(v2_state.cors.clone());
    let legacy_app = app.layer(middleware::from_fn_with_state(
        cors_policy,
        strict_cors_middleware,
    ));
    legacy_app.nest("/api/v2", crate::v2::v2_nested_router(v2_state))
}

const STRICT_CORS_METHODS: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
const STRICT_CORS_HEADERS: &str = "Authorization, Content-Type, X-Request-Id, Idempotency-Key, X-Bomcad-Role, X-Bomcad-Actor, X-Bomcad-Companies, X-Bomcad-Plants";

fn is_explicit_loopback_http_origin(origin: &str) -> bool {
    let Some(authority) = origin.strip_prefix("http://") else {
        return false;
    };
    if authority == "127.0.0.1" || authority == "localhost" {
        return true;
    }
    let Some((host, port_str)) = authority.rsplit_once(':') else {
        return false;
    };
    if host != "127.0.0.1" && host != "localhost" {
        return false;
    }
    if let Ok(port) = port_str.parse::<u16>() {
        port > 0 && port.to_string() == port_str
    } else {
        false
    }
}

fn is_strict_origin_allowed(policy: &CorsPolicy, origin: &str) -> bool {
    let Ok(canonical) = CorsPolicy::validate_origin(origin) else {
        return false;
    };
    if canonical != origin {
        return false;
    }
    policy.is_origin_allowed(origin) || is_explicit_loopback_http_origin(origin)
}

fn ensure_vary_origin_header(headers: &mut HeaderMap) {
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

async fn strict_cors_middleware(
    State(policy): State<std::sync::Arc<CorsPolicy>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let origin_raw = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let allowed_origin_header: Option<HeaderValue> = origin_raw.as_deref().and_then(|origin| {
        if is_strict_origin_allowed(&policy, origin) {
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
            if policy.allow_credentials() {
                headers.insert(
                    header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                    HeaderValue::from_static("true"),
                );
            }
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static(STRICT_CORS_METHODS),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(STRICT_CORS_HEADERS),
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
            let mut resp = err_json(StatusCode::FORBIDDEN, "origin not allowed").into_response();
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
    ensure_vary_origin_header(headers);

    if let Some(origin_val) = allowed_origin_header {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin_val);
        if policy.allow_credentials() {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            );
        }
    }

    resp
}

async fn fallback_status_page(State(state): State<AppState>) -> Html<String> {
    Html(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>BOMCAD ERP Server</title></head>\
         <body style=\"font-family:system-ui;padding:2rem\"><h1>BOMCAD Horizon 4 ERP Server</h1>\
         <p>Workspace: <code>{}</code> (mode: <code>{}</code>)</p>\
         <p>API ready at <a href=\"/api/health\">/api/health</a> and <a href=\"/api/overview\">/api/overview</a>.</p>\
         </body></html>",
        state.inner.workspace.display(),
        state.mode().as_str()
    ))
}

async fn serve_embedded_web_asset(method: Method, uri: axum::http::Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path == "api" || raw_path.starts_with("api/") {
        return err_json(StatusCode::NOT_FOUND, "endpoint not found").into_response();
    }
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let build_asset_resp = |bytes: &'static [u8], mime: &'static str, immutable: bool| {
        let mut resp = (StatusCode::OK, bytes).into_response();
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if immutable {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            }),
        );
        resp
    };

    if let Some((bytes, mime)) = embedded_web_dist::lookup(raw_path) {
        return build_asset_resp(bytes, mime, raw_path.starts_with("assets/"));
    }

    let last_segment = raw_path.rsplit('/').next().unwrap_or("");
    let looks_like_static_file = last_segment.contains('.')
        && !last_segment.ends_with(".html")
        && !last_segment.ends_with(".htm");
    if looks_like_static_file {
        return StatusCode::NOT_FOUND.into_response();
    }

    if let Some((bytes, mime)) = embedded_web_dist::lookup("index.html") {
        return build_asset_resp(bytes, mime, false);
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Serves standalone replaceable STEP runtime files (`/step/occt-import-js.js`,
/// `/step/occt-import-js.wasm`, license notices, etc.) dynamically from disk (NEVER embedded).
async fn serve_step_asset(
    State(state): State<AppState>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file.contains("..")
        || file.contains('\0')
    {
        return err_json(StatusCode::BAD_REQUEST, "invalid STEP asset filename").into_response();
    }

    let lower = file.to_ascii_lowercase();
    let mime = if lower.ends_with(".wasm") {
        "application/wasm"
    } else if lower.ends_with(".js") || lower.ends_with(".cjs") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        return err_json(StatusCode::NOT_FOUND, "STEP asset not found").into_response();
    };

    let mut extra_roots: Vec<&Path> = Vec::new();
    if let Some(ref erp_dir) = state.inner.web_erp_dir {
        extra_roots.push(erp_dir.as_path());
    }
    extra_roots.push(state.inner.workspace.as_path());

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Some(web_step) = bomcad_io::discover_step_web_dir(&extra_roots) {
        search_dirs.push(web_step);
    }
    if let Some(assets) = bomcad_io::discover_step_assets() {
        let occt_dir = assets.occt_dir().to_path_buf();
        if !search_dirs.contains(&occt_dir) {
            search_dirs.push(occt_dir);
        }
        let scripts_dir = assets.scripts_dir().to_path_buf();
        if !search_dirs.contains(&scripts_dir) {
            search_dirs.push(scripts_dir);
        }
    }

    for dir in &search_dirs {
        if let Some(path) = safe_join_under(dir, &file)
            && path.is_file()
            && let Ok(bytes) = fs::read(&path)
        {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=3600"),
            );
            return resp;
        }
    }

    err_json(StatusCode::NOT_FOUND, "STEP runtime asset not found").into_response()
}

// ============================================================================
// Static CAD `.mesh` hosting (`/cad/{file}`)
// ============================================================================

async fn serve_cad_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(file): AxumPath<String>,
) -> Response {
    let actor = match extract_actor_for_state(&headers, &state) {
        Ok(a) => a,
        Err((st, msg)) => return (st, Json(json!({ "ok": false, "error": msg }))).into_response(),
    };
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    if let Err((st, msg)) = authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
    {
        return (st, Json(json!({ "ok": false, "error": msg }))).into_response();
    }

    // Strictly allow single path segments only to prevent directory traversal.
    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file.contains("..")
        || file.contains('\0')
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "invalid CAD filename" })),
        )
            .into_response();
    }

    // Strict CAD file extension allowlist — never serve arbitrary workspace files (e.g. server.sqlite).
    let lower = file.to_ascii_lowercase();
    let mime = if lower.ends_with(".mesh") {
        "application/octet-stream"
    } else if lower.ends_with(".glb") {
        "model/gltf-binary"
    } else if lower.ends_with(".gltf") {
        "model/gltf+json"
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "unsupported CAD file extension; only .mesh, .glb, and .gltf are allowed"
            })),
        )
            .into_response();
    };

    // Confined strictly to verified `cpq_cache_dir` (rejecting symlinked `.bomcad` or
    // `.bomcad/cpq-cache`) and non-symlinked `<workspace>/cad/` (never `<workspace>/` root),
    // verifying both directory non-symlink + workspace containment and per-file canonicalized
    // symlink containment via `safe_join_under`.
    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    let cad_dir = canon_ws.join("cad");
    let mut candidate_bases = Vec::with_capacity(2);
    let mut rejected_symlink = false;

    match state.verify_cpq_cache_dir() {
        CpqCacheDirStatus::Valid(dir) => candidate_bases.push(dir),
        CpqCacheDirStatus::SymlinkRejected => rejected_symlink = true,
        CpqCacheDirStatus::Missing => {}
    }

    if let Some(canon_cad) = verify_confined_real_dir(&cad_dir, &canon_ws) {
        candidate_bases.push(canon_cad);
    } else if fs::symlink_metadata(&cad_dir).is_ok() {
        rejected_symlink = true;
    }

    for base in &candidate_bases {
        let raw_candidate = base.join(&file);
        match safe_join_under(base, &file) {
            Some(path) if path.is_file() => match fs::read(&path) {
                Ok(bytes) => {
                    let mut resp = (StatusCode::OK, bytes).into_response();
                    resp.headers_mut()
                        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
                    resp.headers_mut().insert(
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("no-cache"),
                    );
                    return resp;
                }
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "ok": false, "error": format!("failed reading CAD file: {e}") })),
                    )
                        .into_response();
                }
            },
            None if fs::symlink_metadata(&raw_candidate).is_ok() => {
                rejected_symlink = true;
            }
            _ => {}
        }
    }

    if rejected_symlink {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "CAD file symlink escapes allowed directory" })),
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": format!("CAD file '{file}' not found") })),
    )
        .into_response()
}

// ============================================================================
// Health, Overview, SSE Stream, and Events
// ============================================================================

async fn api_health(State(state): State<AppState>) -> ApiResult {
    let store = state.store();
    let events = store.query(&EventFilter::default()).map_err(map_erp_err)?;
    let companies: Vec<String> = state
        .inner
        .snapshot
        .known_companies(&*store)
        .into_iter()
        .map(|c| c.0)
        .collect();

    ok_json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "workspace": state.inner.workspace.display().to_string(),
        "workspace_name": state.inner.snapshot.workspace_name,
        "mode": state.mode().as_str(),
        "event_count": events.len(),
        "latest_seq": store.latest_seq().unwrap_or(0),
        "companies": companies,
        "web_erp_available": state.inner.web_erp_dir.is_some()
            || (state.inner.serve_assets && embedded_web_dist::has_embedded()),
        "web_viewer_available": state.inner.web_viewer_dir.is_some()
            || (state.inner.serve_assets && embedded_web_dist::lookup("viewer/viewer.js").is_some()),
    }))
}

async fn api_overview(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let overview = compute_overview_for_actor(&state, &actor).map_err(map_erp_err)?;
    ok_json(overview)
}

async fn api_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let rx = state.inner.sse_tx.subscribe();
    let latest_seq = store.latest_seq().unwrap_or(0);
    let init = Event::default().event("connected").data(
        json!({
            "workspace": state.inner.snapshot.workspace_name,
            "mode": state.mode().as_str(),
            "latest_seq": latest_seq,
        })
        .to_string(),
    );

    let initial_stream = stream::once(async move { Ok::<Event, Infallible>(init) });
    let state_for_stream = state.clone();
    let live_stream =
        stream::unfold((rx, actor, state_for_stream), |(mut rx, actor, state)| async move {
            loop {
                match rx.recv().await {
                    Ok(envelope) => {
                        if !actor.can_access_scope(&envelope.company, envelope.plant.as_ref()) {
                            continue;
                        }
                        if envelope.plant.is_none()
                            && !actor.allowed_plants.is_empty()
                            && !state.has_company_wide_plant_scope(&actor, &envelope.company)
                        {
                            continue;
                        }
                        let data = serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".into());
                        let ev = Event::default()
                            .event("erp_event")
                            .id(envelope.id.to_string())
                            .data(data);
                        return Some((Ok::<Event, Infallible>(ev), (rx, actor, state)));
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                }
            }
        });

    let combined = futures_util::StreamExt::chain(initial_stream, live_stream);
    Ok(Sse::new(combined).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    company: Option<String>,
    plant: Option<String>,
    aggregate_type: Option<String>,
    aggregate_id: Option<String>,
    event_type: Option<String>,
    since_seq: Option<u64>,
    limit: Option<usize>,
}

async fn api_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    let company = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let plant = q
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    match (&company, &plant) {
        (Some(co), Some(pl)) => {
            authorize(&actor, Permission::ReadAll, co, Some(pl)).map_err(map_rbac_err)?;
            if let Some(owner_co) = state.company_for_plant(pl) {
                authorize(&actor, Permission::ReadAll, &owner_co, Some(pl))
                    .map_err(map_rbac_err)?;
            }
        }
        (Some(co), None) => {
            authorize(&actor, Permission::ReadAll, co, None).map_err(map_rbac_err)?;
        }
        (None, Some(pl)) => {
            let owner_co = state
                .company_for_plant(pl)
                .unwrap_or_else(|| default_co.clone());
            authorize(&actor, Permission::ReadAll, &owner_co, Some(pl)).map_err(map_rbac_err)?;
        }
        (None, None) => {
            authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
                .map_err(map_rbac_err)?;
        }
    }

    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    let effective_limit = q.limit.or(Some(500));

    let filter = EventFilter {
        company,
        plant,
        aggregate_type: q
            .aggregate_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        aggregate_id: q
            .aggregate_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        event_type: q
            .event_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        since_seq: q.since_seq,
        from_time: None,
        to_time: None,
        limit: if is_scoped { None } else { effective_limit },
    };
    let mut events = store.query(&filter).map_err(map_erp_err)?;
    if is_scoped {
        let mut company_wide_cache: BTreeMap<CompanyCode, bool> = BTreeMap::new();
        events.retain(|ev| {
            if !actor.can_access_scope(&ev.company, ev.plant.as_ref()) {
                return false;
            }
            if ev.plant.is_none() && !actor.allowed_plants.is_empty() {
                return *company_wide_cache
                    .entry(ev.company.clone())
                    .or_insert_with(|| state.has_company_wide_plant_scope(&actor, &ev.company));
            }
            true
        });
        if let Some(lim) = effective_limit {
            events.truncate(lim);
        }
    }
    let total_seq = store.latest_seq().unwrap_or(0);
    ok_json(json!({
        "count": events.len(),
        "latest_seq": total_seq,
        "events": events,
    }))
}

#[derive(Debug, Deserialize)]
struct PostEventRequest {
    company: String,
    #[serde(default)]
    plant: Option<String>,
    aggregate_type: String,
    aggregate_id: String,
    event_type: String,
    payload: Value,
    #[serde(default)]
    correlation_id: Option<String>,
    #[serde(default)]
    git_commit: Option<String>,
}

fn is_plant_scoped_aggregate(agg: &str) -> bool {
    matches!(
        agg,
        "stock"
            | "wo"
            | "po"
            | "eco"
            | "routing"
            | "wms"
            | "mes"
            | "pm"
            | "qm"
            | "field"
            | "sales_order"
    )
}

async fn api_post_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PostEventRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let company = CompanyCode::new(req.company);
    let plant = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    let agg_lower = req.aggregate_type.trim().to_ascii_lowercase();
    let event_lower = req.event_type.trim().to_ascii_lowercase();

    // Never allow forging copilot approval/execution events via raw `/api/events`.
    if agg_lower == "copilot_proposal" || event_lower.starts_with("copilot.") {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "copilot proposal lifecycle events must be submitted via /api/copilots/proposals/{id}/approve|reject|execute",
        ));
    }

    // Disallow raw injection of copilot-executed or service-owned protected domain events
    // (including PO, AP/AR subledger, MES, WMS, PM, QM/NCR/CAPA, Field, Sales Order, WO,
    // Routing, ECO, WBS, Vendor/PIR, RFQ, Invoice, master catalog upserts, and SAP events —
    // all mutations must flow through their dedicated canonical domain workflows and HTTP
    // endpoints so RBAC, OCC, GL/stock atomicity, and cross-tenant invariants hold).
    let blocked_namespace = |ns: &str| {
        matches!(
            ns,
            "sap"
                | "ap"
                | "ar"
                | "po"
                | "mes"
                | "wms"
                | "pm"
                | "qm"
                | "ncr"
                | "capa"
                | "field"
                | "sales_order"
                | "so"
                | "wo"
                | "routing"
                | "eco"
                | "wbs"
                | "vendor"
                | "pir"
                | "rfq"
                | "invoice"
        )
    };
    let ev_ns = event_lower.split_once('.').map(|(prefix, _)| prefix);
    if blocked_namespace(&agg_lower)
        || ev_ns.is_some_and(blocked_namespace)
        || matches!(
            event_lower.as_str(),
            "bom.substitute_swapped"
                | "sto.created"
                | "master.customer_upserted"
                | "master.price_list_upserted"
        )
    {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            format!(
                "protected domain event '{}' (aggregate '{}') cannot be injected directly via /api/events; execute through the authorized domain workflow or dedicated endpoint",
                req.event_type, req.aggregate_type
            ),
        ));
    }

    // Fail-closed authorization for BOTH `aggregate_type` AND `event_type` namespace prefix
    // (unknown or missing prefixes default to `Permission::Admin`) so callers cannot smuggle
    // privileged domain events under lower-privilege aggregate namespaces.
    let ev_prefix = event_lower
        .split_once('.')
        .filter(|(prefix, action)| !prefix.is_empty() && !action.is_empty())
        .map(|(prefix, _)| prefix);
    let agg_perm = write_permission_for_aggregate(&agg_lower);
    let ev_perm = ev_prefix
        .map(write_permission_for_aggregate)
        .unwrap_or(Permission::Admin);
    authorize(&actor, agg_perm, &company, plant.as_ref()).map_err(map_rbac_err)?;
    authorize(&actor, ev_perm, &company, plant.as_ref()).map_err(map_rbac_err)?;

    // Verify plant ownership against company to prevent cross-company plant spoofing.
    if let Some(ref pl) = plant
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        authorize(&actor, agg_perm, &owner_co, Some(pl)).map_err(map_rbac_err)?;
        authorize(&actor, ev_perm, &owner_co, Some(pl)).map_err(map_rbac_err)?;
        if owner_co != company {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!("plant '{}' belongs to company '{}', not '{}'", pl, owner_co, company),
            ));
        }
    }

    // Enforce explicit plant scope for plant-scoped actors on ALL plant-scoped aggregates,
    // and prevent plant-restricted actors from executing company-wide financial/period-close
    // mutations (`journal.*`, `period.*`, or `plant: None` company-wide events) unless they
    // hold scope covering every known plant of the target company.
    if !actor.allowed_plants.is_empty()
        && (plant.is_none()
            || agg_lower == "journal"
            || agg_lower == "period"
            || event_lower.starts_with("journal.")
            || event_lower.starts_with("period."))
    {
        if plant.is_none()
            && (is_plant_scoped_aggregate(&agg_lower)
                || ev_prefix.is_some_and(is_plant_scoped_aggregate))
        {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: plant-scoped actor '{}' must specify an authorized plant on '{}' events",
                    actor.id, req.aggregate_type
                ),
            ));
        }
        let company_plants = state.known_plants_for_company(&company);
        let covers_all_company_plants = !company_plants.is_empty()
            && company_plants
                .iter()
                .all(|p| actor.allowed_plants.iter().any(|ap| ap == p));
        if !covers_all_company_plants {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: plant-restricted actor '{}' does not hold full company-wide plant scope for '{}' to post company-wide '{}' events",
                    actor.id, company, req.event_type
                ),
            ));
        }
    }

    // Reject missing or mismatched `(aggregate_type, event_type)` namespaces.
    let Some(ev_prefix) = ev_prefix else {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!(
                "event_type '{}' must use '<namespace>.<action>' format matching aggregate_type '{}'",
                req.event_type, req.aggregate_type
            ),
        ));
    };
    if ev_prefix != agg_lower {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!(
                "event_type namespace '{}' does not match aggregate_type '{}'",
                ev_prefix, req.aggregate_type
            ),
        ));
    }

    // Serialize ALL write branches (journal, period, generic events) against concurrent writes
    // and Tier 1 -> Server SQLite graduation, re-reading the active store after acquiring the lock.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    // Route journal events through canonical `FinanceEngine::post_manual_journal` to strictly
    // enforce schema validity, inventory control-account isolation, source_event_id hygiene,
    // authenticated posted_by, minor-unit decimal scale, balance, and closed-period locks!
    if agg_lower == "journal" || event_lower.starts_with("journal.") {
        if agg_lower != "journal" || event_lower != "journal.posted" {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!(
                    "only canonical 'journal.posted' events under aggregate_type 'journal' are accepted (got '{}' / '{}')",
                    req.aggregate_type, req.event_type
                ),
            ));
        }
        let mut entry: JournalEntry = serde_json::from_value(req.payload).map_err(|e| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("invalid JournalEntry payload for journal.posted: {e}"),
            )
        })?;
        if entry.company != company {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!(
                    "journal entry company '{}' does not match envelope company '{}'",
                    entry.company, company
                ),
            ));
        }
        if entry.source_event_id.is_some() {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "manual journal.posted event cannot supply source_event_id; source-linked journals must be generated by their owning domain engine",
            ));
        }
        entry.posted_by = actor.id.clone();
        for (idx, line) in entry.lines.iter().enumerate() {
            if bomcad_finance::is_inventory_control_account(&line.account) {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "line {} cannot post manually to inventory control account '{}'; use LedgerService stock movements so MATDOC subledger and ACDOCA GL remain reconciled",
                        idx + 1,
                        line.account.as_str()
                    ),
                ));
            }
            let tx_dp = line.currency.minor_units();
            if line.debit.scale() > tx_dp
                || line.credit.scale() > tx_dp
                || line.debit.normalize().scale() > tx_dp
                || line.credit.normalize().scale() > tx_dp
            {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "line {} amount decimal precision exceeds {} minor units ({tx_dp})",
                        idx + 1,
                        line.currency
                    ),
                ));
            }
            let fn_dp = line.functional_currency.minor_units();
            if line.functional_debit.scale() > fn_dp
                || line.functional_credit.scale() > fn_dp
                || line.functional_debit.normalize().scale() > fn_dp
                || line.functional_credit.normalize().scale() > fn_dp
            {
                return Err(err_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "line {} functional amount decimal precision exceeds {} minor units ({fn_dp})",
                        idx + 1,
                        line.functional_currency
                    ),
                ));
            }
        }

        let engine = FinanceEngine::new("bomcad-server");
        let posted = engine
            .post_manual_journal(&*store, &actor, entry)
            .map_err(map_erp_err)?;
        let persisted = store
            .get(posted.event_id)
            .map_err(map_erp_err)?
            .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "journal event not persisted"))?;
        state.preserve_private_permissions();
        state.broadcast_event(persisted.clone());
        return ok_json(persisted);
    }

    // Forbid direct raw `stock.*` injection through `/api/events`:
    // stock movements MUST flow through `LedgerService::post_movement` so inventory cost layers
    // and paired GL inventory journals remain atomic and reconciled.
    if event_lower.starts_with("stock.") {
        if let Ok(stock_payload) = serde_json::from_value::<StockEventPayload>(req.payload.clone()) {
            for key in stock_payload
                .source_key
                .iter()
                .chain(stock_payload.dest_key.iter())
                .chain(stock_payload.layer_deltas.iter().map(|d| &d.stock_key))
            {
                authorize(&actor, Permission::PostStock, &key.company, Some(&key.plant))
                    .map_err(map_rbac_err)?;
                if let Some(owner_co) = state.company_for_plant(&key.plant) {
                    authorize(&actor, Permission::PostStock, &owner_co, Some(&key.plant))
                        .map_err(map_rbac_err)?;
                }
                if key.company != company {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "stock payload key company '{}' does not match envelope company '{}'",
                            key.company, company
                        ),
                    ));
                }
                if let Some(ref env_pl) = plant
                    && &key.plant != env_pl
                {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "stock payload key plant '{}' does not match envelope plant '{}'",
                            key.plant, env_pl
                        ),
                    ));
                }
            }
        }
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "raw 'stock.*' events cannot be injected via /api/events; route stock movements through LedgerService::post_movement so subledger layers and paired GL journals remain atomic and reconciled",
        ));
    }

    // Route `period.*` transitions through canonical `FinanceEngine` methods so hard-closed
    // periods can never be reopened and `period.closed` verifies Trial Balance & seals a Checkpoint.
    if agg_lower == "period" || event_lower.starts_with("period.") {
        let period_str = req.aggregate_id.trim();
        let period = period_str
            .split_once('-')
            .and_then(|(y, m)| Some((y.parse::<i32>().ok()?, m.parse::<u8>().ok()?)))
            .and_then(|(y, m)| FiscalPeriod::new(y, m).ok())
            .ok_or_else(|| {
                err_json(
                    StatusCode::BAD_REQUEST,
                    format!("invalid fiscal period aggregate_id '{period_str}'; expected YYYY-MM"),
                )
            })?;
        let engine = FinanceEngine::new("bomcad-server");
        match event_lower.as_str() {
            "period.opened" => {
                engine
                    .open_period(&*store, &actor, &company, period)
                    .map_err(map_erp_err)?;
            }
            "period.soft_closed" => {
                engine
                    .soft_close_period(&*store, &actor, &company, period)
                    .map_err(map_erp_err)?;
            }
            "period.closed" => {
                engine
                    .close_period(&*store, &actor, &company, period)
                    .map_err(map_erp_err)?;
            }
            _ => {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "unsupported period event_type '{}'; expected period.opened, period.soft_closed, or period.closed",
                        req.event_type
                    ),
                ));
            }
        }
        let persisted = store
            .query(&EventFilter {
                company: Some(company),
                aggregate_type: Some("period".to_string()),
                aggregate_id: Some(period.key()),
                event_type: Some(event_lower),
                ..Default::default()
            })
            .map_err(map_erp_err)?
            .into_iter()
            .last()
            .ok_or_else(|| {
                err_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "period transition event not persisted",
                )
            })?;
        state.preserve_private_permissions();
        state.broadcast_event(persisted.clone());
        return ok_json(persisted);
    }

    let mut env = EventEnvelope::new(
        company,
        plant,
        &actor.id,
        "bomcad-server",
        req.aggregate_type,
        req.aggregate_id,
        req.event_type,
        req.payload,
    );
    if let Some(corr) = req.correlation_id {
        env = env.with_correlation(corr);
    }
    if let Some(sha) = req.git_commit {
        env = env.with_git_commit(sha);
    }

    let appended = state.append_and_broadcast(&[env]).map_err(map_erp_err)?;
    let event = appended
        .into_iter()
        .next()
        .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "event was not persisted"))?;
    ok_json(event)
}

// ============================================================================
// Live Stock Ledger (`StockLedger::project`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct CompanyQuery {
    company: Option<String>,
}

#[derive(Debug, Serialize)]
struct CompanyStockResponse {
    company: CompanyCode,
    positions: Vec<StockPosition>,
    part_summaries: Vec<PartStockSummary>,
    buckets: BucketTotals,
    reconciliation: InventoryReconciliation,
}

#[derive(Debug, Serialize)]
struct BucketTotals {
    #[serde(with = "rust_decimal::serde::str")]
    unrestricted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    q_stock_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    quarantine_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    in_transit_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    blocked_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_stock_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_wip_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_inventory_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_fifo_layer_value: Decimal,
}

async fn api_ledger_stock(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<CompanyQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();

    let target_companies: Vec<CompanyCode> = match q.company.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => {
            let co = CompanyCode::new(c);
            authorize(&actor, Permission::ReadAll, &co, None).map_err(map_rbac_err)?;
            vec![co]
        }
        None => {
            let known = state.inner.snapshot.known_companies(&*store);
            let default_co = state.inner.snapshot.default_company(&*store);
            authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
                .map_err(map_rbac_err)?
        }
    };

    let plant_scoped = !actor.allowed_plants.is_empty();
    let mut out = Vec::with_capacity(target_companies.len());
    let mut all_reconciled = true;
    for co in target_companies {
        let ledger = StockLedger::project(&*store, &co).map_err(map_erp_err)?;
        let full_recon = ledger.reconcile();
        if !full_recon.is_reconciled {
            all_reconciled = false;
        }
        let positions: Vec<StockPosition> = ledger
            .non_zero_positions()
            .filter(|pos| actor.can_access_scope(&co, Some(&pos.key.plant)))
            .cloned()
            .collect();
        let mut part_ids: BTreeSet<PartId> = BTreeSet::new();
        let mut unrestricted_qty = Decimal::ZERO;
        let mut q_stock_qty = Decimal::ZERO;
        let mut quarantine_qty = Decimal::ZERO;
        let mut in_transit_qty = Decimal::ZERO;
        let mut blocked_qty = Decimal::ZERO;
        let mut total_on_hand = Decimal::ZERO;

        for pos in &positions {
            part_ids.insert(pos.key.part_id.clone());
            total_on_hand += pos.on_hand;
            match &pos.key.bucket {
                StockBucket::Unrestricted => unrestricted_qty += pos.on_hand,
                StockBucket::ProjectQStock(_) => q_stock_qty += pos.on_hand,
                StockBucket::Quarantine => quarantine_qty += pos.on_hand,
                StockBucket::InTransit => in_transit_qty += pos.on_hand,
                StockBucket::Blocked => blocked_qty += pos.on_hand,
                StockBucket::AtSubcontractor { .. }
                | StockBucket::SalesOrderEStock { .. }
                | StockBucket::VendorConsignmentKStock { .. }
                | StockBucket::CustomerReturns => {}
            }
        }

        let (part_summaries, buckets, recon) = if !plant_scoped {
            let summaries: Vec<PartStockSummary> = part_ids
                .iter()
                .map(|pid| ledger.part_summary(pid))
                .collect();
            let b = BucketTotals {
                unrestricted_qty,
                q_stock_qty,
                quarantine_qty,
                in_transit_qty,
                blocked_qty,
                total_on_hand,
                total_stock_value: ledger.total_stock_value(),
                total_wip_value: ledger.total_wip_value(),
                total_inventory_value: ledger.total_inventory_value(),
                total_fifo_layer_value: ledger.total_fifo_layer_value(),
            };
            (summaries, b, full_recon)
        } else {
            let mut summaries: Vec<PartStockSummary> = Vec::with_capacity(part_ids.len());
            for pid in &part_ids {
                let mut summary = PartStockSummary {
                    part_id: pid.clone(),
                    base_unit: None,
                    unrestricted: Decimal::ZERO,
                    reserved: Decimal::ZERO,
                    available: Decimal::ZERO,
                    q_stock: Decimal::ZERO,
                    q_stock_by_wbs: BTreeMap::new(),
                    quarantine: Decimal::ZERO,
                    in_transit: Decimal::ZERO,
                    blocked: Decimal::ZERO,
                    at_subcontractor: Decimal::ZERO,
                    sales_order_e_stock: Decimal::ZERO,
                    vendor_consignment_k_stock: Decimal::ZERO,
                    customer_returns: Decimal::ZERO,
                    total_on_hand: Decimal::ZERO,
                    fifo_layer_value: Decimal::ZERO,
                    total_value: Decimal::ZERO,
                };
                for pos in positions.iter().filter(|p| &p.key.part_id == pid) {
                    if summary.base_unit.is_none() {
                        summary.base_unit = Some(pos.base_unit);
                    }
                    let val = if pos.key.bucket.is_vendor_consignment_k() {
                        Decimal::ZERO
                    } else {
                        pos.total_value()
                    };
                    summary.reserved += pos.reserved;
                    summary.available += pos.available();
                    summary.total_on_hand += pos.on_hand;
                    summary.total_value += val;
                    if matches!(pos.valuation_method, ValuationMethod::Fifo) {
                        summary.fifo_layer_value += val;
                    }
                    match &pos.key.bucket {
                        StockBucket::Unrestricted => summary.unrestricted += pos.on_hand,
                        StockBucket::ProjectQStock(wbs) => {
                            summary.q_stock += pos.on_hand;
                            if !pos.on_hand.is_zero() {
                                *summary
                                    .q_stock_by_wbs
                                    .entry(wbs.clone())
                                    .or_insert(Decimal::ZERO) += pos.on_hand;
                            }
                        }
                        StockBucket::Quarantine => summary.quarantine += pos.on_hand,
                        StockBucket::InTransit => summary.in_transit += pos.on_hand,
                        StockBucket::Blocked => summary.blocked += pos.on_hand,
                        StockBucket::AtSubcontractor { .. } => summary.at_subcontractor += pos.on_hand,
                        StockBucket::SalesOrderEStock { .. } => {
                            summary.sales_order_e_stock += pos.on_hand;
                        }
                        StockBucket::VendorConsignmentKStock { .. } => {
                            summary.vendor_consignment_k_stock += pos.on_hand;
                        }
                        StockBucket::CustomerReturns => summary.customer_returns += pos.on_hand,
                    }
                }
                summaries.push(summary);
            }

            let mut subledger_by_account: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
            for code in [
                accounts::INVENTORY_RAW,
                accounts::INVENTORY_WIP,
                accounts::INVENTORY_AT_SUBCONTRACTOR,
                accounts::INVENTORY_FG,
                accounts::INVENTORY_Q_STOCK,
                accounts::INVENTORY_QUARANTINE,
                accounts::INTERCOMPANY_IN_TRANSIT,
            ] {
                subledger_by_account.insert(AccountCode::from(code), Decimal::ZERO);
            }
            let mut scoped_stock_value = Decimal::ZERO;
            let mut scoped_fifo_value = Decimal::ZERO;
            for pos in &positions {
                if pos.key.bucket.is_vendor_consignment_k() {
                    continue;
                }
                let val = pos.total_value();
                scoped_stock_value += val;
                if matches!(pos.valuation_method, ValuationMethod::Fifo) {
                    scoped_fifo_value += val;
                }
                for layer in &pos.layers {
                    let cls = layer.inventory_class.unwrap_or(pos.inventory_class);
                    let acct = pos.key.bucket.inventory_account(cls);
                    *subledger_by_account
                        .entry(acct)
                        .or_insert(Decimal::ZERO) += layer.remaining_value;
                }
            }
            let scoped_wip_value = state
                .inner
                .snapshot
                .work_orders
                .iter()
                .filter(|wo| {
                    wo.company == co && actor.can_access_scope(&wo.company, Some(&wo.plant))
                })
                .fold(Decimal::ZERO, |acc, wo| {
                    acc + ledger.wip_balance_for_order(wo.id.as_str())
                });
            *subledger_by_account
                .entry(AccountCode::from(accounts::INVENTORY_WIP))
                .or_insert(Decimal::ZERO) += scoped_wip_value;
            let scoped_total_value = scoped_stock_value + scoped_wip_value;

            let acct_val = |code: &str| -> Decimal {
                subledger_by_account
                    .get(&AccountCode::from(code))
                    .copied()
                    .unwrap_or(Decimal::ZERO)
            };
            let scoped_recon = InventoryReconciliation {
                company: co.clone(),
                subledger_stock_value: scoped_stock_value,
                subledger_wip_value: scoped_wip_value,
                subledger_total_value: scoped_total_value,
                subledger_by_account: subledger_by_account.clone(),
                gl_raw_1300: acct_val(accounts::INVENTORY_RAW),
                gl_wip_1310: acct_val(accounts::INVENTORY_WIP),
                gl_at_subcontractor_1315: acct_val(accounts::INVENTORY_AT_SUBCONTRACTOR),
                gl_fg_1320: acct_val(accounts::INVENTORY_FG),
                gl_q_stock_1330: acct_val(accounts::INVENTORY_Q_STOCK),
                gl_quarantine_1340: acct_val(accounts::INVENTORY_QUARANTINE),
                gl_in_transit_1390: acct_val(accounts::INTERCOMPANY_IN_TRANSIT),
                gl_inventory_total: scoped_total_value,
                difference: Decimal::ZERO,
                is_reconciled: full_recon.is_reconciled,
            };
            let b = BucketTotals {
                unrestricted_qty,
                q_stock_qty,
                quarantine_qty,
                in_transit_qty,
                blocked_qty,
                total_on_hand,
                total_stock_value: scoped_stock_value,
                total_wip_value: scoped_wip_value,
                total_inventory_value: scoped_total_value,
                total_fifo_layer_value: scoped_fifo_value,
            };
            (summaries, b, scoped_recon)
        };

        out.push(CompanyStockResponse {
            company: co,
            positions,
            part_summaries,
            buckets,
            reconciliation: recon,
        });
    }

    ok_json(json!({
        "all_reconciled": all_reconciled,
        "companies": out,
    }))
}

// ============================================================================
// Live Finance (Trial Balance, Statements, Multi-Entity Consolidation)
// ============================================================================

#[derive(Debug, Deserialize)]
struct TrialBalanceQuery {
    company: Option<String>,
    as_of: Option<String>,
}

async fn api_finance_trial_balance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<TrialBalanceQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let company = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &company, None).map_err(map_rbac_err)?;
    ensure_company_wide_plant_scope(&state, &actor, &company, "read trial balance")?;

    let (_, default_to) = state.inner.snapshot.fiscal_year_range();
    let as_of = parse_opt_date(q.as_of.as_deref(), "as_of")?.unwrap_or(default_to);

    let engine = FinanceEngine::new("bomcad-server");
    let tb = engine
        .trial_balance(&*store, &company, as_of)
        .map_err(map_erp_err)?;
    ok_json(tb)
}

#[derive(Debug, Deserialize)]
struct StatementsQuery {
    company: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

async fn api_finance_statements(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<StatementsQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let company = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &company, None).map_err(map_rbac_err)?;
    ensure_company_wide_plant_scope(&state, &actor, &company, "read financial statements")?;

    let (default_from, default_to) = state.inner.snapshot.fiscal_year_range();
    let from = parse_opt_date(q.from.as_deref(), "from")?.unwrap_or(default_from);
    let to = parse_opt_date(q.to.as_deref(), "to")?.unwrap_or(default_to);

    let engine = FinanceEngine::new("bomcad-server");
    let income_statement = engine
        .income_statement(&*store, &company, from, to)
        .map_err(map_erp_err)?;
    let balance_sheet = engine
        .balance_sheet(&*store, &company, to)
        .map_err(map_erp_err)?;
    let cash_flow = engine
        .cash_flow_statement(&*store, &company, from, to)
        .map_err(map_erp_err)?;

    ok_json(json!({
        "company": company,
        "from": from,
        "to": to,
        "income_statement": income_statement,
        "balance_sheet": balance_sheet,
        "cash_flow": cash_flow,
    }))
}

#[derive(Debug, Deserialize)]
struct ConsolidationQuery {
    reporting_currency: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

async fn api_finance_consolidation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ConsolidationQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let companies = state.inner.snapshot.known_companies(&*store);
    if companies.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "no legal entities exist in this workspace to consolidate",
        ));
    }
    for co in &companies {
        authorize(&actor, Permission::ReadAll, co, None).map_err(map_rbac_err)?;
        ensure_company_wide_plant_scope(&state, &actor, co, "read group consolidation")?;
    }

    let reporting_currency = match q
        .reporting_currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => Currency::new(code).map_err(map_erp_err)?,
        None => state.inner.snapshot.reporting_currency(),
    };
    let (default_from, default_to) = state.inner.snapshot.fiscal_year_range();
    let from = parse_opt_date(q.from.as_deref(), "from")?.unwrap_or(default_from);
    let to = parse_opt_date(q.to.as_deref(), "to")?.unwrap_or(default_to);
    let fx_table = state.inner.snapshot.fx_table();

    let engine = FinanceEngine::new("bomcad-server");
    let report = engine
        .consolidate_group(&*store, &companies, reporting_currency, &fx_table, from, to)
        .map_err(map_erp_err)?;
    ok_json(report)
}

// ============================================================================
// Live MRP (MD04 + Finite-Capacity APS + Branchable What-If)
// ============================================================================

#[derive(Debug, Deserialize)]
struct MrpQuery {
    plant: Option<String>,
}

async fn api_mrp_md04(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<MrpQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    let plant_filter = q
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref pf) = plant_filter {
        let owner_co = state
            .company_for_plant(pf)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, Permission::ReadAll, &owner_co, Some(pf)).map_err(map_rbac_err)?;
    } else {
        authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?;
    }

    let Some(mrp_input) = &state.inner.snapshot.mrp_input else {
        return ok_json(json!({
            "plant_filter": plant_filter,
            "mrp": null,
            "aps": null,
            "md04": {},
            "planned_orders": [],
            "pegging_links": [],
            "exceptions": [],
            "work_center_loads": {},
        }));
    };

    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    let effective_mrp_input = if is_scoped || plant_filter.is_some() {
        scope_mrp_input_for_actor(
            &state.inner.snapshot,
            &default_co,
            &actor,
            mrp_input,
            plant_filter.as_ref(),
        )
    } else {
        mrp_input.clone()
    };

    let mut mrp = run_mrp(&effective_mrp_input).map_err(map_erp_err)?;
    let aps_cfg = if is_scoped {
        build_scoped_aps_config(
            &state.inner.snapshot,
            &default_co,
            &actor,
            plant_filter.as_ref(),
        )
    } else {
        state.inner.snapshot.build_aps_config(plant_filter.as_ref())
    };
    let aps = aps_cfg
        .map(|cfg| {
            schedule_finite_capacity(
                effective_mrp_input.planning_date,
                &cfg,
                &mrp.planned_orders,
                &mrp.pegging_links,
            )
        })
        .transpose()
        .map_err(map_erp_err)?;

    let plant_allowed = |p: &PlantId| -> bool {
        let co = state
            .company_for_plant(p)
            .unwrap_or_else(|| default_co.clone());
        actor.can_access_scope(&co, Some(p))
    };

    mrp.md04.retain(|_, list| {
        plant_filter.as_ref().is_none_or(|pf| &list.plant == pf) && plant_allowed(&list.plant)
    });
    mrp.planned_orders.retain(|po| {
        plant_filter.as_ref().is_none_or(|pf| &po.plant == pf) && plant_allowed(&po.plant)
    });
    let kept_parts: BTreeSet<PartId> = mrp.md04.keys().cloned().collect();
    let kept_order_ids: BTreeSet<String> = mrp
        .planned_orders
        .iter()
        .map(|po| po.id.clone())
        .collect();
    mrp.exceptions.retain(|e| kept_parts.contains(&e.part_id));
    mrp.llc_by_part.retain(|pid, _| kept_parts.contains(pid));
    mrp.pegging_links
        .retain(|l| kept_parts.contains(&l.part_id) && kept_order_ids.contains(&l.planned_order_id));
    mrp.total_planned_spend = mrp
        .planned_orders
        .iter()
        .fold(Decimal::ZERO, |acc, po| acc + po.estimated_cost);

    let work_center_loads = aps
        .as_ref()
        .map(|a| a.work_center_loads.clone())
        .unwrap_or_default();

    ok_json(json!({
        "planning_date": mrp.planning_date,
        "plant_filter": plant_filter,
        "md04": mrp.md04,
        "planned_orders": mrp.planned_orders,
        "pegging_links": mrp.pegging_links,
        "exceptions": mrp.exceptions,
        "total_planned_spend": mrp.total_planned_spend,
        "llc_by_part": mrp.llc_by_part,
        "aps": aps,
        "work_center_loads": work_center_loads,
    }))
}

async fn api_mrp_what_if(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<WhatIfRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::RunSimulation, &known, &default_co)
        .map_err(map_rbac_err)?;

    let res =
        run_what_if_for_actor(&state.inner.snapshot, &*store, &actor, &req).map_err(map_erp_err)?;
    ok_json(res)
}

// ============================================================================
// Shop Floor Ops, Procurement & Live Read-Only `homesodamachine`
// ============================================================================

async fn api_ops_work_orders(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    let plant_allowed = |p: &PlantId| -> bool {
        let co = state
            .company_for_plant(p)
            .unwrap_or_else(|| default_co.clone());
        actor.can_access_scope(&co, Some(p))
    };
    let work_centers: Vec<_> = snap
        .work_centers
        .iter()
        .filter(|wc| plant_allowed(&wc.plant))
        .cloned()
        .collect();
    let routings: Vec<_> = snap
        .routings
        .iter()
        .filter(|r| plant_allowed(&r.plant))
        .cloned()
        .collect();
    let work_orders: Vec<_> = snap
        .work_orders
        .iter()
        .filter(|wo| actor.can_access_scope(&wo.company, Some(&wo.plant)))
        .cloned()
        .collect();
    ok_json(json!({
        "work_centers": work_centers,
        "routings": routings,
        "work_orders": work_orders,
    }))
}

async fn api_procure_orders(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    let purchase_orders = live_purchase_orders_for_actor(&state, &actor);
    ok_json(json!({
        "vendors": snap.vendors,
        "purchase_orders": purchase_orders,
    }))
}

#[derive(Debug, Deserialize)]
struct HsmQuery {
    path: Option<String>,
    refresh: Option<bool>,
}

async fn api_procure_hsm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HsmQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    // Mirror Pass 5 RT3-P5-P1-04 scoped-actor HSM suppression: company- or plant-scoped actors
    // cannot view host paths, external workspace-wide HSM data, or trigger host `?refresh=true` rescans.
    if !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty() {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "unauthorized: external homesodamachine procurement report is restricted to unscoped workspace actors",
        ));
    }

    // Reject arbitrary host filesystem path probes via HTTP query string (use ServerConfig::hsm_path_override).
    if q.path.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "arbitrary 'path' query override is not permitted on /api/procure/homesodamachine; configure hsm_path_override in server config",
        ));
    }

    let explicit = state.inner.hsm_path_override.clone();

    let Some(hsm_root) = detect_hsm_root(&state.inner.workspace, explicit.as_deref()) else {
        return ok_json(json!({
            "available": false,
            "message": "homesodamachine repository not found on disk",
        }));
    };

    let use_cache = !q.refresh.unwrap_or(false);
    if use_cache {
        if let Ok(guard) = state.inner.hsm_cache.read() {
            if let Some(cached) = guard.as_ref() {
                let mut val = serde_json::to_value(cached)
                    .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("available".into(), json!(true));
                    obj.insert("is_clean".into(), json!(cached.is_clean()));
                }
                return ok_json(val);
            }
        }
    }

    let report = run_hsm_reconciliation(&hsm_root).map_err(map_erp_err)?;
    if let Ok(mut guard) = state.inner.hsm_cache.write() {
        *guard = Some(report.clone());
    }
    let mut val = serde_json::to_value(&report)
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("available".into(), json!(true));
        obj.insert("is_clean".into(), json!(report.is_clean()));
    }
    ok_json(val)
}

// ============================================================================
// Live 3D Geometry-Coupled CPQ Configurator
// ============================================================================

async fn api_configurator_families(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    ok_json(list_configurator_families())
}

#[derive(Debug, Deserialize)]
struct ConfigureRequest {
    #[serde(alias = "family_code")]
    family_id: String,
    #[serde(default)]
    selections: BTreeMap<String, Value>,
}

async fn api_configurator_configure(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ConfigureRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ConfigureQuote, &known, &default_co)
        .map_err(map_rbac_err)?;

    let cache_dir = match state.verify_cpq_cache_dir() {
        CpqCacheDirStatus::Valid(dir) => Some(dir),
        CpqCacheDirStatus::SymlinkRejected => {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                "CPQ cache directory is symlinked or escapes workspace boundary",
            ));
        }
        CpqCacheDirStatus::Missing => None,
    };
    let _perm_guard = state.private_perm_guard();
    let res = run_cpq_configure(
        &req.family_id,
        &req.selections,
        cache_dir.as_deref(),
        None,
    )
    .map_err(map_erp_err)?;
    state.preserve_private_permissions();
    ok_json(res)
}

// ============================================================================
// Engineering Change Management (ECOs + 3D Blast Radius)
// ============================================================================

async fn api_ecm_ecos(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    let visible_ecos: Vec<_> = snap
        .ecos
        .iter()
        .filter(|eco| actor.can_access_scope(&eco.company, Some(&eco.plant)))
        .cloned()
        .collect();
    let visible_eco_ids: BTreeSet<&str> = visible_ecos.iter().map(|e| e.id.as_str()).collect();
    let visible_eco_keys: BTreeSet<(&PartId, &bomcad_erp_core::Revision, &bomcad_erp_core::Revision)> =
        visible_ecos
            .iter()
            .map(|e| (&e.part_id, &e.from_rev, &e.to_rev))
            .collect();
    let visible_blast_reports: Vec<_> = snap
        .eco_blast_reports
        .iter()
        .filter(|r| visible_eco_keys.contains(&(&r.part_id, &r.from_rev, &r.to_rev)))
        .cloned()
        .collect();
    let visible_meshes: BTreeMap<_, _> = snap
        .eco_meshes
        .iter()
        .filter(|(k, _)| visible_eco_ids.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let mut items = Vec::with_capacity(visible_ecos.len());
    for eco in &visible_ecos {
        let eco_id = eco.id.as_str();
        let blast = eco.blast_radius.clone().or_else(|| {
            visible_blast_reports
                .iter()
                .find(|r| {
                    r.part_id == eco.part_id
                        && r.from_rev == eco.from_rev
                        && r.to_rev == eco.to_rev
                })
                .cloned()
        });
        let meshes = visible_meshes.get(eco_id);
        let before_mesh_url = meshes
            .map(|m| m.before_mesh.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| eco.before_scene.as_ref().map(|s| s.path.as_str()))
            .map(cad_url_for_path);
        let after_mesh_url = meshes
            .map(|m| m.after_mesh.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| eco.after_scene.as_ref().map(|s| s.path.as_str()))
            .map(cad_url_for_path);

        items.push(json!({
            "eco": eco,
            "blast_report": blast,
            "before_mesh_url": before_mesh_url,
            "after_mesh_url": after_mesh_url,
        }));
    }

    ok_json(json!({
        "ecos": visible_ecos,
        "eco_blast_reports": visible_blast_reports,
        "eco_meshes": visible_meshes,
        "items": items,
    }))
}

fn cad_url_for_path(raw: &str) -> String {
    if raw.starts_with("/cad/") {
        return raw.to_string();
    }
    let basename = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw);
    format!("/cad/{basename}")
}

// ============================================================================
// Engineer-to-Order (ETO / WBS / Earned Value)
// ============================================================================

#[derive(Debug, Deserialize)]
struct EtoQuery {
    as_of: Option<String>,
}

async fn api_eto_projects(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<EtoQuery>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let (_, default_to) = state.inner.snapshot.fiscal_year_range();
    let as_of = parse_opt_date(q.as_of.as_deref(), "as_of")?.unwrap_or(default_to);

    let mut ledgers: BTreeMap<CompanyCode, StockLedger> = BTreeMap::new();
    let mut items = Vec::new();
    for proj in &state.inner.snapshot.eto_projects {
        if !actor.can_access_scope(&proj.company, Some(&proj.plant)) {
            continue;
        }
        let ev = earned_value(proj, as_of);
        if !ledgers.contains_key(&proj.company) {
            if let Ok(l) = StockLedger::project(&*store, &proj.company) {
                ledgers.insert(proj.company.clone(), l);
            }
        }
        let mut q_stock = Vec::new();
        if let Some(ledger) = ledgers.get(&proj.company) {
            for wbs_id in proj.elements.keys() {
                for pos in ledger.q_stock_for_wbs(wbs_id) {
                    if actor.can_access_scope(&proj.company, Some(&pos.key.plant)) {
                        q_stock.push(pos.clone());
                    }
                }
            }
        }
        items.push(json!({
            "project": proj,
            "earned_value": ev,
            "q_stock_positions": q_stock,
        }));
    }

    ok_json(json!({
        "as_of": as_of,
        "projects": items,
    }))
}

// ============================================================================
// Sales Orders & Live Multi-Plant ATP/CTP
// ============================================================================

async fn api_sales_orders(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    let sales_orders: Vec<_> = snap
        .sales_orders
        .iter()
        .filter(|so| actor.can_access_scope(&so.company, Some(&so.plant)))
        .cloned()
        .collect();
    let transfer_lanes: Vec<_> = snap
        .transfer_lanes
        .iter()
        .filter(|lane| {
            actor.can_access_scope(&lane.from_company, Some(&lane.from_plant))
                || actor.can_access_scope(&lane.to_company, Some(&lane.to_plant))
        })
        .cloned()
        .collect();
    ok_json(json!({
        "sales_orders": sales_orders,
        "transfer_lanes": transfer_lanes,
    }))
}

async fn api_sales_atp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AtpRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let plant_id = PlantId::new(req.requesting_plant.clone());
    let authoritative_co = state.company_for_plant(&plant_id);
    let company = match (
        req.requesting_company
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(CompanyCode::new),
        authoritative_co,
    ) {
        (Some(supplied), Some(owner)) => {
            authorize(&actor, Permission::ReadAll, &owner, Some(&plant_id))
                .map_err(map_rbac_err)?;
            if supplied != owner {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "requesting_plant '{}' belongs to company '{}', not '{}'",
                        plant_id, owner, supplied
                    ),
                ));
            }
            owner
        }
        (None, Some(owner)) => owner,
        (Some(supplied), None) => supplied,
        (None, None) => state.inner.snapshot.default_company(&*store),
    };
    authorize(&actor, Permission::ReadAll, &company, Some(&plant_id)).map_err(map_rbac_err)?;

    let promise =
        run_multi_plant_atp_for_actor(&state.inner.snapshot, &*store, &actor, &req)
            .map_err(map_erp_err)?;
    ok_json(promise)
}

// ============================================================================
// Field Digital Twins & 3D Pick Spare-Parts Resolver
// ============================================================================

async fn api_field_assets(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let assets = state
        .inner
        .field_assets
        .read()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let items: Vec<Value> = assets
        .iter()
        .filter(|a| actor.can_access_scope(&a.company, Some(&a.plant)))
        .map(|a| {
            let mesh_url = (!a.assembly_3d_path.trim().is_empty())
                .then(|| cad_url_for_path(&a.assembly_3d_path));
            json!({
                "asset": a,
                "mesh_url": mesh_url,
            })
        })
        .collect();

    let catalog = state.inner.snapshot.build_spare_catalog();
    let supersession_rules_count = serde_json::to_value(&state.inner.snapshot.supersessions)
        .ok()
        .and_then(|v| {
            v.get("rules_by_old").and_then(|m| m.as_object()).map(|o| {
                o.values()
                    .filter_map(|arr| arr.as_array().map(Vec::len))
                    .sum::<usize>()
            })
        })
        .unwrap_or(0);
    ok_json(json!({
        "assets": items,
        "supersession_rules_count": supersession_rules_count,
        "spare_catalog_count": catalog.prices.len(),
    }))
}

#[derive(Debug, Deserialize)]
struct PickSpareRequest {
    serial_no: String,
    #[serde(alias = "picked_solid_or_part")]
    picked_solid: String,
    #[serde(default)]
    as_of: Option<NaiveDate>,
    #[serde(default)]
    preview_only: bool,
}

async fn api_field_pick_spare(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PickSpareRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    // Enforce base RBAC BEFORE looking up any installed asset ID so unprivileged actors cannot
    // probe foreign tenant serial numbers via 403-vs-404 responses.
    if req.preview_only {
        authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?;
    } else {
        if is_agent_or_auditor_only(&actor) {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: actor '{}' with Agent/Auditor role cannot directly persist field.spare_resolved (use preview_only: true or human approval)",
                    actor.id
                ),
            ));
        }
        authorize_any_company(&actor, Permission::ConfigureQuote, &known, &default_co)
            .map_err(map_rbac_err)?;
    }

    let catalog = state.inner.snapshot.build_spare_catalog();
    let fx_table = state.inner.snapshot.fx_table();
    let as_of = req.as_of.unwrap_or_else(|| Utc::now().date_naive());

    if req.preview_only {
        let assets = state
            .inner
            .field_assets
            .read()
            .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let asset = assets
            .iter()
            .find(|a| {
                a.serial_no.as_str() == req.serial_no
                    && actor.can_access_scope(&a.company, Some(&a.plant))
            })
            .ok_or_else(|| {
                err_json(
                    StatusCode::NOT_FOUND,
                    format!("installed asset with serial '{}' not found", req.serial_no),
                )
            })?;
        authorize(&actor, Permission::ReadAll, &asset.company, Some(&asset.plant))
            .map_err(map_rbac_err)?;
        let res = preview_spare_from_3d_pick(
            asset,
            &req.picked_solid,
            &state.inner.snapshot.supersessions,
            &catalog,
            as_of,
            Some(&fx_table),
        )
        .map_err(map_erp_err)?;
        return ok_json(res);
    }

    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();
    let mut assets = state
        .inner
        .field_assets
        .write()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let asset = assets
        .iter_mut()
        .find(|a| {
            a.serial_no.as_str() == req.serial_no
                && actor.can_access_scope(&a.company, Some(&a.plant))
        })
        .ok_or_else(|| {
            err_json(
                StatusCode::NOT_FOUND,
                format!("installed asset with serial '{}' not found", req.serial_no),
            )
        })?;

    let res = resolve_spare_from_3d_pick_with_fx(
        asset,
        &req.picked_solid,
        &state.inner.snapshot.supersessions,
        &catalog,
        as_of,
        Some(&fx_table),
        &actor,
        &*store,
        "bomcad-server",
    )
    .map_err(map_erp_err)?;

    state.preserve_private_permissions();
    if let Some(ev) = res.service_event.clone() {
        state.broadcast_event(ev);
    }

    ok_json(res)
}

// ============================================================================
// SAP S/4HANA & Business One Shadow Audit
// ============================================================================

async fn api_sap_audit(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    let can_read_s4 = !is_scoped
        || state.inner.snapshot.companies.iter().any(|c| {
            c.erp_origin != ErpOrigin::SapBusinessOne && actor.can_access_scope(&c.code, None)
        });
    let can_read_b1 = !is_scoped
        || state.inner.snapshot.companies.iter().any(|c| {
            c.erp_origin == ErpOrigin::SapBusinessOne && actor.can_access_scope(&c.code, None)
        });

    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    let s4_files = if can_read_s4 {
        list_csv_files(&canon_ws, &canon_ws.join("sap").join("s4"))
    } else {
        Vec::new()
    };
    let b1_files = if can_read_b1 {
        list_csv_files(&canon_ws, &canon_ws.join("sap").join("b1"))
    } else {
        Vec::new()
    };

    let (report, anomalies_count, rescue_plans_count) = match &state.inner.snapshot.sap_audit {
        Some(raw) => {
            let (filtered, a_cnt, r_cnt) = filter_sap_audit_value_for_actor(raw, &actor);
            (Some(filtered), a_cnt, r_cnt)
        }
        None => (None, 0, 0),
    };

    ok_json(json!({
        "anomalies_count": anomalies_count,
        "rescue_plans_count": rescue_plans_count,
        "s4_extract_files": s4_files,
        "b1_extract_files": b1_files,
        "report": report,
    }))
}

fn list_csv_files(canon_ws: &Path, dir: &Path) -> Vec<String> {
    let Some(real_dir) = verify_confined_real_dir(dir, canon_ws) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&real_dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let meta = fs::symlink_metadata(&p).ok()?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return None;
            }
            let canon = fs::canonicalize(&p).ok()?;
            if !canon.starts_with(canon_ws) || !canon.starts_with(&real_dir) {
                return None;
            }
            p.file_name().and_then(|n| n.to_str()).map(ToOwned::to_owned)
        })
        .collect();
    out.sort();
    out
}

/// Resolves a compliance artifact path strictly inside a verified non-symlinked
/// `<workspace>/compliance/` or `<workspace>/docs/` directory. Records originating from
/// `compliance/docs/...` keep their `compliance/` prefix and ALWAYS resolve under
/// `<workspace>/compliance/`, never `<workspace>/docs/`.
fn resolve_compliance_artifact_path(workspace: &Path, filename: &str) -> Option<PathBuf> {
    let canon_ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let norm = filename.trim().replace('\\', "/");
    if let Some(rel_comp) = norm.strip_prefix("compliance/") {
        let real_comp = verify_confined_real_dir(&canon_ws.join("compliance"), &canon_ws)?;
        safe_join_under(&real_comp, rel_comp)
    } else if let Some(rel_doc) = norm.strip_prefix("docs/") {
        let real_docs = verify_confined_real_dir(&canon_ws.join("docs"), &canon_ws)?;
        safe_join_under(&real_docs, rel_doc)
    } else {
        let real_comp = verify_confined_real_dir(&canon_ws.join("compliance"), &canon_ws)?;
        safe_join_under(&real_comp, &norm)
    }
}

// ============================================================================
// Statutory Compliance Artifacts & Live `xmllint` Re-Validation
// ============================================================================

fn record_company(rec: &crate::workspace::ComplianceRecord, default_co: &CompanyCode) -> CompanyCode {
    let trimmed = rec.company.trim();
    if trimmed.is_empty() {
        default_co.clone()
    } else {
        CompanyCode::new(trimmed)
    }
}

async fn api_compliance_artifacts(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let recs = state
        .inner
        .compliance_records
        .read()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let visible: Vec<&crate::workspace::ComplianceRecord> = recs
        .iter()
        .filter(|r| actor.can_access_scope(&record_company(r, &default_co), None))
        .collect();

    let items: Vec<Value> = visible
        .iter()
        .map(|r| {
            let mut v = serde_json::to_value(r).unwrap_or_else(|_| json!({}));
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "xml_url".into(),
                    json!(format!("/api/compliance/artifact/{}/xml", r.id)),
                );
            }
            v
        })
        .collect();

    let passed = visible.iter().filter(|r| r.valid).count();
    let mut jurisdictions: BTreeSet<String> = BTreeSet::new();
    let mut by_jurisdiction: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for r in &visible {
        let base_jur = r
            .jurisdiction
            .split('-')
            .next()
            .unwrap_or(&r.jurisdiction)
            .to_ascii_uppercase();
        jurisdictions.insert(base_jur.clone());
        let entry = by_jurisdiction.entry(base_jur).or_insert((0, 0));
        entry.1 += 1;
        if r.valid {
            entry.0 += 1;
        }
    }
    let by_jur_json: BTreeMap<String, Value> = by_jurisdiction
        .into_iter()
        .map(|(k, (p, t))| (k, json!({ "passed": p, "total": t })))
        .collect();
    ok_json(json!({
        "passed": passed,
        "total": visible.len(),
        "jurisdictions": jurisdictions.into_iter().collect::<Vec<_>>(),
        "by_jurisdiction": by_jur_json,
        "artifacts": items,
    }))
}

async fn api_compliance_artifact_xml(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let actor = match extract_actor_for_state(&headers, &state) {
        Ok(a) => a,
        Err((st, msg)) => return (st, Json(json!({ "ok": false, "error": msg }))).into_response(),
    };
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    if let Err((st, msg)) = authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
    {
        return (st, Json(json!({ "ok": false, "error": msg }))).into_response();
    }

    // Require `id` to resolve to a known `ComplianceRecord` (never fall back to raw path lookup
    // which would bypass company-scoped RBAC metadata).
    let matched_rec = {
        let recs = match state.inner.compliance_records.read() {
            Ok(g) => g,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
                    .into_response();
            }
        };
        let norm_id = normalize_compliance_rel(&id);
        recs.iter()
            .find(|r| {
                r.id == id
                    || r.filename == id
                    || normalize_compliance_rel(&r.filename) == norm_id
            })
            .cloned()
    };

    let Some(rec) = matched_rec else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("compliance artifact '{id}' not found") })),
        )
            .into_response();
    };

    let rec_co = record_company(&rec, &default_co);
    if let Err((st, msg)) = authorize(&actor, Permission::ReadAll, &rec_co, None) {
        return (st, Json(json!({ "ok": false, "error": msg }))).into_response();
    }

    let filename = rec.filename;
    let file_path_opt = resolve_compliance_artifact_path(&state.inner.workspace, &filename);
    let Some(file_path) = file_path_opt else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "invalid compliance artifact path" })),
        )
            .into_response();
    };
    if !file_path.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("compliance artifact '{id}' not found") })),
        )
            .into_response();
    }

    match fs::read(&file_path) {
        Ok(bytes) => {
            let lower = filename.to_ascii_lowercase();
            let mime = if lower.ends_with(".json") {
                "application/json; charset=utf-8"
            } else if lower.ends_with(".txt") {
                "text/plain; charset=utf-8"
            } else if lower.ends_with(".pdf") {
                "application/pdf"
            } else {
                "application/xml; charset=utf-8"
            };
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            resp
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("failed reading artifact: {e}") })),
        )
            .into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ValidateComplianceRequest {
    #[serde(default, alias = "artifact_id")]
    id: Option<String>,
    #[serde(default)]
    jurisdiction: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    invoice_id: Option<String>,
    #[serde(default, alias = "payload")]
    content: Option<String>,
}

fn default_inline_compliance_filename(jurisdiction: &str, format: &str) -> &'static str {
    let jur_upper = jurisdiction.trim().to_ascii_uppercase();
    let jur_base = jur_upper.split('-').next().unwrap_or("");
    let fmt_lower = format.trim().trim_matches('"').to_ascii_lowercase();
    let is_fec_fmt = fmt_lower == "fec"
        || fmt_lower == "fr-fec"
        || fmt_lower == "fr-fec-txt"
        || fmt_lower == "fec-txt"
        || fmt_lower.contains("dgfip")
        || fmt_lower.split(['-', '_', ' ', '/']).any(|tok| tok == "fec");
    if is_fec_fmt {
        "inline.txt"
    } else if jur_base == "US"
        || jur_base == "IN"
        || fmt_lower.contains("json")
        || fmt_lower.starts_with("us-")
        || fmt_lower.starts_with("in-")
    {
        "inline.json"
    } else {
        "inline.xml"
    }
}

async fn api_compliance_validate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<ValidateComplianceRequest>>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let req = body.map(|b| b.0).unwrap_or_default();

    // Ad-hoc 7-country inline payload validation mode when `content` is provided directly.
    if let Some(raw_content) = req.content.as_deref() {
        let jur = req.jurisdiction.as_deref().unwrap_or("");
        let fmt = req.format.as_deref().unwrap_or("");
        let explicit_filename = req
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (fname, invoice_id_hint) = match explicit_filename {
            Some(f) => (f, None),
            None => (
                default_inline_compliance_filename(jur, fmt),
                req.invoice_id.as_deref(),
            ),
        };
        let report = validate_compliance_bytes_with_hint(
            jur,
            fmt,
            fname,
            invoice_id_hint,
            raw_content.as_bytes(),
        )
        .map_err(map_erp_err)?;
        return ok_json(json!({
            "validated_count": 1,
            "passed_count": usize::from(report.valid),
            "failed_count": usize::from(!report.valid),
            "report": report,
        }));
    }

    let filter_id = req.id;

    let mut recs = state
        .inner
        .compliance_records
        .write()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // When targeting a specific record `id`, check company authorization explicitly before touching it.
    if let Some(ref wanted) = filter_id {
        let norm_wanted = normalize_compliance_rel(wanted);
        let Some(target_rec) = recs.iter().find(|r| {
            r.id == *wanted
                || r.filename == *wanted
                || normalize_compliance_rel(&r.filename) == norm_wanted
        }) else {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                format!("compliance artifact '{wanted}' not found"),
            ));
        };
        let rec_co = record_company(target_rec, &default_co);
        authorize(&actor, Permission::ReadAll, &rec_co, None).map_err(map_rbac_err)?;
    }

    let mut results = Vec::new();
    let mut passed_count = 0usize;
    let mut failed_count = 0usize;

    for rec in recs.iter_mut() {
        let rec_co = record_company(rec, &default_co);
        if let Some(ref wanted) = filter_id {
            let norm_wanted = normalize_compliance_rel(wanted);
            if rec.id != *wanted
                && rec.filename != *wanted
                && normalize_compliance_rel(&rec.filename) != norm_wanted
            {
                continue;
            }
        } else if !actor.can_access_scope(&rec_co, None) {
            continue;
        }

        let path_opt = resolve_compliance_artifact_path(&state.inner.workspace, &rec.filename);
        let Some(path) = path_opt else {
            rec.valid = false;
            rec.errors = vec![format!("invalid artifact path '{}'", rec.filename)];
            failed_count += 1;
            results.push(rec.clone());
            continue;
        };
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                rec.valid = false;
                rec.errors = vec![format!("file missing or unreadable ({}): {e}", rec.filename)];
                failed_count += 1;
                results.push(rec.clone());
                continue;
            }
        };

        match validate_compliance_bytes_with_hint(
            &rec.jurisdiction,
            &rec.format,
            &rec.filename,
            None,
            &bytes,
        ) {
            Ok(report) => {
                rec.valid = report.valid;
                rec.validator = report.validator;
                rec.errors = report.errors;
                rec.warnings = report.warnings;
            }
            Err(err) => {
                rec.valid = false;
                rec.validator = "validator-error".to_string();
                rec.errors = vec![err.to_string()];
                rec.warnings.clear();
            }
        }
        if rec.valid {
            passed_count += 1;
        } else {
            failed_count += 1;
        }
        results.push(rec.clone());
    }

    ok_json(json!({
        "validated_count": results.len(),
        "passed_count": passed_count,
        "failed_count": failed_count,
        "results": results,
    }))
}

// ============================================================================
// One-Way Tier 1 JSONL -> Tier 2-4 SQLite WAL Graduation (Admin RBAC!)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct GraduateRequest {
    #[serde(default)]
    source_dir: Option<String>,
    #[serde(default)]
    target_sqlite: Option<String>,
}

async fn api_migrate_graduate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<GraduateRequest>>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    // Serialize graduation against all active mutators so no concurrent write lands on the
    // superseded Tier 1 store while active_store is being swapped.
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    // Strict global Admin RBAC check: graduation mutates the workspace-wide persistence store
    // across every company/plant, so company- or plant-scoped admins MUST be denied with HTTP 403!
    if !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty() {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            format!(
                "unauthorized: actor '{}' must hold unrestricted global Admin scope to graduate the workspace store",
                actor.id
            ),
        ));
    }
    authorize(&actor, Permission::Admin, &default_co, None).map_err(map_rbac_err)?;
    for co in &known {
        authorize(&actor, Permission::Admin, co, None).map_err(map_rbac_err)?;
    }

    let req = body.map(|b| b.0).unwrap_or_default();
    let src = req.source_dir.as_deref().map(Path::new);
    let dst = req.target_sqlite.as_deref().map(Path::new);

    let outcome = state
        .graduate_tier1_to_server(src, dst)
        .map_err(map_erp_err)?;
    ok_json(outcome)
}
