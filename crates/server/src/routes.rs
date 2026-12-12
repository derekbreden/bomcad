use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, EventEnvelope, EventFilter, PartId, Permission, PlantId,
};
use bomcad_eto::earned_value;
use bomcad_field::{preview_spare_from_3d_pick, resolve_spare_from_3d_pick};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{InventoryReconciliation, PartStockSummary, StockBucket, StockLedger, StockPosition};
use bomcad_mrp::{run_mrp, schedule_finite_capacity};
use chrono::{NaiveDate, Utc};
use futures_util::stream::{self, Stream};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::ops_api::{
    AtpRequest, WhatIfRequest, compute_overview, list_configurator_families, run_cpq_configure,
    run_hsm_reconciliation, run_multi_plant_atp, run_what_if, safe_join_under,
    validate_compliance_bytes_with_hint,
};
use crate::phase2_routes::attach_phase2_routes;
use crate::rbac::{authorize, extract_actor, write_permission_for_aggregate};
use crate::state::AppState;
use crate::workspace::{detect_hsm_root, normalize_compliance_rel};

/// Standard API envelope: `{ "ok": true, "data": ... }` or `{ "ok": false, "error": "..." }`.
pub type ApiResult = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

fn ok_json<T: Serialize>(data: T) -> ApiResult {
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "data": data,
        })),
    ))
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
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
        .route("/cad/{file}", get(serve_cad_file));

    router = attach_phase2_routes(router);

    let odata = bomcad_wire::odata_router(state.inner.odata_dataset.clone());
    let web_viewer_dir = state.inner.web_viewer_dir.clone();
    let web_erp_dir = state.inner.web_erp_dir.clone();

    if web_erp_dir.is_none() {
        router = router.route("/", get(fallback_status_page));
    }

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
    }

    app.layer(CorsLayer::permissive())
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

// ============================================================================
// Static CAD `.mesh` hosting (`/cad/{file}`)
// ============================================================================

async fn serve_cad_file(
    State(state): State<AppState>,
    AxumPath(file): AxumPath<String>,
) -> Response {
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

    let candidates = [
        state.inner.cpq_cache_dir.join(&file),
        state.inner.workspace.join("cad").join(&file),
        state.inner.workspace.join(&file),
    ];

    for path in candidates {
        if path.is_file() {
            match fs::read(&path) {
                Ok(bytes) => {
                    let mime = if file.ends_with(".glb") {
                        "model/gltf-binary"
                    } else if file.ends_with(".gltf") {
                        "model/gltf+json"
                    } else if file.ends_with(".json") {
                        "application/json"
                    } else {
                        "application/octet-stream"
                    };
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
            }
        }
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
        "web_erp_available": state.inner.web_erp_dir.is_some(),
        "web_viewer_available": state.inner.web_viewer_dir.is_some(),
    }))
}

async fn api_overview(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let overview = compute_overview(&state).map_err(map_erp_err)?;
    ok_json(overview)
}

async fn api_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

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
    let live_stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(envelope) => {
                    let data = serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".into());
                    let ev = Event::default()
                        .event("erp_event")
                        .id(envelope.id.to_string())
                        .data(data);
                    return Some((Ok::<Event, Infallible>(ev), rx));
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let company = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    let scope_co = company
        .clone()
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &scope_co, None).map_err(map_rbac_err)?;

    let filter = EventFilter {
        company,
        plant: q
            .plant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PlantId::new),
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
        limit: q.limit.or(Some(500)),
    };
    let events = store.query(&filter).map_err(map_erp_err)?;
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

async fn api_post_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PostEventRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let company = CompanyCode::new(req.company);
    let plant = req.plant.map(PlantId::new);
    let perm = write_permission_for_aggregate(&req.aggregate_type);
    authorize(&actor, perm, &company, plant.as_ref()).map_err(map_rbac_err)?;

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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();

    let target_companies: Vec<CompanyCode> = match q.company.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => vec![CompanyCode::new(c)],
        None => state.inner.snapshot.known_companies(&*store),
    };

    for co in &target_companies {
        authorize(&actor, Permission::ReadAll, co, None).map_err(map_rbac_err)?;
    }

    let mut out = Vec::with_capacity(target_companies.len());
    let mut all_reconciled = true;
    for co in target_companies {
        let ledger = StockLedger::project(&*store, &co).map_err(map_erp_err)?;
        let recon = ledger.reconcile();
        if !recon.is_reconciled {
            all_reconciled = false;
        }
        let positions: Vec<StockPosition> = ledger.non_zero_positions().cloned().collect();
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
            }
        }

        let part_summaries: Vec<PartStockSummary> = part_ids
            .iter()
            .map(|pid| ledger.part_summary(pid))
            .collect();

        let buckets = BucketTotals {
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let company = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &company, None).map_err(map_rbac_err)?;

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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let company = q
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &company, None).map_err(map_rbac_err)?;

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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    let plant_filter = q
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    authorize(&actor, Permission::ReadAll, &default_co, plant_filter.as_ref())
        .map_err(map_rbac_err)?;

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

    let mut mrp = run_mrp(mrp_input).map_err(map_erp_err)?;
    let aps = state
        .inner
        .snapshot
        .build_aps_config(plant_filter.as_ref())
        .map(|cfg| {
            schedule_finite_capacity(
                mrp_input.planning_date,
                &cfg,
                &mrp.planned_orders,
                &mrp.pegging_links,
            )
        })
        .transpose()
        .map_err(map_erp_err)?;

    if let Some(ref pf) = plant_filter {
        mrp.md04.retain(|_, list| &list.plant == pf);
        mrp.planned_orders.retain(|po| &po.plant == pf);
        let kept_parts: BTreeSet<PartId> = mrp.md04.keys().cloned().collect();
        mrp.exceptions.retain(|e| kept_parts.contains(&e.part_id));
    }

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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::RunSimulation, &default_co, None).map_err(map_rbac_err)?;

    let res = run_what_if(&state.inner.snapshot, &*store, &req).map_err(map_erp_err)?;
    ok_json(res)
}

// ============================================================================
// Shop Floor Ops, Procurement & Live Read-Only `homesodamachine`
// ============================================================================

async fn api_ops_work_orders(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    ok_json(json!({
        "work_centers": snap.work_centers,
        "routings": snap.routings,
        "work_orders": snap.work_orders,
    }))
}

async fn api_procure_orders(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    ok_json(json!({
        "vendors": snap.vendors,
        "purchase_orders": snap.purchase_orders,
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let explicit = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| state.inner.hsm_path_override.clone());

    let Some(hsm_root) = detect_hsm_root(&state.inner.workspace, explicit.as_deref()) else {
        return ok_json(json!({
            "available": false,
            "message": "homesodamachine repository not found on disk",
        }));
    };

    let use_cache = !q.refresh.unwrap_or(false) && q.path.is_none();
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
    if q.path.is_none() {
        if let Ok(mut guard) = state.inner.hsm_cache.write() {
            *guard = Some(report.clone());
        }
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ConfigureQuote, &default_co, None).map_err(map_rbac_err)?;

    let res = run_cpq_configure(
        &req.family_id,
        &req.selections,
        Some(&state.inner.cpq_cache_dir),
        None,
    )
    .map_err(map_erp_err)?;
    ok_json(res)
}

// ============================================================================
// Engineering Change Management (ECOs + 3D Blast Radius)
// ============================================================================

async fn api_ecm_ecos(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    let mut items = Vec::with_capacity(snap.ecos.len());
    for eco in &snap.ecos {
        let eco_id = eco.id.as_str();
        let blast = eco.blast_radius.clone().or_else(|| {
            snap.eco_blast_reports
                .iter()
                .find(|r| {
                    r.part_id == eco.part_id
                        && r.from_rev == eco.from_rev
                        && r.to_rev == eco.to_rev
                })
                .cloned()
        });
        let meshes = snap.eco_meshes.get(eco_id);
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
        "ecos": snap.ecos,
        "eco_blast_reports": snap.eco_blast_reports,
        "eco_meshes": snap.eco_meshes,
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let (_, default_to) = state.inner.snapshot.fiscal_year_range();
    let as_of = parse_opt_date(q.as_of.as_deref(), "as_of")?.unwrap_or(default_to);

    let mut ledgers: BTreeMap<CompanyCode, StockLedger> = BTreeMap::new();
    let mut items = Vec::with_capacity(state.inner.snapshot.eto_projects.len());
    for proj in &state.inner.snapshot.eto_projects {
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
                    q_stock.push(pos.clone());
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let snap = &state.inner.snapshot;
    ok_json(json!({
        "sales_orders": snap.sales_orders,
        "transfer_lanes": snap.transfer_lanes,
    }))
}

async fn api_sales_atp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AtpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let plant_id = PlantId::new(req.requesting_plant.clone());
    let company = req
        .requesting_company
        .as_deref()
        .map(CompanyCode::new)
        .or_else(|| state.inner.snapshot.company_for_plant(&plant_id))
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &company, Some(&plant_id)).map_err(map_rbac_err)?;

    let promise = run_multi_plant_atp(&state.inner.snapshot, &*store, &req).map_err(map_erp_err)?;
    ok_json(promise)
}

// ============================================================================
// Field Digital Twins & 3D Pick Spare-Parts Resolver
// ============================================================================

async fn api_field_assets(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let assets = state
        .inner
        .field_assets
        .read()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let items: Vec<Value> = assets
        .iter()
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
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
            .find(|a| a.serial_no.as_str() == req.serial_no)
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

    let mut assets = state
        .inner
        .field_assets
        .write()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let asset = assets
        .iter_mut()
        .find(|a| a.serial_no.as_str() == req.serial_no)
        .ok_or_else(|| {
            err_json(
                StatusCode::NOT_FOUND,
                format!("installed asset with serial '{}' not found", req.serial_no),
            )
        })?;

    let res = resolve_spare_from_3d_pick(
        asset,
        &req.picked_solid,
        &state.inner.snapshot.supersessions,
        &catalog,
        as_of,
        &actor,
        &*store,
        "bomcad-server",
    )
    .map_err(map_erp_err)?;

    if let Some(ev) = res.service_event.clone() {
        state.broadcast_event(ev);
    }

    ok_json(res)
}

// ============================================================================
// SAP S/4HANA & Business One Shadow Audit
// ============================================================================

async fn api_sap_audit(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let s4_files = list_csv_files(&state.inner.workspace.join("sap").join("s4"));
    let b1_files = list_csv_files(&state.inner.workspace.join("sap").join("b1"));
    let (anomalies_count, rescue_plans_count) = state.inner.snapshot.sap_audit_counts();

    ok_json(json!({
        "anomalies_count": anomalies_count,
        "rescue_plans_count": rescue_plans_count,
        "s4_extract_files": s4_files,
        "b1_extract_files": b1_files,
        "report": state.inner.snapshot.sap_audit,
    }))
}

fn list_csv_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.is_file() {
                p.file_name().and_then(|n| n.to_str()).map(ToOwned::to_owned)
            } else {
                None
            }
        })
        .collect();
    out.sort();
    out
}

// ============================================================================
// Statutory Compliance Artifacts & Live `xmllint` Re-Validation
// ============================================================================

async fn api_compliance_artifacts(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let recs = state
        .inner
        .compliance_records
        .read()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let items: Vec<Value> = recs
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

    let passed = recs.iter().filter(|r| r.valid).count();
    let mut jurisdictions: BTreeSet<String> = BTreeSet::new();
    let mut by_jurisdiction: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for r in recs.iter() {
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
        "total": recs.len(),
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
    let actor = match extract_actor(&headers, &state.inner.default_actor) {
        Ok(a) => a,
        Err((st, msg)) => return (st, Json(json!({ "ok": false, "error": msg }))).into_response(),
    };
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    if let Err((st, msg)) = authorize(&actor, Permission::ReadAll, &default_co, None) {
        return (st, Json(json!({ "ok": false, "error": msg }))).into_response();
    }

    let comp_dir = state.inner.workspace.join("compliance");
    let filename = {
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
        recs.iter()
            .find(|r| r.id == id || r.filename == id)
            .map(|r| r.filename.clone())
            .unwrap_or_else(|| id.clone())
    };

    let file_path_opt = if let Some(rel_doc) = filename.strip_prefix("docs/") {
        safe_join_under(&state.inner.workspace.join("docs"), rel_doc)
    } else {
        safe_join_under(&comp_dir, normalize_compliance_rel(&filename))
    };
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
    #[serde(default)]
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

async fn api_compliance_validate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<ValidateComplianceRequest>>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let req = body.map(|b| b.0).unwrap_or_default();

    // Ad-hoc 7-country inline payload validation mode when `content` is provided directly.
    if let Some(raw_content) = req.content.as_deref() {
        let jur = req.jurisdiction.as_deref().unwrap_or("");
        let fmt = req.format.as_deref().unwrap_or("");
        let fname = req.filename.as_deref().unwrap_or("inline.xml");
        let report = validate_compliance_bytes_with_hint(
            jur,
            fmt,
            fname,
            req.invoice_id.as_deref(),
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
    let comp_dir = state.inner.workspace.join("compliance");

    let mut recs = state
        .inner
        .compliance_records
        .write()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut results = Vec::new();
    let mut passed_count = 0usize;
    let mut failed_count = 0usize;

    for rec in recs.iter_mut() {
        if let Some(ref wanted) = filter_id {
            if &rec.id != wanted && &rec.filename != wanted {
                continue;
            }
        }
        let path_opt = if let Some(rel_doc) = rec.filename.strip_prefix("docs/") {
            safe_join_under(&state.inner.workspace.join("docs"), rel_doc)
        } else {
            safe_join_under(&comp_dir, normalize_compliance_rel(&rec.filename))
        };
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

        let report = validate_compliance_bytes_with_hint(
            &rec.jurisdiction,
            &rec.format,
            &rec.filename,
            Some(&rec.invoice_id),
            &bytes,
        )
        .map_err(map_erp_err)?;
        rec.valid = report.valid;
        rec.validator = report.validator;
        rec.errors = report.errors;
        rec.warnings = report.warnings;
        if rec.valid {
            passed_count += 1;
        } else {
            failed_count += 1;
        }
        results.push(rec.clone());
    }

    if let Some(wanted) = filter_id {
        if results.is_empty() {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                format!("compliance artifact '{wanted}' not found"),
            ));
        }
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
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    // Strict Admin RBAC check: Agent, Auditor, Engineer, Planner, etc. are denied with HTTP 403!
    authorize(&actor, Permission::Admin, &default_co, None).map_err(map_rbac_err)?;

    let req = body.map(|b| b.0).unwrap_or_default();
    let src = req.source_dir.as_deref().map(Path::new);
    let dst = req.target_sqlite.as_deref().map(Path::new);

    let outcome = state
        .graduate_tier1_to_server(src, dst)
        .map_err(map_erp_err)?;
    ok_json(outcome)
}
