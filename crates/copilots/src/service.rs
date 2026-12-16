//! Application service for the unified `ProposalBus` across Books, Operations, and Engineering.
//!
//! Enforces actor scope, human-only approval/rejection/execution, deterministic verification
//! (including 3D `bomcad-fit` and `bomcad-compare` checks), and idempotent execution against
//! `TenantDb`, `MasterStore`, and `BooksWorkspace`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use bomcad_books::{ActionSignOff, BooksWorkspace};
use bomcad_compare::compare_scenes_with_fallback;
use bomcad_erp_core::contracts::{
    ProposalRecord, ProposalSource, ProposalStatus, VerificationCheck, WorkspaceArea,
};
use bomcad_erp_core::{Actor, Authorizer, CompanyCode, ErpError, ErpResult, Permission, PlantId, Role};
use bomcad_io::LoadOptions;
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::mrp_hydration::ensure_master_schema;
use crate::proposal_bus::{
    ProposalBus, ProposalBusSummary, ProposalKind, StageProposalRequest, VerificationContext,
    execute_books_op_on_workspace, execute_bus_proposal_on_tenant,
};
use crate::queue::{has_human_decision_role, is_agent_only_actor};
use crate::shortage::SubstituteFitSpec;

/// Parses a workspace area string (`engineering`, `operations`, or `books`).
pub fn parse_workspace_area(raw: &str) -> ErpResult<WorkspaceArea> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "engineering" | "eng" => Ok(WorkspaceArea::Engineering),
        "operations" | "ops" | "mrp" => Ok(WorkspaceArea::Operations),
        "books" | "finance" => Ok(WorkspaceArea::Books),
        other => Err(ErpError::Validation(format!(
            "invalid workspace area '{other}'; expected 'engineering', 'operations', or 'books'"
        ))),
    }
}

/// Parses a proposal lifecycle status string.
pub fn parse_proposal_status(raw: &str) -> ErpResult<ProposalStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Ok(ProposalStatus::Draft),
        "verified" => Ok(ProposalStatus::Verified),
        "pending" | "pending_approval" => Ok(ProposalStatus::PendingApproval),
        "approved" => Ok(ProposalStatus::Approved),
        "rejected" => Ok(ProposalStatus::Rejected),
        "executed" => Ok(ProposalStatus::Executed),
        other => Err(ErpError::Validation(format!(
            "invalid proposal status '{other}'; expected draft, verified, pending_approval, approved, rejected, or executed"
        ))),
    }
}

/// Resolves the target company for a tenant request.
pub fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> ErpResult<CompanyCode> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(raw));
    }

    ensure_master_schema(db)?;

    if let Ok(companies) = db.with_reader(|conn| {
        let page = MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(50),
                ..Default::default()
            },
        )?;
        Ok(page
            .items
            .into_iter()
            .map(|item| item.data.company_code)
            .collect::<Vec<_>>())
    }) && let Some(co) = companies
        .into_iter()
        .find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Ok(known) = db.known_companies()
        && let Some(co) = known.into_iter().find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }

    Ok(CompanyCode::new("US01"))
}

/// Builds a confirmed `ActionSignOff` from an authenticated actor.
pub fn actor_sign_off(actor: &Actor, display_name: &str, is_agent: bool) -> ActionSignOff {
    let role_str = if is_agent
        || actor.roles.is_empty()
        || actor.roles.iter().all(|r| *r == Role::Agent)
    {
        "agent"
    } else if actor.roles.contains(&Role::Admin) {
        "admin"
    } else if actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else if actor.roles.contains(&Role::Buyer) {
        "buyer"
    } else if actor.roles.contains(&Role::SalesRep) {
        "sales"
    } else if actor.roles.contains(&Role::Planner) {
        "planner"
    } else if actor.roles.contains(&Role::WarehouseOperator) {
        "warehouse"
    } else if actor.roles.contains(&Role::ShopFloorOperator) {
        "shop_floor"
    } else if actor.roles.contains(&Role::Auditor) {
        "auditor"
    } else if actor.roles.contains(&Role::Engineer) {
        "engineer"
    } else if actor.roles.contains(&Role::QualityInspector) {
        "quality_inspector"
    } else {
        "agent"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(actor.id.clone()),
        display_name: Some(display_name.to_string()),
        role: Some(role_str.to_string()),
    }
}

/// Opens a `BooksWorkspace` mounted directly onto a tenant database.
pub fn open_tenant_books_workspace(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    company: &CompanyCode,
) -> ErpResult<BooksWorkspace> {
    ensure_master_schema(db)?;
    let attachments_dir = tenant_dir.join("attachments");
    let company_profile: Option<BusinessProfile> = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
            .map(|s| s.data.business_profile))
    })?;
    let tenant_profile = company_profile.or_else(|| {
        db.health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    });

    BooksWorkspace::open_on_tenant_db(
        Arc::clone(db),
        company.clone(),
        attachments_dir,
        tenant_profile,
    )
}

/// Compact inline solid payload accepted for 3D fit and compare verification checks.
#[derive(Debug, Deserialize)]
pub struct CompactSolidInput {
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

/// Compact inline 3D scene payload accepted for proposal verification and shortage analysis.
#[derive(Debug, Deserialize)]
pub struct CompactSceneInput {
    #[serde(default)]
    pub digest: String,
    pub solids: Vec<CompactSolidInput>,
    #[serde(default)]
    pub meta: Value,
}

impl CompactSceneInput {
    pub fn into_scene(self) -> Scene {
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

/// Resolves a CAD path confined to the tenant directory or configured workspace root.
pub fn confine_tenant_cad_path(
    tenant_dir: &Path,
    workspace_root: Option<&Path>,
    raw_path: &str,
) -> ErpResult<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ErpError::Validation("CAD path must not be empty".into()));
    }
    let candidate = Path::new(trimmed);
    for comp in candidate.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ErpError::Validation(
                "path traversal segments ('..') are not allowed in CAD paths".into(),
            ));
        }
    }

    let mut allowed_roots: Vec<PathBuf> = Vec::new();
    if let Ok(canon_tenant) = std::fs::canonicalize(tenant_dir) {
        allowed_roots.push(canon_tenant);
    }
    if let Some(root) = workspace_root
        && let Ok(canon_ws) = std::fs::canonicalize(root)
    {
        allowed_roots.push(canon_ws);
    }
    if allowed_roots.is_empty() {
        return Err(ErpError::NotFound(
            "no accessible tenant or workspace root for CAD path".into(),
        ));
    }

    let resolved = if candidate.is_absolute() {
        std::fs::canonicalize(candidate).map_err(|_| {
            ErpError::NotFound(format!("CAD file '{trimmed}' was not found"))
        })?
    } else {
        let mut found = None;
        for base in &allowed_roots {
            let joined = base.join(candidate);
            if let Ok(canon) = std::fs::canonicalize(&joined) {
                found = Some(canon);
                break;
            }
        }
        found.ok_or_else(|| ErpError::NotFound(format!("CAD file '{trimmed}' was not found")))?
    };

    if allowed_roots.iter().any(|root| resolved.starts_with(root)) {
        Ok(resolved)
    } else {
        Err(ErpError::Validation(
            "CAD file path escapes tenant and workspace boundaries".into(),
        ))
    }
}

/// Loads a 3D [`Scene`] either from an inline JSON object or a confined CAD file path.
pub fn resolve_scene_from_input(
    tenant_dir: &Path,
    workspace_root: Option<&Path>,
    scene_val: Option<&Value>,
    path_opt: Option<&str>,
    label: &str,
) -> ErpResult<Option<Scene>> {
    if let Some(val) = scene_val
        && !val.is_null()
    {
        let compact: CompactSceneInput = serde_json::from_value(val.clone()).map_err(|e| {
            ErpError::Validation(format!("invalid inline 3D scene for '{label}': {e}"))
        })?;
        return Ok(Some(compact.into_scene()));
    }
    if let Some(raw_path) = path_opt.map(str::trim).filter(|s| !s.is_empty()) {
        let path = confine_tenant_cad_path(tenant_dir, workspace_root, raw_path)?;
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
            return Err(ErpError::Validation(format!(
                "unsupported CAD file extension for '{label}'; expected .mesh, .step, .stl, or .glb"
            )));
        }
        if !path.is_file() {
            return Err(ErpError::NotFound(format!(
                "CAD file for '{label}' not found"
            )));
        }
        let scene = bomcad_io::load(&path, &LoadOptions::default()).map_err(|e| {
            ErpError::Validation(format!("failed loading CAD file for '{label}': {e}"))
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

fn require_human_actor(actor: &Actor, is_agent: bool, action: &str) -> ErpResult<()> {
    if is_agent || is_agent_only_actor(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("human:{action}"),
            company: "*".to_string(),
        });
    }
    if !has_human_decision_role(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("human:{action}"),
            company: "*".to_string(),
        });
    }
    Ok(())
}

/// Filter options for listing tenant proposals.
#[derive(Debug, Default, Deserialize)]
pub struct ListProposalsFilter {
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
}

/// Response returned when listing proposals.
#[derive(Debug, Serialize)]
pub struct ProposalListOutput {
    pub count: usize,
    pub summary: ProposalBusSummary,
    pub proposals: Vec<ProposalRecord>,
}

/// Request payload for staging a proposal.
#[derive(Debug, Deserialize)]
pub struct StageProposalInput {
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
    #[serde(default)]
    pub fit_scene: Option<Value>,
    #[serde(default)]
    pub fit_scene_path: Option<String>,
    #[serde(default)]
    pub fit_specs: Vec<SubstituteFitSpec>,
    #[serde(default)]
    pub before_scene: Option<Value>,
    #[serde(default)]
    pub before_path: Option<String>,
    #[serde(default)]
    pub after_scene: Option<Value>,
    #[serde(default)]
    pub after_path: Option<String>,
}

/// Request payload for batch proposal approval or approval+execution.
#[derive(Debug, Deserialize)]
pub struct BatchDecisionInput {
    #[serde(alias = "ids")]
    pub proposal_ids: Vec<String>,
    #[serde(default, alias = "decision_note")]
    pub note: Option<String>,
}

/// Result of a batch approval.
#[derive(Debug, Serialize)]
pub struct BatchApproveOutput {
    pub approved_count: usize,
    pub proposals: Vec<ProposalRecord>,
}

/// Result of a batch approval and execution run.
#[derive(Debug, Serialize)]
pub struct BatchApproveExecuteOutput {
    pub approved_count: usize,
    pub executed_count: usize,
    pub failed_count: usize,
    pub approved_ids: Vec<String>,
    pub executed_ids: Vec<String>,
    pub failed: Vec<Value>,
    pub proposals: Vec<ProposalRecord>,
}

/// Domain service orchestrating proposal listing, staging, approval, rejection, and execution.
pub struct ProposalService;

impl ProposalService {
    pub fn list(
        db: &TenantDb,
        actor: &Actor,
        filter: &ListProposalsFilter,
    ) -> ErpResult<ProposalListOutput> {
        ensure_master_schema(db)?;
        let area_filter = filter
            .area
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(parse_workspace_area)
            .transpose()?;
        let status_filter = filter
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(parse_proposal_status)
            .transpose()?;

        let mut proposals: Vec<ProposalRecord> = Vec::new();
        let company_filter: Option<CompanyCode> = if let Some(raw_co) = filter
            .company
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let co = CompanyCode::new(raw_co);
            Authorizer::check(actor, Permission::ReadAll, &co, None)?;
            proposals =
                ProposalBus::list_from_tenant_db(db, actor, &co, area_filter, status_filter)?;
            Some(co)
        } else {
            let mut companies: BTreeSet<CompanyCode> = BTreeSet::new();
            if let Ok(known) = db.known_companies() {
                for co in known {
                    if actor.can_access_scope(&co, None) {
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
                    if actor.can_access_scope(&co, None) {
                        companies.insert(co);
                    }
                }
            }
            if companies.is_empty() {
                let fallback = resolve_company_code(db, actor, None)?;
                Authorizer::check(actor, Permission::ReadAll, &fallback, None)?;
                companies.insert(fallback);
            }
            let mut seen = BTreeSet::new();
            for co in &companies {
                if Authorizer::check(actor, Permission::ReadAll, co, None).is_ok() {
                    for rec in
                        ProposalBus::list_from_tenant_db(db, actor, co, area_filter, status_filter)?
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

        let bus = ProposalBus::for_tenant(db)?;
        let summary = bus.summary_for_actor(actor, company_filter.as_ref());

        Ok(ProposalListOutput {
            count: proposals.len(),
            summary,
            proposals,
        })
    }

    pub fn stage(
        db: &TenantDb,
        actor: &Actor,
        is_agent: bool,
        tenant_slug: &str,
        tenant_dir: &Path,
        workspace_root: Option<&Path>,
        req: StageProposalInput,
    ) -> ErpResult<ProposalRecord> {
        ensure_master_schema(db)?;
        let company = resolve_company_code(db, actor, req.company.as_deref())?;
        let plant = req
            .plant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PlantId::new);

        Authorizer::check(actor, Permission::WriteDraft, &company, plant.as_ref())?;

        let area = match req.area.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => parse_workspace_area(raw)?,
            None => ProposalKind::parse(&req.kind)
                .map(ProposalKind::area)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "area is required for unrecognized proposal kind '{}'",
                        req.kind
                    ))
                })?,
        };

        let source = if is_agent || is_agent_only_actor(actor) {
            match req.source {
                Some(ProposalSource::DeterministicAnalyzer) => {
                    ProposalSource::DeterministicAnalyzer
                }
                _ => ProposalSource::ExternalAgent,
            }
        } else {
            req.source.unwrap_or(ProposalSource::Human)
        };

        let fit_scene_owned = resolve_scene_from_input(
            tenant_dir,
            workspace_root,
            req.fit_scene.as_ref(),
            req.fit_scene_path.as_deref(),
            "fit_scene",
        )?;
        let before_scene_owned = resolve_scene_from_input(
            tenant_dir,
            workspace_root,
            req.before_scene.as_ref(),
            req.before_path.as_deref(),
            "before_scene",
        )?;
        let after_scene_owned = resolve_scene_from_input(
            tenant_dir,
            workspace_root,
            req.after_scene.as_ref(),
            req.after_path.as_deref(),
            "after_scene",
        )?;

        let mut ctx = VerificationContext::from_tenant_db(db, &company)?;
        ctx.fit_scene = fit_scene_owned.as_ref();
        ctx.fit_specs = req.fit_specs;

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
            company,
            plant,
            title: req.title,
            summary: req.summary,
            source,
            required_roles: req.required_roles,
            payload: req.payload,
            tenant_slug: Some(tenant_slug.to_string()),
        };

        let mut bus = ProposalBus::for_tenant(db)?;
        if req.idempotent {
            bus.propose_idempotent(db, actor, stage_req, &ctx)
        } else {
            bus.propose(db, actor, stage_req, &ctx)
        }
    }

    pub fn batch_approve(
        db: &TenantDb,
        actor: &Actor,
        is_agent: bool,
        req: BatchDecisionInput,
    ) -> ErpResult<BatchApproveOutput> {
        require_human_actor(actor, is_agent, "batch-approve")?;
        let mut bus = ProposalBus::for_tenant(db)?;
        let approved = bus.approve_batch(db, actor, &req.proposal_ids, req.note)?;
        Ok(BatchApproveOutput {
            approved_count: approved.len(),
            proposals: approved,
        })
    }

    pub fn batch_approve_and_execute(
        db: &Arc<TenantDb>,
        actor: &Actor,
        display_name: &str,
        is_agent: bool,
        tenant_dir: &Path,
        req: BatchDecisionInput,
    ) -> ErpResult<BatchApproveExecuteOutput> {
        require_human_actor(actor, is_agent, "batch-approve-and-execute")?;
        if req.proposal_ids.is_empty() {
            return Err(ErpError::Validation(
                "batch-approve-and-execute requires at least one proposal id".into(),
            ));
        }

        let mut bus = ProposalBus::for_tenant(db.as_ref())?;
        let mut seen = BTreeSet::new();
        let mut approved_ids: Vec<String> = Vec::new();
        let mut executed_ids: Vec<String> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        let mut final_proposals: Vec<ProposalRecord> = Vec::new();
        let mut unauthorized_failures = 0usize;

        for raw_id in &req.proposal_ids {
            let pid = raw_id.trim();
            if pid.is_empty() || !seen.insert(pid.to_string()) {
                continue;
            }

            let current_status = bus.get(pid).map(|p| p.status);
            let ready_to_execute = match current_status {
                Some(ProposalStatus::Approved) => {
                    approved_ids.push(pid.to_string());
                    true
                }
                _ => match bus.approve(db.as_ref(), pid, actor, req.note.clone()) {
                    Ok(_) => {
                        approved_ids.push(pid.to_string());
                        true
                    }
                    Err(err) => {
                        if matches!(err, ErpError::Unauthorized { .. }) {
                            unauthorized_failures += 1;
                        }
                        failed.push(json!({
                            "proposal_id": pid,
                            "stage": "approve",
                            "error": err.to_string(),
                        }));
                        false
                    }
                },
            };

            if !ready_to_execute {
                continue;
            }

            match bus.execute_with(db.as_ref(), pid, actor, |prop| {
                execute_proposal_in_tenant(db, tenant_dir, actor, display_name, is_agent, prop)
            }) {
                Ok(executed) => {
                    executed_ids.push(executed.id.clone());
                    final_proposals.push(executed);
                }
                Err(err) => {
                    if matches!(err, ErpError::Unauthorized { .. }) {
                        unauthorized_failures += 1;
                    }
                    failed.push(json!({
                        "proposal_id": pid,
                        "stage": "execute",
                        "error": err.to_string(),
                    }));
                    if let Some(rec) = bus.get(pid).cloned() {
                        final_proposals.push(rec);
                    }
                }
            }
        }

        if approved_ids.is_empty()
            && executed_ids.is_empty()
            && !failed.is_empty()
            && unauthorized_failures == failed.len()
        {
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "proposal:batch_approve_and_execute".into(),
                company: "*".to_string(),
            });
        }

        Ok(BatchApproveExecuteOutput {
            approved_count: approved_ids.len(),
            executed_count: executed_ids.len(),
            failed_count: failed.len(),
            approved_ids,
            executed_ids,
            failed,
            proposals: final_proposals,
        })
    }

    pub fn approve(
        db: &TenantDb,
        actor: &Actor,
        is_agent: bool,
        id: &str,
        note: Option<String>,
    ) -> ErpResult<ProposalRecord> {
        require_human_actor(actor, is_agent, "approve")?;
        let mut bus = ProposalBus::for_tenant(db)?;
        bus.approve(db, id, actor, note)
    }

    pub fn reject(
        db: &TenantDb,
        actor: &Actor,
        is_agent: bool,
        id: &str,
        reason: String,
    ) -> ErpResult<ProposalRecord> {
        require_human_actor(actor, is_agent, "reject")?;
        let mut bus = ProposalBus::for_tenant(db)?;
        bus.reject(db, id, actor, reason)
    }

    pub fn execute(
        db: &Arc<TenantDb>,
        actor: &Actor,
        display_name: &str,
        is_agent: bool,
        tenant_dir: &Path,
        id: &str,
    ) -> ErpResult<ProposalRecord> {
        require_human_actor(actor, is_agent, "execute")?;
        let mut bus = ProposalBus::for_tenant(db.as_ref())?;
        bus.execute_with(db.as_ref(), id, actor, |prop| {
            execute_proposal_in_tenant(db, tenant_dir, actor, display_name, is_agent, prop)
        })
    }
}

fn execute_proposal_in_tenant(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    actor: &Actor,
    display_name: &str,
    is_agent: bool,
    prop: &ProposalRecord,
) -> ErpResult<Value> {
    let sign_off = actor_sign_off(actor, display_name, is_agent);

    if prop.area == WorkspaceArea::Books
        && let Some(op_name) = prop
            .payload
            .get("books_op")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("books."))
    {
        let ws = open_tenant_books_workspace(db, tenant_dir, &prop.company)?;
        let mut params = prop
            .payload
            .get("books_params")
            .cloned()
            .unwrap_or_else(|| prop.payload.clone());
        if let Some(obj) = params.as_object_mut() {
            obj.insert(
                "sign_off".to_string(),
                serde_json::to_value(&sign_off).unwrap_or(Value::Null),
            );
        }

        let mut res = execute_books_op_on_workspace(&ws, op_name, params)?;
        scrub_vault_paths(&mut res);
        return Ok(json!({
            "action": op_name,
            "synced_events": 0,
            "result": res,
        }));
    }

    let needs_books_ws = matches!(
        ProposalKind::parse(&prop.kind),
        Some(
            ProposalKind::BankCategorizations
                | ProposalKind::VendorBill
                | ProposalKind::Quote
                | ProposalKind::BatchInvoices
                | ProposalKind::Build
                | ProposalKind::PurchaseOrder
        )
    );
    let mut res = if needs_books_ws {
        let ws = open_tenant_books_workspace(db, tenant_dir, &prop.company)?;
        execute_bus_proposal_on_tenant(
            prop,
            actor,
            db.as_ref(),
            Some(&ws),
            sign_off,
            "bomcad-proposal-bus",
        )?
    } else {
        execute_bus_proposal_on_tenant(
            prop,
            actor,
            db.as_ref(),
            None,
            sign_off,
            "bomcad-proposal-bus",
        )?
    };
    scrub_vault_paths(&mut res);
    Ok(res)
}
