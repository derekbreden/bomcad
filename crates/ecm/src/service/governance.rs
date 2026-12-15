//! ECO workflow stages, immutable snapshots, SLA tracking, overdue CCB escalations,
//! separation of duties, required artifact checks, and CAD fit-rule checks.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_cad_bridge::service::is_cad_model_filename;
use bomcad_erp_core::{CompanyCode, EventEnvelope, EventFilter, EventStore, Role};
use bomcad_master::EcoRecord;
use bomcad_master::eco_workflows::{
    EcoWorkflowStage, ensure_default_eco_workflows, load_eco_workflow_snapshot,
    parse_workflow_artifacts, parse_workflow_checklist_templates, parse_workflow_stages,
    parse_workflow_stages_sla_and_version,
};
use bomcad_platform_db::{
    CadFitRuleRow, CadFitRunRow, EcoChecklistItemRow, EcoCommentRow, EcoSignoffRow, EcoWorkflowRow,
    TenantDb, TenantFileRow,
};
use bomcad_quality::service::load_quality_artifact_evidence_for_eco;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ECM_WRITER_ID, EcmCaller, EcmServiceError, EcmServiceResult, parse_rfc3339_utc};

#[derive(Debug, Clone, Serialize)]
pub struct EcoSlaStatus {
    pub workflow_version: Option<u32>,
    pub active_stage_id: Option<String>,
    pub active_stage_name: Option<String>,
    pub active_stage_ids: Vec<String>,
    pub active_stage_names: Vec<String>,
    pub stage_entered_at: Option<String>,
    pub sla_hours: Option<u32>,
    pub sla_due_at: Option<String>,
    pub is_overdue: bool,
    pub escalation_role: Option<String>,
    pub escalation_user_id: Option<String>,
    pub escalation_id: Option<String>,
}

pub(crate) struct MissingRequiredArtifact {
    pub code: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum VaultFileKind {
    CadModel,
    DrawingPdf,
    Other,
}

pub(crate) struct WorkflowApprovalProgress {
    pub ready_to_approve: bool,
    pub remaining_stages: Vec<String>,
    pub incomplete_required_checklist_items: Vec<String>,
    pub incomplete_required_checklist_count: usize,
    pub missing_required_artifacts: Vec<String>,
    pub missing_required_artifact_reasons: Vec<Value>,
}

pub(crate) fn resolve_live_workflow_for_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    fallback_to_default: bool,
) -> EcmServiceResult<Option<EcoWorkflowRow>> {
    if let Some(wf_id) = eco
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(wf) = db.get_eco_workflow(wf_id)?
            && wf.company == *company
        {
            return Ok(Some(wf));
        }
        let seeded = ensure_default_eco_workflows(db, company)?;
        if let Some(wf) = seeded.into_iter().find(|w| w.workflow_id == wf_id) {
            return Ok(Some(wf));
        }
    }
    if !fallback_to_default {
        return Ok(None);
    }
    let workflows = ensure_default_eco_workflows(db, company)?;
    if let Some(lane) = eco.lane.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(by_lane) = workflows
            .iter()
            .find(|w| w.lane.eq_ignore_ascii_case(lane))
            .cloned()
    {
        return Ok(Some(by_lane));
    }
    Ok(workflows
        .iter()
        .find(|w| w.is_default)
        .cloned()
        .or_else(|| workflows.into_iter().next()))
}

pub(crate) fn resolve_active_workflow_for_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    fallback_to_default: bool,
) -> EcmServiceResult<Option<EcoWorkflowRow>> {
    // Prefer the immutable workflow snapshot captured on creation or submission so edits to the
    // template leave in-flight ECOs untouched.
    if let Some(snapshot_row) = load_eco_workflow_snapshot(db, company, &eco.eco_id)? {
        let matches_requested = eco
            .workflow_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none_or(|wf_id| wf_id == snapshot_row.workflow_id);
        if matches_requested {
            return Ok(Some(snapshot_row));
        }
    }
    resolve_live_workflow_for_eco(db, company, eco, fallback_to_default)
}

pub(crate) fn stage_approved_actor_count(stage_id: &str, signoffs: &[EcoSignoffRow]) -> usize {
    let mut latest_by_actor: BTreeMap<&str, &str> = BTreeMap::new();
    for s in signoffs {
        if s.stage_id == stage_id {
            latest_by_actor.insert(s.actor_id.as_str(), s.decision.as_str());
        }
    }
    latest_by_actor
        .values()
        .filter(|dec| dec.eq_ignore_ascii_case("approved"))
        .count()
}

pub(crate) fn compute_eco_sla_status(
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    signoffs: &[EcoSignoffRow],
    submitted_at: Option<DateTime<Utc>>,
    now_utc: DateTime<Utc>,
) -> EcoSlaStatus {
    let Some(wf) = workflow else {
        return EcoSlaStatus {
            workflow_version: None,
            active_stage_id: None,
            active_stage_name: None,
            active_stage_ids: Vec::new(),
            active_stage_names: Vec::new(),
            stage_entered_at: None,
            sla_hours: None,
            sla_due_at: None,
            is_overdue: false,
            escalation_role: None,
            escalation_user_id: None,
            escalation_id: None,
        };
    };
    let (raw_stages, wf_sla, version) = parse_workflow_stages_sla_and_version(wf);
    let mut indexed: Vec<(usize, EcoWorkflowStage)> = raw_stages.into_iter().enumerate().collect();
    indexed.sort_by_key(|(idx, st)| (st.order, *idx));
    let stages: Vec<EcoWorkflowStage> = indexed.into_iter().map(|(_, st)| st).collect();

    let status_lower = eco.status.trim().to_ascii_lowercase();
    if matches!(
        status_lower.as_str(),
        "approved" | "implemented" | "rejected" | "cancelled" | "canceled"
    ) {
        return EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: None,
            active_stage_name: None,
            active_stage_ids: Vec::new(),
            active_stage_names: Vec::new(),
            stage_entered_at: None,
            sla_hours: wf_sla,
            sla_due_at: None,
            is_overdue: false,
            escalation_role: None,
            escalation_user_id: None,
            escalation_id: None,
        };
    }

    let pending_stages: Vec<&EcoWorkflowStage> = stages
        .iter()
        .filter(|st| {
            let req_approvals = st.min_approvals.max(1) as usize;
            stage_approved_actor_count(&st.stage_id, signoffs) < req_approvals
        })
        .collect();
    let active_stages: Vec<&EcoWorkflowStage> = match pending_stages.first() {
        Some(first) => pending_stages
            .iter()
            .copied()
            .filter(|st| st.order == first.order)
            .collect(),
        None => Vec::new(),
    };
    let active_stage_ids: Vec<String> = active_stages
        .iter()
        .map(|st| st.stage_id.clone())
        .collect();
    let active_stage_names: Vec<String> = active_stages.iter().map(|st| st.name.clone()).collect();
    let joined_active_stage_name =
        (!active_stage_names.is_empty()).then(|| active_stage_names.join(", "));
    let primary_active = active_stages
        .iter()
        .copied()
        .min_by_key(|st| st.sla_hours.filter(|h| *h > 0).unwrap_or(u32::MAX))
        .or_else(|| active_stages.first().copied());

    if status_lower != "in_review" {
        let stage_sla_hours = active_stages
            .iter()
            .filter_map(|st| st.sla_hours.filter(|h| *h > 0))
            .min()
            .or(wf_sla);
        return EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: primary_active.map(|s| s.stage_id.clone()),
            active_stage_name: joined_active_stage_name,
            active_stage_ids,
            active_stage_names,
            stage_entered_at: None,
            sla_hours: stage_sla_hours,
            sla_due_at: None,
            is_overdue: false,
            escalation_role: primary_active.and_then(|s| s.escalation_role.clone()),
            escalation_user_id: primary_active.and_then(|s| s.escalation_user_id.clone()),
            escalation_id: None,
        };
    }

    let fallback_entered =
        submitted_at.or_else(|| eco.created_at.as_deref().and_then(parse_rfc3339_utc));

    if let Some(active) = primary_active {
        let prior_stage_ids: BTreeSet<&str> = stages
            .iter()
            .filter(|s| s.order < active.order)
            .map(|s| s.stage_id.as_str())
            .collect();
        let stage_entered_dt = if !prior_stage_ids.is_empty() {
            signoffs
                .iter()
                .filter(|sg| {
                    prior_stage_ids.contains(sg.stage_id.as_str())
                        && sg.decision.eq_ignore_ascii_case("approved")
                })
                .filter_map(|sg| parse_rfc3339_utc(&sg.created_at))
                .max()
                .or(fallback_entered)
        } else {
            fallback_entered
        };
        let stage_sla_hours = active_stages
            .iter()
            .filter_map(|st| st.sla_hours.filter(|h| *h > 0))
            .min()
            .or(wf_sla);
        let sla_due_dt = stage_entered_dt.and_then(|entered| {
            stage_sla_hours
                .filter(|h| *h > 0)
                .map(|h| entered + Duration::hours(i64::from(h)))
        });
        let is_overdue = sla_due_dt.is_some_and(|due| now_utc > due);
        EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: Some(active.stage_id.clone()),
            active_stage_name: joined_active_stage_name,
            active_stage_ids,
            active_stage_names,
            stage_entered_at: stage_entered_dt.map(|d| d.to_rfc3339()),
            sla_hours: stage_sla_hours,
            sla_due_at: sla_due_dt.map(|d| d.to_rfc3339()),
            is_overdue,
            escalation_role: active.escalation_role.clone(),
            escalation_user_id: active.escalation_user_id.clone(),
            escalation_id: None,
        }
    } else {
        let sla_due_dt = fallback_entered.and_then(|entered| {
            wf_sla
                .filter(|h| *h > 0)
                .map(|h| entered + Duration::hours(i64::from(h)))
        });
        let is_overdue = sla_due_dt.is_some_and(|due| now_utc > due);
        EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: None,
            active_stage_name: None,
            active_stage_ids: Vec::new(),
            active_stage_names: Vec::new(),
            stage_entered_at: fallback_entered.map(|d| d.to_rfc3339()),
            sla_hours: wf_sla,
            sla_due_at: sla_due_dt.map(|d| d.to_rfc3339()),
            is_overdue,
            escalation_role: None,
            escalation_user_id: None,
            escalation_id: None,
        }
    }
}

fn infer_ccb_stage_department_and_role(stage: &EcoWorkflowStage) -> (&'static str, String) {
    let mut haystack = format!(
        "{} {}",
        stage.stage_id.to_ascii_lowercase(),
        stage.name.to_ascii_lowercase()
    );
    for r in &stage.roles {
        haystack.push(' ');
        haystack.push_str(&r.to_ascii_lowercase());
    }
    let department =
        if haystack.contains("quality") || haystack.contains("qa") || haystack.contains("capa") {
            "quality"
        } else if haystack.contains("manufacturing")
            || haystack.contains("planner")
            || haystack.contains("shop_floor")
            || haystack.contains("warehouse")
            || haystack.contains("operations")
            || haystack.contains("buyer")
            || haystack.contains("mfg")
        {
            "operations"
        } else if haystack.contains("finance") || haystack.contains("accountant") {
            "finance"
        } else if haystack.contains("sales") {
            "sales"
        } else {
            "engineering"
        };

    let role_label = stage
        .escalation_role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| match raw.to_ascii_lowercase().as_str() {
            "admin" => "Admin".to_string(),
            "engineer" => "Engineer".to_string(),
            "quality" | "quality_inspector" => "Quality Inspector".to_string(),
            "planner" => "Planner".to_string(),
            "manufacturing" | "shop_floor_operator" => "Shop Floor Operator".to_string(),
            "warehouse_operator" => "Warehouse Operator".to_string(),
            "accountant" => "Accountant".to_string(),
            "sales_rep" => "Sales Rep".to_string(),
            "buyer" => "Buyer".to_string(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| match department {
            "quality" => "Quality Inspector".to_string(),
            "operations" => "Planner".to_string(),
            "finance" => "Accountant".to_string(),
            "sales" => "Sales Rep".to_string(),
            _ => "Engineer".to_string(),
        });

    (department, role_label)
}

/// Emits an idempotent Escalations Hub ticket when an active CCB stage exceeds its SLA.
pub(crate) fn ensure_overdue_ccb_stage_escalation(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    sla: &EcoSlaStatus,
    now_utc: DateTime<Utc>,
) -> EcmServiceResult<Option<String>> {
    if !sla.is_overdue || !eco.status.trim().eq_ignore_ascii_case("in_review") {
        return Ok(None);
    }
    let Some(wf) = workflow else {
        return Ok(None);
    };
    let Some(ref active_stage_id) = sla.active_stage_id else {
        return Ok(None);
    };

    let (raw_stages, _, _) = parse_workflow_stages_sla_and_version(wf);
    let mut indexed: Vec<(usize, EcoWorkflowStage)> = raw_stages.into_iter().enumerate().collect();
    indexed.sort_by_key(|(idx, st)| (st.order, *idx));
    let sorted_stages: Vec<EcoWorkflowStage> = indexed.into_iter().map(|(_, st)| st).collect();
    let Some((pos, active_stage)) = sorted_stages
        .iter()
        .enumerate()
        .find(|(_, st)| st.stage_id == *active_stage_id)
    else {
        return Ok(None);
    };

    let stage_index = pos + 1;
    let escalation_id = format!("ESC-ECO-{}-S{}", eco.eco_id, stage_index);
    let existing = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("escalation".to_string()),
        aggregate_id: Some(escalation_id.clone()),
        event_type: Some("escalation.created".to_string()),
        ..Default::default()
    })?;
    if !existing.is_empty() {
        return Ok(Some(escalation_id));
    }

    let (department, assignee_role) = infer_ccb_stage_department_and_role(active_stage);
    let sla_hours = sla.sla_hours.unwrap_or(24).max(1);
    let sla_due_dt = sla
        .sla_due_at
        .as_deref()
        .and_then(parse_rfc3339_utc)
        .unwrap_or(now_utc);
    let priority = match eco
        .priority
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("urgent" | "critical") => "urgent",
        _ => "high",
    };
    let title = format!("Overdue CCB stage: {} ({})", active_stage.name, eco.eco_id);
    let summary = format!(
        "ECO {} ({} {} -> {}) passed its {}h SLA at CCB stage '{}' (due {}).",
        eco.eco_id,
        eco.part_id.as_str(),
        eco.from_rev.as_str(),
        eco.to_rev.as_str(),
        sla_hours,
        active_stage.name,
        sla_due_dt.to_rfc3339(),
    );

    let payload = json!({
        "id": escalation_id,
        "department": department,
        "title": title,
        "summary": summary,
        "priority": priority,
        "status": "open",
        "pre_order": false,
        "entity_kind": "eco",
        "entity_id": eco.eco_id,
        "customer_id": eco.customer_id,
        "customer_name": null,
        "quote_id": null,
        "assignee_user_id": active_stage.escalation_user_id,
        "assignee_role": assignee_role,
        "sla_hours": sla_hours,
        "sla_due_at": sla_due_dt,
        "created_by": "system-ccb-sla",
        "created_by_display_name": "CCB SLA Monitor",
        "created_at": now_utc,
    });
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        "system-ccb-sla",
        ECM_WRITER_ID,
        "escalation",
        &escalation_id,
        "escalation.created",
        payload,
    );
    db.append(&[ev])?;
    Ok(Some(escalation_id))
}

pub(crate) fn enrich_eco_json_with_sla(eco: &EcoRecord, sla: &EcoSlaStatus) -> Value {
    let mut val = serde_json::to_value(eco).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("workflow_version".to_string(), json!(sla.workflow_version));
        obj.insert("active_stage_id".to_string(), json!(sla.active_stage_id));
        obj.insert(
            "active_stage_name".to_string(),
            json!(sla.active_stage_name),
        );
        obj.insert("active_stage_ids".to_string(), json!(sla.active_stage_ids));
        obj.insert(
            "active_stage_names".to_string(),
            json!(sla.active_stage_names),
        );
        obj.insert("stage_entered_at".to_string(), json!(sla.stage_entered_at));
        obj.insert("sla_hours".to_string(), json!(sla.sla_hours));
        obj.insert("sla_due_at".to_string(), json!(sla.sla_due_at));
        obj.insert("is_overdue".to_string(), json!(sla.is_overdue));
        obj.insert("escalation_role".to_string(), json!(sla.escalation_role));
        obj.insert(
            "escalation_user_id".to_string(),
            json!(sla.escalation_user_id),
        );
        obj.insert("escalation_id".to_string(), json!(sla.escalation_id));
    }
    val
}

pub(crate) fn actor_matches_stage_roles(actor_roles: &[Role], stage_roles: &[String]) -> bool {
    if actor_roles.contains(&Role::Admin) {
        return true;
    }
    if stage_roles.is_empty() {
        return actor_roles
            .iter()
            .any(|r| !matches!(r, Role::Auditor | Role::Agent));
    }
    for raw in stage_roles {
        match raw.trim().to_ascii_lowercase().as_str() {
            "admin" => {
                if actor_roles.contains(&Role::Admin) {
                    return true;
                }
            }
            "engineer" | "engineering" => {
                if actor_roles.contains(&Role::Engineer) {
                    return true;
                }
            }
            "quality" | "quality_inspector" | "qa" => {
                if actor_roles.contains(&Role::QualityInspector) {
                    return true;
                }
            }
            "manufacturing" | "production" | "mfg" | "planner" => {
                if actor_roles.contains(&Role::Planner)
                    || actor_roles.contains(&Role::ShopFloorOperator)
                {
                    return true;
                }
            }
            "operations" | "ops" => {
                if actor_roles.contains(&Role::Planner)
                    || actor_roles.contains(&Role::ShopFloorOperator)
                    || actor_roles.contains(&Role::WarehouseOperator)
                {
                    return true;
                }
            }
            "operator" | "shop_floor_operator" => {
                if actor_roles.contains(&Role::ShopFloorOperator) {
                    return true;
                }
            }
            "warehouse" | "warehouse_operator" => {
                if actor_roles.contains(&Role::WarehouseOperator) {
                    return true;
                }
            }
            "buyer" | "procurement" => {
                if actor_roles.contains(&Role::Buyer) {
                    return true;
                }
            }
            "accountant" | "finance" => {
                if actor_roles.contains(&Role::Accountant) {
                    return true;
                }
            }
            "sales" | "sales_rep" if actor_roles.contains(&Role::SalesRep) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enforce_eco_separation_of_duties(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    caller: &EcmCaller<'_>,
    single_owner_override: bool,
    solo_unmanaged_draft: bool,
) -> EcmServiceResult<bool> {
    let block_self = workflow.map(|wf| wf.block_self_approval).unwrap_or(true);
    if !block_self {
        return Ok(false);
    }
    if eco.drafted_by.as_deref() != Some(caller.user_id) {
        return Ok(false);
    }
    if solo_unmanaged_draft {
        return Ok(false);
    }
    if single_owner_override
        && caller.actor.roles.contains(&Role::Admin)
        && caller.active_member_count <= 1
    {
        let wf_label = workflow
            .map(|w| w.name.as_str())
            .unwrap_or("Default Engineering Change Governance");
        let audit_comment = EcoCommentRow {
            id: format!("CMT-OVERRIDE-{}", Uuid::now_v7()),
            eco_id: eco.eco_id.clone(),
            company: company.clone(),
            author_id: caller.user_id.to_string(),
            author_name: caller.display_name.to_string(),
            body: format!(
                "Single-owner administrator override applied by {} ({}) for self-approval under workflow '{}'.",
                caller.display_name, caller.user_id, wf_label
            ),
            mentions_json: "[]".to_string(),
            created_at: Utc::now().to_rfc3339(),
        };
        db.insert_eco_comment(&audit_comment)?;
        return Ok(true);
    }
    Err(EcmServiceError::Forbidden(
        "Separation of duties: the ECO author cannot self-approve".into(),
    ))
}

fn is_pdf_file(row: &TenantFileRow) -> bool {
    row.filename.trim().to_ascii_lowercase().ends_with(".pdf")
        || row.mime_type.to_ascii_lowercase().contains("pdf")
}

/// A model file as a person knows it: its name, else the words for the revised model.
fn model_file_label(db: &TenantDb, company: &CompanyCode, file_id: &str) -> EcmServiceResult<String> {
    Ok(db
        .get_tenant_file(file_id)?
        .filter(|f| f.company == *company)
        .map(|f| f.filename)
        .unwrap_or_else(|| "the revised 3D model".to_string()))
}

fn is_passing_fit_verdict(verdict: &str) -> bool {
    matches!(
        verdict.trim().to_ascii_lowercase().as_str(),
        "pass" | "passed" | "fits" | "clear"
    )
}

pub(crate) fn classify_vault_file_kind(row: &TenantFileRow) -> VaultFileKind {
    if is_cad_model_filename(&row.filename) {
        VaultFileKind::CadModel
    } else if is_pdf_file(row) {
        VaultFileKind::DrawingPdf
    } else {
        VaultFileKind::Other
    }
}

pub(crate) fn is_non_obsolete_file(row: &TenantFileRow) -> bool {
    !row.pdm_state.trim().eq_ignore_ascii_case("obsolete")
}

pub(crate) fn is_released_from_rev_file(row: &TenantFileRow, from_rev: &str, to_rev: &str) -> bool {
    let from = from_rev.trim();
    let to = to_rev.trim();
    if from.is_empty() || from.eq_ignore_ascii_case(to) {
        return false;
    }
    row.pdm_state.trim().eq_ignore_ascii_case("released")
        && row
            .revision
            .as_deref()
            .map(str::trim)
            .is_some_and(|r| !r.is_empty() && r.eq_ignore_ascii_case(from))
}

pub(crate) fn is_valid_eco_target_cad_file(row: &TenantFileRow, eco: &EcoRecord) -> bool {
    let before_id = eco
        .before_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    is_non_obsolete_file(row)
        && before_id != Some(row.file_id.as_str())
        && !is_released_from_rev_file(row, eco.from_rev.as_str(), eco.to_rev.as_str())
        && classify_vault_file_kind(row) == VaultFileKind::CadModel
}

pub(crate) fn validate_eco_after_file_id(
    db: &TenantDb,
    company: &CompanyCode,
    eco_part_id: &str,
    eco_from_rev: &str,
    eco_to_rev: &str,
    before_file_id: Option<&str>,
    after_file_id: Option<&str>,
) -> EcmServiceResult<()> {
    let Some(af) = after_file_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let bf = before_file_id.map(str::trim).filter(|s| !s.is_empty());
    if bf == Some(af) {
        return Err(EcmServiceError::Validation(
            "The revised 3D model is the same file as the current one; attach the new revision's model"
                .into(),
        ));
    }
    let Some(row) = db
        .get_tenant_file(af)?
        .filter(|r| r.company == *company)
    else {
        return Err(EcmServiceError::Validation(format!(
            "That revised 3D model is not among the company's files; upload it first"
        )));
    };
    match classify_vault_file_kind(&row) {
        VaultFileKind::DrawingPdf => {
            return Err(EcmServiceError::Validation(format!(
                "{} is a drawing, and the revised model must be a 3D CAD file; attach drawings to the ECO or to Rev {} instead",
                row.filename,
                eco_to_rev.trim()
            )));
        }
        VaultFileKind::Other => {
            return Err(EcmServiceError::Validation(format!(
                "{} is not a 3D CAD model; attach the revised model as STEP, STL, 3MF, GLB, OBJ or glTF",
                row.filename
            )));
        }
        VaultFileKind::CadModel => {}
    }
    if !is_non_obsolete_file(&row) {
        return Err(EcmServiceError::Validation(format!(
            "{} is obsolete; attach a current model for the new revision",
            row.filename
        )));
    }
    if row.pdm_state.trim().eq_ignore_ascii_case("released") {
        let to_rev = eco_to_rev.trim();
        let file_rev = row.revision.as_deref().map(str::trim).unwrap_or("");
        let matches_target_rev =
            !to_rev.is_empty() && !file_rev.is_empty() && file_rev.eq_ignore_ascii_case(to_rev);
        if !matches_target_rev || is_released_from_rev_file(&row, eco_from_rev, eco_to_rev) {
            let rev_label = if file_rev.is_empty() {
                "an unspecified revision".to_string()
            } else {
                format!("Rev {file_rev}")
            };
            return Err(EcmServiceError::Validation(format!(
                "{} is already released as {rev_label}; upload a new model for Rev {to_rev}",
                row.filename
            )));
        }
    }
    if row
        .linked_entity_kind
        .as_deref()
        .is_some_and(|k| k.trim().eq_ignore_ascii_case("item"))
        && let Some(linked_part) = row
            .linked_entity_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && !linked_part.eq_ignore_ascii_case(eco_part_id.trim())
    {
        return Err(EcmServiceError::Validation(format!(
            "{} belongs to part '{}', not to the ECO's part '{}'",
            row.filename,
            linked_part,
            eco_part_id.trim()
        )));
    }
    Ok(())
}

fn file_belongs_to_eco_target_revision(f: &TenantFileRow, eco: &EcoRecord) -> bool {
    if !is_non_obsolete_file(f)
        || is_released_from_rev_file(f, eco.from_rev.as_str(), eco.to_rev.as_str())
    {
        return false;
    }
    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let before_file_id = eco
        .before_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if before_file_id == Some(f.file_id.as_str()) {
        return false;
    }
    if after_file_id == Some(f.file_id.as_str()) {
        return true;
    }
    let directly_linked_to_eco = f
        .linked_entity_kind
        .as_deref()
        .is_some_and(|k| k.trim().eq_ignore_ascii_case("eco"))
        && f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str());
    if directly_linked_to_eco {
        return true;
    }
    let tagged_to_rev = f
        .revision
        .as_deref()
        .map(str::trim)
        .is_some_and(|r| !r.is_empty() && r.eq_ignore_ascii_case(eco.to_rev.as_str()));
    if f.linked_entity_id.as_deref() == Some(eco.part_id.as_str()) && tagged_to_rev {
        return true;
    }
    let tagged_from_rev_only = f.revision.as_deref().map(str::trim).is_some_and(|r| {
        r.eq_ignore_ascii_case(eco.from_rev.as_str())
            && !r.eq_ignore_ascii_case(eco.to_rev.as_str())
    });
    f.eco_id.as_deref() == Some(eco.eco_id.as_str()) && !tagged_from_rev_only
}

pub(crate) fn check_missing_required_artifacts(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
) -> EcmServiceResult<Vec<MissingRequiredArtifact>> {
    let required = workflow.map(parse_workflow_artifacts).unwrap_or_default();
    if required.is_empty() {
        return Ok(Vec::new());
    }

    let company_files = db.list_tenant_files(company, None)?;
    let target_files: Vec<&TenantFileRow> = company_files
        .iter()
        .filter(|f| file_belongs_to_eco_target_revision(f, eco))
        .collect();
    let linked_files: Vec<&TenantFileRow> = company_files
        .iter()
        .filter(|f| {
            is_non_obsolete_file(f)
                && (f.eco_id.as_deref() == Some(eco.eco_id.as_str())
                    || f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str())
                    || f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
                    || eco.after_file_id.as_deref() == Some(f.file_id.as_str()))
        })
        .collect();

    let needs_quality = required.iter().any(|r| {
        matches!(
            r.trim().to_ascii_lowercase().as_str(),
            "ncr_record" | "capa_record" | "inspection_plan"
        )
    });
    let quality_evidence = if needs_quality {
        Some(load_quality_artifact_evidence_for_eco(
            db,
            company,
            &eco.eco_id,
            &eco.part_id,
            eco.source_ncr_id.as_deref(),
            eco.source_capa_id.as_deref(),
        )?)
    } else {
        None
    };

    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut missing = Vec::new();
    for raw_art in required {
        let art = raw_art.trim().to_ascii_lowercase();
        if art.is_empty() {
            continue;
        }
        let failure_reason: Option<String> = match art.as_str() {
            "cad_model" => {
                let present = target_files
                    .iter()
                    .any(|f| is_cad_model_filename(&f.filename));
                (!present).then(|| {
                    format!(
                        "Attach a revised 3D CAD model (STEP, STL, 3MF, GLB, OBJ, or glTF) for Rev {} to this ECO or part",
                        eco.to_rev.as_str()
                    )
                })
            }
            "drawing_pdf" | "drawing" => {
                let present = target_files.iter().any(|f| is_pdf_file(f));
                (!present).then(|| {
                    format!(
                        "Attach a revised 2D engineering drawing PDF for Rev {} to this ECO or part",
                        eco.to_rev.as_str()
                    )
                })
            }
            "fit_check" => match after_file_id {
                None => Some(
                    "Attach the revised 3D model, then run a fit check on it that passes".to_string(),
                ),
                Some(after_fid) => {
                    let runs = db.list_cad_fit_runs(company, None, Some(after_fid))?;
                    let model = model_file_label(db, company, after_fid)?;
                    match runs.first() {
                        Some(latest) if is_passing_fit_verdict(&latest.verdict) => None,
                        Some(latest) if latest.verdict.trim().eq_ignore_ascii_case("warn") => {
                            Some(format!(
                                "The last fit check on {model} found clearances too tight; fix them and check again"
                            ))
                        }
                        Some(_) => Some(format!(
                            "The last fit check on {model} found parts that collide; fix them and check again"
                        )),
                        None => Some(format!("Run a fit check on {model} that passes")),
                    }
                }
            },
            "ncr_record" => {
                let present = quality_evidence
                    .as_ref()
                    .is_some_and(|q| q.has_linked_ncr);
                (!present).then(|| {
                    "Link an existing Non-Conformance Report (NCR) to this ECO".to_string()
                })
            }
            "capa_record" => {
                let present = quality_evidence
                    .as_ref()
                    .is_some_and(|q| q.has_linked_capa);
                (!present).then(|| {
                    "Link an existing Corrective and Preventive Action (CAPA) record to this ECO"
                        .to_string()
                })
            }
            "inspection_plan" => {
                let present = quality_evidence
                    .as_ref()
                    .is_some_and(|q| q.has_inspection_plan);
                (!present).then(|| {
                    format!(
                        "Register an active quality inspection plan for part '{}'",
                        eco.part_id.as_str()
                    )
                })
            }
            "bom_redline" => {
                let present = !eco.bom_changes.is_empty();
                (!present)
                    .then(|| "Add at least one BOM redline change to this ECO".to_string())
            }
            "routing_redline" => {
                let present = !eco.routing_changes.is_empty();
                (!present)
                    .then(|| "Add at least one routing redline change to this ECO".to_string())
            }
            other => {
                let present = linked_files.iter().any(|f| {
                    f.filename.to_ascii_lowercase().contains(other)
                        || f.linked_entity_kind
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case(other))
                        || f.doc_number
                            .as_deref()
                            .is_some_and(|d| d.to_ascii_lowercase().contains(other))
                });
                (!present).then(|| format!("Attach '{raw_art}' to this ECO or part"))
            }
        };
        if let Some(reason) = failure_reason {
            missing.push(MissingRequiredArtifact {
                code: raw_art,
                reason,
            });
        }
    }
    Ok(missing)
}

pub(crate) fn supersede_approved_signoffs(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
) -> EcmServiceResult<usize> {
    let existing = db.list_eco_signoffs(company, eco_id)?;
    let mut count = 0usize;
    for mut s in existing {
        if s.decision.eq_ignore_ascii_case("approved") {
            s.decision = "superseded".to_string();
            s.comment = Some(match s.comment {
                Some(prev) if !prev.trim().is_empty() => format!("{prev} [superseded by revision]"),
                _ => "Superseded by revision request".to_string(),
            });
            db.insert_eco_signoff(&s)?;
            count += 1;
        }
    }
    Ok(count)
}

pub(crate) fn evaluate_eco_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> EcmServiceResult<Vec<Value>> {
    let gating_rules: Vec<CadFitRuleRow> = db
        .list_cad_fit_rules(company, Some(eco.part_id.as_str()))?
        .into_iter()
        .filter(|r| r.gate_eco)
        .collect();
    if gating_rules.is_empty() {
        return Ok(Vec::new());
    }

    let runs = db.list_cad_fit_runs(company, None, None)?;
    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let candidate_runs: Vec<&CadFitRunRow> = match after_file_id {
        Some(after_fid) => runs.iter().filter(|r| r.file_id == after_fid).collect(),
        None => runs.iter().collect(),
    };
    let company_files = db.list_tenant_files(company, None)?;
    let has_cad_file = after_file_id.is_some()
        || company_files.iter().any(|f| {
            (f.eco_id.as_deref() == Some(eco.eco_id.as_str())
                || f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str())
                || f.linked_entity_id.as_deref() == Some(eco.part_id.as_str()))
                && is_cad_model_filename(&f.filename)
        });

    let mut failures = Vec::new();
    for rule in &gating_rules {
        let mut matched_rule_run: Option<(&CadFitRunRow, Value)> = None;
        for &run in &candidate_runs {
            if let Ok(parsed) = serde_json::from_str::<Value>(&run.results_json)
                && let Some(arr) = parsed.get("results").and_then(Value::as_array)
                && let Some(entry) = arr.iter().find(|item| {
                    item.get("rule_id").and_then(Value::as_str) == Some(rule.rule_id.as_str())
                })
            {
                matched_rule_run = Some((run, entry.clone()));
                break;
            }
        }

        if let Some((run, entry)) = matched_rule_run {
            let passed = entry
                .get("passed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !passed {
                let reason = entry
                    .get("error")
                    .and_then(Value::as_str)
                    .or_else(|| entry.get("summary").and_then(Value::as_str))
                    .unwrap_or("The fit rule failed");
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": run.run_id,
                    "verdict": "fail",
                    "reason": reason,
                }));
            }
            continue;
        }

        let part_run = candidate_runs.iter().copied().find(|r| {
            after_file_id.is_some_and(|fid| r.file_id == fid)
                || (after_file_id.is_none() && r.part_id.as_deref() == Some(eco.part_id.as_str()))
        });
        match part_run {
            Some(run)
                if matches!(
                    run.verdict.trim().to_ascii_lowercase().as_str(),
                    "fail" | "clash"
                ) =>
            {
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": run.run_id,
                    "verdict": run.verdict,
                    "reason": format!(
                        "The last fit check on {} found parts that collide",
                        model_file_label(db, company, &run.file_id)?
                    ),
                }));
            }
            Some(run)
                if has_cad_file
                    && run.created_at < rule.created_at
                    && !run.verdict.eq_ignore_ascii_case("pass") =>
            {
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": run.run_id,
                    "verdict": "stale",
                    "reason": "The fit check has not passed since this rule was added; run it again",
                }));
            }
            None if has_cad_file => {
                let reason = match after_file_id {
                    Some(fid) => format!(
                        "Run a fit check on {} that passes",
                        model_file_label(db, company, fid)?
                    ),
                    None => "Run a fit check on the revised 3D model that passes".to_string(),
                };
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": null,
                    "verdict": "missing",
                    "reason": reason,
                }));
            }
            _ => {}
        }
    }
    Ok(failures)
}

pub(crate) fn enforce_eco_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> EcmServiceResult<()> {
    let failures = evaluate_eco_fit_rule_gates(db, company, eco)?;
    if failures.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = failures
        .iter()
        .filter_map(|f| f["rule_name"].as_str().map(ToOwned::to_owned))
        .collect();
    Err(EcmServiceError::Unprocessable {
        code: "FIT_RULE_FAILED",
        message: format!(
            "ECO '{}' waits on fit rules that have not passed: {}",
            eco.eco_id,
            names.join(", ")
        ),
        details: Some(json!({
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "failing_rules": failures,
        })),
    })
}

/// Evaluates checklist items carrying a `linked_rule_id` against `eco.after_file_id`.
pub(crate) fn evaluate_checklist_linked_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    checklist: &[EcoChecklistItemRow],
) -> EcmServiceResult<Vec<Value>> {
    let mut linked_items: Vec<(String, String)> = Vec::new();
    let mut seen_rule_ids: BTreeSet<String> = BTreeSet::new();

    if !checklist.is_empty() {
        for item in checklist {
            if let Some(rid) = item
                .linked_rule_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && seen_rule_ids.insert(rid.to_string())
            {
                linked_items.push((rid.to_string(), item.label.clone()));
            }
        }
    } else if let Some(wf) = workflow {
        for tmpl in parse_workflow_checklist_templates(wf) {
            if let Some(rid) = tmpl
                .linked_rule_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && seen_rule_ids.insert(rid.to_string())
            {
                linked_items.push((rid.to_string(), tmpl.label));
            }
        }
    }

    if linked_items.is_empty() {
        return Ok(Vec::new());
    }

    let all_rules = db.list_cad_fit_rules(company, None)?;
    let rule_by_id: BTreeMap<&str, &CadFitRuleRow> = all_rules
        .iter()
        .map(|r| (r.rule_id.as_str(), r))
        .collect();
    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let file_runs = match after_file_id {
        Some(fid) => db.list_cad_fit_runs(company, None, Some(fid))?,
        None => Vec::new(),
    };

    let mut failures = Vec::new();
    for (rule_id, checklist_label) in linked_items {
        let rule_name = rule_by_id
            .get(rule_id.as_str())
            .map(|r| r.name.as_str())
            .unwrap_or(checklist_label.as_str());

        let Some(after_fid) = after_file_id else {
            failures.push(json!({
                "rule_id": rule_id,
                "rule_name": rule_name,
                "checklist_label": checklist_label,
                "run_id": null,
                "verdict": "missing_cad",
                "reason": format!(
                    "'{checklist_label}' needs the revised 3D model attached and a fit check that passes '{rule_name}'"
                ),
            }));
            continue;
        };

        let mut matched_rule_run: Option<(&CadFitRunRow, Value)> = None;
        for run in &file_runs {
            if let Ok(parsed) = serde_json::from_str::<Value>(&run.results_json)
                && let Some(arr) = parsed.get("results").and_then(Value::as_array)
                && let Some(entry) = arr.iter().find(|item| {
                    item.get("rule_id").and_then(Value::as_str) == Some(rule_id.as_str())
                })
            {
                matched_rule_run = Some((run, entry.clone()));
                break;
            }
        }

        match matched_rule_run {
            Some((run, entry)) => {
                let passed = entry
                    .get("passed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let entry_state = entry
                    .get("state")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());
                let entry_clashed =
                    matches!(entry_state.as_deref(), Some("clashes" | "clash" | "fail"));
                if !passed || entry_clashed {
                    let reason = entry
                        .get("error")
                        .and_then(Value::as_str)
                        .or_else(|| entry.get("summary").and_then(Value::as_str))
                        .unwrap_or("The fit rule failed: parts collide or sit too close");
                    failures.push(json!({
                        "rule_id": rule_id,
                        "rule_name": rule_name,
                        "checklist_label": checklist_label,
                        "run_id": run.run_id,
                        "verdict": entry_state.as_deref().unwrap_or("fail"),
                        "reason": reason,
                    }));
                }
            }
            None => {
                failures.push(json!({
                    "rule_id": rule_id,
                    "rule_name": rule_name,
                    "checklist_label": checklist_label,
                    "run_id": null,
                    "verdict": "missing",
                    "reason": format!(
                        "'{checklist_label}' needs a fit check on {} that passes '{rule_name}'",
                        model_file_label(db, company, after_fid)?
                    ),
                }));
            }
        }
    }

    Ok(failures)
}

pub(crate) fn enforce_checklist_linked_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    checklist: &[EcoChecklistItemRow],
) -> EcmServiceResult<()> {
    let failures = evaluate_checklist_linked_fit_rule_gates(db, company, eco, workflow, checklist)?;
    if failures.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = failures
        .iter()
        .filter_map(|f| f["rule_name"].as_str().map(ToOwned::to_owned))
        .collect();
    Err(EcmServiceError::Unprocessable {
        code: "VALIDATION_ERROR",
        message: format!(
            "ECO '{}' cannot proceed until linked CAD fit rule(s) pass on the revised CAD file: {}",
            eco.eco_id,
            names.join(", ")
        ),
        details: Some(json!({
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "after_file_id": eco.after_file_id,
            "failing_rules": failures,
        })),
    })
}

pub(crate) fn merge_fit_gate_failures(mut base: Vec<Value>, extra: Vec<Value>) -> Vec<Value> {
    let mut seen: BTreeSet<String> = base
        .iter()
        .filter_map(|v| {
            v.get("rule_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .collect();
    for item in extra {
        let key = item
            .get("rule_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if key.is_empty() || seen.insert(key) {
            base.push(item);
        }
    }
    base
}

pub(crate) fn evaluate_workflow_approval_progress(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    signoffs: &[EcoSignoffRow],
    checklist: &[EcoChecklistItemRow],
) -> EcmServiceResult<WorkflowApprovalProgress> {
    let incomplete_required_checklist_items: Vec<String> = if checklist.is_empty() {
        workflow
            .map(parse_workflow_checklist_templates)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.required)
            .map(|t| t.label)
            .collect()
    } else {
        checklist
            .iter()
            .filter(|c| c.required && !c.completed)
            .map(|c| c.label.clone())
            .collect()
    };
    let incomplete_required_checklist_count = incomplete_required_checklist_items.len();
    let missing_checks = check_missing_required_artifacts(db, company, eco, workflow)?;
    let missing_required_artifacts: Vec<String> =
        missing_checks.iter().map(|m| m.code.clone()).collect();
    let missing_required_artifact_reasons: Vec<Value> = missing_checks
        .iter()
        .map(|m| {
            json!({
                "artifact": m.code,
                "reason": m.reason,
            })
        })
        .collect();

    let stages = workflow.map(parse_workflow_stages).unwrap_or_default();
    if stages.is_empty() {
        let has_any_approval = signoffs
            .iter()
            .any(|s| s.decision.eq_ignore_ascii_case("approved"));
        return Ok(WorkflowApprovalProgress {
            ready_to_approve: incomplete_required_checklist_count == 0
                && missing_required_artifacts.is_empty()
                && has_any_approval,
            remaining_stages: if has_any_approval {
                Vec::new()
            } else {
                vec!["approval".to_string()]
            },
            incomplete_required_checklist_items,
            incomplete_required_checklist_count,
            missing_required_artifacts,
            missing_required_artifact_reasons,
        });
    }

    let mut remaining_stages = Vec::new();
    for st in &stages {
        let required_approvals = st.min_approvals.max(1) as usize;
        let approved_count = stage_approved_actor_count(&st.stage_id, signoffs);
        if approved_count < required_approvals {
            remaining_stages.push(st.stage_id.clone());
        }
    }

    Ok(WorkflowApprovalProgress {
        ready_to_approve: incomplete_required_checklist_count == 0
            && missing_required_artifacts.is_empty()
            && remaining_stages.is_empty(),
        remaining_stages,
        incomplete_required_checklist_items,
        incomplete_required_checklist_count,
        missing_required_artifacts,
        missing_required_artifact_reasons,
    })
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{PartId, Revision};

    use super::*;

    #[test]
    fn default_eco_checklist_and_cad_artifact_messages_use_plain_english() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        let workflows = ensure_default_eco_workflows(&db, &company).expect("seed default workflows");

        let mut saw_effective_date = false;
        for wf in &workflows {
            for item in parse_workflow_checklist_templates(wf) {
                let lower = item.label.to_ascii_lowercase();
                assert!(!lower.contains("datuv"), "unexpected SAP token in {}", item.label);
                assert!(!lower.contains(".mesh"), "unexpected internal format in {}", item.label);
                if lower.contains("effective date") {
                    saw_effective_date = true;
                }
            }
        }
        assert!(saw_effective_date, "expected effective date checklist item");

        let standard_wf = workflows
            .iter()
            .find(|wf| wf.is_default)
            .expect("default workflow");
        let eco = EcoRecord {
            eco_id: "ECO-TEXT-1".to_string(),
            company: company.clone(),
            part_id: PartId::new("BRK-100"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "Bracket chamfer update".to_string(),
            reason: None,
            status: "draft".to_string(),
            process_kind: None,
            before_file_id: None,
            after_file_id: None,
            affected_op_seq: None,
            held_work_orders: Vec::new(),
            stale_nc_programs: Vec::new(),
            bom_changes: Vec::new(),
            effective_date: None,
            routing_changes: Vec::new(),
            sales_order_id: None,
            customer_id: None,
            wbs_id: None,
            source_ncr_id: None,
            source_capa_id: None,
            workflow_id: Some(standard_wf.workflow_id.clone()),
            lane: None,
            priority: None,
            assignee: None,
            due_date: None,
            external_issue_key: None,
            drafted_by: None,
            rejected_reason: None,
            changes_requested_note: None,
            created_at: None,
        };

        let missing = check_missing_required_artifacts(&db, &company, &eco, Some(standard_wf))
            .expect("missing required artifacts");
        let cad = missing
            .iter()
            .find(|m| m.code == "cad_model")
            .expect("cad_model requirement");
        let cad_lower = cad.reason.to_ascii_lowercase();
        assert!(!cad_lower.contains(".mesh"), "unexpected internal format in {}", cad.reason);
        assert!(!cad_lower.contains("datuv"), "unexpected SAP token in {}", cad.reason);
        assert!(cad.reason.contains("STEP"), "expected standard CAD formats in {}", cad.reason);
        assert!(cad.reason.contains("Rev B"), "expected target revision in {}", cad.reason);
    }
}
