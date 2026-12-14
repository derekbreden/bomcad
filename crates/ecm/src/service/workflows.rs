//! ECM ECO workflow template CRUD and immutable audit trail queries.

use std::collections::BTreeMap;

use bomcad_cad_bridge::service::CompanyOnlyQuery;
use bomcad_erp_core::{CompanyCode, EventEnvelope, EventFilter, EventStore, Permission};
use bomcad_ledger::inventory_service::{enforce_read, enforce_write, resolve_company_code};
use bomcad_platform_db::{EcoWorkflowRow, TenantDb};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use super::governance::{
    EcoWorkflowChecklistTemplate, EcoWorkflowStage, default_true_bool, encode_workflow_stages_json,
    ensure_default_eco_workflows, parse_workflow_stages_sla_and_version, serialize_eco_workflow,
};
use super::{
    ECM_WRITER_ID, EcmCaller, EcmOutcome, EcmServiceError, EcmServiceResult, load_company_ecos,
};

fn default_workflow_lane() -> String {
    "standard_ccb".to_string()
}

#[derive(Debug, Default, Deserialize)]
pub struct ListWorkflowsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkflowAuditQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertEcoWorkflowRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    pub name: String,
    #[serde(default = "default_workflow_lane")]
    pub lane: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub sla_hours: Option<u32>,
    #[serde(default)]
    pub stages: Vec<EcoWorkflowStage>,
    #[serde(default)]
    pub required_checklist: Vec<EcoWorkflowChecklistTemplate>,
    #[serde(default)]
    pub required_artifacts: Vec<String>,
    #[serde(default = "default_true_bool")]
    pub block_self_approval: bool,
    #[serde(default)]
    pub is_default: bool,
}

fn normalize_workflow_stages(
    mut stages: Vec<EcoWorkflowStage>,
    wf_mode: Option<&str>,
) -> Vec<EcoWorkflowStage> {
    let wf_is_sequential = wf_mode
        .map(str::trim)
        .is_some_and(|m| m.eq_ignore_ascii_case("sequential"));
    for (idx, st) in stages.iter_mut().enumerate() {
        if st.order == 0 {
            st.order = (idx as u32) + 1;
        }
        if wf_is_sequential {
            st.mode = "sequential".to_string();
        }
    }
    stages
}

fn clear_prior_default_workflows(
    db: &TenantDb,
    company: &CompanyCode,
    keep_workflow_id: &str,
    now: &str,
) -> EcmServiceResult<()> {
    let existing = db.list_eco_workflows(company, None)?;
    for mut other in existing {
        if other.workflow_id != keep_workflow_id && other.is_default {
            other.is_default = false;
            other.updated_at = now.to_string();
            db.upsert_eco_workflow(&other)?;
        }
    }
    Ok(())
}

fn diff_workflow_fields(prev: Option<&Value>, next: &Value) -> Vec<String> {
    const FIELDS: &[&str] = &[
        "name",
        "lane",
        "stages",
        "sla_hours",
        "required_checklist",
        "required_artifacts",
        "block_self_approval",
        "is_default",
    ];
    let Some(prev_val) = prev else {
        return FIELDS.iter().map(|f| (*f).to_string()).collect();
    };
    let mut changed = Vec::new();
    for &field in FIELDS {
        if prev_val.get(field) != next.get(field) {
            changed.push(field.to_string());
        }
    }
    changed
}

/// Lists ECO approval workflow templates for a company, seeding defaults on first read.
pub fn list_workflows(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    query: &ListWorkflowsQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let _ = ensure_default_eco_workflows(db, &company)?;
    let rows = db.list_eco_workflows(&company, query.lane.as_deref())?;
    let workflows: Vec<Value> = rows.iter().map(serialize_eco_workflow).collect();

    Ok(EcmOutcome::ok(json!({
        "company": company.as_str(),
        "workflows": workflows,
    })))
}

/// Creates a custom ECO approval workflow template and logs an audit event.
pub fn create_workflow(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    req: UpsertEcoWorkflowRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::ApproveEco)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(EcmServiceError::Validation(
            "workflow name must not be empty".into(),
        ));
    }
    let workflow_id = match req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("WF-{}", company.as_str()))?;
            format!("WF-CUSTOM-{seq:04}")
        }
    };
    let now = Utc::now().to_rfc3339();
    if req.is_default {
        clear_prior_default_workflows(db, &company, &workflow_id, &now)?;
    }
    let normalized_stages = normalize_workflow_stages(req.stages, req.mode.as_deref());
    let stages_json = encode_workflow_stages_json(&normalized_stages, req.sla_hours, 1)?;
    let row = EcoWorkflowRow {
        workflow_id,
        company: company.clone(),
        name: name.to_string(),
        lane: req.lane.trim().to_string(),
        stages_json,
        required_checklist_json: serde_json::to_string(&req.required_checklist)
            .map_err(|e| EcmServiceError::Internal(format!("serializing workflow checklist: {e}")))?,
        required_artifacts_json: serde_json::to_string(&req.required_artifacts)
            .map_err(|e| EcmServiceError::Internal(format!("serializing workflow artifacts: {e}")))?,
        block_self_approval: req.block_self_approval,
        is_default: req.is_default,
        created_at: now.clone(),
        updated_at: now,
    };
    db.upsert_eco_workflow(&row)?;

    let serialized = serialize_eco_workflow(&row);
    let ev = EventEnvelope::new(
        company,
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco_workflow",
        &row.workflow_id,
        "eco_workflow.created",
        serialized.clone(),
    );
    db.append(&[ev])?;

    Ok(EcmOutcome::ok(json!({ "workflow": serialized })))
}

/// Updates an ECO workflow template, increments its version, and appends a field-diff audit event.
pub fn update_workflow(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    workflow_id: &str,
    req: UpsertEcoWorkflowRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::ApproveEco)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(EcmServiceError::Validation(
            "workflow name must not be empty".into(),
        ));
    }
    let existing = db.get_eco_workflow(workflow_id)?;
    if let Some(ref ex) = existing
        && ex.company != company
    {
        return Err(EcmServiceError::NotFound(format!(
            "ECO workflow '{workflow_id}' not found"
        )));
    }
    let prev_version = existing
        .as_ref()
        .map(|ex| parse_workflow_stages_sla_and_version(ex).2);
    let next_version = prev_version.map(|v| v.saturating_add(1)).unwrap_or(1);

    let now = Utc::now().to_rfc3339();
    if req.is_default {
        clear_prior_default_workflows(db, &company, workflow_id, &now)?;
    }
    let normalized_stages = normalize_workflow_stages(req.stages, req.mode.as_deref());
    let stages_json =
        encode_workflow_stages_json(&normalized_stages, req.sla_hours, next_version)?;
    let prev_serialized = existing.as_ref().map(serialize_eco_workflow);
    let row = EcoWorkflowRow {
        workflow_id: workflow_id.to_string(),
        company: company.clone(),
        name: name.to_string(),
        lane: req.lane.trim().to_string(),
        stages_json,
        required_checklist_json: serde_json::to_string(&req.required_checklist)
            .map_err(|e| EcmServiceError::Internal(format!("serializing workflow checklist: {e}")))?,
        required_artifacts_json: serde_json::to_string(&req.required_artifacts)
            .map_err(|e| EcmServiceError::Internal(format!("serializing workflow artifacts: {e}")))?,
        block_self_approval: req.block_self_approval,
        is_default: req.is_default,
        created_at: existing
            .as_ref()
            .map(|e| e.created_at.clone())
            .unwrap_or_else(|| now.clone()),
        updated_at: now,
    };
    db.upsert_eco_workflow(&row)?;

    let serialized = serialize_eco_workflow(&row);
    let changed_fields = diff_workflow_fields(prev_serialized.as_ref(), &serialized);
    let ev = EventEnvelope::new(
        company,
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco_workflow",
        &row.workflow_id,
        "eco_workflow.updated",
        json!({
            "workflow_id": row.workflow_id,
            "previous_version": prev_version,
            "version": next_version,
            "changed_fields": changed_fields,
            "workflow": serialized.clone(),
        }),
    );
    db.append(&[ev])?;

    Ok(EcmOutcome::ok(json!({ "workflow": serialized })))
}

/// Lists chronological ECO workflow creation, update, and deletion audit events.
pub fn get_workflows_audit(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    query: &WorkflowAuditQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let wf_filter = query
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut raw_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco_workflow".to_string()),
        aggregate_id: wf_filter,
        ..Default::default()
    })?;
    raw_events.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.seq.cmp(&b.seq)));

    let mut prior_snapshot_by_wf: BTreeMap<String, Value> = BTreeMap::new();
    let mut entries: Vec<Value> = Vec::new();
    for ev in raw_events {
        let action = match ev.event_type.as_str() {
            "eco_workflow.created" | "ecm.workflow_created" => "created",
            "eco_workflow.updated" | "ecm.workflow_updated" => "updated",
            "eco_workflow.deleted" | "ecm.workflow_deleted" => "deleted",
            _ => continue,
        };
        let workflow_id = ev
            .payload
            .get("workflow_id")
            .and_then(Value::as_str)
            .unwrap_or(&ev.aggregate_id)
            .to_string();
        let current_wf_val = match action {
            "created" => ev.payload.get("workflow").unwrap_or(&ev.payload).clone(),
            "updated" => ev
                .payload
                .get("workflow")
                .cloned()
                .unwrap_or_else(|| ev.payload.clone()),
            "deleted" => ev
                .payload
                .get("deleted_workflow")
                .cloned()
                .unwrap_or(Value::Null),
            _ => Value::Null,
        };
        let workflow_name = current_wf_val
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let version = ev
            .payload
            .get("version")
            .and_then(Value::as_u64)
            .or_else(|| current_wf_val.get("version").and_then(Value::as_u64))
            .unwrap_or(1);
        let previous_version = ev.payload.get("previous_version").and_then(Value::as_u64);

        let changed_fields: Vec<String> = if let Some(arr) = ev
            .payload
            .get("changed_fields")
            .and_then(Value::as_array)
        {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        } else {
            match action {
                "created" => diff_workflow_fields(None, &current_wf_val),
                "updated" => diff_workflow_fields(
                    prior_snapshot_by_wf.get(&workflow_id),
                    &current_wf_val,
                ),
                "deleted" => vec!["deleted".to_string()],
                _ => Vec::new(),
            }
        };

        if !current_wf_val.is_null() {
            prior_snapshot_by_wf.insert(workflow_id.clone(), current_wf_val);
        }

        let actor_name = caller.resolve_optional_actor_display_name(&ev.actor_id);
        entries.push(json!({
            "event_id": ev.id.to_string(),
            "seq": ev.seq,
            "event_type": ev.event_type,
            "action": action,
            "workflow_id": workflow_id,
            "workflow_name": workflow_name,
            "version": version,
            "previous_version": previous_version,
            "changed_fields": changed_fields,
            "actor_id": ev.actor_id,
            "actor_name": actor_name,
            "occurred_at": ev.occurred_at.to_rfc3339(),
            "payload": ev.payload,
        }));
    }

    Ok(EcmOutcome::ok(json!({
        "company": company.as_str(),
        "count": entries.len(),
        "audit": entries,
        "events": entries,
    })))
}

/// Deletes an ECO workflow template when no open ECO references it.
pub fn delete_workflow(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    workflow_id: &str,
    query: &CompanyOnlyQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::ApproveEco)?;

    let Some(existing_row) = db
        .get_eco_workflow(workflow_id)?
        .filter(|w| w.company == company)
    else {
        return Err(EcmServiceError::NotFound(format!(
            "ECO workflow '{workflow_id}' not found"
        )));
    };

    let open_referencing_ecos: Vec<String> = load_company_ecos(db, &company)?
        .into_iter()
        .filter(|e| {
            e.workflow_id.as_deref() == Some(workflow_id)
                && !matches!(
                    e.status.trim().to_ascii_lowercase().as_str(),
                    "implemented" | "cancelled" | "canceled" | "rejected"
                )
        })
        .map(|e| e.eco_id)
        .collect();
    if !open_referencing_ecos.is_empty() {
        return Err(EcmServiceError::conflict_with_details(
            format!(
                "Cannot delete workflow '{}' while referenced by {} open ECO(s): {}",
                workflow_id,
                open_referencing_ecos.len(),
                open_referencing_ecos.join(", ")
            ),
            json!({
                "workflow_id": workflow_id,
                "open_eco_ids": open_referencing_ecos,
            }),
        ));
    }

    let deleted = db.delete_eco_workflow(workflow_id)?;

    if deleted {
        let ev = EventEnvelope::new(
            company,
            None,
            &caller.actor.id,
            ECM_WRITER_ID,
            "eco_workflow",
            workflow_id,
            "eco_workflow.deleted",
            json!({
                "workflow_id": workflow_id,
                "deleted_by": caller.user_id,
                "deleted_workflow": serialize_eco_workflow(&existing_row),
            }),
        );
        db.append(&[ev])?;
    }

    Ok(EcmOutcome::ok(json!({
        "deleted": deleted,
        "workflow_id": workflow_id,
    })))
}
