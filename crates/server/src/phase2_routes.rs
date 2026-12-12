use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bomcad_copilots::ApprovalQueue;
use bomcad_erp_core::{
    CompanyCode, CostCenter, Currency, ErpError, EventFilter, LotId, PartId, Permission, PlantId,
    Qty, SerialNo, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::StockBucket;
use bomcad_maintenance::{
    BreakdownCtpImpact, EquipmentId, MaintenanceOrderKind, MaintenanceRegistry,
    ReportBreakdownInput,
};
use bomcad_mes::{
    ChildLotOrSerial, CompleteOperationInput, ComponentScanMetadata, MesEngine,
    PauseOperationInput, ResumeOperationInput, StartOperationInput, StationId,
    StationMeasurementInput,
};
use bomcad_mrp::run_mrp;
use bomcad_ops::WorkOrderId;
use bomcad_quality::{
    Characteristic, InspectionPlan, InspectionPlanId, InspectionStage, InspectionVerdict,
    PhysicalMeasurement,
};
use bomcad_wms::{
    AbcClass, PutawayConfirmationInput, PutawayPolicy, PutawayRequest, ScanCommand, ScanSession,
    WarehouseZone, WmsError, WmsProjection,
};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ops_api::{
    decimal_from_json, deserialize_decimal_flex, deserialize_opt_decimal_flex,
};
use crate::phase2_ops::{
    RunInvoiceMatchInput, RunShortageCopilotInput, build_docs_catalog, collect_wire_samples,
    inspect_approval_queue, load_or_generate_pdf, parse_wire_payload,
    run_invoice_match_copilot_live, run_sap_repair_copilot_live, run_shortage_copilot_live,
};
use crate::rbac::{authorize, extract_actor};
use crate::state::AppState;

type ApiResult = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

fn ok_json<T: serde::Serialize>(data: T) -> ApiResult {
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
        ErpError::Validation(msg) if msg.contains("already executed") => StatusCode::CONFLICT,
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

fn map_wms_err(err: WmsError) -> (StatusCode, Json<Value>) {
    match err {
        WmsError::Erp(e) => map_erp_err(e),
        WmsError::NotFound(m) => err_json(StatusCode::NOT_FOUND, m),
        WmsError::UnknownBinBarcode(b) => {
            err_json(StatusCode::NOT_FOUND, format!("unknown bin barcode '{b}'"))
        }
        other => err_json(StatusCode::BAD_REQUEST, other.to_string()),
    }
}

fn map_rbac_err((status, msg): (StatusCode, String)) -> (StatusCode, Json<Value>) {
    err_json(status, msg)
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

/// Registers all Section 4 Phase 2 routes onto an Axum [`Router<AppState>`].
pub fn attach_phase2_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // Printable PDFs & Hybrid PDF/A-3b (`crates/docs-pdf`)
        .route("/api/docs/catalog", get(api_docs_catalog))
        .route("/api/docs/pdf/{kind}", get(api_docs_pdf))
        // WMS (`crates/wms`)
        .route("/api/wms/overview", get(api_wms_overview))
        .route("/api/wms/putaway", post(api_wms_putaway))
        .route("/api/wms/scan", post(api_wms_scan))
        // 3D Shop-Floor MES Kiosk (`crates/mes`)
        .route("/api/mes/stations", get(api_mes_stations))
        .route("/api/mes/operation", post(api_mes_operation))
        .route("/api/mes/genealogy", post(api_mes_genealogy))
        .route("/api/mes/qa", post(api_mes_qa))
        // Plant Maintenance (`crates/maintenance`)
        .route("/api/maintenance/overview", get(api_maintenance_overview))
        .route("/api/maintenance/meter", post(api_maintenance_meter))
        .route("/api/maintenance/breakdown", post(api_maintenance_breakdown))
        // Enterprise Wire Protocols (`crates/wire`)
        .route("/api/wire/samples", get(api_wire_samples))
        .route("/api/wire/parse", post(api_wire_parse))
        // Agentic ERP Copilots & Event-Sourced Human Approval Queue (`crates/copilots`)
        .route("/api/copilots/queue", get(api_copilots_queue))
        .route("/api/copilots/run/shortage", post(api_copilots_run_shortage))
        .route(
            "/api/copilots/run/invoice-match",
            post(api_copilots_run_invoice_match),
        )
        .route(
            "/api/copilots/run/sap-repair",
            post(api_copilots_run_sap_repair),
        )
        .route(
            "/api/copilots/proposals/{id}/approve",
            post(api_copilots_proposal_approve),
        )
        .route(
            "/api/copilots/proposals/{id}/reject",
            post(api_copilots_proposal_reject),
        )
        .route(
            "/api/copilots/proposals/{id}/execute",
            post(api_copilots_proposal_execute),
        )
}

// ============================================================================
// 1. Printable PDFs & Hybrid PDF/A-3b (`crates/docs-pdf`)
// ============================================================================

async fn api_docs_catalog(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let docs = build_docs_catalog(&state);
    ok_json(json!({
        "count": docs.len(),
        "docs": docs,
    }))
}

async fn api_docs_pdf(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(kind): AxumPath<String>,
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

    match load_or_generate_pdf(&state, &kind) {
        Ok((filename, bytes)) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/pdf"),
            );
            if let Ok(disp) = HeaderValue::from_str(&format!("inline; filename=\"{filename}\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, disp);
            }
            resp
        }
        Err(err) => {
            let (st, body) = map_erp_err(err);
            (st, body).into_response()
        }
    }
}

// ============================================================================
// 2. WMS (`crates/wms`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct PlantQuery {
    plant: Option<String>,
}

fn discover_wms_plants(state: &AppState) -> Vec<PlantId> {
    let store = state.store();
    let mut set: BTreeSet<PlantId> = BTreeSet::new();
    if let Ok(events) = store.query(&EventFilter {
        aggregate_type: Some(bomcad_wms::WMS_AGGREGATE_TYPE.to_string()),
        ..Default::default()
    }) {
        for ev in events {
            if let Some(p) = ev.plant {
                set.insert(p);
            }
        }
    }
    for bin in &state.inner.phase2_snapshot.wms.bins {
        set.insert(bin.plant.clone());
    }
    for p in &state.inner.snapshot.plants {
        set.insert(p.id.clone());
    }
    set.into_iter().collect()
}

async fn api_wms_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PlantQuery>,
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

    let target_plants: Vec<PlantId> = match &plant_filter {
        Some(p) => vec![p.clone()],
        None => discover_wms_plants(&state),
    };

    let mut bins = Vec::new();
    let mut slots = Vec::new();
    let mut occupancies = Vec::new();
    let mut waves = Vec::new();
    let mut handling_units = Vec::new();
    let mut manifests = Vec::new();
    let mut cycle_count_history = Vec::new();
    let mut conservation_reports = Vec::new();
    let mut conservation_verified = true;
    let mut wms_event_count = 0usize;

    for plant in &target_plants {
        let proj = WmsProjection::replay(&*store, plant).map_err(map_wms_err)?;
        wms_event_count += proj.event_count;
        if proj.event_count > 0 {
            let report = proj.verify_conservation();
            if !report.is_conserved {
                conservation_verified = false;
            }
            conservation_reports.push(report);
            for bin_id in proj.bins.keys() {
                if let Some(occ) = proj.bin_occupancy(bin_id) {
                    occupancies.push(occ);
                }
            }
            bins.extend(proj.bins.values().cloned());
            slots.extend(proj.slots.values().cloned());
            waves.extend(proj.waves.values().cloned());
            handling_units.extend(proj.handling_units.values().cloned());
            manifests.extend(proj.manifests.values().cloned());
            cycle_count_history.extend(proj.cycle_count_history);
        }
    }

    // Fallback gracefully to phase2_state.json snapshot if EventStore has no `wms.*` events yet.
    if wms_event_count == 0 && !state.inner.phase2_snapshot.wms.bins.is_empty() {
        let snap = &state.inner.phase2_snapshot.wms;
        bins = snap
            .bins
            .iter()
            .filter(|b| plant_filter.as_ref().is_none_or(|p| &b.plant == p))
            .cloned()
            .collect();
        let bin_ids: BTreeSet<_> = bins.iter().map(|b| b.bin_id.clone()).collect();
        slots = snap
            .slots
            .iter()
            .filter(|s| bin_ids.contains(&s.key.bin_id))
            .cloned()
            .collect();
        occupancies = snap
            .occupancies
            .iter()
            .filter(|o| bin_ids.contains(&o.bin_id))
            .cloned()
            .collect();
        waves = snap
            .waves
            .iter()
            .filter(|w| plant_filter.as_ref().is_none_or(|p| &w.plant == p))
            .cloned()
            .collect();
        handling_units = snap
            .handling_units
            .iter()
            .filter(|h| plant_filter.as_ref().is_none_or(|p| &h.plant == p))
            .cloned()
            .collect();
        manifests = snap.manifests.clone();
        conservation_verified = snap.conservation_verified;
    }

    // Group zone summaries for the Workbench UI.
    let occ_map: BTreeMap<_, _> = occupancies.iter().map(|o| (&o.bin_id, o)).collect();
    let mut zone_rollup: BTreeMap<String, (usize, Decimal, Decimal)> = BTreeMap::new();
    for b in &bins {
        let key = format!("{}", b.zone);
        let entry = zone_rollup
            .entry(key)
            .or_insert((0, Decimal::ZERO, Decimal::ZERO));
        entry.0 += 1;
        entry.2 += b.max_weight_kg;
        if let Some(occ) = occ_map.get(&b.bin_id) {
            entry.1 += occ.used_weight_kg;
        }
    }
    let zones: Vec<Value> = zone_rollup
        .into_iter()
        .map(|(zone, (bin_count, used_kg, max_kg))| {
            let util_pct = if max_kg > Decimal::ZERO {
                ((used_kg / max_kg) * Decimal::from(100)).round_dp(2)
            } else {
                Decimal::ZERO
            };
            json!({
                "zone": zone,
                "bin_count": bin_count,
                "used_weight_kg": used_kg.to_string(),
                "max_weight_kg": max_kg.to_string(),
                "weight_utilization_pct": util_pct.to_string(),
            })
        })
        .collect();

    ok_json(json!({
        "plants": target_plants,
        "zones": zones,
        "bins": bins,
        "slots": slots,
        "occupancies": occupancies,
        "waves": waves,
        "handling_units": handling_units,
        "manifests": manifests,
        "cycle_count_history": cycle_count_history,
        "conservation_verified": conservation_verified,
        "conservation_reports": conservation_reports,
        "wms_event_count": wms_event_count,
    }))
}

#[derive(Debug, Deserialize)]
struct WmsPutawayHttpRequest {
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    part_id: String,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    qty: Decimal,
    #[serde(default)]
    unit: Option<String>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    weight_kg: Decimal,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    volume_m3: Option<Decimal>,
    #[serde(default)]
    bucket: Option<Value>,
    #[serde(default)]
    abc_class: Option<String>,
    #[serde(default)]
    is_hazmat: bool,
    #[serde(default)]
    requires_cold_or_dry_box: bool,
    #[serde(default)]
    preferred_zone: Option<WarehouseZone>,
    #[serde(default)]
    expiry_date: Option<NaiveDate>,
}

fn parse_stock_bucket_flex(val: Option<&Value>) -> Result<StockBucket, (StatusCode, Json<Value>)> {
    let Some(v) = val else {
        return Ok(StockBucket::Unrestricted);
    };
    if v.is_null() {
        return Ok(StockBucket::Unrestricted);
    }
    if let Ok(b) = serde_json::from_value::<StockBucket>(v.clone()) {
        return Ok(b);
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower == "unrestricted" || lower.is_empty() {
            return Ok(StockBucket::Unrestricted);
        }
        if lower == "quarantine" {
            return Ok(StockBucket::Quarantine);
        }
        if lower == "blocked" {
            return Ok(StockBucket::Blocked);
        }
        if lower == "in_transit" || lower == "intransit" {
            return Ok(StockBucket::InTransit);
        }
        if let Some(wbs) = trimmed
            .strip_prefix("project_q_stock:")
            .or_else(|| trimmed.strip_prefix("q_stock:"))
            .or_else(|| trimmed.strip_prefix("Q:"))
        {
            return Ok(StockBucket::ProjectQStock(WbsId::new(wbs.trim())));
        }
    }
    Err(err_json(
        StatusCode::BAD_REQUEST,
        format!("invalid stock bucket value: {v}"),
    ))
}

fn parse_unit_flex(raw: Option<&str>) -> Unit {
    match raw.map(str::trim).unwrap_or("EA").to_ascii_lowercase().as_str() {
        "mm" => Unit::Mm,
        "cm" => Unit::Cm,
        "m" => Unit::M,
        "km" => Unit::Km,
        "in" => Unit::In,
        "ft" => Unit::Ft,
        "mg" => Unit::Mg,
        "g" => Unit::G,
        "kg" => Unit::Kg,
        "lb" => Unit::Lb,
        "oz" => Unit::Oz,
        "ml" => Unit::Ml,
        "l" => Unit::L,
        "m3" => Unit::M3,
        "v" | "volt" | "volts" => Unit::Volt,
        "a" | "amp" | "amps" => Unit::Amp,
        "w" | "watt" | "watts" => Unit::Watt,
        "kw" => Unit::Kw,
        "sec" | "s" => Unit::Sec,
        "min" => Unit::Min,
        "hr" | "h" => Unit::Hr,
        "pair" => Unit::Pair,
        "set" => Unit::Set,
        "pack" => Unit::Pack,
        "roll" => Unit::Roll,
        _ => Unit::Ea,
    }
}

fn parse_abc_flex(raw: Option<&str>) -> AbcClass {
    match raw.map(str::trim).unwrap_or("B").to_ascii_uppercase().as_str() {
        "A" => AbcClass::A,
        "C" => AbcClass::C,
        _ => AbcClass::B,
    }
}

async fn api_wms_putaway(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<WmsPutawayHttpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let plant = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| discover_wms_plants(&state).into_iter().next())
        .unwrap_or_else(|| PlantId::new("US-01"));
    let company = state
        .inner
        .snapshot
        .company_for_plant(&plant)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    authorize(&actor, Permission::ReadAll, &company, Some(&plant)).map_err(map_rbac_err)?;

    let bucket = parse_stock_bucket_flex(req.bucket.as_ref())?;
    let unit = parse_unit_flex(req.unit.as_deref());
    let abc = parse_abc_flex(req.abc_class.as_deref());
    let mut putaway_req = PutawayRequest::new(
        plant.clone(),
        req.part_id,
        bucket,
        req.lot_id.filter(|s| !s.trim().is_empty()).map(LotId::new),
        req.qty,
        unit,
        req.weight_kg,
        req.volume_m3.unwrap_or(Decimal::ZERO),
        abc,
    )
    .with_hazmat(req.is_hazmat)
    .with_cold_or_dry_box(req.requires_cold_or_dry_box);
    if let Some(loc) = req.storage_location.filter(|s| !s.trim().is_empty()) {
        putaway_req = putaway_req.with_storage_location(loc);
    }
    if let Some(z) = req.preferred_zone {
        putaway_req = putaway_req.with_preferred_zone(z);
    }
    if let Some(exp) = req.expiry_date {
        putaway_req = putaway_req.with_expiry_date(exp);
    }

    let proj = WmsProjection::replay(&*store, &plant).map_err(map_wms_err)?;
    let suggestion = proj
        .suggest_putaway(&putaway_req, &PutawayPolicy::default())
        .map_err(map_wms_err)?;
    ok_json(suggestion)
}

async fn api_wms_scan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();

    let plant = body
        .get("plant")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| discover_wms_plants(&state).into_iter().next())
        .unwrap_or_else(|| PlantId::new("US-01"));
    let company = body
        .get("company")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .or_else(|| state.inner.snapshot.company_for_plant(&plant))
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));

    let raw_cmd = body
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                "missing `command` (ParseBarcode, ConfirmPutaway, ConfirmPick, CycleCountScan, PackToHandlingUnit, ShipHandlingUnit)",
            )
        })?;

    let req_str = |k: &str| -> Result<String, (StatusCode, Json<Value>)> {
        body.get(k)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, format!("missing required field '{k}'")))
    };
    let opt_lot = |k: &str| -> Option<LotId> {
        body.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new)
    };
    let req_dec = |k: &str| -> Result<Decimal, (StatusCode, Json<Value>)> {
        let v = body
            .get(k)
            .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, format!("missing required field '{k}'")))?;
        decimal_from_json(v).map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("invalid '{k}': {e}")))
    };

    let session = ScanSession::new(
        format!("HTTP-WMS-{}", plant),
        company.clone(),
        plant.clone(),
        actor,
    )
    .with_writer_id("bomcad-server-wms");

    let before_seq = store.latest_seq().unwrap_or(0);
    let cmd_norm = raw_cmd.trim().to_ascii_lowercase().replace(['-', '_'], "");

    let outcome = match cmd_norm.as_str() {
        "parsebarcode" => {
            let barcode = body
                .get("barcode")
                .or_else(|| body.get("raw"))
                .and_then(Value::as_str)
                .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "missing `barcode` string"))?;
            session
                .execute(&*store, ScanCommand::ParseBarcode(barcode.to_string()))
                .map_err(map_wms_err)?
        }
        "confirmputaway" => {
            let bin_barcode = req_str("bin_barcode")?;
            let part_id = PartId::new(req_str("part_id")?);
            let lot_id = opt_lot("lot_id");
            let qty = req_dec("qty")?;
            let weight_kg = body
                .get("weight_kg")
                .map(|v| {
                    decimal_from_json(v)
                        .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("invalid weight_kg: {e}")))
                })
                .transpose()?
                .unwrap_or(Decimal::ZERO);

            if body.get("bucket").is_some()
                || body.get("volume_m3").is_some()
                || body.get("unit").is_some()
            {
                let bucket = parse_stock_bucket_flex(body.get("bucket"))?;
                let unit = parse_unit_flex(body.get("unit").and_then(Value::as_str));
                let volume_m3 = body
                    .get("volume_m3")
                    .map(|v| {
                        decimal_from_json(v)
                            .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("invalid volume_m3: {e}")))
                    })
                    .transpose()?
                    .unwrap_or(Decimal::ZERO);
                session
                    .confirm_putaway_detailed(
                        &*store,
                        PutawayConfirmationInput {
                            bin_barcode,
                            part_id,
                            bucket,
                            lot_id,
                            unit,
                            qty,
                            weight_kg,
                            volume_m3,
                            received_at: None,
                            expiry_date: None,
                            is_hazmat: body
                                .get("is_hazmat")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        },
                    )
                    .map_err(map_wms_err)?
            } else {
                session
                    .execute(
                        &*store,
                        ScanCommand::ConfirmPutaway {
                            bin_barcode,
                            part_id,
                            lot_id,
                            qty,
                            weight_kg,
                        },
                    )
                    .map_err(map_wms_err)?
            }
        }
        "confirmpick" => {
            let wave_id = req_str("wave_id")?;
            let task_id = req_str("task_id")?;
            let scanned_bin_barcode = body
                .get("scanned_bin_barcode")
                .or_else(|| body.get("bin_barcode"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "missing `scanned_bin_barcode`"))?;
            let scanned_lot_id = opt_lot("scanned_lot_id").or_else(|| opt_lot("lot_id"));
            let qty = req_dec("qty")?;
            session
                .execute(
                    &*store,
                    ScanCommand::ConfirmPick {
                        wave_id,
                        task_id,
                        scanned_bin_barcode,
                        scanned_lot_id,
                        qty,
                    },
                )
                .map_err(map_wms_err)?
        }
        "cyclecountscan" | "cyclecount" => {
            let bin_barcode = req_str("bin_barcode")?;
            let part_id = PartId::new(req_str("part_id")?);
            let lot_id = opt_lot("lot_id");
            let counted_qty = req_dec("counted_qty")?;
            session
                .execute(
                    &*store,
                    ScanCommand::CycleCountScan {
                        bin_barcode,
                        part_id,
                        lot_id,
                        counted_qty,
                    },
                )
                .map_err(map_wms_err)?
        }
        "packtohandlingunit" => {
            let lpn = req_str("lpn")?;
            let part_id = PartId::new(req_str("part_id")?);
            let lot_id = opt_lot("lot_id");
            let qty = req_dec("qty")?;
            let weight_kg = req_dec("weight_kg")?;
            session
                .execute(
                    &*store,
                    ScanCommand::PackToHandlingUnit {
                        lpn,
                        part_id,
                        lot_id,
                        qty,
                        weight_kg,
                    },
                )
                .map_err(map_wms_err)?
        }
        "shiphandlingunit" => {
            let lpn = req_str("lpn")?;
            let carrier = req_str("carrier")?;
            let tracking_no = req_str("tracking_no")?;
            session
                .execute(
                    &*store,
                    ScanCommand::ShipHandlingUnit {
                        lpn,
                        carrier,
                        tracking_no,
                    },
                )
                .map_err(map_wms_err)?
        }
        other => {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!("unsupported WMS scan command '{other}'"),
            ));
        }
    };

    let emitted = state.broadcast_events_since(before_seq);
    let proj = WmsProjection::replay(&*store, &plant).map_err(map_wms_err)?;
    let conservation = proj.verify_conservation();

    ok_json(json!({
        "plant": plant,
        "company": company,
        "outcome": outcome,
        "conservation_verified": conservation.is_conserved,
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 3. 3D Shop-Floor MES Kiosk (`crates/mes`)
// ============================================================================

fn replay_live_mes(state: &AppState) -> Result<MesEngine, (StatusCode, Json<Value>)> {
    let store = state.store();
    let mut mes = MesEngine::new("bomcad-server-mes");
    mes.replay_from_store(&*store, None).map_err(map_erp_err)?;
    Ok(mes)
}

async fn api_mes_stations(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let mes = replay_live_mes(&state)?;
    let cached_overlays = &state.inner.phase2_snapshot.mes.clearance_overlays;

    let mut stations_view = Vec::new();
    for (stn_id, station) in mes.stations() {
        let queue_items: Vec<Value> = mes
            .queue_for_station(stn_id)
            .into_iter()
            .map(|item| {
                let mesh_url = item
                    .scene_mesh_filename
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(cad_url_for_path);
                let overlay = cached_overlays
                    .iter()
                    .find(|ov| {
                        &ov.station_id == stn_id
                            && ov.work_order_id == item.work_order_id
                            && ov.routing_step_seq == item.routing_step_seq
                    })
                    .map(|ov| ov.overlay.clone())
                    .or_else(|| {
                        // Compute live 3D `bomcad-fit` clearance overlay from workspace `.mesh` if present on disk!
                        let rel = item.scene_mesh_filename.as_deref()?;
                        let basename = Path::new(rel).file_name()?.to_str()?;
                        let mesh_path = state.inner.workspace.join("cad").join(basename);
                        if !mesh_path.is_file() {
                            return None;
                        }
                        let scene =
                            bomcad_io::load(&mesh_path, &bomcad_io::LoadOptions::default()).ok()?;
                        mes.compute_station_step_overlay(
                            stn_id,
                            &item.work_order_id,
                            item.routing_step_seq,
                            &scene,
                        )
                        .ok()
                    });
                json!({
                    "item": item,
                    "mesh_url": mesh_url,
                    "clearance_overlay": overlay,
                })
            })
            .collect();

        let active_executions: Vec<_> = mes
            .executions()
            .values()
            .filter(|e| &e.station_id == stn_id)
            .cloned()
            .collect();

        stations_view.push(json!({
            "station": station,
            "dispatch_queue": queue_items,
            "executions": active_executions,
        }));
    }

    let all_executions: Vec<_> = mes.executions().values().cloned().collect();
    let all_gates: Vec<Value> = mes
        .gates()
        .iter()
        .map(|(k, g)| {
            json!({
                "work_order_id": k.work_order_id,
                "parent_serial": k.parent_serial,
                "routing_step_seq": k.routing_step_seq,
                "gate": g,
            })
        })
        .collect();
    let all_genealogy: Vec<Value> = serde_json::to_value(mes.genealogy())
        .ok()
        .and_then(|v| {
            v.get("links_by_parent")
                .and_then(Value::as_object)
                .map(|m| {
                    m.values()
                        .filter_map(Value::as_array)
                        .flatten()
                        .cloned()
                        .collect()
                })
        })
        .unwrap_or_default();
    let all_frozen: Vec<_> = mes.all_frozen_as_built().values().cloned().collect();

    ok_json(json!({
        "stations": stations_view,
        "executions": all_executions,
        "gates": all_gates,
        "genealogy_links": all_genealogy,
        "quarantine_intents": mes.quarantine_intents(),
        "frozen_as_built": all_frozen,
        "clearance_overlays": cached_overlays,
    }))
}

#[derive(Debug, Deserialize)]
struct MesOperationHttpRequest {
    station_id: String,
    work_order_id: String,
    #[serde(alias = "routing_step_seq")]
    operation_seq: u32,
    action: String,
    #[serde(default)]
    parent_serial: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    good_qty: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    scrap_qty: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    machine_ratio: Option<Decimal>,
    #[serde(default)]
    timestamp: Option<DateTime<Utc>>,
}

async fn api_mes_operation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MesOperationHttpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let mut mes = replay_live_mes(&state)?;

    let station_id = StationId::new(req.station_id);
    let wo_id = WorkOrderId::new(req.work_order_id);
    let parent_serial = req
        .parent_serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SerialNo::new);
    let ts = req.timestamp.unwrap_or_else(Utc::now);

    let before_seq = store.latest_seq().unwrap_or(0);

    // Ensure snapshot work order is registered in MES if not yet registered in `mes.*` events.
    if mes.work_order(&wo_id).is_none() {
        if let Some(wo) = state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| w.id == wo_id)
            .cloned()
        {
            let rtg = state
                .inner
                .snapshot
                .routings
                .iter()
                .find(|r| r.id == wo.routing_id)
                .cloned();
            mes.register_work_order(&*store, &actor, wo, rtg)
                .map_err(map_erp_err)?;
        }
    }

    // Ensure station has an active operator login when starting/resuming on a touch kiosk.
    let action_norm = req.action.trim().to_ascii_lowercase();
    if matches!(action_norm.as_str(), "start" | "resume") {
        if let Some(st) = mes.station(&station_id)
            && !st.is_logged_in()
        {
            mes.station_login(&*store, &actor, &station_id, ts)
                .map_err(map_erp_err)?;
        }
    }

    let outcome = match action_norm.as_str() {
        "start" => mes
            .start_operation(
                &*store,
                &actor,
                StartOperationInput {
                    station_id: station_id.clone(),
                    work_order_id: wo_id.clone(),
                    routing_step_seq: req.operation_seq,
                    parent_serial,
                    started_at: ts,
                    machine_ratio: req.machine_ratio,
                },
            )
            .map_err(map_erp_err)?,
        "pause" => mes
            .pause_operation(
                &*store,
                &actor,
                PauseOperationInput {
                    work_order_id: wo_id.clone(),
                    routing_step_seq: req.operation_seq,
                    parent_serial,
                    paused_at: ts,
                    reason: req
                        .reason
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Operator pause".into()),
                },
            )
            .map_err(map_erp_err)?,
        "resume" => mes
            .resume_operation(
                &*store,
                &actor,
                ResumeOperationInput {
                    work_order_id: wo_id.clone(),
                    routing_step_seq: req.operation_seq,
                    parent_serial,
                    resumed_at: ts,
                },
            )
            .map_err(map_erp_err)?,
        "complete" => mes
            .complete_operation(
                &*store,
                &actor,
                CompleteOperationInput {
                    work_order_id: wo_id.clone(),
                    routing_step_seq: req.operation_seq,
                    parent_serial,
                    completed_at: ts,
                    good_qty: req.good_qty.unwrap_or(Decimal::ONE),
                    scrap_qty: req.scrap_qty.unwrap_or(Decimal::ZERO),
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                },
            )
            .map_err(map_erp_err)?,
        other => {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!("unknown MES operation action '{other}'; expected start, pause, resume, or complete"),
            ));
        }
    };

    let emitted = state.broadcast_events_since(before_seq);
    ok_json(json!({
        "action": action_norm,
        "execution": outcome.execution,
        "station": mes.station(&station_id),
        "events_emitted": emitted.len(),
    }))
}

#[derive(Debug, Deserialize)]
struct MesGenealogyHttpRequest {
    work_order_id: String,
    parent_serial: String,
    component_part: String,
    child_lot_or_serial: Value,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    qty: Option<Decimal>,
    #[serde(default)]
    unit: Option<String>,
    solid_name: String,
    #[serde(default)]
    station_id: Option<String>,
    #[serde(default)]
    routing_step_seq: Option<u32>,
    #[serde(default)]
    description: Option<String>,
}

fn parse_child_lot_or_serial(v: &Value) -> Result<ChildLotOrSerial, (StatusCode, Json<Value>)> {
    if let Ok(parsed) = serde_json::from_value::<ChildLotOrSerial>(v.clone()) {
        return Ok(parsed);
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                "child_lot_or_serial cannot be empty",
            ));
        }
        if let Some((lot, sn)) = trimmed.split_once('|') {
            return Ok(ChildLotOrSerial::lot_and_serial(lot.trim(), sn.trim()));
        }
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("LOT-") || upper.starts_with("BATCH-") {
            return Ok(ChildLotOrSerial::lot(trimmed));
        }
        return Ok(ChildLotOrSerial::serial(trimmed));
    }
    Err(err_json(
        StatusCode::BAD_REQUEST,
        "invalid child_lot_or_serial; pass a string or tagged {kind, ...} object",
    ))
}

async fn api_mes_genealogy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MesGenealogyHttpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let mut mes = replay_live_mes(&state)?;
    let wo_id = WorkOrderId::new(req.work_order_id);
    let before_seq = store.latest_seq().unwrap_or(0);

    if mes.work_order(&wo_id).is_none() {
        if let Some(wo) = state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| w.id == wo_id)
            .cloned()
        {
            let rtg = state
                .inner
                .snapshot
                .routings
                .iter()
                .find(|r| r.id == wo.routing_id)
                .cloned();
            mes.register_work_order(&*store, &actor, wo, rtg)
                .map_err(map_erp_err)?;
        }
    }

    let child = parse_child_lot_or_serial(&req.child_lot_or_serial)?;
    let qty = Qty::new(
        req.qty.unwrap_or(Decimal::ONE),
        parse_unit_flex(req.unit.as_deref()),
    );
    let meta = ComponentScanMetadata {
        station_id: req.station_id.map(StationId::new),
        routing_step_seq: req.routing_step_seq,
        description: req.description,
        ..Default::default()
    };

    let outcome = mes
        .bind_component_scan_with_meta(
            &*store,
            &actor,
            &wo_id,
            &SerialNo::new(req.parent_serial),
            &PartId::new(req.component_part),
            child,
            qty,
            req.solid_name,
            meta,
        )
        .map_err(map_erp_err)?;

    let emitted = state.broadcast_events_since(before_seq);
    ok_json(json!({
        "link": outcome.link,
        "events_emitted": emitted.len(),
    }))
}

#[derive(Debug, Deserialize)]
struct MesQaHttpRequest {
    work_order_id: String,
    #[serde(default)]
    parent_serial: Option<String>,
    #[serde(default)]
    station_id: Option<String>,
    #[serde(default, alias = "routing_step_seq")]
    operation_seq: Option<u32>,
    #[serde(default)]
    plan_id: Option<String>,
    characteristic: String,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    measured_value: Decimal,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    nominal: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    tol_minus: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    tol_plus: Option<Decimal>,
    #[serde(default)]
    gauge_id: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    affected_qty: Option<Decimal>,
}

async fn api_mes_qa(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MesQaHttpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let mut mes = replay_live_mes(&state)?;
    let wo_id = WorkOrderId::new(req.work_order_id);
    let parent_serial = req
        .parent_serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SerialNo::new);
    let before_seq = store.latest_seq().unwrap_or(0);

    // Ensure WO is registered in MES if present in workspace snapshot.
    if mes.work_order(&wo_id).is_none() {
        if let Some(wo) = state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| w.id == wo_id)
            .cloned()
        {
            let rtg = state
                .inner
                .snapshot
                .routings
                .iter()
                .find(|r| r.id == wo.routing_id)
                .cloned();
            mes.register_work_order(&*store, &actor, wo, rtg)
                .map_err(map_erp_err)?;
        }
    }

    let order = mes
        .work_order(&wo_id)
        .cloned()
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, format!("work order '{wo_id}' not found in MES")))?;

    // Resolve station_id and routing_step_seq automatically if omitted.
    let active_exec = mes
        .executions()
        .values()
        .find(|ex| {
            ex.work_order_id == wo_id
                && (parent_serial.is_none() || ex.parent_serial == parent_serial)
        })
        .cloned();

    let (station_id, routing_step_seq) = {
        let stn = req
            .station_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(StationId::new)
            .or_else(|| active_exec.as_ref().map(|e| e.station_id.clone()))
            .or_else(|| {
                mes.stations()
                    .values()
                    .find(|s| {
                        mes.queue_for_station(&s.station_id)
                            .iter()
                            .any(|q| q.work_order_id == wo_id)
                    })
                    .map(|s| s.station_id.clone())
            })
            .or_else(|| {
                mes.stations()
                    .values()
                    .find(|s| s.plant == order.plant)
                    .map(|s| s.station_id.clone())
            })
            .or_else(|| mes.stations().keys().next().cloned())
            .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "no MES station registered for QA measurement"))?;

        let seq = req
            .operation_seq
            .or_else(|| active_exec.as_ref().map(|e| e.routing_step_seq))
            .or_else(|| {
                mes.queue_for_station(&stn)
                    .iter()
                    .find(|q| q.work_order_id == wo_id)
                    .map(|q| q.routing_step_seq)
            })
            .unwrap_or(10);
        (stn, seq)
    };

    let mut qe = state
        .inner
        .quality_engine
        .write()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // Resolve matching InspectionPlan and characteristic ID + unit.
    let char_needle = req.characteristic.trim();
    let (plan_id, char_id, char_unit) = {
        let explicit_plan = req
            .plan_id
            .as_deref()
            .map(InspectionPlanId::new)
            .and_then(|pid| qe.plan(&pid).cloned());
        let default_plan = qe
            .plan(&InspectionPlanId::new(format!("QP-MES-{}", order.part_id)))
            .cloned();

        let matched = explicit_plan
            .or(default_plan)
            .and_then(|plan| {
                plan.characteristics
                    .iter()
                    .find(|c| {
                        c.id.eq_ignore_ascii_case(char_needle)
                            || c.name.eq_ignore_ascii_case(char_needle)
                    })
                    .map(|c| (plan.id.clone(), c.id.clone(), c.unit))
            });

        if let Some(found) = matched {
            found
        } else {
            // Auto-register a dedicated in-process QA plan for this custom characteristic with exact limits.
            let unit = parse_unit_flex(req.unit.as_deref());
            let nominal = req.nominal.unwrap_or_else(|| Decimal::from(10));
            let tol_minus = req.tol_minus.unwrap_or_else(|| Decimal::from(-1));
            let tol_plus = req.tol_plus.unwrap_or_else(|| Decimal::from(1));
            let custom_plan_id = InspectionPlanId::new(format!(
                "QP-MES-{}-{}",
                order.part_id,
                char_needle.replace([' ', '/', ':'], "_")
            ));
            let mut ch = Characteristic::bilateral(
                char_needle,
                format!("Shop-Floor Characteristic {char_needle}"),
                nominal,
                tol_minus,
                tol_plus,
                unit,
            );
            ch.critical = true;
            let _ = qe.register_plan(InspectionPlan {
                id: custom_plan_id.clone(),
                part_id: order.part_id.clone(),
                revision: order.revision.clone(),
                stage: InspectionStage::InProcess,
                title: format!("In-Process QA Plan ({char_needle})"),
                characteristics: vec![ch],
                required_digital_checks: Vec::new(),
                atex_certificate_ref: None,
            });
            (custom_plan_id, char_needle.to_string(), unit)
        }
    };

    let measured_at = Utc::now();
    let inspection_id = format!(
        "INSP-MES-{}-{}",
        order.id,
        measured_at.timestamp_millis()
    );
    let outcome = mes
        .record_station_measurement(
            &*store,
            &mut qe,
            &actor,
            StationMeasurementInput {
                inspection_id,
                station_id,
                work_order_id: wo_id,
                routing_step_seq,
                next_step_seq: None,
                plan_id,
                parent_serial,
                lot_id: None,
                measured_at,
                storage_location: StorageLocation::new(
                    req.storage_location
                        .unwrap_or_else(|| "FG01".to_string()),
                ),
                affected_qty: Qty::new(req.affected_qty.unwrap_or(Decimal::ONE), Unit::Ea),
                git_commit: order.git_commit.clone(),
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: char_id,
                    sample_no: 1,
                    measured: Qty::new(req.measured_value, char_unit),
                    is_coupon: false,
                    gauge_id: req.gauge_id.or_else(|| Some("MES-KIOSK-GAUGE-01".into())),
                    notes: Some("Recorded via /api/mes/qa".into()),
                }],
                digital_checks: Vec::new(),
                fail_severity: None,
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .map_err(map_erp_err)?;

    let emitted = state.broadcast_events_since(before_seq);
    ok_json(json!({
        "verdict": outcome.verdict,
        "locked": outcome.verdict == InspectionVerdict::Fail,
        "gate": outcome.gate,
        "inspection": outcome.inspection,
        "ncr": outcome.ncr,
        "ncr_journal_entry": outcome.ncr_journal_entry,
        "quarantine_intent": outcome.quarantine_intent,
        "unlocked_next_step_seq": outcome.unlocked_next_step_seq,
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 4. Plant Maintenance (`crates/maintenance`)
// ============================================================================

fn discover_pm_plants(state: &AppState) -> Vec<PlantId> {
    let store = state.store();
    let mut set: BTreeSet<PlantId> = BTreeSet::new();
    if let Ok(events) = store.query(&EventFilter {
        aggregate_type: Some("pm".to_string()),
        ..Default::default()
    }) {
        for ev in events {
            if let Some(p) = ev.plant {
                set.insert(p);
            }
        }
    }
    for eq in &state.inner.phase2_snapshot.maintenance.equipment {
        set.insert(eq.plant.clone());
    }
    for p in &state.inner.snapshot.plants {
        set.insert(p.id.clone());
    }
    set.into_iter().collect()
}

#[derive(Debug, Deserialize)]
struct MaintenanceOverviewQuery {
    plant: Option<String>,
    as_of: Option<String>,
}

async fn api_maintenance_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<MaintenanceOverviewQuery>,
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

    let as_of = match q.as_of.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("invalid as_of date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => Utc::now().date_naive(),
    };

    let target_plants: Vec<PlantId> = match &plant_filter {
        Some(p) => vec![p.clone()],
        None => discover_pm_plants(&state),
    };

    let mut equipment = Vec::new();
    let mut meter_readings = Vec::new();
    let mut pm_plans = Vec::new();
    let mut orders = Vec::new();
    let mut due_evaluations = Vec::new();
    let mut active_outages = Vec::new();
    let mut pm_event_count = 0usize;

    for plant in &target_plants {
        let plant_events = store
            .query(&EventFilter {
                plant: Some(plant.clone()),
                aggregate_type: Some("pm".to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err)?;
        pm_event_count += plant_events.len();
        if plant_events.is_empty() {
            continue;
        }
        let reg = MaintenanceRegistry::replay(&*store, plant).map_err(map_erp_err)?;
        for (eq_id, eq) in reg.all_equipment() {
            equipment.push(eq.clone());
            meter_readings.extend_from_slice(reg.meter_readings(eq_id));
        }
        pm_plans.extend(reg.pm_plans().values().cloned());
        orders.extend(reg.orders().values().cloned());
        due_evaluations.extend(reg.preview_due_pm_plans(as_of));
        active_outages.extend(reg.export_aps_outages_for_work_centers(
            &state.inner.snapshot.work_centers,
            as_of - Duration::days(30),
            as_of + Duration::days(90),
        ));
    }

    // Fallback gracefully to phase2_state.json when EventStore has no `pm.*` events yet.
    if pm_event_count == 0 && !state.inner.phase2_snapshot.maintenance.equipment.is_empty() {
        let snap = &state.inner.phase2_snapshot.maintenance;
        equipment = snap
            .equipment
            .iter()
            .filter(|e| plant_filter.as_ref().is_none_or(|p| &e.plant == p))
            .cloned()
            .collect();
        meter_readings = snap.meter_readings.clone();
        pm_plans = snap.pm_plans.clone();
        orders = snap.orders.clone();
        due_evaluations = snap.due_evaluations.clone();
    }

    let active_breakdowns: Vec<_> = orders
        .iter()
        .filter(|o| o.kind == MaintenanceOrderKind::Breakdown && o.status.is_open())
        .cloned()
        .collect();
    let due_pm_orders: Vec<_> = orders
        .iter()
        .filter(|o| o.kind != MaintenanceOrderKind::Breakdown && o.status.is_open())
        .cloned()
        .collect();

    ok_json(json!({
        "as_of": as_of,
        "plants": target_plants,
        "equipment": equipment,
        "meter_readings": meter_readings,
        "pm_plans": pm_plans,
        "orders": orders,
        "due_pm_orders": due_pm_orders,
        "due_evaluations": due_evaluations,
        "active_breakdowns": active_breakdowns,
        "active_outages": active_outages,
        "pm_event_count": pm_event_count,
    }))
}

fn find_registry_for_equipment(
    state: &AppState,
    equipment_id: &EquipmentId,
    plant_hint: Option<&str>,
) -> Result<MaintenanceRegistry, (StatusCode, Json<Value>)> {
    let store = state.store();
    let candidates: Vec<PlantId> = match plant_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => vec![PlantId::new(p)],
        None => discover_pm_plants(state),
    };
    for plant in candidates {
        let reg = MaintenanceRegistry::replay(&*store, &plant).map_err(map_erp_err)?;
        if reg.equipment(equipment_id).is_some() {
            return Ok(reg);
        }
    }
    Err(err_json(
        StatusCode::NOT_FOUND,
        format!("equipment '{equipment_id}' not found in Plant Maintenance registry"),
    ))
}

#[derive(Debug, Deserialize)]
struct MeterHttpRequest {
    equipment_id: String,
    #[serde(default)]
    plant: Option<String>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    delta_hours: Decimal,
    #[serde(default)]
    delta_cycles: u64,
    #[serde(default)]
    reading_date: Option<NaiveDate>,
}

async fn api_maintenance_meter(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MeterHttpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let eq_id = EquipmentId::new(req.equipment_id);
    let mut reg = find_registry_for_equipment(&state, &eq_id, req.plant.as_deref())?;

    // Default reading_date to max(last_meter_date, today) so monotonic date validation always succeeds.
    let reading_date = req.reading_date.unwrap_or_else(|| {
        let today = Utc::now().date_naive();
        reg.equipment(&eq_id)
            .and_then(|e| e.last_meter_date)
            .map(|last| last.max(today))
            .unwrap_or(today)
    });

    let before_seq = store.latest_seq().unwrap_or(0);
    let outcome = reg
        .record_meter_reading(
            &*store,
            &actor,
            &eq_id,
            req.delta_hours,
            req.delta_cycles,
            reading_date,
        )
        .map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);
    let due_evaluations = reg.preview_due_pm_plans(reading_date);

    ok_json(json!({
        "equipment": outcome.equipment,
        "reading": outcome.reading,
        "spawned_orders": outcome.spawned_orders,
        "due_evaluations": due_evaluations,
        "events_emitted": emitted.len(),
    }))
}

#[derive(Debug, Deserialize)]
struct BreakdownHttpRequest {
    equipment_id: String,
    #[serde(default)]
    plant: Option<String>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    duration_hours: Decimal,
    reason: String,
    #[serde(default)]
    failure_mode: Option<String>,
    #[serde(default)]
    reported_date: Option<NaiveDate>,
    #[serde(default)]
    waiting_for_parts: bool,
    #[serde(default)]
    technician_cost_center: Option<String>,
    #[serde(default)]
    currency: Option<String>,
}

/// Converts [`BreakdownCtpImpact`] into JSON safely (replacing the tuple-keyed
/// `BTreeMap<(WorkCenterId, NaiveDate), u32>` with a structured array so `serde_json` never fails).
fn serialize_ctp_impact(impact: &BreakdownCtpImpact) -> Value {
    let overrides: Vec<Value> = impact
        .applied_capacity_overrides
        .iter()
        .map(|((wc_id, d), cap)| {
            json!({
                "work_center_id": wc_id,
                "date": d,
                "reduced_capacity_minutes": cap,
            })
        })
        .collect();
    json!({
        "planning_date": impact.planning_date,
        "applied_outages": impact.applied_outages,
        "applied_capacity_overrides": overrides,
        "baseline_schedule": impact.baseline_schedule,
        "impacted_schedule": impact.impacted_schedule,
        "delayed_orders": impact.delayed_orders,
        "outage_exceptions": impact.outage_exceptions,
        "max_slip_days": impact.max_slip_days,
        "newly_late_orders": impact.newly_late_orders,
    })
}

async fn api_maintenance_breakdown(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BreakdownHttpRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let eq_id = EquipmentId::new(req.equipment_id);
    let mut reg = find_registry_for_equipment(&state, &eq_id, req.plant.as_deref())?;

    if req.duration_hours <= Decimal::ZERO {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "duration_hours must be positive",
        ));
    }

    let eq = reg
        .equipment(&eq_id)
        .cloned()
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, format!("equipment '{eq_id}' not found")))?;

    let downtime_minutes = (req.duration_hours * Decimal::from(60))
        .ceil()
        .to_u32()
        .unwrap_or(480)
        .max(1);
    let span_days = downtime_minutes.div_ceil(480).max(1);

    let snap = &state.inner.snapshot;
    let planning_date = snap
        .mrp_input
        .as_ref()
        .map(|m| m.planning_date)
        .unwrap_or_else(|| Utc::now().date_naive());
    let reported_date = req.reported_date.unwrap_or(planning_date);
    let estimated_repair_end = reported_date + Duration::days(i64::from(span_days) - 1);

    let currency = match req.currency.as_deref() {
        Some(c) => Currency::new(c).map_err(map_erp_err)?,
        None => snap
            .companies
            .iter()
            .find(|c| c.code == eq.company)
            .map(|c| c.functional_currency)
            .unwrap_or(Currency::USD),
    };

    let before_seq = store.latest_seq().unwrap_or(0);
    let outcome = reg
        .report_breakdown(
            &*store,
            &actor,
            ReportBreakdownInput {
                order_id: None,
                equipment_id: eq_id,
                reported_date,
                estimated_repair_end,
                estimated_downtime_minutes: downtime_minutes,
                failure_mode: req
                    .failure_mode
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Unplanned Equipment Breakdown".into()),
                description: req.reason,
                technician_cost_center: CostCenter::new(
                    req.technician_cost_center
                        .unwrap_or_else(|| "CC-MAINT-01".into()),
                ),
                currency,
                spare_reservations: Vec::new(),
                waiting_for_parts: req.waiting_for_parts,
            },
        )
        .map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);

    // Run REAL `bomcad-mrp` finite-capacity APS CTP impact simulation!
    let ctp_impact = if let Some(aps_cfg) = snap
        .build_aps_config(Some(&eq.plant))
        .or_else(|| snap.build_aps_config(None))
    {
        let (planned_orders, pegging_links) = snap
            .mrp_input
            .as_ref()
            .and_then(|m| run_mrp(m).ok())
            .map(|o| (o.planned_orders, o.pegging_links))
            .unwrap_or_default();
        let horizon_from = planning_date.min(reported_date);
        let horizon_to = estimated_repair_end.max(planning_date) + Duration::days(120);
        let impact = reg
            .simulate_breakdown_ctp_impact(
                planning_date,
                &aps_cfg,
                &planned_orders,
                &pegging_links,
                horizon_from,
                horizon_to,
            )
            .map_err(map_erp_err)?;
        Some(serialize_ctp_impact(&impact))
    } else {
        None
    };

    ok_json(json!({
        "order": outcome.order,
        "equipment": outcome.equipment,
        "ctp_impact": ctp_impact,
        "events_emitted": emitted.len(),
    }))
}

// ============================================================================
// 5. Enterprise Wire Protocols (`crates/wire`)
// ============================================================================

async fn api_wire_samples(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    ok_json(collect_wire_samples(&state))
}

#[derive(Debug, Deserialize)]
struct WireParseRequest {
    #[serde(default = "default_auto")]
    protocol: String,
    payload: String,
}

fn default_auto() -> String {
    "auto".to_string()
}

async fn api_wire_parse(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<WireParseRequest>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let parsed = parse_wire_payload(&req.protocol, &req.payload).map_err(map_erp_err)?;
    ok_json(parsed)
}

// ============================================================================
// 6. Agentic ERP Copilots & Human Approval Queue (`crates/copilots`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct CopilotQueueQuery {
    status: Option<String>,
    copilot: Option<String>,
    company: Option<String>,
}

async fn api_copilots_queue(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<CopilotQueueQuery>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::ReadAll, &default_co, None).map_err(map_rbac_err)?;

    let view = inspect_approval_queue(
        &*store,
        q.status.as_deref(),
        q.copilot.as_deref(),
        q.company.as_deref(),
    )
    .map_err(map_erp_err)?;
    ok_json(view)
}

async fn api_copilots_run_shortage(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<RunShortageCopilotInput>>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let input = body.map(|b| b.0).unwrap_or_default();
    let scope_co = input
        .company
        .as_deref()
        .map(CompanyCode::new)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    let scope_plant = input.plant.as_deref().map(PlantId::new);
    // Allows Role::Agent (`Permission::WriteDraft`) as well as human planners/admins!
    authorize(&actor, Permission::WriteDraft, &scope_co, scope_plant.as_ref())
        .map_err(map_rbac_err)?;

    let before_seq = store.latest_seq().unwrap_or(0);
    let report =
        run_shortage_copilot_live(&state, &*store, &actor, &input).map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);
    let queue_summary = ApprovalQueue::replay(&*store)
        .map_err(map_erp_err)?
        .summary();

    ok_json(json!({
        "report": report,
        "queue_summary": queue_summary,
        "events_emitted": emitted.len(),
    }))
}

async fn api_copilots_run_invoice_match(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<RunInvoiceMatchInput>>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let input = body.map(|b| b.0).unwrap_or_default();
    let scope_co = input
        .company
        .as_deref()
        .map(CompanyCode::new)
        .unwrap_or_else(|| state.inner.snapshot.default_company(&*store));
    let scope_plant = input.plant.as_deref().map(PlantId::new);
    authorize(&actor, Permission::WriteDraft, &scope_co, scope_plant.as_ref())
        .map_err(map_rbac_err)?;

    let before_seq = store.latest_seq().unwrap_or(0);
    let report =
        run_invoice_match_copilot_live(&state, &*store, &actor, &input).map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);
    let queue_summary = ApprovalQueue::replay(&*store)
        .map_err(map_erp_err)?
        .summary();

    ok_json(json!({
        "report": report,
        "queue_summary": queue_summary,
        "events_emitted": emitted.len(),
    }))
}

async fn api_copilots_run_sap_repair(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize(&actor, Permission::WriteDraft, &default_co, None).map_err(map_rbac_err)?;

    let before_seq = store.latest_seq().unwrap_or(0);
    let report = run_sap_repair_copilot_live(&state, &*store, &actor).map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);
    let queue_summary = ApprovalQueue::replay(&*store)
        .map_err(map_erp_err)?
        .summary();

    ok_json(json!({
        "report": report,
        "queue_summary": queue_summary,
        "events_emitted": emitted.len(),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ApproveProposalRequest {
    #[serde(default, alias = "decision_note")]
    note: Option<String>,
}

async fn api_copilots_proposal_approve(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<ApproveProposalRequest>>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let note = body.and_then(|b| b.0.note);

    let before_seq = store.latest_seq().unwrap_or(0);
    let mut queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    // Strictly enforces human RBAC: Role::Agent receives ErpError::Unauthorized -> HTTP 403!
    let proposal = queue
        .approve(&*store, &id, &actor, note)
        .map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);

    ok_json(json!({
        "proposal": proposal,
        "queue_summary": queue.summary(),
        "events_emitted": emitted.len(),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct RejectProposalRequest {
    #[serde(default, alias = "note", alias = "decision_note")]
    reason: Option<String>,
}

async fn api_copilots_proposal_reject(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<RejectProposalRequest>>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();
    let reason = body
        .and_then(|b| b.0.reason)
        .unwrap_or_else(|| "Rejected by human reviewer".into());

    let before_seq = store.latest_seq().unwrap_or(0);
    let mut queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    // Strictly enforces human RBAC: Role::Agent receives ErpError::Unauthorized -> HTTP 403!
    let proposal = queue
        .reject(&*store, &id, &actor, reason)
        .map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);

    ok_json(json!({
        "proposal": proposal,
        "queue_summary": queue.summary(),
        "events_emitted": emitted.len(),
    }))
}

async fn api_copilots_proposal_execute(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let actor = extract_actor(&headers, &state.inner.default_actor).map_err(map_rbac_err)?;
    let store = state.store();

    let before_seq = store.latest_seq().unwrap_or(0);
    let mut queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    // Strictly enforces human RBAC (Role::Agent -> 403) AND idempotency (double-execute -> 409)!
    let proposal = queue.execute(&*store, &id, &actor).map_err(map_erp_err)?;
    let emitted = state.broadcast_events_since(before_seq);

    ok_json(json!({
        "proposal": proposal,
        "queue_summary": queue.summary(),
        "events_emitted": emitted.len(),
    }))
}
