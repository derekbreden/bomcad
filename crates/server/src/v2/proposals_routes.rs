//! Wave 3 unified `ProposalBus` HTTP routes under `/api/v2/tenants/{tenant}/proposals/*`.
//!
//! Security & honesty invariants:
//! - Every route fails closed via [`authenticate_for_tenant`] (ignoring legacy `X-Bomcad-*` headers).
//! - `GET /tenants/{tenant}/proposals` reads live from `TenantDb::query_proposals` + `ProposalBus`.
//! - `POST /tenants/{tenant}/proposals` permits BOTH human AND `Role::Agent` bearer tokens
//!   (`Permission::WriteDraft`) to stage & deterministically verify a proposal across Books,
//!   Operations, and Engineering (`201 Created` with `proposal` + `verification` + `deep_link`).
//! - `POST /tenants/{tenant}/proposals/batch-approve`, `/approve`, `/reject`, and `/execute` are
//!   STRICTLY human-only (`!principal.is_agent` -> `HTTP 403 FORBIDDEN` BEFORE proposal lookup).
//! - `POST /tenants/{tenant}/proposals/{id}/execute` is idempotent (`409 CONFLICT` on repeat) and
//!   commits real domain mutations against `TenantDb`, `MasterStore`, and isolated `BooksWorkspace`.
//! - Every proposal write emits a per-tenant SSE notification via `V2State::publish_tenant_event`.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::BooksWorkspace;
use bomcad_compare::compare_scenes_with_fallback;
use bomcad_copilots::{
    ProposalBus, ProposalKind, StageProposalRequest, SubstituteFitSpec, VerificationContext,
    execute_books_op_in_vault, execute_bus_proposal_default, has_human_decision_role,
    is_agent_only_actor,
};
use bomcad_erp_core::contracts::{
    ProposalRecord, ProposalSource, ProposalStatus, VerificationCheck, WorkspaceArea,
};
use bomcad_erp_core::{CompanyCode, ErpError, PartId, Permission, PlantId, Role};
use bomcad_io::LoadOptions;
use bomcad_master::{BomRecord, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{
    enforce_tenant_read, open_synced_books_workspace, principal_sign_off, resolve_company_code,
    sync_books_events_to_tenant_db,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

/// Builds the Wave 3 `ProposalBus` routes merged into `/api/v2`.
pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/proposals",
            get(get_proposals).post(post_stage_proposal),
        )
        .route(
            "/tenants/{tenant}/proposals/batch-approve",
            post(post_batch_approve_proposals),
        )
        .route(
            "/tenants/{tenant}/proposals/{id}/approve",
            post(post_approve_proposal),
        )
        .route(
            "/tenants/{tenant}/proposals/{id}/reject",
            post(post_reject_proposal),
        )
        .route(
            "/tenants/{tenant}/proposals/{id}/execute",
            post(post_execute_proposal),
        )
}

// ============================================================================
// Shared Helpers (also reusable by `analyzers_routes`)
// ============================================================================

pub(crate) fn parse_workspace_area(raw: &str) -> Result<WorkspaceArea, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "engineering" | "eng" => Ok(WorkspaceArea::Engineering),
        "operations" | "ops" | "mrp" => Ok(WorkspaceArea::Operations),
        "books" | "finance" => Ok(WorkspaceArea::Books),
        other => Err(ApiV2Err::validation(format!(
            "invalid workspace area '{other}'; expected 'engineering', 'operations', or 'books'"
        ))),
    }
}

pub(crate) fn parse_proposal_status(raw: &str) -> Result<ProposalStatus, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Ok(ProposalStatus::Draft),
        "verified" => Ok(ProposalStatus::Verified),
        "pending" | "pending_approval" => Ok(ProposalStatus::PendingApproval),
        "approved" => Ok(ProposalStatus::Approved),
        "rejected" => Ok(ProposalStatus::Rejected),
        "executed" => Ok(ProposalStatus::Executed),
        other => Err(ApiV2Err::validation(format!(
            "invalid proposal status '{other}'; expected draft, verified, pending_approval, approved, rejected, or executed"
        ))),
    }
}

fn require_human_principal(principal: &AuthenticatedPrincipal, action: &str) -> Result<(), ApiV2Err> {
    if principal.is_agent || is_agent_only_actor(&principal.actor) {
        return Err(ApiV2Err::forbidden(format!(
            "agent tokens cannot {action} proposals; human approval is required"
        )));
    }
    if !has_human_decision_role(&principal.actor) {
        return Err(ApiV2Err::forbidden(format!(
            "read-only roles cannot {action} proposals"
        )));
    }
    Ok(())
}

/// Loads live tenant Chart of Accounts, registered companies, and company -> plant map from
/// `MasterStore` for deterministic pre-flight verification.
pub(crate) fn build_live_verification_context<'a>(
    db: &'a TenantDb,
    company: &CompanyCode,
) -> Result<VerificationContext<'a>, ApiV2Err> {
    VerificationContext::from_tenant_db(db, company).map_err(map_erp_err_v2)
}

#[derive(Debug, Deserialize)]
pub(crate) struct CompactSolidInput {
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
pub(crate) struct CompactSceneInput {
    #[serde(default)]
    pub digest: String,
    pub solids: Vec<CompactSolidInput>,
    #[serde(default)]
    pub meta: Value,
}

impl CompactSceneInput {
    pub(crate) fn into_scene(self) -> Scene {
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

pub(crate) fn parse_scene_value_or_path(
    state: &V2State,
    tenant: &str,
    scene_val: Option<&Value>,
    path_opt: Option<&str>,
    label: &str,
) -> Result<Option<Scene>, ApiV2Err> {
    if let Some(val) = scene_val
        && !val.is_null()
    {
        let compact: CompactSceneInput = serde_json::from_value(val.clone()).map_err(|e| {
            ApiV2Err::validation(format!("invalid inline 3D scene for '{label}': {e}"))
        })?;
        return Ok(Some(compact.into_scene()));
    }
    if let Some(raw_path) = path_opt.map(str::trim).filter(|s| !s.is_empty()) {
        let path = state.confine_tenant_host_path(tenant, raw_path)?;
        let ext_ok = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "mesh" | "step" | "stp" | "stl" | "glb" | "gltf"
                )
            });
        if !ext_ok {
            return Err(ApiV2Err::validation(format!(
                "unsupported CAD file extension for '{label}'; expected .mesh, .step, .stl, or .glb"
            )));
        }
        if !path.is_file() {
            return Err(ApiV2Err::not_found(format!(
                "CAD file for '{label}' not found"
            )));
        }
        let scene = bomcad_io::load(&path, &LoadOptions::default()).map_err(|e| {
            ApiV2Err::validation(format!("failed loading CAD file for '{label}': {e}"))
        })?;
        return Ok(Some(scene));
    }
    Ok(None)
}

fn scrub_vault_paths(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
        for key in ["vault_path", "sqlite_path", "attachments_dir"] {
            if obj.contains_key(key) {
                obj.insert(
                    key.to_string(),
                    Value::String("[tenant-isolated]".to_string()),
                );
            }
        }
        if let Some(nested) = obj.get_mut("vault") {
            scrub_vault_paths(nested);
        }
    }
}

fn map_execute_err(err: ErpError) -> ApiV2Err {
    if let ErpError::Validation(ref msg) = err
        && msg.to_ascii_lowercase().contains("already executed")
    {
        return ApiV2Err::conflict(msg.clone());
    }
    map_erp_err_v2(err)
}

// ============================================================================
// 1. GET /api/v2/tenants/{tenant}/proposals?area=&status=&company=
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct ListProposalsQuery {
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/proposals?area=&status=&company=`
pub async fn get_proposals(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListProposalsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let area_filter = query
        .area
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_workspace_area)
        .transpose()?;
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_proposal_status)
        .transpose()?;

    let mut proposals: Vec<ProposalRecord> = Vec::new();
    let company_filter: Option<CompanyCode> = if let Some(raw_co) = query
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let co = CompanyCode::new(raw_co);
        enforce_tenant_read(&principal, &co)?;
        proposals = ProposalBus::list_from_tenant_db(
            &db,
            &principal.actor,
            &co,
            area_filter,
            status_filter,
        )
        .map_err(map_erp_err_v2)?;
        Some(co)
    } else {
        // Aggregate across all accessible companies in this tenant.
        let mut companies: BTreeSet<CompanyCode> = BTreeSet::new();
        if let Ok(known) = db.known_companies() {
            for co in known {
                if principal.actor.can_access_scope(&co, None) {
                    companies.insert(co);
                }
            }
        }
        if let Ok(master_cos) = db.with_reader(|conn| {
            let page = MasterStore::list::<CompanyRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            Ok(page
                .items
                .into_iter()
                .map(|c| c.data.company_code)
                .collect::<Vec<_>>())
        }) {
            for co in master_cos {
                if principal.actor.can_access_scope(&co, None) {
                    companies.insert(co);
                }
            }
        }
        if companies.is_empty() {
            let fallback = resolve_company_code(&db, &principal, None)?;
            enforce_tenant_read(&principal, &fallback)?;
            companies.insert(fallback);
        }
        let mut seen = BTreeSet::new();
        for co in &companies {
            if principal.authorize(co, Permission::ReadAll).is_ok() {
                for rec in ProposalBus::list_from_tenant_db(
                    &db,
                    &principal.actor,
                    co,
                    area_filter,
                    status_filter,
                )
                .map_err(map_erp_err_v2)?
                {
                    if seen.insert(rec.id.clone()) {
                        proposals.push(rec);
                    }
                }
            }
        }
        proposals.sort_by(|a, b| a.proposed_at.cmp(&b.proposed_at).then(a.id.cmp(&b.id)));
        None
    };

    let bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let summary = bus.summary_for_actor(&principal.actor, company_filter.as_ref());

    ok_v2(json!({
        "count": proposals.len(),
        "summary": summary,
        "proposals": proposals,
    }))
}

// ============================================================================
// 2. POST /api/v2/tenants/{tenant}/proposals
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CreateProposalBody {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub area: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub source: Option<ProposalSource>,
    #[serde(default)]
    pub required_roles: Vec<Role>,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub idempotent: bool,
    /// Optional 3D assembly scene (inline JSON) for `bom_substitute` / `eco_proposal` `bomcad-fit` gate.
    #[serde(default)]
    pub fit_scene: Option<Value>,
    #[serde(default)]
    pub fit_scene_path: Option<String>,
    #[serde(default)]
    pub fit_specs: Vec<SubstituteFitSpec>,
    /// Optional before/after 3D scenes for `eco_proposal` real `bomcad-compare` gate.
    #[serde(default)]
    pub before_scene: Option<Value>,
    #[serde(default)]
    pub before_path: Option<String>,
    #[serde(default)]
    pub after_scene: Option<Value>,
    #[serde(default)]
    pub after_path: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/proposals`
///
/// Permits BOTH human AND `Role::Agent` bearer tokens (`Permission::WriteDraft`) to stage and
/// deterministically verify a proposal across Books, Operations, and Engineering.
pub async fn post_stage_proposal(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateProposalBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    // Both humans AND `Role::Agent` hold `Permission::WriteDraft`; `Role::Auditor` & out-of-scope
    // callers fail closed with `403 FORBIDDEN`.
    principal
        .authorize_plant(&company, plant.as_ref(), Permission::WriteDraft)
        .map_err(map_erp_err_v2)?;

    let area = match req.area.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => parse_workspace_area(raw)?,
        None => ProposalKind::parse(&req.kind)
            .map(ProposalKind::area)
            .ok_or_else(|| {
                ApiV2Err::validation(format!(
                    "area is required for unrecognized proposal kind '{}'",
                    req.kind
                ))
            })?,
    };

    let source = if principal.is_agent || is_agent_only_actor(&principal.actor) {
        match req.source {
            Some(ProposalSource::DeterministicAnalyzer) => ProposalSource::DeterministicAnalyzer,
            _ => ProposalSource::ExternalAgent,
        }
    } else {
        req.source.unwrap_or(ProposalSource::Human)
    };

    let fit_scene_owned = parse_scene_value_or_path(
        &state,
        &tenant,
        req.fit_scene.as_ref(),
        req.fit_scene_path.as_deref(),
        "fit_scene",
    )?;
    let before_scene_owned = parse_scene_value_or_path(
        &state,
        &tenant,
        req.before_scene.as_ref(),
        req.before_path.as_deref(),
        "before_scene",
    )?;
    let after_scene_owned = parse_scene_value_or_path(
        &state,
        &tenant,
        req.after_scene.as_ref(),
        req.after_path.as_deref(),
        "after_scene",
    )?;

    let mut ctx = build_live_verification_context(&db, &company)?;
    ctx.fit_scene = fit_scene_owned.as_ref();
    ctx.fit_specs = req.fit_specs;

    // Optional real `bomcad-compare` gate when before & after 3D CAD scenes are supplied (e.g. `eco_proposal`).
    if let (Some(before_s), Some(after_s)) = (&before_scene_owned, &after_scene_owned) {
        match compare_scenes_with_fallback(before_s, after_s) {
            Ok(cmp) => {
                ctx.extra_checks.push(
                    VerificationCheck::pass(
                        "cad_3d_compare",
                        format!("3D bomcad-compare verified: {}", cmp.summary.words),
                    )
                    .with_code("CAD-CMP-001"),
                );
                if let Ok(val) = serde_json::to_value(&cmp.summary) {
                    ctx.extra_evidence.insert(
                        "cad_compare".to_string(),
                        json!({
                            "summary": val,
                            "ms": cmp.ms,
                            "computed_solids": cmp.computed,
                        }),
                    );
                }
            }
            Err(e) => {
                ctx.extra_checks.push(
                    VerificationCheck::fail(
                        "cad_3d_compare",
                        format!("3D bomcad-compare failed: {e}"),
                    )
                    .with_code("CAD-CMP-002"),
                );
            }
        }
    }

    let stage_req = StageProposalRequest {
        id: req.id,
        area,
        kind: req.kind,
        company: company.clone(),
        plant: plant.clone(),
        title: req.title,
        summary: req.summary,
        source,
        required_roles: req.required_roles,
        payload: req.payload,
        tenant_slug: Some(tenant.clone()),
    };

    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let record = if req.idempotent {
        bus.propose_idempotent(db.as_ref(), &principal.actor, stage_req, &ctx)
    } else {
        bus.propose(db.as_ref(), &principal.actor, stage_req, &ctx)
    }
    .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.created",
            "proposal_id": record.id,
            "area": record.area.as_str(),
            "proposal_kind": record.kind,
            "company": record.company.as_str(),
            "status": record.status.as_str(),
            "verification_passed": record.verification.as_ref().is_some_and(|v| v.passed),
            "deep_link": record.deep_link,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "proposal": &record,
        "verification": &record.verification,
        "deep_link": &record.deep_link,
    }))
}

// ============================================================================
// 3. POST /api/v2/tenants/{tenant}/proposals/batch-approve (STRICT Human-Only)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct BatchApproveBody {
    #[serde(alias = "ids")]
    pub proposal_ids: Vec<String>,
    #[serde(default, alias = "decision_note")]
    pub note: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/proposals/batch-approve`
///
/// STRICT human-only 1-click batch approval (rejects `Role::Agent` with `403 FORBIDDEN`).
pub async fn post_batch_approve_proposals(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_principal(&principal, "batch-approve")?;

    let req: BatchApproveBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let approved = bus
        .approve_batch(db.as_ref(), &principal.actor, &req.proposal_ids, req.note)
        .map_err(map_erp_err_v2)?;

    let ids: Vec<&str> = approved.iter().map(|p| p.id.as_str()).collect();
    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.batch_approved",
            "approved_count": approved.len(),
            "proposal_ids": ids,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "approved_count": approved.len(),
        "proposals": approved,
    }))
}

// ============================================================================
// 4. POST /api/v2/tenants/{tenant}/proposals/{id}/approve (STRICT Human-Only)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct DecisionNoteBody {
    #[serde(default, alias = "decision_note")]
    pub note: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/proposals/{id}/approve`
pub async fn post_approve_proposal(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_principal(&principal, "approve")?;

    let req: DecisionNoteBody = if body.is_empty() {
        DecisionNoteBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let proposal = bus
        .approve(db.as_ref(), &id, &principal.actor, req.note)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.approved",
            "proposal_id": proposal.id,
            "company": proposal.company.as_str(),
            "status": proposal.status.as_str(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "proposal": proposal }))
}

// ============================================================================
// 5. POST /api/v2/tenants/{tenant}/proposals/{id}/reject (STRICT Human-Only)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct RejectProposalBody {
    #[serde(alias = "note", alias = "decision_note")]
    pub reason: String,
}

/// `POST /api/v2/tenants/{tenant}/proposals/{id}/reject`
pub async fn post_reject_proposal(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_principal(&principal, "reject")?;

    let req: RejectProposalBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let proposal = bus
        .reject(db.as_ref(), &id, &principal.actor, req.reason)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.rejected",
            "proposal_id": proposal.id,
            "company": proposal.company.as_str(),
            "status": proposal.status.as_str(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "proposal": proposal }))
}

// ============================================================================
// 6. POST /api/v2/tenants/{tenant}/proposals/{id}/execute (STRICT Human-Only)
// ============================================================================

/// `POST /api/v2/tenants/{tenant}/proposals/{id}/execute`
///
/// STRICT human-only, idempotent (`409 CONFLICT` on repeat execution), committing real Books
/// vault / `TenantDb` / `MasterStore` domain mutations.
pub async fn post_execute_proposal(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_principal(&principal, "execute")?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let proposal = bus
        .execute_with(db.as_ref(), &id, &principal.actor, |prop| {
            execute_proposal_in_tenant(&state, &tenant, &db, &principal, prop)
        })
        .map_err(map_execute_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.executed",
            "proposal_id": proposal.id,
            "company": proposal.company.as_str(),
            "status": proposal.status.as_str(),
            "execution_result": proposal.execution_result,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "proposal": proposal }))
}

fn execute_proposal_in_tenant(
    state: &V2State,
    tenant_slug: &str,
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    prop: &ProposalRecord,
) -> Result<Value, ErpError> {
    // 1. If a Books proposal specifies an explicit `books_op` + `books_params`, execute through
    //    the tenant's isolated BooksWorkspace and sync events back to `TenantDb`.
    if prop.area == WorkspaceArea::Books
        && let Some(op_name) = prop
            .payload
            .get("books_op")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("books."))
    {
        let ws = open_synced_books_workspace(state, tenant_slug, db, &prop.company)
            .map_err(|e| ErpError::Validation(e.message))?;
        let vault_root = ws.root().to_path_buf();
        drop(ws);

        let params = prop
            .payload
            .get("books_params")
            .cloned()
            .unwrap_or_else(|| prop.payload.clone());

        let mut res = execute_books_op_in_vault(
            &vault_root,
            op_name,
            params,
            principal_sign_off(principal),
        )?;
        scrub_vault_paths(&mut res);
        let ws_after = BooksWorkspace::open(&vault_root)?;
        let synced_events = sync_books_events_to_tenant_db(&ws_after, db)
            .map_err(|e| ErpError::Validation(e.message))?;
        return Ok(json!({
            "action": op_name,
            "synced_events": synced_events,
            "result": res,
        }));
    }

    // 2. Run the canonical event-sourced domain executor directly against `TenantDb`.
    let mut res = execute_bus_proposal_default(
        prop,
        &principal.actor,
        db,
        "bomcad-v2-proposal-bus",
    )?;

    // 3. For `bom_substitute`, also update any live `MasterStore` `BomRecord` for `(parent, plant)`.
    if ProposalKind::parse(&prop.kind) == Some(ProposalKind::BomSubstitute)
        && let (Some(parent), Some(orig), Some(sub)) = (
            prop.payload
                .get("parent_part_id")
                .or_else(|| prop.payload.get("parent_item_id"))
                .and_then(Value::as_str),
            prop.payload
                .get("original_part_id")
                .or_else(|| prop.payload.get("replaces_part_id"))
                .and_then(Value::as_str),
            prop.payload
                .get("substitute_part_id")
                .or_else(|| prop.payload.get("new_part_id"))
                .and_then(Value::as_str),
        )
    {
        let mut updated_boms = 0usize;
        let _ = db.with_writer_tx(|tx| {
            let page = MasterStore::list::<BomRecord>(
                tx,
                &ListQuery {
                    company: Some(prop.company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            for item in page.items {
                let mut bom = item.data;
                if bom.parent_item_id.as_str() != parent {
                    continue;
                }
                if let Some(ref pl) = prop.plant
                    && &bom.plant_id != pl
                {
                    continue;
                }
                let mut changed = false;
                for line in &mut bom.lines {
                    if line.component_item_id.as_str() == orig {
                        line.component_item_id = PartId::new(sub);
                        changed = true;
                    }
                }
                if changed {
                    let _ = MasterStore::update(tx, &bom, item.version);
                    updated_boms += 1;
                }
            }
            Ok(())
        });
        if let Some(obj) = res.as_object_mut() {
            obj.insert("master_boms_updated".to_string(), json!(updated_boms));
        }
    }

    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use bomcad_configurator::{box_solid, finalize_scene};
    use bomcad_erp_core::{AccountCode, AccountType, EventStore, Role};
    use bomcad_master::UpsertAccountInput;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).expect("serialize JSON"))
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).expect("req"))
            .await
            .expect("oneshot");
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("bytes");
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!("invalid JSON ({status}): {e}: {}", String::from_utf8_lossy(&bytes))
        });
        (status, parsed)
    }

    fn scene_to_compact_json(scene: &Scene) -> Value {
        json!({
            "digest": scene.digest,
            "solids": scene.solids.iter().map(|s| json!({
                "name": s.name,
                "positions": s.positions,
                "normals": s.normals,
                "indices": s.indices,
                "faces": s.faces,
            })).collect::<Vec<_>>(),
            "meta": scene.meta,
        })
    }

    #[tokio::test]
    async fn v2_proposals_full_lifecycle_agent_rbac_batch_approve_sse_and_3d_gates() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        // Create tenant `acme-v3` (auto-seeds company US01 + COA template)
        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "acme-v3",
                "legal_name": "Acme V3 Inc.",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        // Ensure explicit COA accounts 1100, 2100, 6320 exist in MasterStore
        let db = state.open_tenant_for_master("acme-v3").expect("open db");
        db.with_writer_tx(|tx| {
            for (code, name, ty) in [
                ("1100", "Cash", AccountType::Asset),
                ("2100", "Accounts Payable", AccountType::Liability),
                ("6320", "Shop Supplies", AccountType::Expense),
            ] {
                MasterStore::upsert_account(
                    tx,
                    &UpsertAccountInput {
                        company: CompanyCode::new("US01"),
                        code: AccountCode::new(code),
                        name: name.into(),
                        account_type: ty,
                        role: None,
                        parent_code: None,
                        tax_line_hint: None,
                        is_control: false,
                        is_active: true,
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed master");

        // Mint a scoped Agent bearer token for `acme-v3`
        let (st_tok, tok_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "claude-agent",
                "tenant_slug": "acme-v3",
                "is_agent": true,
                "roles": ["agent"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{tok_res}");
        let agent_raw = tok_res["data"]["token"].as_str().expect("agent token");
        let agent_auth = format!("Bearer {agent_raw}");

        // Subscribe to per-tenant SSE channel!
        let mut sse_rx = state.subscribe_tenant_sse("acme-v3");

        // 1. Agent stages a valid Books journal -> 201 Created, PendingApproval, DeepLink!
        let (st_p1, p1_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/acme-v3/proposals",
            &[("Authorization", &agent_auth)],
            Some(&json!({
                "id": "PROP-V2-JE-1",
                "area": "books",
                "kind": "journal",
                "company": "US01",
                "title": "Post shop supplies",
                "summary": "Balanced $80.00 entry",
                "payload": {
                    "posting_date": "2026-06-20",
                    "currency": "USD",
                    "lines": [
                        { "account": "6320", "debit": "80.00", "credit": "0" },
                        { "account": "1100", "debit": "0", "credit": "80.00" }
                    ]
                }
            })),
        )
        .await;
        assert_eq!(st_p1, StatusCode::CREATED, "{p1_res}");
        assert_eq!(p1_res["data"]["proposal"]["status"], "pending_approval");
        assert_eq!(p1_res["data"]["verification"]["passed"], true);
        assert!(
            p1_res["data"]["deep_link"]["direct_uri"]
                .as_str()
                .unwrap()
                .starts_with("bomcad://books/US01/proposals/PROP-V2-JE-1")
        );

        // 2. Agent stages an Engineering ECO with real `bomcad-compare` + `bomcad-fit` scenes!
        let before = finalize_scene(
            vec![
                box_solid("block_a", [0.0, 0.0, 0.0], [20.0, 20.0, 20.0], None).unwrap(),
                box_solid("frame", [25.0, 0.0, 0.0], [45.0, 20.0, 20.0], None).unwrap(),
            ],
            json!({}),
        )
        .unwrap();
        let after = finalize_scene(
            vec![
                box_solid("block_a", [0.0, 0.0, 0.0], [22.0, 20.0, 20.0], None).unwrap(),
                box_solid("frame", [25.0, 0.0, 0.0], [45.0, 20.0, 20.0], None).unwrap(),
            ],
            json!({}),
        )
        .unwrap();
        let (st_p2, p2_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/acme-v3/proposals",
            &[("Authorization", &agent_auth)],
            Some(&json!({
                "id": "PROP-V2-ECO-1",
                "area": "engineering",
                "kind": "eco_proposal",
                "company": "US01",
                "title": "Rev B wall reinforcement",
                "summary": "2mm wall thickening verified clear",
                "payload": {
                    "eco_id": "ECO-101",
                    "part_id": "BLK-A",
                    "reason": "Increase wall thickness by 2mm"
                },
                "before_scene": scene_to_compact_json(&before),
                "after_scene": scene_to_compact_json(&after),
                "fit_scene": scene_to_compact_json(&after),
                "fit_specs": [{
                    "spec_id": "eco-fit-1",
                    "name": "Block to frame clearance",
                    "substitute_solids": ["block_a"],
                    "mating_solids": ["frame"],
                    "min_gap_mm": 1.0
                }]
            })),
        )
        .await;
        assert_eq!(st_p2, StatusCode::CREATED, "{p2_res}");
        assert_eq!(p2_res["data"]["proposal"]["status"], "pending_approval");
        assert_eq!(p2_res["data"]["verification"]["passed"], true);
        let checks = p2_res["data"]["verification"]["checks"].as_array().unwrap();
        assert!(checks.iter().any(|c| c["name"] == "fit_3d_clearance" && c["passed"] == true));
        assert!(checks.iter().any(|c| c["name"] == "cad_3d_compare" && c["passed"] == true));

        // 3. Agent MUST get 403 FORBIDDEN on batch-approve, approve, reject, and execute!
        for (uri, payload) in [
            (
                "/api/v2/tenants/acme-v3/proposals/batch-approve",
                Some(json!({ "proposal_ids": ["PROP-V2-JE-1"] })),
            ),
            (
                "/api/v2/tenants/acme-v3/proposals/PROP-V2-JE-1/approve",
                Some(json!({ "note": "agent self-approve" })),
            ),
            (
                "/api/v2/tenants/acme-v3/proposals/PROP-V2-JE-1/reject",
                Some(json!({ "reason": "agent reject" })),
            ),
            ("/api/v2/tenants/acme-v3/proposals/PROP-V2-JE-1/execute", None),
        ] {
            let (st_forbid, body_forbid) = send_json(
                &app,
                Method::POST,
                uri,
                &[("Authorization", &agent_auth)],
                payload.as_ref(),
            )
            .await;
            assert_eq!(
                st_forbid,
                StatusCode::FORBIDDEN,
                "Agent MUST be rejected with 403 on {uri}: {body_forbid}"
            );
        }

        // 4. GET /proposals?area=books returns live filtered proposals
        let (st_list, list_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/acme-v3/proposals?area=books&status=pending_approval&company=US01",
            &[("Authorization", &agent_auth)],
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        assert_eq!(list_res["data"]["count"], 1);

        // 5. Human 1-click batch-approve approves BOTH proposals!
        let (st_ba, ba_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/acme-v3/proposals/batch-approve",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "proposal_ids": ["PROP-V2-JE-1", "PROP-V2-ECO-1"],
                "note": "Morning sign-off"
            })),
        )
        .await;
        assert_eq!(st_ba, StatusCode::OK, "{ba_res}");
        assert_eq!(ba_res["data"]["approved_count"], 2);

        // 6. Human executes journal -> 200 OK; second execute -> 409 CONFLICT!
        let (st_ex1, ex1_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/acme-v3/proposals/PROP-V2-JE-1/execute",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_ex1, StatusCode::OK, "{ex1_res}");
        assert_eq!(ex1_res["data"]["proposal"]["status"], "executed");

        let (st_ex2, ex2_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/acme-v3/proposals/PROP-V2-JE-1/execute",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_ex2, StatusCode::CONFLICT, "double execute must return 409: {ex2_res}");

        // Verify live GL balance updated in TenantDb!
        let bals = db
            .query_gl_balances(&CompanyCode::new("US01"), Some("2026-06"))
            .expect("gl balances");
        assert!(bals.iter().any(|b| b.account_code == "6320" && b.debit_cents == 8_000));

        // Verify SSE notifications fired for proposal writes!
        let mut kinds = Vec::new();
        while let Ok(ev) = sse_rx.try_recv() {
            if let Some(k) = ev["kind"].as_str() {
                kinds.push(k.to_string());
            }
        }
        assert!(kinds.contains(&"proposal.created".to_string()), "{kinds:?}");
        assert!(kinds.contains(&"proposal.batch_approved".to_string()), "{kinds:?}");
        assert!(kinds.contains(&"proposal.executed".to_string()), "{kinds:?}");

        // Silence unused import check for Role/EventStore in tests
        let _ = (Role::Admin, db.latest_seq().unwrap());
    }
}
