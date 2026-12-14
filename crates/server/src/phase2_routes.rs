use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bomcad_copilots::ApprovalQueue;
use bomcad_erp_core::{
    Actor, CompanyCode, CostCenter, Currency, ErpError, EventFilter, EventStore, LotId, PartId,
    Permission, PlantId, Qty, SerialNo, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::StockBucket;
use bomcad_maintenance::{
    BreakdownCtpImpact, EquipmentId, MaintenanceOrderKind, MaintenanceRegistry,
    ReportBreakdownInput,
};
use bomcad_mes::{
    ChildLotOrSerial, CompleteOperationInput, ComponentScanMetadata, ExecutionKey,
    MAX_MACHINE_RATIO, MesEngine, OperationExecutionStatus, OperationGate, PauseOperationInput,
    ResumeOperationInput, StartOperationInput, StationId, StationMeasurementInput,
};
use bomcad_mrp::run_mrp;
use bomcad_ops::WorkOrderId;
use bomcad_quality::InspectionVerdict;
use bomcad_quality::{InspectionPlanId, PhysicalMeasurement};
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
    build_scoped_aps_config, decimal_from_json, deserialize_decimal_flex,
    deserialize_opt_decimal_flex, safe_join_under, scope_mrp_input_for_actor,
};
use crate::phase2_ops::{
    RunInvoiceMatchInput, RunShortageCopilotInput, build_docs_catalog_for_actor,
    collect_wire_samples_for_actor, inspect_approval_queue_for_actor,
    load_or_generate_pdf_for_actor, parse_wire_payload, run_invoice_match_copilot_live,
    run_sap_repair_copilot_live, run_shortage_copilot_live, summarize_queue_for_actor,
};
use crate::rbac::{authorize, authorize_any_company, extract_actor_for_state};
use crate::state::{AppState, verify_confined_real_dir};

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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let docs = build_docs_catalog_for_actor(&state, &actor);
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

    match load_or_generate_pdf_for_actor(&state, &actor, &kind) {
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

fn plant_allowed_for_actor(state: &AppState, actor: &Actor, plant: &PlantId) -> bool {
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    let co = state.company_for_plant(plant).unwrap_or(default_co);
    actor.can_access_scope(&co, Some(plant))
}

async fn api_wms_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PlantQuery>,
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

    let target_plants: Vec<PlantId> = match &plant_filter {
        Some(p) => {
            let owner_co = state
                .company_for_plant(p)
                .unwrap_or_else(|| default_co.clone());
            authorize(&actor, Permission::ReadAll, &owner_co, Some(p)).map_err(map_rbac_err)?;
            vec![p.clone()]
        }
        None => {
            authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
                .map_err(map_rbac_err)?;
            discover_wms_plants(&state)
                .into_iter()
                .filter(|p| plant_allowed_for_actor(&state, &actor, p))
                .collect()
        }
    };
    let allowed_plant_set: BTreeSet<PlantId> = target_plants.iter().cloned().collect();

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
            .filter(|b| allowed_plant_set.contains(&b.plant))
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
            .filter(|w| allowed_plant_set.contains(&w.plant))
            .cloned()
            .collect();
        handling_units = snap
            .handling_units
            .iter()
            .filter(|h| allowed_plant_set.contains(&h.plant))
            .cloned()
            .collect();
        let hu_ids: BTreeSet<_> = handling_units.iter().map(|h| h.sscc18.clone()).collect();
        manifests = snap
            .manifests
            .iter()
            .filter(|m| m.handling_units.iter().any(|h| hu_ids.contains(&h.sscc18)))
            .cloned()
            .collect();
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    let explicit_plant = body
        .get("plant")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let supplied_company = body
        .get("company")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);

    let opt_cmd_norm = body
        .get("command")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase().replace(['-', '_'], ""));
    let required_perm = if opt_cmd_norm.as_deref() == Some("parsebarcode") {
        Permission::ReadAll
    } else {
        Permission::PostStock
    };

    // Enforce base permission + company/plant scope BEFORE field validation (400).
    authorize_any_company(&actor, required_perm, &known, &default_co).map_err(map_rbac_err)?;
    if let Some(ref co) = supplied_company {
        authorize(&actor, required_perm, co, explicit_plant.as_ref()).map_err(map_rbac_err)?;
    }
    if let Some(ref pl) = explicit_plant {
        let owner = state
            .company_for_plant(pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, required_perm, &owner, Some(pl)).map_err(map_rbac_err)?;
    }

    let raw_cmd = body
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                "missing `command` (ParseBarcode, ConfirmPutaway, ConfirmPick, CycleCountScan, PackToHandlingUnit, ShipHandlingUnit)",
            )
        })?;
    let cmd_norm = raw_cmd.trim().to_ascii_lowercase().replace(['-', '_'], "");

    let plant = explicit_plant
        .or_else(|| discover_wms_plants(&state).into_iter().next())
        .unwrap_or_else(|| PlantId::new("US-01"));

    // Derive owning company authoritatively from `plant` so callers cannot spoof `company: "US01"`
    // while targeting a foreign plant (e.g. `plant: "DE-01"`).
    let authoritative_company = state.company_for_plant(&plant);
    let company = match (supplied_company, authoritative_company) {
        (Some(supplied), Some(owner)) => {
            authorize(&actor, required_perm, &owner, Some(&plant)).map_err(map_rbac_err)?;
            authorize(&actor, required_perm, &supplied, None).map_err(map_rbac_err)?;
            if supplied != owner {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "plant '{}' belongs to company '{}', which disagrees with supplied company '{}'",
                        plant, owner, supplied
                    ),
                ));
            }
            owner
        }
        (None, Some(owner)) => {
            authorize(&actor, required_perm, &owner, Some(&plant)).map_err(map_rbac_err)?;
            owner
        }
        (Some(supplied), None) => {
            authorize(&actor, required_perm, &supplied, Some(&plant)).map_err(map_rbac_err)?;
            supplied
        }
        (None, None) => {
            authorize(&actor, required_perm, &default_co, Some(&plant)).map_err(map_rbac_err)?;
            default_co
        }
    };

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

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);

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
                .filter(|v| !v.is_null())
                .map(|v| {
                    decimal_from_json(v)
                        .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("invalid weight_kg: {e}")))
                })
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let volume_m3 = body
                .get("volume_m3")
                .filter(|v| !v.is_null())
                .map(|v| {
                    decimal_from_json(v)
                        .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("invalid volume_m3: {e}")))
                })
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let is_hazmat = match body.get("is_hazmat") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(other) => {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        format!("invalid `is_hazmat`: expected boolean, got {other}"),
                    ));
                }
            };
            let expiry_date = match body.get("expiry_date") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").map_err(|e| {
                            err_json(
                                StatusCode::BAD_REQUEST,
                                format!("invalid `expiry_date` '{trimmed}': expected YYYY-MM-DD ({e})"),
                            )
                        })?)
                    }
                }
                Some(other) => {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        format!("invalid `expiry_date`: expected YYYY-MM-DD string, got {other}"),
                    ));
                }
            };

            let explicit_bucket = body.get("bucket").filter(|v| !v.is_null());
            let explicit_unit = match body.get("unit") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(parse_unit_flex(Some(trimmed)))
                    }
                }
                Some(other) => {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        format!("invalid `unit`: expected string, got {other}"),
                    ));
                }
            };

            let (bucket, unit) = if explicit_bucket.is_none() || explicit_unit.is_none() {
                let proj = WmsProjection::replay(&*store, &plant).map_err(map_wms_err)?;
                let bucket = match explicit_bucket {
                    Some(v) => parse_stock_bucket_flex(Some(v))?,
                    None => {
                        let bin = proj
                            .resolve_bin_barcode(&bin_barcode)
                            .ok_or_else(|| WmsError::UnknownBinBarcode(bin_barcode.clone()))
                            .map_err(map_wms_err)?;
                        match bin.zone {
                            WarehouseZone::QuarantineZone => StockBucket::Quarantine,
                            _ => StockBucket::Unrestricted,
                        }
                    }
                };
                let unit = match explicit_unit {
                    Some(u) => u,
                    None => proj
                        .pool_units
                        .get(&(part_id.clone(), bucket.clone(), lot_id.clone()))
                        .copied()
                        .unwrap_or(Unit::Ea),
                };
                (bucket, unit)
            } else {
                (
                    parse_stock_bucket_flex(explicit_bucket)?,
                    explicit_unit.expect("checked is_some"),
                )
            };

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
                        expiry_date,
                        is_hazmat,
                    },
                )
                .map_err(map_wms_err)?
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

    state.preserve_private_permissions();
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    let mes = replay_live_mes(&state)?;
    let cached_overlays = &state.inner.phase2_snapshot.mes.clearance_overlays;

    let mut allowed_station_ids: BTreeSet<StationId> = BTreeSet::new();
    let mut stations_view = Vec::new();
    for (stn_id, station) in mes.stations() {
        if !actor.can_access_scope(&station.company, Some(&station.plant)) {
            continue;
        }
        allowed_station_ids.insert(stn_id.clone());
        let queue_items: Vec<Value> = mes
            .queue_for_station(stn_id)
            .into_iter()
            .filter(|item| {
                mes.work_order(&item.work_order_id).is_none_or(|wo| {
                    actor.can_access_scope(&wo.company, Some(&wo.plant))
                })
            })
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
                        // Compute live 3D `bomcad-fit` clearance overlay from workspace `.mesh`/`.glb`/`.gltf`
                        // inside a verified non-symlinked `<workspace>/cad/` directory only.
                        let rel = item.scene_mesh_filename.as_deref()?;
                        let basename = Path::new(rel).file_name()?.to_str()?;
                        let lower = basename.to_ascii_lowercase();
                        if !(lower.ends_with(".mesh")
                            || lower.ends_with(".glb")
                            || lower.ends_with(".gltf"))
                        {
                            return None;
                        }
                        let canon_ws = std::fs::canonicalize(&state.inner.workspace)
                            .unwrap_or_else(|_| state.inner.workspace.clone());
                        let cad_dir = canon_ws.join("cad");
                        let real_cad = verify_confined_real_dir(&cad_dir, &canon_ws)?;
                        let mesh_path = safe_join_under(&real_cad, basename)?;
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

    let wo_allowed = |wo_id: &WorkOrderId| -> bool {
        if let Some(wo) = mes.work_order(wo_id) {
            return actor.can_access_scope(&wo.company, Some(&wo.plant));
        }
        if let Some(wo) = state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| &w.id == wo_id)
        {
            return actor.can_access_scope(&wo.company, Some(&wo.plant));
        }
        false
    };

    let all_executions: Vec<_> = mes
        .executions()
        .values()
        .filter(|e| allowed_station_ids.contains(&e.station_id) || wo_allowed(&e.work_order_id))
        .cloned()
        .collect();
    let all_gates: Vec<Value> = mes
        .gates()
        .iter()
        .filter(|(k, _)| wo_allowed(&k.work_order_id))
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
                        .filter(|link| {
                            link.get("work_order_id")
                                .and_then(Value::as_str)
                                .is_some_and(|w| wo_allowed(&WorkOrderId::new(w)))
                        })
                        .cloned()
                        .collect()
                })
        })
        .unwrap_or_default();
    let quarantine_intents: Vec<_> = mes
        .quarantine_intents()
        .iter()
        .filter(|q| actor.can_access_scope(&q.company, Some(&q.plant)))
        .cloned()
        .collect();
    let all_frozen: Vec<_> = mes
        .all_frozen_as_built()
        .values()
        .filter(|f| actor.can_access_scope(&f.company, Some(&f.plant)))
        .cloned()
        .collect();
    let visible_overlays: Vec<_> = cached_overlays
        .iter()
        .filter(|ov| {
            allowed_station_ids.contains(&ov.station_id) || wo_allowed(&ov.work_order_id)
        })
        .cloned()
        .collect();

    ok_json(json!({
        "stations": stations_view,
        "executions": all_executions,
        "gates": all_gates,
        "genealogy_links": all_genealogy,
        "quarantine_intents": quarantine_intents,
        "frozen_as_built": all_frozen,
        "clearance_overlays": visible_overlays,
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

fn ensure_mes_base_write_access(
    state: &AppState,
    store: &dyn EventStore,
    actor: &Actor,
) -> Result<(), (StatusCode, Json<Value>)> {
    let known = state.inner.snapshot.known_companies(store);
    let default_co = state.inner.snapshot.default_company(store);
    let perm = if actor.has_permission(Permission::ReleaseProduction) {
        Permission::ReleaseProduction
    } else if actor.has_permission(Permission::PostStock) {
        Permission::PostStock
    } else {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "release_production|post_stock".into(),
                company: default_co.to_string(),
            }
            .to_string(),
        ));
    };
    authorize_any_company(actor, perm, &known, &default_co).map_err(map_rbac_err)?;
    Ok(())
}

fn ensure_mes_write_scope(
    actor: &Actor,
    company: &CompanyCode,
    plant: &PlantId,
) -> Result<(), (StatusCode, Json<Value>)> {
    let has_perm = actor.has_permission(Permission::ReleaseProduction)
        || actor.has_permission(Permission::PostStock);
    if !has_perm || !actor.can_access_scope(company, Some(plant)) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "release_production|post_stock".into(),
                company: company.to_string(),
            }
            .to_string(),
        ));
    }
    Ok(())
}

fn check_mes_gate_not_blocked(
    mes: &MesEngine,
    wo_id: &WorkOrderId,
    parent_serial: Option<&SerialNo>,
    step_seq: Option<u32>,
) -> Result<(), (StatusCode, Json<Value>)> {
    for (k, gate) in mes.gates() {
        if &k.work_order_id != wo_id {
            continue;
        }
        if let Some(sn) = parent_serial
            && k.parent_serial.as_ref().is_some_and(|ks| ks != sn)
        {
            continue;
        }
        if let Some(seq) = step_seq
            && k.routing_step_seq > seq
        {
            continue;
        }
        match gate {
            OperationGate::BlockedByNcr(ncr_id) => {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation blocked by open NCR '{ncr_id}' on work order '{wo_id}' step {} (serial {:?}); QA MRB disposition required",
                        k.routing_step_seq,
                        k.parent_serial.as_ref().map(|s| s.as_str())
                    ),
                ));
            }
            OperationGate::RejectedByMrb {
                ncr_id,
                disposition,
            } => {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation permanently blocked by MRB {:?} disposition on NCR '{ncr_id}' for work order '{wo_id}' step {}",
                        disposition, k.routing_step_seq
                    ),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

async fn api_mes_operation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MesOperationHttpRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    // 1. Enforce base write permission + company scope BEFORE field validation (400/404).
    ensure_mes_base_write_access(&state, &*store, &actor)?;

    let mut mes = replay_live_mes(&state)?;
    let station_id = StationId::new(req.station_id);
    if let Some(st) = mes.station(&station_id) {
        ensure_mes_write_scope(&actor, &st.company, &st.plant)?;
    }

    // 2. Validate `action` BEFORE any store reads/writes so invalid actions never leave side effects.
    let action_norm = req.action.trim().to_ascii_lowercase();
    if !matches!(action_norm.as_str(), "start" | "pause" | "resume" | "complete") {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!(
                "unknown MES operation action '{}'; expected start, pause, resume, or complete",
                action_norm
            ),
        ));
    }

    let wo_id = WorkOrderId::new(req.work_order_id);
    let parent_serial = req
        .parent_serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SerialNo::new);
    let ts = req.timestamp.unwrap_or_else(Utc::now);

    // 3. Resolve station and authorize work order + matching company/plant scope BEFORE any mutation.
    let Some(station) = mes.station(&station_id).cloned() else {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            format!("MES station '{station_id}' not found"),
        ));
    };
    ensure_mes_write_scope(&actor, &station.company, &station.plant)?;

    let pending_snapshot_wo = if mes.work_order(&wo_id).is_none() {
        state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| w.id == wo_id)
            .cloned()
    } else {
        None
    };

    let resolved_wo = mes
        .work_order(&wo_id)
        .cloned()
        .or_else(|| pending_snapshot_wo.clone());
    if let Some(ref wo) = resolved_wo {
        ensure_mes_write_scope(&actor, &wo.company, &wo.plant)?;
        if wo.company != station.company || wo.plant != station.plant {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!(
                    "work order '{}' ({}/{}) does not match MES station '{}' ({}/{})",
                    wo.id, wo.company, wo.plant, station.station_id, station.company, station.plant
                ),
            ));
        }
    }

    // 3. Validate action preconditions BEFORE persisting any `mes.work_order_registered` or
    // `mes.station_logged_in` side-effect events.
    let key = ExecutionKey::new(wo_id.clone(), parent_serial.clone(), req.operation_seq);
    match action_norm.as_str() {
        "start" => {
            if mes.executions().values().any(|ex| {
                ex.station_id == station_id && ex.status == OperationExecutionStatus::Running
            }) {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "station '{station_id}' already has a Running operation; pause or complete it first"
                    ),
                ));
            }
            check_mes_gate_not_blocked(&mes, &wo_id, parent_serial.as_ref(), Some(req.operation_seq))?;
            if let Some(existing) = mes.execution(&key) {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation {} step {} (serial {:?}) already exists in status {:?}; use resume if paused",
                        existing.work_order_id,
                        existing.routing_step_seq,
                        existing.parent_serial.as_ref().map(|s| s.as_str()),
                        existing.status
                    ),
                ));
            }
            if let Some(ratio) = req.machine_ratio
                && (ratio < Decimal::ZERO || ratio > MAX_MACHINE_RATIO)
            {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "machine_ratio must be between 0 and {MAX_MACHINE_RATIO}, got {ratio}"
                    ),
                ));
            }
            let in_dispatch_queue = mes
                .queue_for_station(&station_id)
                .iter()
                .any(|q| q.work_order_id == wo_id && q.routing_step_seq == req.operation_seq);
            if !in_dispatch_queue {
                let Some(ref wo) = resolved_wo else {
                    return Err(err_json(
                        StatusCode::NOT_FOUND,
                        format!(
                            "work order '{wo_id}' is neither dispatched to '{station_id}' nor registered in MES"
                        ),
                    ));
                };
                let rtg_opt = mes.routing(&wo.routing_id).cloned().or_else(|| {
                    state
                        .inner
                        .snapshot
                        .routings
                        .iter()
                        .find(|r| r.id == wo.routing_id)
                        .cloned()
                });
                let Some(rtg) = rtg_opt else {
                    return Err(err_json(
                        StatusCode::NOT_FOUND,
                        format!("routing '{}' for work order '{}' not found", wo.routing_id, wo.id),
                    ));
                };
                let Some(op) = rtg.operation(req.operation_seq) else {
                    return Err(err_json(
                        StatusCode::NOT_FOUND,
                        format!("routing '{}' has no operation seq {}", rtg.id, req.operation_seq),
                    ));
                };
                if op.work_center_id != station.work_center_id {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "operation seq {} belongs to work center '{}', not station '{}' ('{}')",
                            op.seq, op.work_center_id, station.station_id, station.work_center_id
                        ),
                    ));
                }
            }
        }
        "pause" => {
            let current = mes.execution(&key).ok_or_else(|| {
                err_json(
                    StatusCode::NOT_FOUND,
                    format!("operation execution {wo_id} step {} not found", req.operation_seq),
                )
            })?;
            ensure_mes_write_scope(&actor, &current.company, &current.plant)?;
            if current.status != OperationExecutionStatus::Running {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation {} step {} must be Running to pause, got {:?}",
                        current.work_order_id, current.routing_step_seq, current.status
                    ),
                ));
            }
            if let Some(active) = current.intervals.last()
                && ts < active.started_at
            {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "paused_at ({ts}) cannot precede interval started_at ({})",
                        active.started_at
                    ),
                ));
            }
        }
        "resume" => {
            let current = mes.execution(&key).ok_or_else(|| {
                err_json(
                    StatusCode::NOT_FOUND,
                    format!("operation execution {wo_id} step {} not found", req.operation_seq),
                )
            })?;
            ensure_mes_write_scope(&actor, &current.company, &current.plant)?;
            check_mes_gate_not_blocked(&mes, &wo_id, parent_serial.as_ref(), Some(req.operation_seq))?;
            if current.station_id != station_id {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation {} step {} belongs to station '{}', not '{}'",
                        current.work_order_id, current.routing_step_seq, current.station_id, station_id
                    ),
                ));
            }
            if current.status != OperationExecutionStatus::Paused {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation {} step {} must be Paused to resume, got {:?}",
                        current.work_order_id, current.routing_step_seq, current.status
                    ),
                ));
            }
            if mes.executions().values().any(|ex| {
                ex.station_id == current.station_id && ex.status == OperationExecutionStatus::Running
            }) {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "station '{}' already has a Running operation; pause or complete it first",
                        current.station_id
                    ),
                ));
            }
            if let Some(last_pause) = current.pauses.last()
                && ts < last_pause.paused_at
            {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "resumed_at ({ts}) cannot precede paused_at ({})",
                        last_pause.paused_at
                    ),
                ));
            }
        }
        "complete" => {
            let current = mes.execution(&key).ok_or_else(|| {
                err_json(
                    StatusCode::NOT_FOUND,
                    format!("operation execution {wo_id} step {} not found", req.operation_seq),
                )
            })?;
            ensure_mes_write_scope(&actor, &current.company, &current.plant)?;
            check_mes_gate_not_blocked(&mes, &wo_id, parent_serial.as_ref(), Some(req.operation_seq))?;
            if !matches!(
                current.status,
                OperationExecutionStatus::Running | OperationExecutionStatus::Paused
            ) {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "operation {} step {} cannot be completed from status {:?}",
                        current.work_order_id, current.routing_step_seq, current.status
                    ),
                ));
            }
            let good_qty = req.good_qty.unwrap_or(Decimal::ONE);
            let scrap_qty = req.scrap_qty.unwrap_or(Decimal::ZERO);
            if good_qty < Decimal::ZERO || scrap_qty < Decimal::ZERO {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    "good_qty and scrap_qty cannot be negative",
                ));
            }
            let total_qty = good_qty.checked_add(scrap_qty).ok_or_else(|| {
                err_json(
                    StatusCode::BAD_REQUEST,
                    "good_qty + scrap_qty decimal overflow",
                )
            })?;
            if total_qty.is_zero() {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    "good_qty + scrap_qty must be positive",
                ));
            }
        }
        _ => unreachable!(),
    }

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);

    // 4. All preconditions succeeded; now lazily register snapshot WO / login touch kiosk if needed.
    if action_norm == "start"
        && let Some(wo) = pending_snapshot_wo
    {
        let rtg = state
            .inner
            .snapshot
            .routings
            .iter()
            .find(|r| r.id == wo.routing_id)
            .cloned();
        let mes_reg_actor = bomcad_erp_core::Actor {
            id: actor.id.clone(),
            display_name: actor.display_name.clone(),
            roles: vec![bomcad_erp_core::Role::ShopFloorOperator],
            allowed_companies: actor.allowed_companies.clone(),
            allowed_plants: actor.allowed_plants.clone(),
        };
        mes.register_work_order(&*store, &mes_reg_actor, wo, rtg)
            .map_err(map_erp_err)?;
    }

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
        _ => unreachable!(),
    };

    state.preserve_private_permissions();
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    // 1. Enforce base write permission + company scope BEFORE field validation (400/404).
    ensure_mes_base_write_access(&state, &*store, &actor)?;

    let mut mes = replay_live_mes(&state)?;
    let wo_id = WorkOrderId::new(req.work_order_id);

    let pending_snapshot_wo = if mes.work_order(&wo_id).is_none() {
        state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| w.id == wo_id)
            .cloned()
    } else {
        None
    };

    if let Some(existing) = mes.work_order(&wo_id) {
        ensure_mes_write_scope(&actor, &existing.company, &existing.plant)?;
    } else if let Some(ref snap_wo) = pending_snapshot_wo {
        ensure_mes_write_scope(&actor, &snap_wo.company, &snap_wo.plant)?;
    }

    // 2. Validate request inputs and parse child_lot_or_serial BEFORE any store mutation!
    let child = parse_child_lot_or_serial(&req.child_lot_or_serial)?;
    let parent_serial_str = req.parent_serial.trim();
    if parent_serial_str.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "parent_serial must not be empty",
        ));
    }
    let component_part_str = req.component_part.trim();
    if component_part_str.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "component_part must not be empty",
        ));
    }
    let solid_name_str = req.solid_name.trim();
    if solid_name_str.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "solid_name must not be empty",
        ));
    }
    let qty_val = req.qty.unwrap_or(Decimal::ONE);
    if qty_val <= Decimal::ZERO {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!("genealogy qty must be positive, got {qty_val}"),
        ));
    }
    let qty = Qty::new(qty_val, parse_unit_flex(req.unit.as_deref()));
    let parent_serial = SerialNo::new(parent_serial_str);

    // 3. Resolve work order scope BEFORE lazily registering snapshot WO!
    let (wo_company, wo_plant) = if let Some(existing) = mes.work_order(&wo_id) {
        (existing.company.clone(), existing.plant.clone())
    } else if let Some(ref snap_wo) = pending_snapshot_wo {
        (snap_wo.company.clone(), snap_wo.plant.clone())
    } else {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            format!("work order '{wo_id}' not found in MES"),
        ));
    };

    ensure_mes_write_scope(&actor, &wo_company, &wo_plant)?;

    // 3. Validate optional station_id exists, is authorized for actor, and matches WO company/plant!
    let validated_station_id = match req
        .station_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(stn_raw) => {
            let stn_id = StationId::new(stn_raw);
            let stn = mes.station(&stn_id).cloned().ok_or_else(|| {
                err_json(
                    StatusCode::NOT_FOUND,
                    format!("MES station '{stn_id}' not found"),
                )
            })?;
            ensure_mes_write_scope(&actor, &stn.company, &stn.plant)?;
            if stn.company != wo_company || stn.plant != wo_plant {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "MES station '{}' ({}/{}) does not match work order '{}' ({}/{})",
                        stn.station_id, stn.company, stn.plant, wo_id, wo_company, wo_plant
                    ),
                ));
            }
            Some(stn_id)
        }
        None => None,
    };

    check_mes_gate_not_blocked(&mes, &wo_id, Some(&parent_serial), req.routing_step_seq)?;

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);

    // 4. All preconditions succeeded; now lazily register snapshot WO if needed.
    if let Some(wo) = pending_snapshot_wo {
        let rtg = state
            .inner
            .snapshot
            .routings
            .iter()
            .find(|r| r.id == wo.routing_id)
            .cloned();
        let mes_reg_actor = bomcad_erp_core::Actor {
            id: actor.id.clone(),
            display_name: actor.display_name.clone(),
            roles: vec![bomcad_erp_core::Role::ShopFloorOperator],
            allowed_companies: actor.allowed_companies.clone(),
            allowed_plants: actor.allowed_plants.clone(),
        };
        mes.register_work_order(&*store, &mes_reg_actor, wo, rtg)
            .map_err(map_erp_err)?;
    }

    let meta = ComponentScanMetadata {
        station_id: validated_station_id,
        routing_step_seq: req.routing_step_seq,
        description: req.description,
        ..Default::default()
    };

    let outcome = mes
        .bind_component_scan_with_meta(
            &*store,
            &actor,
            &wo_id,
            &parent_serial,
            &PartId::new(component_part_str),
            child,
            qty,
            solid_name_str,
            meta,
        )
        .map_err(map_erp_err)?;

    state.preserve_private_permissions();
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

fn canonical_kiosk_characteristic_alias(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "housing_bore_diameter_mm" => "CH-BORE-DIA",
        "mounting_bolt_torque_nm" => "CH-FLANGE-TORQUE",
        "hipot_dielectric_withstand_v" => "CH-HIPOT-V",
        "shaft_runout_mm" => "CH-SHAFT-RUNOUT",
        _ => raw.trim(),
    }
}

async fn api_mes_qa(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MesQaHttpRequest>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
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

    // Resolve target work order scope FIRST and enforce RBAC BEFORE any mutation to MES or QualityEngine!
    let pending_snapshot_wo = if mes.work_order(&wo_id).is_none() {
        state
            .inner
            .snapshot
            .work_orders
            .iter()
            .find(|w| w.id == wo_id)
            .cloned()
    } else {
        None
    };

    let (wo_company, wo_plant, wo_part_id) = if let Some(existing) = mes.work_order(&wo_id) {
        (
            existing.company.clone(),
            existing.plant.clone(),
            existing.part_id.clone(),
        )
    } else if let Some(ref snap_wo) = pending_snapshot_wo {
        (
            snap_wo.company.clone(),
            snap_wo.plant.clone(),
            snap_wo.part_id.clone(),
        )
    } else {
        // Still enforce base MES QA permission before leaking whether WO exists.
        let known = state.inner.snapshot.known_companies(&*store);
        let default_co = state.inner.snapshot.default_company(&*store);
        let qa_ok = authorize_any_company(&actor, Permission::ManageQuality, &known, &default_co)
            .or_else(|_| authorize_any_company(&actor, Permission::PostStock, &known, &default_co));
        qa_ok.map_err(map_rbac_err)?;
        return Err(err_json(
            StatusCode::NOT_FOUND,
            format!("work order '{wo_id}' not found in MES"),
        ));
    };

    // Strict RBAC check on work order BEFORE mutating MES or QualityEngine!
    bomcad_erp_core::Authorizer::check_any(
        &actor,
        &[
            Permission::ManageQuality,
            Permission::PostStock,
            Permission::ReleaseProduction,
        ],
        &wo_company,
        Some(&wo_plant),
    )
    .map_err(map_erp_err)?;

    // Resolve station_id and routing_step_seq BEFORE registering snapshot WO or mutating anything!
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
                        s.company == wo_company
                            && s.plant == wo_plant
                            && mes
                                .queue_for_station(&s.station_id)
                                .iter()
                                .any(|q| q.work_order_id == wo_id)
                    })
                    .map(|s| s.station_id.clone())
            })
            .or_else(|| {
                mes.stations()
                    .values()
                    .find(|s| s.company == wo_company && s.plant == wo_plant)
                    .map(|s| s.station_id.clone())
            })
            .ok_or_else(|| {
                err_json(
                    StatusCode::NOT_FOUND,
                    format!(
                        "no MES station registered in {wo_company}/{wo_plant} for QA measurement"
                    ),
                )
            })?;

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

    // Authorize station AND require station company/plant == work order company/plant!
    let station = mes.station(&station_id).cloned().ok_or_else(|| {
        err_json(
            StatusCode::NOT_FOUND,
            format!("MES station '{station_id}' not found"),
        )
    })?;
    bomcad_erp_core::Authorizer::check_any(
        &actor,
        &[
            Permission::ManageQuality,
            Permission::PostStock,
            Permission::ReleaseProduction,
        ],
        &station.company,
        Some(&station.plant),
    )
    .map_err(map_erp_err)?;
    if station.company != wo_company || station.plant != wo_plant {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!(
                "MES station '{}' ({}/{}) does not match work order '{}' ({}/{})",
                station.station_id, station.company, station.plant, wo_id, wo_company, wo_plant
            ),
        ));
    }

    // Enforce QA/MRB gate integrity BEFORE mutating MES or registering snapshot WO!
    check_mes_gate_not_blocked(&mes, &wo_id, parent_serial.as_ref(), Some(routing_step_seq))?;

    let mut qe = state
        .inner
        .quality_engine
        .write()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // Resolve strictly against registered InspectionPlans matching `wo_part_id` BEFORE mutating
    // MES — NEVER accept another part's InspectionPlan or auto-register ad-hoc tolerances!
    let _ = (req.unit, req.nominal, req.tol_minus, req.tol_plus);
    let char_raw = req.characteristic.trim();
    let char_needle = canonical_kiosk_characteristic_alias(char_raw);
    let (plan_id, char_id, char_unit) = {
        let explicit_plan_id = req
            .plan_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(InspectionPlanId::new);

        let target_plan = if let Some(pid) = explicit_plan_id {
            let plan = qe.plan(&pid).cloned().ok_or_else(|| {
                err_json(
                    StatusCode::BAD_REQUEST,
                    format!("inspection plan '{pid}' not found"),
                )
            })?;
            if plan.part_id != wo_part_id {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "inspection plan '{}' is for part '{}', which does not match work order '{}' part '{}'",
                        plan.id, plan.part_id, wo_id, wo_part_id
                    ),
                ));
            }
            Some(plan)
        } else {
            qe.plan(&InspectionPlanId::new(format!("QP-MES-{wo_part_id}")))
                .cloned()
                .filter(|plan| plan.part_id == wo_part_id)
        };

        let matched = target_plan.and_then(|plan| {
            plan.characteristics
                .iter()
                .find(|c| {
                    c.id.eq_ignore_ascii_case(char_needle)
                        || c.name.eq_ignore_ascii_case(char_needle)
                        || c.id.eq_ignore_ascii_case(char_raw)
                        || c.name.eq_ignore_ascii_case(char_raw)
                })
                .map(|c| (plan.id.clone(), c.id.clone(), c.unit))
        });

        matched.ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!(
                    "unregistered QA characteristic '{}' for part '{}'; measurements must reference a pre-registered InspectionPlan characteristic",
                    char_raw, wo_part_id
                ),
            )
        })?
    };

    // Ensure WO is registered in MES now that all RBAC, scope, and plan checks passed.
    let _perm_guard = state.private_perm_guard();
    if let Some(wo) = pending_snapshot_wo {
        let rtg = state
            .inner
            .snapshot
            .routings
            .iter()
            .find(|r| r.id == wo.routing_id)
            .cloned();
        let mes_reg_actor = bomcad_erp_core::Actor {
            id: actor.id.clone(),
            display_name: actor.display_name.clone(),
            roles: vec![bomcad_erp_core::Role::ShopFloorOperator],
            allowed_companies: actor.allowed_companies.clone(),
            allowed_plants: actor.allowed_plants.clone(),
        };
        mes.register_work_order(&*store, &mes_reg_actor, wo, rtg)
            .map_err(map_erp_err)?;
    }

    let order = mes
        .work_order(&wo_id)
        .cloned()
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, format!("work order '{wo_id}' not found in MES")))?;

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

    state.preserve_private_permissions();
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

    let target_plants: Vec<PlantId> = match &plant_filter {
        Some(p) => {
            let owner_co = state
                .company_for_plant(p)
                .unwrap_or_else(|| default_co.clone());
            authorize(&actor, Permission::ReadAll, &owner_co, Some(p)).map_err(map_rbac_err)?;
            vec![p.clone()]
        }
        None => {
            authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
                .map_err(map_rbac_err)?;
            discover_pm_plants(&state)
                .into_iter()
                .filter(|p| plant_allowed_for_actor(&state, &actor, p))
                .collect()
        }
    };
    let allowed_plant_set: BTreeSet<PlantId> = target_plants.iter().cloned().collect();

    let as_of = match q.as_of.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("invalid as_of date '{s}'; expected YYYY-MM-DD"),
            )
        })?,
        None => Utc::now().date_naive(),
    };
    let outage_window_from = as_of
        .checked_sub_signed(Duration::days(30))
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("as_of date '{as_of}' out of supported calendar range"),
            )
        })?;
    let outage_window_to = as_of
        .checked_add_signed(Duration::days(90))
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("as_of date '{as_of}' out of supported calendar range"),
            )
        })?;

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
        let mut allowed_eq_ids: BTreeSet<EquipmentId> = BTreeSet::new();
        for (eq_id, eq) in reg.all_equipment() {
            if !actor.can_access_scope(&eq.company, Some(&eq.plant)) {
                continue;
            }
            allowed_eq_ids.insert(eq_id.clone());
            equipment.push(eq.clone());
            meter_readings.extend_from_slice(reg.meter_readings(eq_id));
        }
        pm_plans.extend(
            reg.pm_plans()
                .values()
                .filter(|pl| allowed_eq_ids.contains(&pl.equipment_id))
                .cloned(),
        );
        orders.extend(
            reg.orders()
                .values()
                .filter(|o| actor.can_access_scope(&o.company, Some(&o.plant)))
                .cloned(),
        );
        due_evaluations.extend(
            reg.preview_due_pm_plans(as_of)
                .into_iter()
                .filter(|d| allowed_eq_ids.contains(&d.equipment_id)),
        );
        let plant_wcs: Vec<_> = state
            .inner
            .snapshot
            .work_centers
            .iter()
            .filter(|wc| &wc.plant == plant)
            .cloned()
            .collect();
        active_outages.extend(reg.export_aps_outages_for_work_centers(
            &plant_wcs,
            outage_window_from,
            outage_window_to,
        ));
    }

    // Fallback gracefully to phase2_state.json when EventStore has no `pm.*` events yet.
    if pm_event_count == 0 && !state.inner.phase2_snapshot.maintenance.equipment.is_empty() {
        let snap = &state.inner.phase2_snapshot.maintenance;
        equipment = snap
            .equipment
            .iter()
            .filter(|e| {
                allowed_plant_set.contains(&e.plant)
                    && actor.can_access_scope(&e.company, Some(&e.plant))
            })
            .cloned()
            .collect();
        let allowed_eq_ids: BTreeSet<_> = equipment.iter().map(|e| e.equipment_id.clone()).collect();
        meter_readings = snap
            .meter_readings
            .iter()
            .filter(|m| allowed_eq_ids.contains(&m.equipment_id))
            .cloned()
            .collect();
        pm_plans = snap
            .pm_plans
            .iter()
            .filter(|p| allowed_eq_ids.contains(&p.equipment_id))
            .cloned()
            .collect();
        orders = snap
            .orders
            .iter()
            .filter(|o| {
                allowed_plant_set.contains(&o.plant)
                    && actor.can_access_scope(&o.company, Some(&o.plant))
            })
            .cloned()
            .collect();
        due_evaluations = snap
            .due_evaluations
            .iter()
            .filter(|d| allowed_eq_ids.contains(&d.equipment_id))
            .cloned()
            .collect();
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
    actor: &Actor,
    equipment_id: &EquipmentId,
    plant_hint: Option<&str>,
) -> Result<MaintenanceRegistry, (StatusCode, Json<Value>)> {
    let store = state.store();
    let default_co = state.inner.snapshot.default_company(&*store);
    let candidates: Vec<PlantId> = match plant_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => vec![PlantId::new(p)],
        None => discover_pm_plants(state),
    };
    for plant in candidates {
        let plant_co = state
            .company_for_plant(&plant)
            .unwrap_or_else(|| default_co.clone());
        if !actor.can_access_scope(&plant_co, Some(&plant)) {
            continue;
        }
        let reg = MaintenanceRegistry::replay(&*store, &plant).map_err(map_erp_err)?;
        if let Some(eq) = reg.equipment(equipment_id)
            && actor.can_access_scope(&eq.company, Some(&eq.plant))
        {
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    // Enforce base ReleaseProduction permission (and explicit plant scope, if supplied) BEFORE
    // looking up equipment IDs so unprivileged actors cannot probe foreign equipment existence.
    authorize_any_company(&actor, Permission::ReleaseProduction, &known, &default_co)
        .map_err(map_rbac_err)?;
    if let Some(p_str) = req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let pl = PlantId::new(p_str);
        let owner_co = state
            .company_for_plant(&pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, Permission::ReleaseProduction, &owner_co, Some(&pl))
            .map_err(map_rbac_err)?;
    }

    let eq_id = EquipmentId::new(req.equipment_id);
    let mut reg = find_registry_for_equipment(&state, &actor, &eq_id, req.plant.as_deref())?;

    // Default reading_date to max(last_meter_date, today) so monotonic date validation always succeeds.
    let reading_date = req.reading_date.unwrap_or_else(|| {
        let today = Utc::now().date_naive();
        reg.equipment(&eq_id)
            .and_then(|e| e.last_meter_date)
            .map(|last| last.max(today))
            .unwrap_or(today)
    });

    let _perm_guard = state.private_perm_guard();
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
    state.preserve_private_permissions();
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    // Enforce base ReleaseProduction permission (and explicit plant scope, if supplied) BEFORE
    // looking up equipment IDs or validating payload parameters (eliminating 400-vs-404 oracles).
    authorize_any_company(&actor, Permission::ReleaseProduction, &known, &default_co)
        .map_err(map_rbac_err)?;
    if let Some(p_str) = req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let pl = PlantId::new(p_str);
        let owner_co = state
            .company_for_plant(&pl)
            .unwrap_or_else(|| default_co.clone());
        authorize(&actor, Permission::ReleaseProduction, &owner_co, Some(&pl))
            .map_err(map_rbac_err)?;
    }

    let eq_id = EquipmentId::new(req.equipment_id);
    let mut reg = find_registry_for_equipment(&state, &actor, &eq_id, req.plant.as_deref())?;

    let eq = reg
        .equipment(&eq_id)
        .cloned()
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, format!("equipment '{eq_id}' not found")))?;
    authorize(&actor, Permission::ReleaseProduction, &eq.company, Some(&eq.plant))
        .map_err(map_rbac_err)?;

    const MAX_BREAKDOWN_DURATION_HOURS: u32 = 24 * 365;
    if req.duration_hours <= Decimal::ZERO {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "duration_hours must be positive",
        ));
    }
    if req.duration_hours > Decimal::from(MAX_BREAKDOWN_DURATION_HOURS) {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!(
                "duration_hours ({}) exceeds maximum supported breakdown duration ({MAX_BREAKDOWN_DURATION_HOURS} hours)",
                req.duration_hours
            ),
        ));
    }

    let downtime_minutes = req
        .duration_hours
        .checked_mul(Decimal::from(60))
        .and_then(|m| m.ceil().to_u32())
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("duration_hours ({}) overflows downtime minutes", req.duration_hours),
            )
        })?
        .max(1);
    let span_days = downtime_minutes.div_ceil(480).max(1);

    let snap = &state.inner.snapshot;
    let planning_date = snap
        .mrp_input
        .as_ref()
        .map(|m| m.planning_date)
        .unwrap_or_else(|| Utc::now().date_naive());
    let reported_date = req.reported_date.unwrap_or(planning_date);
    let estimated_repair_end = reported_date
        .checked_add_signed(Duration::days(i64::from(span_days) - 1))
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!(
                    "reported_date '{reported_date}' plus {span_days} shift days overflows calendar range"
                ),
            )
        })?;
    let horizon_to = estimated_repair_end
        .max(planning_date)
        .checked_add_signed(Duration::days(120))
        .ok_or_else(|| {
            err_json(
                StatusCode::BAD_REQUEST,
                format!("reported_date '{reported_date}' exceeds supported planning horizon"),
            )
        })?;
    if estimated_repair_end.checked_add_signed(Duration::days(1)).is_none() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!("estimated_repair_end '{estimated_repair_end}' exceeds supported calendar range"),
        ));
    }

    let currency = match req.currency.as_deref() {
        Some(c) => Currency::new(c).map_err(map_erp_err)?,
        None => snap
            .companies
            .iter()
            .find(|c| c.code == eq.company)
            .map(|c| c.functional_currency)
            .unwrap_or(Currency::USD),
    };

    let _perm_guard = state.private_perm_guard();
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
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    // Run REAL `bomcad-mrp` finite-capacity APS CTP impact simulation scoped strictly to `actor`!
    let default_co = snap.default_company(&*store);
    let ctp_impact = if let Some(aps_cfg) =
        build_scoped_aps_config(snap, &default_co, &actor, Some(&eq.plant))
            .or_else(|| build_scoped_aps_config(snap, &default_co, &actor, None))
    {
        let (planned_orders, pegging_links) = snap
            .mrp_input
            .as_ref()
            .map(|m| scope_mrp_input_for_actor(snap, &default_co, &actor, m, None))
            .and_then(|scoped| run_mrp(&scoped).ok())
            .map(|o| (o.planned_orders, o.pegging_links))
            .unwrap_or_default();
        let horizon_from = planning_date.min(reported_date);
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

    ok_json(collect_wire_samples_for_actor(&state, &actor))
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map_err(map_rbac_err)?;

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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    if let Some(co_str) = q.company.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        authorize(&actor, Permission::ReadAll, &CompanyCode::new(co_str), None)
            .map_err(map_rbac_err)?;
    } else {
        authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(map_rbac_err)?;
    }

    let view = inspect_approval_queue_for_actor(
        &*store,
        &actor,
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let input = body.map(|b| b.0).unwrap_or_default();
    let scope_plant = input
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let explicit_co = input
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    if let (Some(co), Some(pl)) = (&explicit_co, &scope_plant)
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        authorize(&actor, Permission::WriteDraft, &owner_co, Some(pl)).map_err(map_rbac_err)?;
        authorize(&actor, Permission::WriteDraft, co, None).map_err(map_rbac_err)?;
        if &owner_co != co {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!("plant '{}' belongs to company '{}', not '{}'", pl, owner_co, co),
            ));
        }
    }
    let default_co = state.inner.snapshot.default_company(&*store);
    let scope_co = explicit_co
        .or_else(|| scope_plant.as_ref().and_then(|p| state.company_for_plant(p)))
        .or_else(|| actor.can_access_scope(&default_co, None).then(|| default_co.clone()))
        .or_else(|| {
            state
                .inner
                .snapshot
                .known_companies(&*store)
                .into_iter()
                .find(|c| actor.can_access_scope(c, None))
        })
        .or_else(|| actor.allowed_companies.first().cloned())
        .unwrap_or(default_co);
    if let Some(ref pl) = scope_plant
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        authorize(&actor, Permission::WriteDraft, &owner_co, Some(pl)).map_err(map_rbac_err)?;
    }
    // Allows Role::Agent (`Permission::WriteDraft`) as well as human planners/admins!
    authorize(&actor, Permission::WriteDraft, &scope_co, scope_plant.as_ref())
        .map_err(map_rbac_err)?;

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);
    let report =
        run_shortage_copilot_live(&state, &*store, &actor, &input).map_err(map_erp_err)?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);
    let queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    let queue_summary = summarize_queue_for_actor(&queue, &actor);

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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let input = body.map(|b| b.0).unwrap_or_default();
    let scope_plant = input
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let explicit_co = input
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);
    if let (Some(co), Some(pl)) = (&explicit_co, &scope_plant)
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        authorize(&actor, Permission::WriteDraft, &owner_co, Some(pl)).map_err(map_rbac_err)?;
        authorize(&actor, Permission::WriteDraft, co, None).map_err(map_rbac_err)?;
        if &owner_co != co {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                format!("plant '{}' belongs to company '{}', not '{}'", pl, owner_co, co),
            ));
        }
    }
    let default_co = state.inner.snapshot.default_company(&*store);
    let scope_co = explicit_co
        .or_else(|| scope_plant.as_ref().and_then(|p| state.company_for_plant(p)))
        .or_else(|| actor.can_access_scope(&default_co, None).then(|| default_co.clone()))
        .or_else(|| {
            state
                .inner
                .snapshot
                .known_companies(&*store)
                .into_iter()
                .find(|c| actor.can_access_scope(c, None))
        })
        .or_else(|| actor.allowed_companies.first().cloned())
        .unwrap_or(default_co);
    if let Some(ref pl) = scope_plant
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        authorize(&actor, Permission::WriteDraft, &owner_co, Some(pl)).map_err(map_rbac_err)?;
    }
    authorize(&actor, Permission::WriteDraft, &scope_co, scope_plant.as_ref())
        .map_err(map_rbac_err)?;

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);
    let report =
        run_invoice_match_copilot_live(&state, &*store, &actor, &input).map_err(map_erp_err)?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);
    let queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    let queue_summary = summarize_queue_for_actor(&queue, &actor);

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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::WriteDraft, &known, &default_co)
        .map_err(map_rbac_err)?;

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);
    let report = run_sap_repair_copilot_live(&state, &*store, &actor).map_err(map_erp_err)?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);
    let queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    let queue_summary = summarize_queue_for_actor(&queue, &actor);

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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let note = body.and_then(|b| b.0.note);

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);
    let mut queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    // Strictly enforces human RBAC: Role::Agent receives ErpError::Unauthorized -> HTTP 403!
    let proposal = queue
        .approve(&*store, &id, &actor, note)
        .map_err(map_erp_err)?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    ok_json(json!({
        "proposal": proposal,
        "queue_summary": summarize_queue_for_actor(&queue, &actor),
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
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let store = state.store();
    let reason = body
        .and_then(|b| b.0.reason)
        .unwrap_or_else(|| "Rejected by human reviewer".into());

    let _perm_guard = state.private_perm_guard();
    let before_seq = store.latest_seq().unwrap_or(0);
    let mut queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    // Strictly enforces human RBAC: Role::Agent receives ErpError::Unauthorized -> HTTP 403!
    let proposal = queue
        .reject(&*store, &id, &actor, reason)
        .map_err(map_erp_err)?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    ok_json(json!({
        "proposal": proposal,
        "queue_summary": summarize_queue_for_actor(&queue, &actor),
        "events_emitted": emitted.len(),
    }))
}

async fn api_copilots_proposal_execute(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state).map_err(map_rbac_err)?;
    let _write_guard = state.inner.write_lock.lock().await;
    let _perm_guard = state.private_perm_guard();
    let store = state.store();

    let before_seq = store.latest_seq().unwrap_or(0);
    let mut queue = ApprovalQueue::replay(&*store).map_err(map_erp_err)?;
    // Strictly enforces human RBAC (Role::Agent -> 403) AND atomic optimistic-lock idempotency (double-execute -> 409)!
    let proposal = queue.execute(&*store, &id, &actor).map_err(map_erp_err)?;
    state.preserve_private_permissions();
    let emitted = state.broadcast_events_since(before_seq);

    ok_json(json!({
        "proposal": proposal,
        "queue_summary": summarize_queue_for_actor(&queue, &actor),
        "events_emitted": emitted.len(),
    }))
}
