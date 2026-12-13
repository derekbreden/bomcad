//! Wave 2 CAD Bridge, CNC Analysis, NC Toolpath Analysis, and 3D Compare + Subtractive ECO
//! Blast-Radius routes under `/api/v2/tenants/{tenant}/cad/*`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use bomcad_cad_bridge::sync_cad_project_to_tenant_db;
use bomcad_compare::compare_scenes_with_fallback;
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    ManufacturingProcessKind, RevisionBomLine, SceneRef, WorkOrderOpSplit, compute_blast_radius,
};
use bomcad_erp_core::{
    CompanyCode, Currency, EventFilter, EventStore, PartId, Permission, PlantId, Revision,
};
use bomcad_io::LoadOptions;
use bomcad_ledger::StockLedger;
use bomcad_master::{CompanyRecord, ListQuery, MasterStore, PlantRecord};
use bomcad_ops::{OpsEngine, WorkOrder, WorkOrderId};
use bomcad_platform_db::TenantDb;
use bomcad_print::{NcAnalysisOptions, parse_nc_str};
use bomcad_procure::PurchaseOrder;
use bomcad_query::{DisplayUnits, StockAllowances, analyze_scene};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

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
    let scene = resolve_scene(&state, &tenant, req.scene, req.cad_path.as_deref(), "scene")?;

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

    let source = match (req.source, req.nc_path.as_deref()) {
        (Some(s), _) if !s.trim().is_empty() => s,
        (_, Some(path_str)) if !path_str.trim().is_empty() => {
            let p = state.confine_tenant_host_path(&tenant, path_str)?;
            if !p.is_file() {
                return Err(ApiV2Err::not_found("NC program file not found"));
            }
            std::fs::read_to_string(&p)
                .map_err(|e| ApiV2Err::validation(format!("cannot read NC file: {e}")))?
        }
        _ => {
            return Err(ApiV2Err::validation(
                "nc-analyze requires non-empty 'source' text or 'nc_path'",
            ));
        }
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
    #[serde(default = "default_subtractive_cnc")]
    pub process_kind: ManufacturingProcessKind,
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

fn default_subtractive_cnc() -> ManufacturingProcessKind {
    ManufacturingProcessKind::SubtractiveCnc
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

    let before_scene = resolve_scene(
        &state,
        &tenant,
        req.before_scene,
        req.before_path.as_deref(),
        "before_scene",
    )?;
    let after_scene = resolve_scene(
        &state,
        &tenant,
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
        process_kind: req.process_kind,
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
