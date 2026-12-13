//! Wave 2 CAD Bridge, CNC Analysis, NC Toolpath Analysis, and 3D Compare + Subtractive ECO
//! Blast-Radius routes under `/api/v2/tenants/{tenant}/cad/*`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use bomcad_cad_bridge::sync_cad_project_to_tenant_db;
use bomcad_compare::compare_scenes_with_fallback;
use bomcad_ecm::blast_radius::{NcProgramRef, identify_subtractive_stop_work_and_stale_nc};
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    ManufacturingProcessKind, RevisionBomLine, SceneRef, WorkOrderOpSplit, compute_blast_radius,
};
use bomcad_erp_core::{
    CompanyCode, Currency, EventEnvelope, EventFilter, EventStore, PartId, Permission, PlantId,
    Revision, Unit,
};
use bomcad_fit::{Kind as FitKind, Meant as FitMeant, Options as FitOptions, State as FitState};
use bomcad_io::LoadOptions;
use bomcad_ledger::{RemnantLedger, RemnantStatus, StockBucket, StockLedger};
use bomcad_master::{
    BomLineRecord, BomRecord, CompanyRecord, EcoBomChangeRecord, EcoRecord, ItemRecord, ListQuery,
    MasterEntity, MasterStore, PlantRecord, RoutingRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::{OpsEngine, WorkOrder, WorkOrderId};
use bomcad_platform_db::{EcoRow, TenantDb};
use bomcad_print::{NcAnalysisOptions, PrintFile, parse_nc_str};
use bomcad_procure::PurchaseOrder;
use bomcad_query::{DisplayUnits, Prepared, StockAllowances, analyze_scene};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::{NaiveDate, Utc};
use rusqlite::params;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

const MAX_TENANT_FILE_BYTES: usize = 50 * 1024 * 1024;
const CAD_WRITER_ID: &str = "v2-cad";

// ============================================================================
// Helpers
// ============================================================================

fn resolve_default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> Result<PlantId, ApiV2Err> {
    if let Some(p) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PlantId::new(p));
    }
    let first = db
        .with_reader(|conn| {
            let page = MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(1),
                    ..Default::default()
                },
            )?;
            Ok(page.items.into_iter().next().map(|p| p.data.plant_id))
        })
        .map_err(map_erp_err_v2)?;
    Ok(first.unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

#[derive(Debug, Deserialize)]
pub struct InlineSolidInput {
    pub name: String,
    #[serde(default)]
    pub color: Option<[f64; 3]>,
    pub positions: Vec<[f32; 3]>,
    #[serde(default)]
    pub normals: Vec<[f32; 3]>,
    #[serde(default)]
    pub indices: Vec<u32>,
    #[serde(default)]
    pub faces: Vec<[u32; 2]>,
}

#[derive(Debug, Deserialize)]
pub struct InlineSceneInput {
    #[serde(default)]
    pub digest: String,
    pub solids: Vec<InlineSolidInput>,
    #[serde(default)]
    pub meta: Value,
}

impl InlineSceneInput {
    fn into_scene(self) -> Scene {
        let solids = self
            .solids
            .into_iter()
            .map(|s| {
                let normals = if s.normals.len() == s.positions.len() {
                    s.normals
                } else {
                    vec![[0.0, 0.0, 1.0]; s.positions.len()]
                };
                Solid {
                    name: s.name,
                    color: s.color,
                    positions: s.positions,
                    normals,
                    colors: None,
                    uv: None,
                    indices: s.indices,
                    faces: s.faces,
                    face_sources: None,
                    features: Vec::new(),
                }
            })
            .collect();
        Scene {
            digest: self.digest,
            format: Format::Payload,
            units: Units::Millimetre,
            up: Up::Z,
            solids,
            meta: self.meta,
        }
    }
}

fn resolve_scene(
    state: &V2State,
    tenant: &str,
    inline: Option<InlineSceneInput>,
    path_str: Option<&str>,
    label: &str,
) -> Result<Scene, ApiV2Err> {
    if let Some(scene) = inline {
        return Ok(scene.into_scene());
    }
    let raw_path = path_str
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::validation(format!(
                "supply either inline '{label}' Scene JSON or '{label}_path'"
            ))
        })?;
    let path = state.confine_tenant_host_path(tenant, raw_path)?;
    if !path.is_file() {
        return Err(ApiV2Err::not_found(format!(
            "CAD file for '{label}' not found"
        )));
    }
    bomcad_io::load(&path, &LoadOptions::default())
        .map_err(|e| ApiV2Err::validation(format!("failed loading CAD file for '{label}': {e}")))
}

fn parse_opt_decimal(raw: Option<&str>, field: &str) -> Result<Option<Decimal>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ApiV2Err::validation(format!("invalid decimal '{s}' for '{field}'"))),
    }
}

// ============================================================================
// 1. POST /api/v2/tenants/{tenant}/cad/sync
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CadSyncRequest {
    pub project_root: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/cad/sync`
///
/// Runs [`bomcad_cad_bridge::sync_cad_project_to_tenant_db`] read-only from the CAD project
/// folder into the tenant's SQLite `MasterStore` (`ItemRecord` + `BomRecord` + CAD SHA-256 digests).
pub async fn post_cad_sync(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadSyncRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = resolve_default_plant(&db, &company, req.plant.as_deref())?;
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::WriteDraft)?;

    let root = state.confine_tenant_host_path(&tenant, &req.project_root)?;
    if !root.is_dir() {
        return Err(ApiV2Err::validation(
            "project_root must point to an existing CAD project directory",
        ));
    }

    let report = sync_cad_project_to_tenant_db(&root, company.as_str(), plant.as_str(), &db)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "cad.project_synced",
            "company": company.as_str(),
            "plant": plant.as_str(),
            "project_id": report.project_id,
            "items_created": report.items_created,
            "items_updated": report.items_updated,
            "boms_created": report.boms_created,
            "boms_updated": report.boms_updated,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(report)
}

// ============================================================================
// 2. POST /api/v2/tenants/{tenant}/cad/cnc-analyze
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CncAnalyzeRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub scene: Option<InlineSceneInput>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
    /// `"mm"`, `"in"`, or `"dual"` (defaults to `"dual"`).
    #[serde(default)]
    pub display_units: Option<String>,
    #[serde(default)]
    pub allowances: Option<StockAllowances>,
}

/// `POST /api/v2/tenants/{tenant}/cad/cnc-analyze`
///
/// Runs [`bomcad_query::analyze_scene`] computing OBB, MRR %, bar-stock billet sizing,
/// holes/pockets, setup count, and multi-alloy mass in `in` / `mm` / `dual` units.
pub async fn post_cad_cnc_analyze(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CncAnalyzeRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let units = match req.display_units.as_deref() {
        None => DisplayUnits::Dual,
        Some(raw) => DisplayUnits::parse(raw).ok_or_else(|| {
            ApiV2Err::validation(format!(
                "invalid display_units '{raw}'; expected 'mm', 'in', or 'dual'"
            ))
        })?,
    };
    let allowances = req.allowances.unwrap_or_default();
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.file_id.as_deref(),
        req.scene,
        req.cad_path.as_deref(),
        "scene",
    )?;

    let analysis = analyze_scene(&scene, units, &allowances);
    ok_v2(analysis)
}

// ============================================================================
// 3. POST /api/v2/tenants/{tenant}/cad/nc-analyze
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct NcAnalyzeRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    /// Raw G-code / `.nc` / `.tap` source text.
    #[serde(default, alias = "gcode")]
    pub source: Option<String>,
    /// Optional path to a `.nc` / `.tap` / `.gcode` file on disk.
    #[serde(default)]
    pub nc_path: Option<String>,
    #[serde(default)]
    pub options: Option<NcAnalysisOptions>,
    /// Optional expected CAD SHA-256 digest to check CAM-vs-CAD staleness.
    #[serde(default)]
    pub expected_cad_sha256: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/cad/nc-analyze`
///
/// Runs [`bomcad_print::parse_nc_str`] extracting Haas/Fanuc tool table, spindle RPMs,
/// feeds, work offsets (G54..G59 / G154), cycle time, and optional CAD SHA-256 staleness check.
pub async fn post_cad_nc_analyze(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: NcAnalyzeRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let source = if let Some(s) = req.source.filter(|s| !s.trim().is_empty()) {
        s
    } else if let Some(fid) = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (_meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, fid)?;
        String::from_utf8(bytes)
            .map_err(|_| ApiV2Err::validation("stored NC file is not valid UTF-8 text"))?
    } else if let Some(path_str) = req
        .nc_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = state.confine_tenant_host_path(&tenant, path_str)?;
        if !p.is_file() {
            return Err(ApiV2Err::not_found("NC program file not found"));
        }
        std::fs::read_to_string(&p)
            .map_err(|e| ApiV2Err::validation(format!("cannot read NC file: {e}")))?
    } else {
        return Err(ApiV2Err::validation(
            "nc-analyze requires non-empty 'source' text, 'file_id', or 'nc_path'",
        ));
    };

    let options = req.options.unwrap_or_default();
    let analysis = parse_nc_str(&source, &options)
        .map_err(|e| ApiV2Err::validation(format!("NC G-code analysis failed: {e}")))?;

    let staleness = req
        .expected_cad_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|expected| analysis.check_cad_staleness(expected));

    ok_v2(json!({
        "analysis": analysis,
        "staleness": staleness,
    }))
}

// ============================================================================
// 4. POST /api/v2/tenants/{tenant}/cad/compare-eco
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CompareEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default = "default_rev_a")]
    pub from_rev: String,
    #[serde(default = "default_rev_b")]
    pub to_rev: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_eco_reason")]
    pub reason: EcoReason,
    #[serde(default = "default_interchangeability")]
    pub interchangeability: Interchangeability,
    #[serde(default)]
    pub before_scene: Option<InlineSceneInput>,
    #[serde(default)]
    pub after_scene: Option<InlineSceneInput>,
    #[serde(default)]
    pub before_file_id: Option<String>,
    #[serde(default)]
    pub after_file_id: Option<String>,
    #[serde(default)]
    pub before_path: Option<String>,
    #[serde(default)]
    pub after_path: Option<String>,
    #[serde(default)]
    pub before_bom: Vec<RevisionBomLine>,
    #[serde(default)]
    pub after_bom: Vec<RevisionBomLine>,
    #[serde(default)]
    pub before_unit_cost: Option<String>,
    #[serde(default)]
    pub after_unit_cost: Option<String>,
    /// Accepts `"subtractive_cnc"`, `"additive_print"`, `"additive_fff"`, or `"assembly"`.
    #[serde(default)]
    pub process_kind: Option<String>,
    #[serde(default)]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub wip_op_splits: BTreeMap<WorkOrderId, WorkOrderOpSplit>,
    #[serde(default)]
    pub replacement_bar_stock_unit_cost: Option<String>,
    #[serde(default)]
    pub change_order_setup_reprogram_fee: Option<String>,
    #[serde(default)]
    pub change_order_markup_pct: Option<String>,
    /// Optional explicit work orders to include alongside live TenantDb work orders.
    #[serde(default)]
    pub extra_work_orders: Vec<WorkOrder>,
    /// Optional explicit purchase orders to include alongside live TenantDb purchase orders.
    #[serde(default)]
    pub extra_purchase_orders: Vec<PurchaseOrder>,
}

fn default_rev_a() -> String {
    "A".to_string()
}

fn default_rev_b() -> String {
    "B".to_string()
}

fn default_eco_reason() -> EcoReason {
    EcoReason::CustomerRequest
}

fn default_interchangeability() -> Interchangeability {
    Interchangeability::NonInterchangeable
}

fn parse_process_kind(raw: Option<&str>) -> Result<ManufacturingProcessKind, ApiV2Err> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(ManufacturingProcessKind::SubtractiveCnc),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "subtractive_cnc" | "subtractive" | "cnc" | "machining" => {
                Ok(ManufacturingProcessKind::SubtractiveCnc)
            }
            "additive_print" | "additive_fff" | "additive" | "fff" | "3d_print" | "print" => {
                Ok(ManufacturingProcessKind::AdditivePrint)
            }
            "assembly" | "assy" => Ok(ManufacturingProcessKind::Assembly),
            other => Err(ApiV2Err::validation(format!(
                "invalid process_kind '{other}'; expected subtractive_cnc, additive_fff, additive_print, or assembly"
            ))),
        },
    }
}

/// `POST /api/v2/tenants/{tenant}/cad/compare-eco`
///
/// Runs [`bomcad_compare::compare_scenes_with_fallback`] (matching renamed single-solid/assembly
/// customer revisions by geometric signature) AND live subtractive-CNC ERP ECO blast-radius
/// analysis (`compute_blast_radius`) over the tenant's live `StockLedger`, open POs, and in-flight WOs.
pub async fn post_cad_compare_eco(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CompareEcoRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;
    let plant = resolve_default_plant(&db, &company, req.plant.as_deref())?;
    let process_kind = parse_process_kind(req.process_kind.as_deref())?;

    let before_scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.before_file_id.as_deref(),
        req.before_scene,
        req.before_path.as_deref(),
        "before_scene",
    )?;
    let after_scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.after_file_id.as_deref(),
        req.after_scene,
        req.after_path.as_deref(),
        "after_scene",
    )?;

    let comparison = compare_scenes_with_fallback(&before_scene, &after_scene)
        .map_err(|e| ApiV2Err::validation(format!("3D scene comparison failed: {e}")))?;

    // Hydrate live StockLedger, PurchaseOrders, and WorkOrders from TenantDb.
    let stock_ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;

    let mut purchase_orders = req.extra_purchase_orders;
    let po_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut po_ids: BTreeSet<String> = purchase_orders.iter().map(|p| p.id.clone()).collect();
    for ev in &po_events {
        if po_ids.insert(ev.aggregate_id.clone())
            && let Ok(po) =
                PurchaseOrder::replay_from_store_for_company(db.as_ref(), &company, &ev.aggregate_id)
        {
            purchase_orders.push(po);
        }
    }

    let mut work_orders = req.extra_work_orders;
    let mut seen_wo_ids: BTreeSet<WorkOrderId> = work_orders.iter().map(|w| w.id.clone()).collect();
    let mut ops = OpsEngine::new("v2-cad-eco");
    if ops.replay_orders_from_store(db.as_ref(), Some(&company)).is_ok() {
        for wo in ops.work_orders().values() {
            if seen_wo_ids.insert(wo.id.clone()) {
                work_orders.push(wo.clone());
            }
        }
    }

    let currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|c| c.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| after_scene.solids.first().map(|s| s.name.as_str()))
            .or_else(|| before_scene.solids.first().map(|s| s.name.as_str()))
            .unwrap_or("PART-CAD"),
    );
    let eco_id = EcoId::new(
        req.eco_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ECO-COMPARE"),
    );

    let eco = Eco {
        id: eco_id,
        company: company.clone(),
        plant: plant.clone(),
        part_id: part_id.clone(),
        from_rev: Revision::new(&req.from_rev),
        to_rev: Revision::new(&req.to_rev),
        title: req
            .title
            .unwrap_or_else(|| format!("CAD Compare ECO {} ({} -> {})", part_id.as_str(), req.from_rev, req.to_rev)),
        description: req
            .description
            .unwrap_or_else(|| comparison.summary.words.clone()),
        reason: req.reason,
        interchangeability: req.interchangeability,
        status: EcoStatus::Draft,
        wbs_id: None,
        effective_date: Utc::now().date_naive(),
        serial_from: None,
        git_commit: None,
        currency,
        before_bom: req.before_bom,
        after_bom: req.after_bom,
        before_unit_cost: parse_opt_decimal(req.before_unit_cost.as_deref(), "before_unit_cost")?
            .unwrap_or(Decimal::ZERO),
        after_unit_cost: parse_opt_decimal(req.after_unit_cost.as_deref(), "after_unit_cost")?
            .unwrap_or(Decimal::ZERO),
        before_scene: Some(SceneRef::from_scene(
            req.before_path.as_deref().unwrap_or("before"),
            &before_scene,
            None,
        )),
        after_scene: Some(SceneRef::from_scene(
            req.after_path.as_deref().unwrap_or("after"),
            &after_scene,
            None,
        )),
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: principal.actor.id.clone(),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: None,
        approved_at: None,
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let options = BlastRadiusOptions {
        process_kind,
        affected_op_seq: req.affected_op_seq,
        wip_op_splits: req.wip_op_splits,
        replacement_bar_stock_unit_cost: parse_opt_decimal(
            req.replacement_bar_stock_unit_cost.as_deref(),
            "replacement_bar_stock_unit_cost",
        )?,
        change_order_setup_reprogram_fee: parse_opt_decimal(
            req.change_order_setup_reprogram_fee.as_deref(),
            "change_order_setup_reprogram_fee",
        )?,
        change_order_markup_pct: parse_opt_decimal(
            req.change_order_markup_pct.as_deref(),
            "change_order_markup_pct",
        )?,
        use_name_fallback_compare: true,
        ..BlastRadiusOptions::default()
    };

    let mut blast_input = BlastRadiusInput::with_scenes(
        &before_scene,
        &after_scene,
        &stock_ledger,
        &purchase_orders,
        &work_orders,
    );
    blast_input.options = options;

    let blast_radius = compute_blast_radius(&eco, &blast_input).map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": company.as_str(),
        "plant": plant.as_str(),
        "compare_summary": comparison.summary,
        "compare_ms": comparison.ms,
        "computed_solids": comparison.computed,
        "blast_radius": blast_radius,
    }))
}

// ============================================================================
// 5. SHA-256 Content-Addressed Tenant File Vault (`/files`, `/files/{file_id}`)
// ============================================================================

#[derive(Debug, Clone)]
struct StoredTenantFileRow {
    file_id: String,
    company: String,
    filename: String,
    mime_type: String,
    sha256: String,
    size_bytes: i64,
    storage_rel_path: String,
    linked_entity_kind: Option<String>,
    linked_entity_id: Option<String>,
    uploaded_by: Option<String>,
    created_at: String,
}

impl StoredTenantFileRow {
    fn to_meta_json(&self, tenant: &str) -> Value {
        json!({
            "file_id": self.file_id,
            "company": self.company,
            "sha256": self.sha256,
            "filename": self.filename,
            "mime_type": self.mime_type,
            "size_bytes": self.size_bytes,
            "url": format!("/api/v2/tenants/{tenant}/files/{}", self.file_id),
            "linked_entity_kind": self.linked_entity_kind,
            "linked_entity_id": self.linked_entity_id,
            "uploaded_by": self.uploaded_by,
            "uploaded_at": self.created_at,
        })
    }
}

fn sanitize_filename(raw: &str) -> Result<String, ApiV2Err> {
    let base = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." {
        return Err(ApiV2Err::validation("filename must not be empty or traverse directories"));
    }
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('.').is_empty() {
        return Err(ApiV2Err::validation("invalid filename"));
    }
    Ok(cleaned)
}

fn decode_base64_flex(input: &str) -> Result<Vec<u8>, ApiV2Err> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }

    let stripped = match input.trim().split_once(";base64,") {
        Some((_, rest)) => rest,
        None => input.trim(),
    };
    let mut cleaned: Vec<u8> = stripped
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(ApiV2Err::validation("content_base64 must not be empty"));
    }
    while !cleaned.len().is_multiple_of(4) {
        cleaned.push(b'=');
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = (idx + 1) * 4 == cleaned.len();
        let a = val(chunk[0]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        let b = val(chunk[1]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(ApiV2Err::validation("malformed base64 padding"));
            }
            out.push((a << 2) | (b >> 4));
        } else {
            let c = val(chunk[2]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
            out.push((a << 2) | (b >> 4));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err(ApiV2Err::validation("malformed base64 padding"));
                }
                out.push((b << 4) | (c >> 2));
            } else {
                let d = val(chunk[3]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

fn ensure_tenant_files_dir(state: &V2State, tenant: &str) -> Result<PathBuf, ApiV2Err> {
    let dir = state
        .tenants
        .tenant_dir(tenant)
        .map_err(map_erp_err_v2)?
        .join("files");
    std::fs::create_dir_all(&dir)
        .map_err(|e| ApiV2Err::internal(format!("creating tenant files dir: {e}")))?;
    dir.canonicalize()
        .map_err(|e| ApiV2Err::internal(format!("canonicalizing tenant files dir: {e}")))
}

fn load_tenant_file_row(
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> Result<StoredTenantFileRow, ApiV2Err> {
    let row_opt = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT file_id, company, filename, mime_type, sha256, size_bytes,
                        storage_rel_path, linked_entity_kind, linked_entity_id,
                        uploaded_by, created_at
                 FROM tenant_files
                 WHERE file_id = ?1 AND company = ?2",
            )?;
            let mut rows = stmt.query(params![file_id, company.as_str()])?;
            if let Some(r) = rows.next()? {
                Ok(Some(StoredTenantFileRow {
                    file_id: r.get(0)?,
                    company: r.get(1)?,
                    filename: r.get(2)?,
                    mime_type: r.get(3)?,
                    sha256: r.get(4)?,
                    size_bytes: r.get(5)?,
                    storage_rel_path: r.get(6)?,
                    linked_entity_kind: r.get(7)?,
                    linked_entity_id: r.get(8)?,
                    uploaded_by: r.get(9)?,
                    created_at: r.get(10)?,
                }))
            } else {
                Ok(None)
            }
        })
        .map_err(map_erp_err_v2)?;
    row_opt.ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))
}

fn read_tenant_file_bytes(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> Result<(StoredTenantFileRow, Vec<u8>), ApiV2Err> {
    let row = load_tenant_file_row(db, company, file_id)?;
    let files_root = ensure_tenant_files_dir(state, tenant)?;
    if row.storage_rel_path.contains("..") || row.storage_rel_path.starts_with('/') || row.storage_rel_path.starts_with('\\') {
        return Err(ApiV2Err::forbidden("invalid stored file path"));
    }
    let tenant_root = state
        .tenants
        .tenant_dir(tenant)
        .map_err(map_erp_err_v2)?
        .canonicalize()
        .map_err(|e| ApiV2Err::internal(format!("canonicalizing tenant dir: {e}")))?;
    let full = tenant_root.join(&row.storage_rel_path);
    let canon = full
        .canonicalize()
        .map_err(|_| ApiV2Err::not_found(format!("stored content for file '{file_id}' not found")))?;
    if !canon.starts_with(&files_root) {
        return Err(ApiV2Err::forbidden("file path escapes tenant files vault"));
    }
    let bytes = std::fs::read(&canon)
        .map_err(|e| ApiV2Err::internal(format!("reading tenant file '{file_id}': {e}")))?;
    Ok((row, bytes))
}

fn load_scene_from_bytes(bytes: &[u8], filename: &str) -> Result<Scene, ApiV2Err> {
    let lower = filename.to_ascii_lowercase();
    let suffix = if lower.ends_with(".gcode.3mf") {
        ".3mf"
    } else if let Some(dot) = lower.rfind('.') {
        &lower[dot..]
    } else {
        ".mesh"
    };
    let mut tmp = tempfile::Builder::new()
        .prefix("bomcad-cad-")
        .suffix(suffix)
        .tempfile()
        .map_err(|e| ApiV2Err::internal(format!("creating temp CAD file: {e}")))?;
    tmp.write_all(bytes)
        .map_err(|e| ApiV2Err::internal(format!("writing temp CAD file: {e}")))?;
    tmp.flush()
        .map_err(|e| ApiV2Err::internal(format!("flushing temp CAD file: {e}")))?;
    bomcad_io::load(tmp.path(), &LoadOptions::default())
        .map_err(|e| ApiV2Err::validation(format!("failed decoding CAD model '{filename}': {e}")))
}

#[allow(clippy::too_many_arguments)]
fn resolve_scene_with_file_id(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: Option<&str>,
    inline: Option<InlineSceneInput>,
    path_str: Option<&str>,
    label: &str,
) -> Result<Scene, ApiV2Err> {
    if let Some(scene) = inline {
        return Ok(scene.into_scene());
    }
    if let Some(fid) = file_id.map(str::trim).filter(|s| !s.is_empty()) {
        let (meta, bytes) = read_tenant_file_bytes(state, tenant, db, company, fid)?;
        return load_scene_from_bytes(&bytes, &meta.filename);
    }
    resolve_scene(state, tenant, None, path_str, label)
}

#[derive(Debug, Deserialize)]
struct UploadTenantFileBody {
    #[serde(default)]
    company: Option<String>,
    filename: String,
    #[serde(default = "default_octet_stream")]
    mime_type: String,
    content_base64: String,
    #[serde(default)]
    linked_entity_kind: Option<String>,
    #[serde(default)]
    linked_entity_id: Option<String>,
}

fn default_octet_stream() -> String {
    "application/octet-stream".to_string()
}

#[derive(Debug, Default, Deserialize)]
struct ListTenantFilesQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    linked_entity_kind: Option<String>,
    #[serde(default)]
    linked_entity_id: Option<String>,
}

async fn post_tenant_file(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: UploadTenantFileBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let filename = sanitize_filename(&req.filename)?;
    let bytes = decode_base64_flex(&req.content_base64)?;
    if bytes.len() > MAX_TENANT_FILE_BYTES {
        return Err(ApiV2Err::validation(format!(
            "file exceeds maximum allowed size of {} bytes",
            MAX_TENANT_FILE_BYTES
        )));
    }
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let files_dir = ensure_tenant_files_dir(&state, &tenant)?;
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        std::fs::write(&blob_path, &bytes)
            .map_err(|e| ApiV2Err::internal(format!("persisting tenant file blob: {e}")))?;
    }
    let storage_rel_path = format!("files/{sha256}");

    let seq = db
        .next_sequence(&format!("FILE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let file_id = format!("FILE-{seq:06}");
    let mime_type = if req.mime_type.trim().is_empty() {
        default_octet_stream()
    } else {
        req.mime_type.trim().to_string()
    };
    let size_bytes = bytes.len() as i64;
    let now = Utc::now().to_rfc3339();
    let linked_kind = req
        .linked_entity_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let linked_id = req
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    db.with_writer_tx(|tx| {
        tx.execute(
            "INSERT INTO tenant_files (file_id, company, filename, mime_type, sha256, size_bytes,
                storage_rel_path, linked_entity_kind, linked_entity_id, uploaded_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                file_id,
                company.as_str(),
                filename,
                mime_type,
                sha256,
                size_bytes,
                storage_rel_path,
                linked_kind,
                linked_id,
                principal.actor.id,
                now,
            ],
        )?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let row = StoredTenantFileRow {
        file_id: file_id.clone(),
        company: company.as_str().to_string(),
        filename,
        mime_type,
        sha256: sha256.clone(),
        size_bytes,
        storage_rel_path,
        linked_entity_kind: linked_kind,
        linked_entity_id: linked_id,
        uploaded_by: Some(principal.actor.id.clone()),
        created_at: now,
    };

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.uploaded",
            "company": company.as_str(),
            "file_id": file_id,
            "sha256": sha256,
            "actor": principal.actor.id,
        }),
    );

    created_v2(row.to_meta_json(&tenant))
}

async fn get_tenant_files(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListTenantFilesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let kind_filter = query
        .linked_entity_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let id_filter = query
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let rows: Vec<StoredTenantFileRow> = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT file_id, company, filename, mime_type, sha256, size_bytes,
                        storage_rel_path, linked_entity_kind, linked_entity_id,
                        uploaded_by, created_at
                 FROM tenant_files
                 WHERE company = ?1
                 ORDER BY created_at DESC, file_id DESC",
            )?;
            let mapped = stmt.query_map(params![company.as_str()], |r| {
                Ok(StoredTenantFileRow {
                    file_id: r.get(0)?,
                    company: r.get(1)?,
                    filename: r.get(2)?,
                    mime_type: r.get(3)?,
                    sha256: r.get(4)?,
                    size_bytes: r.get(5)?,
                    storage_rel_path: r.get(6)?,
                    linked_entity_kind: r.get(7)?,
                    linked_entity_id: r.get(8)?,
                    uploaded_by: r.get(9)?,
                    created_at: r.get(10)?,
                })
            })?;
            let mut out = Vec::new();
            for item in mapped {
                out.push(item?);
            }
            Ok(out)
        })
        .map_err(map_erp_err_v2)?;

    let files: Vec<Value> = rows
        .into_iter()
        .filter(|r| kind_filter.is_none_or(|k| r.linked_entity_kind.as_deref() == Some(k)))
        .filter(|r| id_filter.is_none_or(|i| r.linked_entity_id.as_deref() == Some(i)))
        .map(|r| r.to_meta_json(&tenant))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "files": files,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct CompanyOnlyQuery {
    #[serde(default)]
    company: Option<String>,
}

async fn get_tenant_file_download(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let (meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, &file_id)?;

    let mut resp_headers = HeaderMap::new();
    let content_type = HeaderValue::from_str(&meta.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    resp_headers.insert(header::CONTENT_TYPE, content_type);
    if let Ok(cd) = HeaderValue::from_str(&format!("inline; filename=\"{}\"", meta.filename)) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha) = HeaderValue::from_str(&meta.sha256) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
    }

    Ok((StatusCode::OK, resp_headers, bytes).into_response())
}

// ============================================================================
// 6. 3D Model Serving (C15: `.mesh` binary payload for `<bomcad-viewer src=...>`)
// ============================================================================

async fn get_cad_model_mesh(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let (meta, raw_bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, &file_id)?;
    let mesh_bytes = if meta.filename.to_ascii_lowercase().ends_with(".mesh") {
        raw_bytes
    } else {
        let scene = load_scene_from_bytes(&raw_bytes, &meta.filename)?;
        bomcad_io::write_payload(&scene)
            .map_err(|e| ApiV2Err::internal(format!("serializing .mesh payload failed: {e}")))?
    };

    let sha = format!("{:x}", Sha256::digest(&mesh_bytes));
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    if let Ok(sha_val) = HeaderValue::from_str(&sha) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha_val);
    }

    Ok((StatusCode::OK, resp_headers, mesh_bytes).into_response())
}

// ============================================================================
// 7. POST /cad/fit (Real `bomcad-fit` Clearance & Interference Check)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SceneOrPath {
    Inline(InlineSceneInput),
    Path(String),
}

#[derive(Debug, Deserialize)]
struct CadFitBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    cad_path: Option<String>,
    part_a: String,
    part_b: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    min_clearance_mm: Option<f64>,
    #[serde(default)]
    max_clearance_mm: Option<f64>,
    #[serde(default)]
    pull: Option<[f64; 3]>,
    #[serde(default)]
    travel_mm: Option<f64>,
}

fn match_solids_flex(prepared: &Prepared, selector: &str) -> Vec<usize> {
    let direct = prepared.matches(selector);
    if !direct.is_empty() {
        return direct;
    }
    let needle = selector.trim().to_ascii_lowercase();
    prepared
        .names()
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_ascii_lowercase().contains(&needle))
        .map(|(idx, _)| idx)
        .collect()
}

async fn post_cad_fit(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadFitBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.file_id.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;

    let prepared = Prepared::new(Arc::new(scene));
    let a_ids = match_solids_flex(&prepared, &req.part_a);
    let b_ids = match_solids_flex(&prepared, &req.part_b);
    if a_ids.is_empty() {
        return Err(ApiV2Err::validation(format!(
            "part_a '{}' matched zero solids in scene (available: {:?})",
            req.part_a,
            prepared.names()
        )));
    }
    if b_ids.is_empty() {
        return Err(ApiV2Err::validation(format!(
            "part_b '{}' matched zero solids in scene (available: {:?})",
            req.part_b,
            prepared.names()
        )));
    }

    let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => FitKind::parse(k).ok_or_else(|| {
            ApiV2Err::validation(format!(
                "invalid fit kind '{k}'; expected fixed, sliding, press, or clear"
            ))
        })?,
        None => FitKind::Clear,
    };
    let gap = match (req.min_clearance_mm, req.max_clearance_mm) {
        (Some(lo), Some(hi)) => Some([lo, hi]),
        (Some(lo), None) => Some([lo, f64::INFINITY]),
        (None, Some(hi)) => Some([kind.gap()[0], hi]),
        (None, None) => None,
    };
    let meant = FitMeant {
        kind,
        gap,
        pull: req.pull,
        travel: req.travel_mm,
    };

    let around: Vec<usize> = (0..prepared.names().len())
        .filter(|i| !a_ids.contains(i) && !b_ids.contains(i))
        .collect();
    let report = bomcad_fit::measure(
        &prepared,
        &a_ids,
        &b_ids,
        &around,
        &meant,
        &FitOptions::default(),
    )
    .map_err(|e| ApiV2Err::validation(format!("fit clearance check failed: {e}")))?;

    let least_clearance_mm = report.least.as_ref().map(|l| l.mm);
    let passed = report.state == FitState::Fits;
    let summary = report.summary_of(&req.part_a, &req.part_b);
    let reasons = report.reasons_of(&req.part_a, &req.part_b);

    ok_v2(json!({
        "company": company.as_str(),
        "part_a": req.part_a,
        "part_b": req.part_b,
        "state": report.state,
        "passed": passed,
        "least_clearance_mm": least_clearance_mm,
        "interference_mm3": report.interference_mm3,
        "summary": summary,
        "reasons": reasons,
        "report": report,
    }))
}

// ============================================================================
// 8. POST /cad/print (FFF 3D-Print Filament, Time & Cost Estimator)
// ============================================================================

#[derive(Debug, Deserialize)]
struct CadPrintBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    cad_path: Option<String>,
    #[serde(default)]
    gcode: Option<String>,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    nozzle_mm: Option<f64>,
    #[serde(default)]
    layer_height_mm: Option<f64>,
    #[serde(default)]
    infill_pct: Option<f64>,
    #[serde(default, alias = "filament_usd_per_kg", alias = "cost_per_kg")]
    filament_cost_per_kg: Option<f64>,
    #[serde(default, alias = "machine_cost_per_hr", alias = "machine_rate_hr")]
    machine_rate_per_hr: Option<f64>,
    #[serde(default, alias = "batch_size", alias = "bed_qty")]
    parts_per_bed: Option<u32>,
}

/// Sensible desktop FFF machine operating rate (power + wear amortization) when caller omits
/// `machine_rate_per_hr`.
const DEFAULT_FFF_MACHINE_RATE_PER_HR: f64 = 2.50;

struct PrintCostBreakdown {
    filament_grams: f64,
    print_time_minutes: f64,
    print_time_hours: f64,
    parts_per_bed: u32,
    bed_total_minutes: f64,
    filament_cost_per_kg: f64,
    machine_rate_per_hr: f64,
    material_cost_cents: i64,
    machine_cost_cents: i64,
    estimated_unit_cost_cents: i64,
}

fn format_usd_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn compute_print_cost_breakdown(
    raw_filament_grams: f64,
    raw_print_time_secs: f64,
    raw_cost_per_kg: f64,
    raw_machine_rate_hr: f64,
    raw_parts_per_bed: u32,
) -> PrintCostBreakdown {
    let safe_grams = if raw_filament_grams.is_finite() {
        raw_filament_grams.max(0.0)
    } else {
        0.0
    };
    let safe_secs = if raw_print_time_secs.is_finite() {
        raw_print_time_secs.max(0.0)
    } else {
        0.0
    };
    let filament_grams = (safe_grams * 100.0).round() / 100.0;
    let print_time_minutes = ((safe_secs / 60.0) * 10.0).round() / 10.0;
    let print_time_hours = ((print_time_minutes / 60.0) * 100.0).round() / 100.0;
    let parts_per_bed = raw_parts_per_bed.clamp(1, 500);
    let bed_total_minutes = if parts_per_bed <= 1 {
        print_time_minutes
    } else {
        ((print_time_minutes * (parts_per_bed as f64) * 0.94) * 10.0).round() / 10.0
    };

    let filament_cost_per_kg = (raw_cost_per_kg.max(0.0) * 100.0).round() / 100.0;
    let machine_rate_per_hr = (raw_machine_rate_hr.max(0.0) * 100.0).round() / 100.0;

    let material_cost_cents =
        ((filament_grams / 1000.0) * filament_cost_per_kg * 100.0).round() as i64;
    let machine_cost_cents =
        ((print_time_minutes / 60.0) * machine_rate_per_hr * 100.0).round() as i64;
    let estimated_unit_cost_cents = material_cost_cents + machine_cost_cents;

    PrintCostBreakdown {
        filament_grams,
        print_time_minutes,
        print_time_hours,
        parts_per_bed,
        bed_total_minutes,
        filament_cost_per_kg,
        machine_rate_per_hr,
        material_cost_cents,
        machine_cost_cents,
        estimated_unit_cost_cents,
    }
}

struct FilamentSpec {
    material: &'static str,
    density_g_cm3: f64,
    default_cost_per_kg: f64,
    default_print_speed_mm_s: f64,
    bed_temp_c: u16,
    nozzle_temp_c: u16,
}

fn filament_spec_for(raw: Option<&str>) -> FilamentSpec {
    match raw
        .map(str::trim)
        .unwrap_or("PETG")
        .to_ascii_uppercase()
        .as_str()
    {
        "ASA" => FilamentSpec {
            material: "ASA",
            density_g_cm3: 1.07,
            default_cost_per_kg: 34.0,
            default_print_speed_mm_s: 120.0,
            bed_temp_c: 100,
            nozzle_temp_c: 260,
        },
        "PLA" | "PLA+" => FilamentSpec {
            material: "PLA",
            density_g_cm3: 1.24,
            default_cost_per_kg: 24.0,
            default_print_speed_mm_s: 160.0,
            bed_temp_c: 60,
            nozzle_temp_c: 215,
        },
        "PA12-CF" | "PA12CF" | "PA-CF" | "NYLON-CF" => FilamentSpec {
            material: "PA12-CF",
            density_g_cm3: 1.18,
            default_cost_per_kg: 95.0,
            default_print_speed_mm_s: 80.0,
            bed_temp_c: 100,
            nozzle_temp_c: 290,
        },
        "ABS" => FilamentSpec {
            material: "ABS",
            density_g_cm3: 1.04,
            default_cost_per_kg: 28.0,
            default_print_speed_mm_s: 130.0,
            bed_temp_c: 100,
            nozzle_temp_c: 255,
        },
        "TPU" => FilamentSpec {
            material: "TPU",
            density_g_cm3: 1.21,
            default_cost_per_kg: 42.0,
            default_print_speed_mm_s: 45.0,
            bed_temp_c: 50,
            nozzle_temp_c: 230,
        },
        _ => FilamentSpec {
            material: "PETG",
            density_g_cm3: 1.27,
            default_cost_per_kg: 28.0,
            default_print_speed_mm_s: 125.0,
            bed_temp_c: 80,
            nozzle_temp_c: 245,
        },
    }
}

fn scene_aabb_mm(scene: &Scene) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for s in &scene.solids {
        for p in &s.positions {
            for i in 0..3 {
                let v = p[i] as f64;
                if v < lo[i] {
                    lo[i] = v;
                }
                if v > hi[i] {
                    hi[i] = v;
                }
            }
        }
    }
    if !lo[0].is_finite() {
        return ([0.0; 3], [0.0; 3]);
    }
    (lo, hi)
}

async fn post_cad_print(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadPrintBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let spec = filament_spec_for(req.material.as_deref());
    let nozzle_mm = req
        .nozzle_mm
        .filter(|v| v.is_finite())
        .unwrap_or(0.4)
        .clamp(0.15, 1.2);
    let layer_height_mm = req
        .layer_height_mm
        .filter(|v| v.is_finite())
        .unwrap_or(0.2)
        .clamp(0.05, nozzle_mm * 0.85);
    let infill_pct = req
        .infill_pct
        .filter(|v| v.is_finite())
        .unwrap_or(25.0)
        .clamp(5.0, 100.0);
    let cost_per_kg = req
        .filament_cost_per_kg
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(spec.default_cost_per_kg);
    let machine_rate_hr = req
        .machine_rate_per_hr
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_FFF_MACHINE_RATE_PER_HR);
    let parts_per_bed = req.parts_per_bed.unwrap_or(1).clamp(1, 500);

    // Mode A: Sliced `.gcode` or `.gcode.3mf` toolpath via `bomcad-print::PrintFile`.
    if let Some(raw_gcode) = req.gcode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mut tmp = tempfile::Builder::new()
            .prefix("bomcad-print-")
            .suffix(".gcode")
            .tempfile()
            .map_err(|e| ApiV2Err::internal(format!("temp gcode error: {e}")))?;
        tmp.write_all(raw_gcode.as_bytes())
            .map_err(|e| ApiV2Err::internal(format!("writing temp gcode: {e}")))?;
        let pf = PrintFile::open(tmp.path())
            .map_err(|e| ApiV2Err::validation(format!("invalid gcode print file: {e}")))?;
        let tp = pf
            .read(1)
            .map_err(|e| ApiV2Err::validation(format!("parsing gcode toolpath failed: {e}")))?;
        let total_grams: f64 = tp.summary.filament.iter().map(|f| f.grams).sum();
        let total_meters: f64 = tp.summary.filament.iter().map(|f| f.metres).sum();
        let cost = compute_print_cost_breakdown(
            total_grams,
            tp.summary.seconds,
            cost_per_kg,
            machine_rate_hr,
            parts_per_bed,
        );
        return ok_v2(json!({
            "company": company.as_str(),
            "source": "gcode",
            "material": spec.material,
            "nozzle_mm": nozzle_mm,
            "layer_height_mm": layer_height_mm,
            "layer_count": tp.layers.len(),
            "parts_per_bed": cost.parts_per_bed,
            "filament_grams": cost.filament_grams,
            "filament_meters": (total_meters * 100.0).round() / 100.0,
            "print_time_minutes": cost.print_time_minutes,
            "print_time_hours": cost.print_time_hours,
            "bed_total_minutes": cost.bed_total_minutes,
            "filament_cost_per_kg": cost.filament_cost_per_kg,
            "machine_rate_per_hr": cost.machine_rate_per_hr,
            "material_cost": format_usd_cents(cost.material_cost_cents),
            "machine_cost": format_usd_cents(cost.machine_cost_cents),
            "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
            "bed_temp_c": spec.bed_temp_c,
            "nozzle_temp_c": spec.nozzle_temp_c,
        }));
    }

    // Check if an uploaded `file_id` is a `.gcode` or `.gcode.3mf` sliced file.
    if let Some(fid) = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, fid)?;
        let lower = meta.filename.to_ascii_lowercase();
        if lower.ends_with(".gcode") || lower.ends_with(".gcode.3mf") {
            let suffix = if lower.ends_with(".gcode.3mf") {
                ".gcode.3mf"
            } else {
                ".gcode"
            };
            let mut tmp = tempfile::Builder::new()
                .prefix("bomcad-print-")
                .suffix(suffix)
                .tempfile()
                .map_err(|e| ApiV2Err::internal(format!("temp print file error: {e}")))?;
            tmp.write_all(&bytes)
                .map_err(|e| ApiV2Err::internal(format!("writing temp print file: {e}")))?;
            let pf = PrintFile::open(tmp.path())
                .map_err(|e| ApiV2Err::validation(format!("invalid print file: {e}")))?;
            let tp = pf
                .read(1)
                .map_err(|e| ApiV2Err::validation(format!("parsing print toolpath failed: {e}")))?;
            let total_grams: f64 = tp.summary.filament.iter().map(|f| f.grams).sum();
            let total_meters: f64 = tp.summary.filament.iter().map(|f| f.metres).sum();
            let cost = compute_print_cost_breakdown(
                total_grams,
                tp.summary.seconds,
                cost_per_kg,
                machine_rate_hr,
                parts_per_bed,
            );
            return ok_v2(json!({
                "company": company.as_str(),
                "file_id": fid,
                "source": "sliced_file",
                "material": spec.material,
                "nozzle_mm": nozzle_mm,
                "layer_height_mm": layer_height_mm,
                "layer_count": tp.layers.len(),
                "parts_per_bed": cost.parts_per_bed,
                "filament_grams": cost.filament_grams,
                "filament_meters": (total_meters * 100.0).round() / 100.0,
                "print_time_minutes": cost.print_time_minutes,
                "print_time_hours": cost.print_time_hours,
                "bed_total_minutes": cost.bed_total_minutes,
                "filament_cost_per_kg": cost.filament_cost_per_kg,
                "machine_rate_per_hr": cost.machine_rate_per_hr,
                "material_cost": format_usd_cents(cost.material_cost_cents),
                "machine_cost": format_usd_cents(cost.machine_cost_cents),
                "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
                "bed_temp_c": spec.bed_temp_c,
                "nozzle_temp_c": spec.nozzle_temp_c,
            }));
        }
    }

    // Mode B: 3D CAD mesh scene FFF volumetric & layer estimator.
    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.file_id.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;
    let cnc = analyze_scene(&scene, DisplayUnits::Mm, &StockAllowances::default());
    let (lo, hi) = scene_aabb_mm(&scene);
    let size_x_mm = (hi[0] - lo[0]).max(0.0);
    let size_y_mm = (hi[1] - lo[1]).max(0.0);
    let size_z_mm = (hi[2] - lo[2]).max(0.0);

    let solid_vol_mm3 = cnc.total_volume_mm3.max(0.0);
    let surf_area_mm2 = cnc.total_surface_area_mm2.max(0.0);
    // 3 perimeter walls (`3 * nozzle_mm` shell) + infill fraction of interior core + 6% purge/brim overhead.
    let shell_thickness_mm = nozzle_mm * 3.0;
    let shell_vol_mm3 = (surf_area_mm2 * shell_thickness_mm).min(solid_vol_mm3);
    let core_vol_mm3 = (solid_vol_mm3 - shell_vol_mm3).max(0.0);
    let extruded_vol_mm3 = (shell_vol_mm3 + core_vol_mm3 * (infill_pct / 100.0)) * 1.06;
    let extruded_vol_cm3 = extruded_vol_mm3 / 1000.0;
    let filament_grams = extruded_vol_cm3 * spec.density_g_cm3;
    // 1.75 mm filament cross-section area = pi * (0.875)^2 = 2.40528 mm^2.
    let filament_meters = (extruded_vol_mm3 / (std::f64::consts::PI * 0.875_f64 * 0.875_f64)) / 1000.0;

    let layer_count = if size_z_mm > 0.0 {
        (size_z_mm / layer_height_mm).ceil() as u32
    } else {
        1
    };
    // Volumetric extrusion flow rate (mm^3/s), capped by hotend melt capacity (~15 mm^3/s for 0.4mm).
    let max_flow_mm3_s = 15.0 * (nozzle_mm / 0.4).powi(2);
    let line_width_mm = nozzle_mm * 1.12;
    let nominal_flow_mm3_s = (line_width_mm * layer_height_mm * spec.default_print_speed_mm_s)
        .min(max_flow_mm3_s)
        .max(1.0);
    // Account for travel moves, retractions, acceleration, and first-layer slowdown (~1.45x + 6 min warmup).
    let extrusion_secs = extruded_vol_mm3 / nominal_flow_mm3_s;
    let print_time_secs = extrusion_secs * 1.45 + (layer_count as f64) * 1.2 + 360.0;
    let cost = compute_print_cost_breakdown(
        filament_grams,
        print_time_secs,
        cost_per_kg,
        machine_rate_hr,
        parts_per_bed,
    );

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": req.file_id,
        "source": "mesh_estimate",
        "solid_count": cnc.solid_count,
        "material": spec.material,
        "density_g_cm3": spec.density_g_cm3,
        "nozzle_mm": nozzle_mm,
        "layer_height_mm": layer_height_mm,
        "infill_pct": infill_pct,
        "parts_per_bed": cost.parts_per_bed,
        "bounding_box_mm": {
            "x": (size_x_mm * 100.0).round() / 100.0,
            "y": (size_y_mm * 100.0).round() / 100.0,
            "z": (size_z_mm * 100.0).round() / 100.0,
        },
        "solid_volume_cm3": (solid_vol_mm3 / 1000.0 * 100.0).round() / 100.0,
        "extruded_volume_cm3": (extruded_vol_cm3 * 100.0).round() / 100.0,
        "layer_count": layer_count,
        "filament_grams": cost.filament_grams,
        "filament_meters": (filament_meters * 100.0).round() / 100.0,
        "print_time_minutes": cost.print_time_minutes,
        "print_time_hours": cost.print_time_hours,
        "bed_total_minutes": cost.bed_total_minutes,
        "filament_cost_per_kg": cost.filament_cost_per_kg,
        "machine_rate_per_hr": cost.machine_rate_per_hr,
        "material_cost": format_usd_cents(cost.material_cost_cents),
        "machine_cost": format_usd_cents(cost.machine_cost_cents),
        "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
        "bed_temp_c": spec.bed_temp_c,
        "nozzle_temp_c": spec.nozzle_temp_c,
    }))
}

// ============================================================================
// 9. GET /cad/materials-stock-overlay (MasterStore BOM + Unrestricted Stock + Remnants)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct MaterialsOverlayQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
}

fn list_all_master_cad<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

async fn get_cad_materials_stock_overlay(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<MaterialsOverlayQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let items = list_all_master_cad::<ItemRecord>(&db, &company)?;
    let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
    let stock_ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let remnant_ledger =
        RemnantLedger::project_from_store(db.as_ref(), &company).map_err(map_erp_err_v2)?;

    // Aggregate ONLY unrestricted, non-quarantined, non-ProjectQStock positions per part.
    let mut unrestricted_qty: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut unrestricted_val: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut excluded_quarantine_qty: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut excluded_project_q_qty: BTreeMap<String, Decimal> = BTreeMap::new();

    for pos in stock_ledger.positions() {
        if !principal
            .actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        let pid = pos.key.part_id.as_str().to_string();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                *unrestricted_qty.entry(pid.clone()).or_insert(Decimal::ZERO) += pos.available();
                *unrestricted_val.entry(pid).or_insert(Decimal::ZERO) += pos.total_value();
            }
            StockBucket::Quarantine | StockBucket::Blocked => {
                *excluded_quarantine_qty.entry(pid).or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::ProjectQStock(_) => {
                *excluded_project_q_qty.entry(pid).or_insert(Decimal::ZERO) += pos.on_hand;
            }
            _ => {}
        }
    }

    let mut remnants_by_part: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut active_remnants = Vec::new();
    for rem in remnant_ledger.all() {
        if !principal
            .actor
            .can_access_scope(&rem.company, Some(&rem.plant))
        {
            continue;
        }
        if rem.status != RemnantStatus::Available {
            continue;
        }
        let rj = json!({
            "remnant_id": rem.remnant_id,
            "part_id": rem.part_id.as_str(),
            "alloy": rem.alloy,
            "remaining_length_in": rem.remaining_length_in.to_string(),
            "remaining_value": rem.remaining_value.to_string(),
            "heat_number": rem.heat_number,
            "rack_location": rem.rack_location,
        });
        remnants_by_part
            .entry(rem.part_id.as_str().to_string())
            .or_default()
            .push(rj.clone());
        active_remnants.push(rj);
    }

    let scene_solid_names: Vec<String> = if let Some(fid) = query
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, fid)?;
        load_scene_from_bytes(&bytes, &meta.filename)?
            .solids
            .into_iter()
            .map(|s| s.name)
            .collect()
    } else {
        Vec::new()
    };

    let bom_by_parent: BTreeMap<String, &BomRecord> = boms
        .iter()
        .map(|b| (b.parent_item_id.as_str().to_string(), b))
        .collect();

    let mut parts_out = Vec::new();
    let mut stock_map = serde_json::Map::new();

    for item in &items {
        let pid = item.id.as_str().to_string();
        let avail = unrestricted_qty.get(&pid).copied().unwrap_or(Decimal::ZERO);
        let val = unrestricted_val.get(&pid).copied().unwrap_or(Decimal::ZERO);
        let q_excl = excluded_quarantine_qty
            .get(&pid)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let proj_excl = excluded_project_q_qty
            .get(&pid)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let part_remnants = remnants_by_part.get(&pid).cloned().unwrap_or_default();
        let in_scene = scene_solid_names.is_empty()
            || scene_solid_names.iter().any(|n| {
                n.eq_ignore_ascii_case(&pid)
                    || n.eq_ignore_ascii_case(&item.sku)
                    || item
                        .cad_part_id
                        .as_deref()
                        .is_some_and(|cp| n.eq_ignore_ascii_case(cp))
            });
        let bom_components: Vec<Value> = bom_by_parent
            .get(&pid)
            .map(|b| {
                b.lines
                    .iter()
                    .map(|l| {
                        let cid = l.component_item_id.as_str();
                        json!({
                            "component_item_id": cid,
                            "qty_per": l.qty_per.to_string(),
                            "unit": l.unit,
                            "available_unrestricted": unrestricted_qty.get(cid).copied().unwrap_or(Decimal::ZERO).to_string(),
                            "remnant_count": remnants_by_part.get(cid).map(Vec::len).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        stock_map.insert(
            pid.clone(),
            json!({
                "available_unrestricted": avail.to_string(),
                "unrestricted_value": val.to_string(),
                "excluded_quarantine_qty": q_excl.to_string(),
                "excluded_project_q_qty": proj_excl.to_string(),
                "remnant_count": part_remnants.len(),
            }),
        );

        parts_out.push(json!({
            "part_id": pid,
            "sku": item.sku,
            "name": item.name,
            "kind": item.kind,
            "base_unit": item.base_unit,
            "cad_part_id": item.cad_part_id,
            "cad_digest": item.cad_digest,
            "in_active_model": in_scene,
            "available_unrestricted": avail.to_string(),
            "unrestricted_value": val.to_string(),
            "excluded_quarantine_qty": q_excl.to_string(),
            "excluded_project_q_qty": proj_excl.to_string(),
            "remnants": part_remnants,
            "bom_components": bom_components,
        }));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": query.file_id,
        "scene_solids": scene_solid_names,
        "parts": parts_out,
        "stock": Value::Object(stock_map),
        "remnants": active_remnants,
    }))
}

// ============================================================================
// 10. Persisted ECM ECO Lifecycle (`/ecm/ecos`, `/approve`, `/implement`)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ListEcosQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    part_id: String,
    from_rev: String,
    to_rev: String,
    title: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    process_kind: Option<String>,
    #[serde(default)]
    before_file_id: Option<String>,
    #[serde(default)]
    after_file_id: Option<String>,
    #[serde(default)]
    affected_op_seq: Option<u32>,
    #[serde(default)]
    pub bom_changes: Vec<EcoBomChangeRecord>,
}

#[derive(Debug, Default, Deserialize)]
struct ApproveEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ImplementEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    place_mes_hold: Option<bool>,
    #[serde(default)]
    bump_item_rev: Option<bool>,
    #[serde(default)]
    pub bom_changes: Vec<EcoBomChangeRecord>,
}

fn parse_tolerant_bom_changes(val: &Value) -> Vec<EcoBomChangeRecord> {
    if let Ok(direct) = serde_json::from_value::<Vec<EcoBomChangeRecord>>(val.clone()) {
        return direct;
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_action = obj
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let part_str = obj
            .get("part_id")
            .or_else(|| obj.get("component_part_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_action.is_empty() || part_str.is_empty() {
            continue;
        }
        let action = match raw_action.to_ascii_lowercase().as_str() {
            "replace" => "replace_part".to_string(),
            "update_qty" => "change_qty".to_string(),
            other => other.to_string(),
        };
        let replacement_part_id = obj
            .get("replacement_part_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PartId::new);
        let qty_per = obj
            .get("qty_per")
            .or_else(|| obj.get("new_qty"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.trim().parse::<Decimal>().ok())
                    .or_else(|| v.as_i64().map(Decimal::from))
                    .or_else(|| v.as_f64().and_then(|f| Decimal::try_from(f).ok()))
            });
        let unit = obj
            .get("unit")
            .and_then(Value::as_str)
            .and_then(|s| Unit::parse(s).ok());
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        out.push(EcoBomChangeRecord {
            action,
            part_id: PartId::new(part_str),
            replacement_part_id,
            qty_per,
            unit,
            note,
        });
    }
    out
}

fn eco_row_to_record(row: EcoRow) -> EcoRecord {
    if let Ok(mut rec) = serde_json::from_str::<EcoRecord>(&row.payload_json) {
        rec.eco_id = row.eco_id;
        if !row.status.trim().is_empty() {
            rec.status = row.status;
        }
        return rec;
    }
    let payload: Value = serde_json::from_str(&row.payload_json).unwrap_or(Value::Null);
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let affected_op_seq = payload
        .get("affected_op_seq")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let held_work_orders = payload
        .get("held_work_orders")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let stale_nc_programs = payload
        .get("stale_nc_programs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let bom_changes = payload
        .get("bom_changes")
        .map(parse_tolerant_bom_changes)
        .unwrap_or_default();
    EcoRecord {
        eco_id: row.eco_id,
        company: row.company,
        part_id: PartId::new(row.part_id),
        from_rev: Revision::new(row.from_rev),
        to_rev: Revision::new(row.to_rev),
        title: row.title,
        reason,
        status: row.status,
        process_kind: row.process_kind,
        before_file_id: row.before_file_id,
        after_file_id: row.after_file_id,
        affected_op_seq,
        held_work_orders,
        stale_nc_programs,
        bom_changes,
    }
}

fn load_company_ecos(db: &TenantDb, company: &CompanyCode) -> Result<Vec<EcoRecord>, ApiV2Err> {
    let rows = db
        .list_ecos(company, None, None)
        .map_err(map_erp_err_v2)?;
    Ok(rows.into_iter().map(eco_row_to_record).collect())
}

fn validate_eco_bom_changes(changes: &[EcoBomChangeRecord]) -> Result<(), ApiV2Err> {
    for (idx, ch) in changes.iter().enumerate() {
        let part = ch.part_id.as_str().trim();
        if part.is_empty() {
            return Err(ApiV2Err::validation(format!(
                "BOM change {} must specify a part_id",
                idx + 1
            )));
        }
        let action = ch.action.trim().to_ascii_lowercase();
        match action.as_str() {
            "add" => {
                if let Some(q) = ch.qty_per
                    && q <= Decimal::ZERO
                {
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('add' for '{part}') qty_per must be positive",
                        idx + 1
                    )));
                }
            }
            "remove" => {}
            "change_qty" | "update_qty" => {
                if !ch.qty_per.is_some_and(|q| q > Decimal::ZERO) {
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('change_qty' for '{part}') requires a positive qty_per",
                        idx + 1
                    )));
                }
            }
            "replace_part" | "replace" => {
                if !ch
                    .replacement_part_id
                    .as_ref()
                    .is_some_and(|r| !r.as_str().trim().is_empty())
                {
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('replace_part' for '{part}') requires replacement_part_id",
                        idx + 1
                    )));
                }
                if let Some(q) = ch.qty_per
                    && q <= Decimal::ZERO
                {
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('replace_part' for '{part}') qty_per must be positive",
                        idx + 1
                    )));
                }
            }
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported BOM change action '{other}'; expected add, remove, change_qty, or replace_part"
                )));
            }
        }
    }
    Ok(())
}

fn apply_eco_bom_changes_to_lines(
    lines: &mut Vec<BomLineRecord>,
    changes: &[EcoBomChangeRecord],
    effective_date: NaiveDate,
) {
    for ch in changes {
        let target_part = ch.part_id.as_str().trim();
        if target_part.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                let qty = ch.qty_per.unwrap_or(Decimal::ONE);
                if let Some(existing) = lines
                    .iter_mut()
                    .find(|l| l.component_item_id.as_str() == target_part)
                {
                    existing.qty_per = qty;
                    if let Some(u) = ch.unit {
                        existing.unit = u;
                    }
                    existing.effective_from = Some(effective_date);
                } else {
                    lines.push(BomLineRecord {
                        component_item_id: PartId::new(target_part),
                        qty_per: qty,
                        unit: ch.unit.unwrap_or(Unit::Ea),
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: None,
                        is_optional: false,
                        effective_from: Some(effective_date),
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    });
                }
            }
            "remove" => {
                lines.retain(|l| l.component_item_id.as_str() != target_part);
            }
            "change_qty" | "update_qty" => {
                if let Some(q) = ch.qty_per {
                    for l in lines.iter_mut() {
                        if l.component_item_id.as_str() == target_part {
                            l.qty_per = q;
                            if let Some(u) = ch.unit {
                                l.unit = u;
                            }
                        }
                    }
                }
            }
            "replace_part" | "replace" => {
                if let Some(repl) = ch
                    .replacement_part_id
                    .as_ref()
                    .map(|p| p.as_str().trim())
                    .filter(|s| !s.is_empty())
                {
                    for l in lines.iter_mut() {
                        if l.component_item_id.as_str() == target_part {
                            l.component_item_id = PartId::new(repl);
                            if let Some(q) = ch.qty_per {
                                l.qty_per = q;
                            }
                            if let Some(u) = ch.unit {
                                l.unit = u;
                            }
                            l.effective_from = Some(effective_date);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

async fn get_ecm_ecos(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListEcosQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ecos: Vec<EcoRecord> = load_company_ecos(&db, &company)?
        .into_iter()
        .filter(|e| status_filter.is_none_or(|st| e.status.eq_ignore_ascii_case(st)))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "ecos": ecos,
    }))
}

async fn post_ecm_eco(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let part_id = req.part_id.trim();
    if part_id.is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    if req.title.trim().is_empty() {
        return Err(ApiV2Err::validation("title must not be empty"));
    }
    // Validate `process_kind` alias if provided (`additive_fff` / `additive_print` / `subtractive_cnc` / `assembly`).
    let _ = parse_process_kind(req.process_kind.as_deref())?;
    validate_eco_bom_changes(&req.bom_changes)?;

    let eco_id = match req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("ECO-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("ECO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };

    let eco = EcoRecord {
        eco_id: eco_id.clone(),
        company: company.clone(),
        part_id: PartId::new(part_id),
        from_rev: Revision::new(req.from_rev.trim()),
        to_rev: Revision::new(req.to_rev.trim()),
        title: req.title.trim().to_string(),
        reason: req.reason.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        status: "draft".to_string(),
        process_kind: req
            .process_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| Some("subtractive_cnc".to_string())),
        before_file_id: req.before_file_id,
        after_file_id: req.after_file_id,
        affected_op_seq: req.affected_op_seq,
        held_work_orders: Vec::new(),
        stale_nc_programs: Vec::new(),
        bom_changes: req.bom_changes,
    };

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.created",
        serde_json::to_value(&eco)
            .map_err(|e| ApiV2Err::internal(format!("serializing eco.created: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.created",
            "company": company.as_str(),
            "eco_id": eco_id,
            "part_id": part_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({ "eco": eco }))
}

async fn post_ecm_eco_approve(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ApproveEcoBody = if body.is_empty() {
        ApproveEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ApprovePo)?;

    let ecos = load_company_ecos(&db, &company)?;
    let mut eco = ecos
        .into_iter()
        .find(|e| e.eco_id == eco_id)
        .ok_or_else(|| ApiV2Err::not_found(format!("ECO '{eco_id}' not found")))?;

    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' is already implemented"
        )));
    }
    eco.status = "approved".to_string();

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.approved",
        json!({
            "eco_id": eco_id,
            "approved_by": principal.actor.id,
            "note": req.note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.approved",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "eco": eco }))
}

async fn post_ecm_eco_implement(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ImplementEcoBody = if body.is_empty() {
        ImplementEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = resolve_default_plant(&db, &company, None)?;
    enforce_tenant_write(
        &principal,
        &company,
        Some(&plant),
        Permission::ReleaseProduction,
    )?;

    let ecos = load_company_ecos(&db, &company)?;
    let mut eco = ecos
        .into_iter()
        .find(|e| e.eco_id == eco_id)
        .ok_or_else(|| ApiV2Err::not_found(format!("ECO '{eco_id}' not found")))?;

    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' is already implemented"
        )));
    }
    if !eco.status.eq_ignore_ascii_case("approved") {
        return Err(ApiV2Err::validation(format!(
            "ECO must be approved before implementation (ECO '{}' is currently '{}'). Please obtain Engineering approval first.",
            eco.eco_id, eco.status
        )));
    }
    validate_eco_bom_changes(&req.bom_changes)?;
    let effective_bom_changes: Vec<EcoBomChangeRecord> = if !req.bom_changes.is_empty() {
        req.bom_changes.clone()
    } else {
        eco.bom_changes.clone()
    };
    validate_eco_bom_changes(&effective_bom_changes)?;

    let place_mes_hold = req.place_mes_hold.unwrap_or(true);
    let bump_item_rev = req.bump_item_rev.unwrap_or(true);
    let process_kind = parse_process_kind(eco.process_kind.as_deref())?;
    let today = Utc::now().date_naive();

    // Hydrate OpsEngine work orders + MasterStore work orders for blast-radius & stop-work holds.
    let mut ops = OpsEngine::new("v2-ecm-implement");
    ops.replay_orders_from_store(db.as_ref(), Some(&company))
        .map_err(map_erp_err_v2)?;

    let master_wos = list_all_master_cad::<WorkOrderRecord>(&db, &company)?;
    let mut work_orders: Vec<WorkOrder> = ops.work_orders().values().cloned().collect();
    let mut seen_wo_ids: BTreeSet<WorkOrderId> = work_orders.iter().map(|w| w.id.clone()).collect();
    let currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|c| c.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);

    for mwo in &master_wos {
        let wid = WorkOrderId::new(&mwo.id);
        if seen_wo_ids.insert(wid.clone())
            && !matches!(
                mwo.status,
                MasterWorkOrderStatus::Completed
                    | MasterWorkOrderStatus::Closed
                    | MasterWorkOrderStatus::Cancelled
            )
        {
            work_orders.push(WorkOrder {
                id: wid,
                company: mwo.company.clone(),
                plant: mwo.plant_id.clone(),
                part_id: mwo.item_id.clone(),
                revision: mwo.revision.clone(),
                planned_qty: bomcad_erp_core::Qty::new(mwo.qty_ordered, bomcad_erp_core::Unit::Ea),
                completed_qty: mwo.qty_completed,
                scrapped_qty: mwo.qty_scrapped,
                status: bomcad_ops::WorkOrderStatus::Released,
                routing_id: bomcad_ops::RoutingId::new(
                    mwo.routing_id
                        .clone()
                        .unwrap_or_else(|| format!("RT-{}", mwo.item_id.as_str())),
                ),
                wbs_id: mwo.wbs_id.clone(),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Decimal::ZERO,
                planned_start: mwo.start_date,
                planned_due: mwo.due_date,
                actual_start: None,
                actual_finish: None,
                git_commit: mwo.cad_commit.clone(),
                reservations: Vec::new(),
                confirmations: Vec::new(),
                wip_material_cost: mwo.actual_material_cost,
                wip_labor_cost: mwo.actual_labor_cost,
                wip_machine_cost: mwo.actual_overhead_cost,
                wip_scrapped_cost: mwo.actual_scrap_cost,
                wip_completed_fg_cost: Decimal::ZERO,
                variance_posted: Decimal::ZERO,
                wip_functional_balance: mwo.actual_material_cost
                    + mwo.actual_labor_cost
                    + mwo.actual_overhead_cost,
            });
        }
    }

    // Collect NC programs linked to this part in `tenant_files` or Routings.
    let mut nc_programs: Vec<NcProgramRef> = Vec::new();
    let stored_nc_rows: Vec<(String, String, Option<String>)> = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT file_id, filename, linked_entity_id FROM tenant_files WHERE company = ?1",
            )?;
            let mapped = stmt.query_map(params![company.as_str()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))
            })?;
            let mut out = Vec::new();
            for row in mapped.flatten() {
                out.push(row);
            }
            Ok(out)
        })
        .unwrap_or_default();
    for (fid, fname, linked_id) in stored_nc_rows {
        let lower = fname.to_ascii_lowercase();
        let is_nc = lower.ends_with(".nc") || lower.ends_with(".tap") || lower.ends_with(".gcode");
        if is_nc
            && (linked_id.as_deref() == Some(eco.part_id.as_str())
                || fname.to_ascii_lowercase().contains(&eco.part_id.as_str().to_ascii_lowercase()))
        {
            nc_programs.push(NcProgramRef {
                program_id: fid,
                part_id: eco.part_id.clone(),
                revision: eco.from_rev.clone(),
                work_center_id: None,
                op_seq: eco.affected_op_seq,
                file_path: Some(fname),
            });
        }
    }
    let routings = list_all_master_cad::<RoutingRecord>(&db, &company)?;
    for rt in &routings {
        if rt.item_id == eco.part_id && rt.revision != eco.to_rev {
            for op in &rt.ops {
                if !op.is_outside_process {
                    nc_programs.push(NcProgramRef {
                        program_id: format!("NC-{}-OP{}", rt.id, op.op_seq),
                        part_id: rt.item_id.clone(),
                        revision: rt.revision.clone(),
                        work_center_id: Some(op.work_center_id.clone()),
                        op_seq: Some(op.op_seq),
                        file_path: None,
                    });
                }
            }
        }
    }

    let stock_ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let domain_eco = Eco {
        id: EcoId::new(&eco.eco_id),
        company: company.clone(),
        plant: plant.clone(),
        part_id: eco.part_id.clone(),
        from_rev: eco.from_rev.clone(),
        to_rev: eco.to_rev.clone(),
        title: eco.title.clone(),
        description: eco.reason.clone().unwrap_or_else(|| eco.title.clone()),
        reason: EcoReason::DesignImprovement,
        interchangeability: Interchangeability::NonInterchangeable,
        status: EcoStatus::Approved,
        wbs_id: None,
        effective_date: today,
        serial_from: None,
        git_commit: None,
        currency,
        before_bom: Vec::new(),
        after_bom: Vec::new(),
        before_unit_cost: Decimal::ZERO,
        after_unit_cost: Decimal::ZERO,
        before_scene: None,
        after_scene: None,
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: principal.actor.id.clone(),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: Some(principal.actor.id.clone()),
        approved_at: Some(Utc::now()),
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let before_scene_opt = eco
        .before_file_id
        .as_deref()
        .and_then(|fid| read_tenant_file_bytes(&state, &tenant, &db, &company, fid).ok())
        .and_then(|(m, b)| load_scene_from_bytes(&b, &m.filename).ok());
    let after_scene_opt = eco
        .after_file_id
        .as_deref()
        .and_then(|fid| read_tenant_file_bytes(&state, &tenant, &db, &company, fid).ok())
        .and_then(|(m, b)| load_scene_from_bytes(&b, &m.filename).ok());

    let blast_input = BlastRadiusInput {
        before_scene: before_scene_opt.as_ref(),
        after_scene: after_scene_opt.as_ref(),
        stock_ledger: &stock_ledger,
        purchase_orders: &[],
        work_orders: &work_orders,
        options: BlastRadiusOptions {
            process_kind,
            affected_op_seq: eco.affected_op_seq,
            use_name_fallback_compare: true,
            ..BlastRadiusOptions::default()
        },
    };

    let blast_report = compute_blast_radius(&domain_eco, &blast_input).map_err(map_erp_err_v2)?;
    let impact = identify_subtractive_stop_work_and_stale_nc(&domain_eco, &blast_report, &nc_programs);

    let mut held_work_orders: Vec<String> = Vec::new();
    if place_mes_hold {
        for hold in &impact.stop_work_holds {
            let wo_id = &hold.work_order_id;
            if ops.work_order(wo_id).is_some() {
                let _ = ops.place_eco_hold(
                    db.as_ref(),
                    &principal.actor,
                    wo_id,
                    &eco.eco_id,
                    &hold.reason,
                    today,
                    hold.nc_stale,
                );
            } else {
                // Emit canonical `wo.eco_hold_placed` even for MasterStore-only open WOs.
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(hold.plant.clone()),
                    &principal.actor.id,
                    "v2-ecm-implement",
                    "wo",
                    wo_id.as_str(),
                    "wo.eco_hold_placed",
                    json!({
                        "work_order_id": wo_id.as_str(),
                        "eco_id": eco.eco_id,
                        "reason": hold.reason,
                        "placed_date": today.to_string(),
                        "nc_stale": hold.nc_stale,
                    }),
                );
                let _ = db.append(&[ev]);
            }
            // Mirror `OnHold` status back into MasterStore WorkOrderRecord.
            let _ = db.with_writer_tx(|tx| {
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id.as_str())? {
                    stored.data.status = MasterWorkOrderStatus::OnHold;
                    let _ = MasterStore::update(tx, &stored.data, stored.version);
                }
                Ok(())
            });
            held_work_orders.push(wo_id.as_str().to_string());
        }
    }

    let stale_nc_programs: Vec<String> = impact
        .stale_nc_programs
        .iter()
        .map(|p| p.program_id.clone())
        .collect();

    // Apply real BOM redline changes and bump BOM, Routing, and Item CAD digest revision metadata in MasterStore.
    let mut updated_item_rev: Option<String> = None;
    let mut bom_lines_before: usize = 0;
    let mut bom_lines_after: usize = 0;
    let mut boms_updated: usize = 0;

    let after_sha = if bump_item_rev {
        eco.after_file_id
            .as_deref()
            .and_then(|fid| load_tenant_file_row(&db, &company, fid).ok())
            .map(|r| r.sha256)
    } else {
        None
    };

    let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
    db.with_writer_tx(|tx| {
        if bump_item_rev
            && let Some(mut item_stored) =
                MasterStore::get::<ItemRecord>(tx, eco.part_id.as_str())?
        {
            if let Some(ref sha) = after_sha {
                item_stored.data.cad_digest = Some(sha.clone());
            }
            let rev_tag = format!("[Rev {}]", eco.to_rev.as_str());
            if !item_stored.data.description.contains(&rev_tag) {
                item_stored.data.description = if item_stored.data.description.trim().is_empty() {
                    rev_tag
                } else {
                    format!("{} {}", item_stored.data.description.trim(), rev_tag)
                };
            }
            let _ = MasterStore::update(tx, &item_stored.data, item_stored.version);
        }

        let mut matched_any_bom = false;
        for b in &boms {
            if b.parent_item_id == eco.part_id
                && let Some(mut stored) = MasterStore::get::<BomRecord>(tx, &b.id)?
            {
                matched_any_bom = true;
                bom_lines_before += stored.data.lines.len();
                let mut modified = false;
                if bump_item_rev {
                    stored.data.revision = eco.to_rev.clone();
                    modified = true;
                }
                if !effective_bom_changes.is_empty() {
                    apply_eco_bom_changes_to_lines(
                        &mut stored.data.lines,
                        &effective_bom_changes,
                        today,
                    );
                    modified = true;
                }
                bom_lines_after += stored.data.lines.len();
                if modified {
                    let _ = MasterStore::update(tx, &stored.data, stored.version);
                    boms_updated += 1;
                }
            }
        }
        if !matched_any_bom && !effective_bom_changes.is_empty() {
            let mut lines = Vec::new();
            apply_eco_bom_changes_to_lines(&mut lines, &effective_bom_changes, today);
            if !lines.is_empty() {
                bom_lines_after = lines.len();
                let new_bom = BomRecord {
                    id: format!("BOM-{}-{}", eco.part_id.as_str(), eco.to_rev.as_str()),
                    company: company.clone(),
                    plant_id: plant.clone(),
                    parent_item_id: eco.part_id.clone(),
                    revision: eco.to_rev.clone(),
                    alt_bom: "01".to_string(),
                    valid_from: Some(today),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines,
                };
                let _ = MasterStore::create(tx, &new_bom);
                boms_updated += 1;
            }
        }

        if bump_item_rev {
            for rt in &routings {
                if rt.item_id == eco.part_id
                    && let Some(mut stored) = MasterStore::get::<RoutingRecord>(tx, &rt.id)?
                {
                    stored.data.revision = eco.to_rev.clone();
                    let _ = MasterStore::update(tx, &stored.data, stored.version);
                }
            }
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    if bump_item_rev {
        updated_item_rev = Some(eco.to_rev.as_str().to_string());
    }

    eco.status = "implemented".to_string();
    eco.held_work_orders = held_work_orders.clone();
    eco.stale_nc_programs = stale_nc_programs.clone();
    eco.bom_changes = effective_bom_changes;

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco.eco_id,
        "eco.implemented",
        json!({
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "from_rev": eco.from_rev.as_str(),
            "to_rev": eco.to_rev.as_str(),
            "held_work_orders": held_work_orders,
            "stale_nc_programs": stale_nc_programs,
            "updated_item_rev": updated_item_rev,
            "bom_lines_before": bom_lines_before,
            "bom_lines_after": bom_lines_after,
            "boms_updated": boms_updated,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.implemented",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "held_work_orders": held_work_orders,
            "stale_nc_programs": stale_nc_programs,
            "bom_lines_before": bom_lines_before,
            "bom_lines_after": bom_lines_after,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "eco": eco,
        "held_work_orders": held_work_orders,
        "stale_nc_programs": stale_nc_programs,
        "updated_item_rev": updated_item_rev,
        "bom_lines_before": bom_lines_before,
        "bom_lines_after": bom_lines_after,
        "boms_updated": boms_updated,
        "blast_radius": blast_report,
    }))
}

/// Extension router hook populated by Wave 2 (`BE-W2-C`) for `/files`, `/cad/*`, and `/ecm/ecos` routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        .route(
            "/tenants/{tenant}/files",
            get(get_tenant_files).post(post_tenant_file),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}",
            get(get_tenant_file_download),
        )
        .route(
            "/tenants/{tenant}/cad/models/{file_id}",
            get(get_cad_model_mesh),
        )
        .route("/tenants/{tenant}/cad/fit", post(post_cad_fit))
        .route("/tenants/{tenant}/cad/print", post(post_cad_print))
        .route(
            "/tenants/{tenant}/cad/materials-stock-overlay",
            get(get_cad_materials_stock_overlay),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos",
            get(get_ecm_ecos).post(post_ecm_eco),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/approve",
            post(post_ecm_eco_approve),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/implement",
            post(post_ecm_eco_implement),
        )
}

#[cfg(test)]
mod print_cost_tests {
    use super::*;

    #[test]
    fn cad_print_body_deserializes_rate_aliases_and_parts_per_bed() {
        let body: CadPrintBody = serde_json::from_value(json!({
            "material": "ASA",
            "filament_usd_per_kg": 42.5,
            "machine_cost_per_hr": 3.25,
            "parts_per_bed": 6
        }))
        .unwrap();
        assert_eq!(body.filament_cost_per_kg, Some(42.5));
        assert_eq!(body.machine_rate_per_hr, Some(3.25));
        assert_eq!(body.parts_per_bed, Some(6));
    }

    #[test]
    fn print_cost_breakdown_conserves_cents_exactly_and_batches_bed_time() {
        // Rounding edge case: raw material 1.004 + raw machine 2.004 = 3.008 would drift 1 cent
        // if rounded independently; cent-first arithmetic keeps material + machine == unit cost!
        let edge = compute_print_cost_breakdown(30.12, 4809.6, 33.33, 1.50, 1);
        assert_eq!(
            edge.material_cost_cents + edge.machine_cost_cents,
            edge.estimated_unit_cost_cents
        );
        assert_eq!(edge.parts_per_bed, 1);
        assert_eq!(edge.bed_total_minutes, edge.print_time_minutes);

        // Multi-part bed with custom rates
        let batch = compute_print_cost_breakdown(40.0, 3600.0, 34.0, 2.50, 4);
        assert_eq!(batch.filament_cost_per_kg, 34.0);
        assert_eq!(batch.machine_rate_per_hr, 2.5);
        assert_eq!(format_usd_cents(batch.material_cost_cents), "1.36");
        assert_eq!(format_usd_cents(batch.machine_cost_cents), "2.50");
        assert_eq!(format_usd_cents(batch.estimated_unit_cost_cents), "3.86");
        assert_eq!(batch.parts_per_bed, 4);
        assert_eq!(batch.bed_total_minutes, 225.6);

        // Zero rates are respected cleanly
        let free = compute_print_cost_breakdown(50.0, 1800.0, 0.0, 0.0, 2);
        assert_eq!(format_usd_cents(free.material_cost_cents), "0.00");
        assert_eq!(format_usd_cents(free.machine_cost_cents), "0.00");
        assert_eq!(format_usd_cents(free.estimated_unit_cost_cents), "0.00");
    }
}
