//! ECO lifecycle transitions: submit, approve, reject, request changes, and CCB stage sign-off.

use bomcad_erp_core::{Authorizer, EventEnvelope, EventStore, Permission, Role};
use bomcad_ledger::inventory_service::{enforce_write, resolve_company_code};
use bomcad_master::MasterStore;
use bomcad_master::eco_workflows::{
    EcoWorkflowStage, capture_eco_workflow_snapshot, load_eco_workflow_snapshot,
    parse_workflow_checklist_templates, parse_workflow_stages, serialize_eco_workflow,
};
use bomcad_platform_db::{EcoChecklistItemRow, EcoCommentRow, EcoSignoffRow, TenantDb};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::governance::{
    actor_matches_stage_roles, enforce_checklist_linked_fit_rule_gates, enforce_eco_fit_rule_gates,
    enforce_eco_separation_of_duties, evaluate_checklist_linked_fit_rule_gates,
    evaluate_eco_fit_rule_gates, evaluate_workflow_approval_progress, merge_fit_gate_failures,
    resolve_active_workflow_for_eco, stage_approved_actor_count, supersede_approved_signoffs,
};
use super::{
    ECM_WRITER_ID, EcmCaller, EcmOutcome, EcmServiceError, EcmServiceResult, PERMS_CCB_REVIEWER,
    enforce_ccb_human_actor, enforce_ccb_reviewer_write, extract_at_mentions, find_company_eco,
    serialize_eco_checklist_item, serialize_eco_signoff,
};

#[derive(Debug, Default, Deserialize)]
pub struct SubmitEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ApproveEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub single_owner_override: bool,
}

#[derive(Debug, Deserialize)]
pub struct RejectEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct RequestChangesEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub note: String,
}

#[derive(Debug, Deserialize)]
pub struct EcoSignoffRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub stage_id: String,
    #[serde(default)]
    pub stage_name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    pub decision: String,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub single_owner_override: bool,
}

/// Submits a draft or changes-requested ECO into CCB review, seeding checklist items and
/// snapshotting its workflow template.
pub fn submit_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: SubmitEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::EditEngineeringMaster)?;

    let mut eco = find_company_eco(db, &company, eco_id)?;
    let current_lower = eco.status.to_ascii_lowercase();
    if !matches!(current_lower.as_str(), "draft" | "changes_requested") {
        return Err(EcmServiceError::conflict(format!(
            "ECO '{eco_id}' cannot be submitted from status '{}'; only draft or changes_requested ECOs can be submitted",
            eco.status
        )));
    }

    let prev_wf_id = eco.workflow_id.clone();
    if let Some(wf_override) = req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        eco.workflow_id = Some(wf_override.to_string());
    }

    let workflow = resolve_active_workflow_for_eco(db, &company, &eco, true)?;
    if let Some(ref wf) = workflow {
        eco.workflow_id = Some(wf.workflow_id.clone());
        if eco.lane.is_none() {
            eco.lane = Some(wf.lane.clone());
        }
        let existing_snap = load_eco_workflow_snapshot(db, &company, eco_id)?;
        let need_snapshot = existing_snap.as_ref().is_none_or(|s| {
            s.workflow_id != wf.workflow_id
                || prev_wf_id.as_deref() != Some(wf.workflow_id.as_str())
        });
        if need_snapshot {
            let _ = capture_eco_workflow_snapshot(db, &company, &caller.actor.id, eco_id, wf)?;
        }
    }

    let existing_checklist = db.list_eco_checklist_items(&company, eco_id)?;
    enforce_checklist_linked_fit_rule_gates(
        db,
        &company,
        &eco,
        workflow.as_ref(),
        &existing_checklist,
    )?;

    eco.status = "in_review".to_string();
    eco.changes_requested_note = None;

    let superseded_signoffs = supersede_approved_signoffs(db, &company, eco_id)?;
    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    if existing_checklist.is_empty()
        && let Some(ref wf) = workflow
    {
        for (idx, tmpl) in parse_workflow_checklist_templates(wf)
            .into_iter()
            .enumerate()
        {
            let item = EcoChecklistItemRow {
                id: format!("CHK-{eco_id}-{:02}", idx + 1),
                eco_id: eco_id.to_string(),
                company: company.clone(),
                label: tmpl.label,
                required: tmpl.required,
                completed: false,
                completed_by: None,
                completed_at: None,
                linked_rule_id: tmpl.linked_rule_id,
            };
            db.upsert_eco_checklist_item(&item)?;
        }
    }
    let checklist = db.list_eco_checklist_items(&company, eco_id)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.submitted",
        json!({
            "eco_id": eco_id,
            "workflow_id": eco.workflow_id,
            "submitted_by": caller.user_id,
            "note": req.note,
        }),
    );
    db.append(&[ev])?;

    let serialized_checklist: Vec<Value> = checklist
        .iter()
        .map(|c| serialize_eco_checklist_item(caller, c))
        .collect();

    let notify = json!({
        "kind": "eco.submitted",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "workflow_id": eco.workflow_id,
        "actor": caller.user_id,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "eco": eco,
            "workflow": workflow.as_ref().map(serialize_eco_workflow),
            "checklist": serialized_checklist,
            "superseded_signoffs": superseded_signoffs,
        }),
        notify,
    ))
}

/// Approves an ECO after enforcing separation of duties, workflow sign-offs, checklists,
/// required artifacts, and CAD fit-rule checks.
pub fn approve_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: ApproveEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::ApproveEco)?;

    let mut eco = find_company_eco(db, &company, eco_id)?;

    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(EcmServiceError::conflict(format!(
            "ECO '{eco_id}' is already implemented"
        )));
    }
    if eco.status.eq_ignore_ascii_case("rejected") {
        return Err(EcmServiceError::conflict(format!(
            "ECO '{eco_id}' was rejected and cannot be approved"
        )));
    }

    let is_admin = caller.actor.roles.contains(&Role::Admin);
    let is_solo_local_owner = caller.is_local_owner && caller.active_member_count <= 1;
    let solo_unmanaged_draft = is_solo_local_owner
        && eco.workflow_id.is_none()
        && eco.lane.is_none()
        && eco.status.eq_ignore_ascii_case("draft");

    let active_wf = resolve_active_workflow_for_eco(db, &company, &eco, true)?;
    let mut override_used = enforce_eco_separation_of_duties(
        db,
        &company,
        &eco,
        active_wf.as_ref(),
        caller,
        req.single_owner_override,
        solo_unmanaged_draft,
    )?;

    if !solo_unmanaged_draft {
        let signoffs = db.list_eco_signoffs(&company, eco_id)?;
        let checklist = db.list_eco_checklist_items(&company, eco_id)?;
        let progress = evaluate_workflow_approval_progress(
            db,
            &company,
            &eco,
            active_wf.as_ref(),
            &signoffs,
            &checklist,
        )?;
        if !progress.ready_to_approve {
            if req.single_owner_override && is_admin && caller.active_member_count <= 1 {
                if !override_used {
                    let wf_label = active_wf
                        .as_ref()
                        .map(|w| w.name.as_str())
                        .unwrap_or("Default Workflow");
                    let audit_comment = EcoCommentRow {
                        id: format!("CMT-OVERRIDE-{}", Uuid::now_v7()),
                        eco_id: eco.eco_id.clone(),
                        company: company.clone(),
                        author_id: caller.user_id.to_string(),
                        author_name: caller.display_name.to_string(),
                        body: format!(
                            "Single-owner administrator override applied by {} ({}) for workflow approval under '{}'.",
                            caller.display_name, caller.user_id, wf_label
                        ),
                        mentions_json: "[]".to_string(),
                        created_at: Utc::now().to_rfc3339(),
                    };
                    db.insert_eco_comment(&audit_comment)?;
                }
                override_used = true;
            } else {
                let mut reasons = Vec::new();
                if !progress.remaining_stages.is_empty() {
                    reasons.push(format!(
                        "pending CCB stage signoff(s): {}",
                        progress.remaining_stages.join(", ")
                    ));
                }
                if progress.incomplete_required_checklist_count > 0 {
                    reasons.push(format!(
                        "{} required checklist item(s) incomplete",
                        progress.incomplete_required_checklist_count
                    ));
                }
                if !progress.missing_required_artifacts.is_empty() {
                    let art_reasons: Vec<String> = progress
                        .missing_required_artifact_reasons
                        .iter()
                        .filter_map(|v| {
                            let art = v["artifact"].as_str()?;
                            let reason = v["reason"].as_str()?;
                            Some(format!("{art} ({reason})"))
                        })
                        .collect();
                    let summary = if art_reasons.is_empty() {
                        progress.missing_required_artifacts.join(", ")
                    } else {
                        art_reasons.join("; ")
                    };
                    reasons.push(format!("missing required artifact(s): {summary}"));
                }
                return Err(EcmServiceError::Unprocessable {
                    code: "WORKFLOW_SIGNOFFS_INCOMPLETE",
                    message: format!(
                        "ECO '{}' cannot be approved yet: {}",
                        eco.eco_id,
                        reasons.join("; ")
                    ),
                    details: Some(json!({
                        "eco_id": eco.eco_id,
                        "workflow_id": active_wf.as_ref().map(|w| w.workflow_id.as_str()),
                        "workflow_name": active_wf.as_ref().map(|w| w.name.as_str()),
                        "remaining_stages": progress.remaining_stages,
                        "incomplete_required_checklist_items": progress.incomplete_required_checklist_items,
                        "incomplete_required_checklist_count": progress.incomplete_required_checklist_count,
                        "missing_required_artifacts": progress.missing_required_artifacts,
                        "missing_required_artifact_reasons": progress.missing_required_artifact_reasons,
                        "active_member_count": caller.active_member_count,
                        "single_owner_override_allowed": is_admin && caller.active_member_count <= 1,
                    })),
                });
            }
        }
    }

    let checklist_for_gate = db.list_eco_checklist_items(&company, eco_id)?;
    enforce_checklist_linked_fit_rule_gates(
        db,
        &company,
        &eco,
        active_wf.as_ref(),
        &checklist_for_gate,
    )?;
    enforce_eco_fit_rule_gates(db, &company, &eco)?;

    eco.status = "approved".to_string();
    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.approved",
        json!({
            "eco_id": eco_id,
            "approved_by": caller.user_id,
            "note": req.note,
            "single_owner_override": override_used,
        }),
    );
    db.append(&[ev])?;

    let notify = json!({
        "kind": "eco.approved",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "actor": caller.user_id,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "eco": eco,
            "single_owner_override": override_used,
        }),
        notify,
    ))
}

/// Rejects an in-review ECO with an auditable reason.
pub fn reject_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: RejectEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_ccb_reviewer_write(caller, &company)?;

    let reason = req.reason.trim();
    if reason.is_empty() {
        return Err(EcmServiceError::Validation(
            "rejection reason must not be empty".into(),
        ));
    }

    let mut eco = find_company_eco(db, &company, eco_id)?;
    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(EcmServiceError::conflict(format!(
            "ECO '{eco_id}' is already implemented and cannot be rejected"
        )));
    }
    if eco.status.eq_ignore_ascii_case("draft") {
        return Err(EcmServiceError::conflict(format!(
            "ECO must be submitted for review before it can be rejected; current status is '{}'",
            eco.status
        )));
    }
    eco.status = "rejected".to_string();
    eco.rejected_reason = Some(reason.to_string());

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.rejected",
        json!({
            "eco_id": eco_id,
            "rejected_by": caller.user_id,
            "reason": reason,
        }),
    );
    db.append(&[ev])?;

    let notify = json!({
        "kind": "eco.rejected",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "reason": reason,
        "actor": caller.user_id,
    });
    Ok(EcmOutcome::with_event(json!({ "eco": eco }), notify))
}

/// Returns an in-review ECO for author revisions and supersedes prior approved sign-offs.
pub fn request_changes_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: RequestChangesEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_ccb_reviewer_write(caller, &company)?;

    let note = req.note.trim();
    if note.is_empty() {
        return Err(EcmServiceError::Validation(
            "changes_requested note must not be empty".into(),
        ));
    }

    let mut eco = find_company_eco(db, &company, eco_id)?;
    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(EcmServiceError::conflict(format!(
            "ECO '{eco_id}' is already implemented and cannot be returned for changes"
        )));
    }
    if eco.status.eq_ignore_ascii_case("draft") {
        return Err(EcmServiceError::conflict(format!(
            "ECO must be submitted for review before changes can be requested; current status is '{}'",
            eco.status
        )));
    }
    eco.status = "changes_requested".to_string();
    eco.changes_requested_note = Some(note.to_string());

    let superseded_signoffs = supersede_approved_signoffs(db, &company, eco_id)?;
    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let mentions = extract_at_mentions(note);
    let comment = EcoCommentRow {
        id: format!("CMT-CHG-{}", Uuid::now_v7()),
        eco_id: eco_id.to_string(),
        company: company.clone(),
        author_id: caller.user_id.to_string(),
        author_name: caller.display_name.to_string(),
        body: format!("Changes requested: {note}"),
        mentions_json: serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".into()),
        created_at: Utc::now().to_rfc3339(),
    };
    db.insert_eco_comment(&comment)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.changes_requested",
        json!({
            "eco_id": eco_id,
            "requested_by": caller.user_id,
            "note": note,
        }),
    );
    db.append(&[ev])?;

    let notify = json!({
        "kind": "eco.changes_requested",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "note": note,
        "actor": caller.user_id,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "eco": eco,
            "superseded_signoffs": superseded_signoffs,
        }),
        notify,
    ))
}

/// Records an individual CCB stage sign-off, enforcing stage role isolation, sequential order,
/// and separation of duties, and auto-approving the ECO once all requirements clear.
pub fn signoff_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: EcoSignoffRequest,
) -> EcmServiceResult<EcmOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_ccb_human_actor(caller, &company, "sign off engineering change orders")?;

    let decision = match req.decision.trim().to_ascii_lowercase().as_str() {
        "approved" | "approve" => "approved".to_string(),
        "rejected" | "reject" => "rejected".to_string(),
        "changes_requested" | "request_changes" => "changes_requested".to_string(),
        other => {
            return Err(EcmServiceError::Validation(format!(
                "invalid sign-off decision '{other}'; expected approved, rejected, or changes_requested"
            )));
        }
    };
    let stage_id = req.stage_id.trim();
    if stage_id.is_empty() {
        return Err(EcmServiceError::Validation(
            "stage_id must not be empty".into(),
        ));
    }

    let mut eco = find_company_eco(db, &company, eco_id)?;
    if !eco.status.eq_ignore_ascii_case("in_review") {
        return Err(EcmServiceError::conflict(format!(
            "ECO must be submitted for review before CCB sign-off; current status is '{}'",
            eco.status
        )));
    }

    let workflow = resolve_active_workflow_for_eco(db, &company, &eco, true)?;
    let mut ordered_stages: Vec<(usize, EcoWorkflowStage)> = workflow
        .as_ref()
        .map(parse_workflow_stages)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .collect();
    ordered_stages.sort_by_key(|(orig_idx, st)| (st.order, *orig_idx));
    let sorted_stages: Vec<EcoWorkflowStage> =
        ordered_stages.into_iter().map(|(_, st)| st).collect();
    let stage_pos = sorted_stages.iter().position(|s| s.stage_id == stage_id);
    if !sorted_stages.is_empty() && stage_pos.is_none() {
        return Err(EcmServiceError::Validation(format!(
            "Stage '{stage_id}' is not part of the active workflow for ECO '{eco_id}'"
        )));
    }
    let stage_def = stage_pos.map(|idx| sorted_stages[idx].clone());

    let role_authorized = match stage_def.as_ref() {
        Some(st) => actor_matches_stage_roles(&caller.actor.roles, &st.roles),
        None => Authorizer::check_any(caller.actor, PERMS_CCB_REVIEWER, &company, None).is_ok(),
    };
    if !role_authorized {
        return Err(EcmServiceError::Forbidden(format!(
            "Your role is not authorized to sign off CCB stage '{stage_id}'"
        )));
    }

    let prior_signoffs = db.list_eco_signoffs(&company, eco_id)?;
    if let Some(target_idx) = stage_pos {
        let target_stage = &sorted_stages[target_idx];
        let target_is_sequential = target_stage.mode.trim().eq_ignore_ascii_case("sequential");
        let mut blocking_stages = Vec::new();
        for prev in &sorted_stages[..target_idx] {
            let must_precede = prev.order < target_stage.order || target_is_sequential;
            if must_precede {
                let required_approvals = prev.min_approvals.max(1) as usize;
                let approved_count = stage_approved_actor_count(&prev.stage_id, &prior_signoffs);
                if approved_count < required_approvals {
                    blocking_stages.push(prev.stage_id.clone());
                }
            }
        }
        if !blocking_stages.is_empty() {
            return Err(EcmServiceError::Unprocessable {
                code: "WORKFLOW_STAGE_ORDER_VIOLATION",
                message: format!(
                    "CCB stage '{}' cannot be signed off before preceding stage(s) complete: {}",
                    target_stage.name,
                    blocking_stages.join(", ")
                ),
                details: Some(json!({
                    "eco_id": eco_id,
                    "stage_id": stage_id,
                    "blocking_stages": blocking_stages,
                })),
            });
        }
    }

    let override_used = if decision == "approved" {
        enforce_eco_separation_of_duties(
            db,
            &company,
            &eco,
            workflow.as_ref(),
            caller,
            req.single_owner_override,
            false,
        )?
    } else {
        false
    };

    let stage_name = req
        .stage_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| stage_def.as_ref().map(|s| s.name.clone()))
        .unwrap_or_else(|| stage_id.to_string());
    let role_label = req
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| stage_def.as_ref().and_then(|s| s.roles.first().cloned()))
        .unwrap_or_else(|| {
            caller
                .actor
                .roles
                .first()
                .map(|r| {
                    serde_json::to_string(r)
                        .unwrap_or_default()
                        .trim_matches('"')
                        .to_string()
                })
                .unwrap_or_else(|| "reviewer".to_string())
        });
    let comment_opt = req
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let signoff_actor_name = caller
        .resolve_optional_actor_display_name(caller.user_id)
        .unwrap_or_else(|| caller.display_name.to_string());
    let signoff = EcoSignoffRow {
        id: format!("SGN-{}", Uuid::now_v7()),
        eco_id: eco_id.to_string(),
        company: company.clone(),
        stage_id: stage_id.to_string(),
        stage_name,
        role: role_label,
        actor_id: caller.user_id.to_string(),
        actor_name: signoff_actor_name,
        decision: decision.clone(),
        comment: comment_opt.clone(),
        created_at: Utc::now().to_rfc3339(),
    };
    db.insert_eco_signoff(&signoff)?;

    if decision == "changes_requested" {
        let _ = supersede_approved_signoffs(db, &company, eco_id)?;
    }

    let mut auto_approved = false;
    let signoffs = db.list_eco_signoffs(&company, eco_id)?;
    let checklist = db.list_eco_checklist_items(&company, eco_id)?;
    let progress = evaluate_workflow_approval_progress(
        db,
        &company,
        &eco,
        workflow.as_ref(),
        &signoffs,
        &checklist,
    )?;
    let fit_gate_failures = merge_fit_gate_failures(
        evaluate_eco_fit_rule_gates(db, &company, &eco)?,
        evaluate_checklist_linked_fit_rule_gates(
            db,
            &company,
            &eco,
            workflow.as_ref(),
            &checklist,
        )?,
    );

    let previous_status = eco.status.clone();
    if decision == "rejected" {
        eco.status = "rejected".to_string();
        eco.rejected_reason =
            comment_opt.or_else(|| Some(format!("Rejected at stage '{stage_id}'")));
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;
    } else if decision == "changes_requested" {
        eco.status = "changes_requested".to_string();
        eco.changes_requested_note =
            comment_opt.or_else(|| Some(format!("Changes requested at stage '{stage_id}'")));
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;
    } else if progress.ready_to_approve
        && fit_gate_failures.is_empty()
        && !eco.status.eq_ignore_ascii_case("approved")
    {
        eco.status = "approved".to_string();
        auto_approved = true;
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;
    }

    let mut events = vec![EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.signoff_recorded",
        json!({
            "eco_id": eco_id,
            "signoff_id": signoff.id,
            "stage_id": signoff.stage_id,
            "decision": signoff.decision,
            "auto_approved": auto_approved,
            "single_owner_override": override_used,
        }),
    )];
    if auto_approved {
        events.push(EventEnvelope::new(
            company.clone(),
            None,
            &caller.actor.id,
            ECM_WRITER_ID,
            "eco",
            eco_id,
            "eco.approved",
            json!({
                "eco_id": eco_id,
                "approved_by": caller.user_id,
                "stage_id": signoff.stage_id,
                "previous_status": previous_status,
                "auto_approved": true,
                "single_owner_override": override_used,
            }),
        ));
    }
    db.append(&events)?;

    let notify = json!({
        "kind": "eco.signoff_recorded",
        "company": company.as_str(),
        "eco_id": eco_id,
        "stage_id": signoff.stage_id,
        "decision": signoff.decision,
        "auto_approved": auto_approved,
        "actor": caller.user_id,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "signoff": serialize_eco_signoff(caller, &signoff),
            "eco": eco,
            "auto_approved": auto_approved,
            "single_owner_override": override_used,
            "remaining_stages": progress.remaining_stages,
            "incomplete_required_checklist_items": progress.incomplete_required_checklist_items,
            "incomplete_required_checklist_count": progress.incomplete_required_checklist_count,
            "missing_required_artifacts": progress.missing_required_artifacts,
            "missing_required_artifact_reasons": progress.missing_required_artifact_reasons,
            "fit_gate_failures": fit_gate_failures,
        }),
        notify,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use bomcad_cad_bridge::service::CadHostRoots;
    use bomcad_erp_core::{Actor, CompanyCode, EventFilter, EventStore, PartId, PlantId, Revision, Unit};
    use bomcad_ledger::inventory_service::list_all_master;
    use bomcad_master::{
        BomRecord, EcoBomChangeRecord, EcoRoutingChangeRecord, ItemRecord, PlantRecord,
        PostalAddress, RoutingRecord,
    };
    use bomcad_platform_db::{TenantDb, TenantFileRow};
    use rust_decimal::Decimal;

    use super::*;
    use crate::service::ecos::{
        CreateEcoRequest, PatchEcoChecklistItemRequest, create_eco, patch_checklist_item,
    };
    use crate::service::implement::{ImplementEcoRequest, implement_eco};
    use crate::service::workflows::{UpsertEcoWorkflowRequest, create_workflow};
    use bomcad_master::eco_workflows::EcoWorkflowChecklistTemplate;

    fn test_roots() -> CadHostRoots {
        CadHostRoots {
            tenant_dir: PathBuf::from("/tmp/bomcad-ecm-lifecycle-test"),
            tenants_dir: PathBuf::from("/tmp/bomcad-ecm-lifecycle-test"),
            workspace_root: None,
        }
    }

    fn make_caller<'a>(
        actor: &'a Actor,
        roots: &'a CadHostRoots,
        names: &'a BTreeMap<String, String>,
        resolver: &'a dyn Fn(&str) -> Option<(String, String)>,
    ) -> EcmCaller<'a> {
        EcmCaller {
            tenant: "test-co",
            user_id: actor.id.as_str(),
            display_name: actor.display_name.as_str(),
            actor,
            is_agent: false,
            is_local_owner: false,
            active_member_count: 2,
            host_roots: roots,
            resolve_user: resolver,
            member_names: names,
        }
    }

    #[test]
    fn checklist_audit_signoff_auto_approval_and_released_file_part_linking() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");

        let eng_actor = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let qa_actor = Actor {
            id: "qa-1".into(),
            display_name: "Quinn Quality".into(),
            roles: vec![Role::QualityInspector, Role::Admin],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let eng = make_caller(&eng_actor, &roots, &names, &resolver);
        let qa = make_caller(&qa_actor, &roots, &names, &resolver);

        create_workflow(
            &db,
            &qa,
            UpsertEcoWorkflowRequest {
                company: Some("US01".into()),
                workflow_id: Some("WF-QA-1".into()),
                name: "Single QA Signoff".into(),
                lane: "standard_ccb".into(),
                mode: None,
                sla_hours: Some(24),
                stages: vec![EcoWorkflowStage {
                    stage_id: "stg-qa".into(),
                    name: "Quality Approval".into(),
                    order: 1,
                    mode: "sequential".into(),
                    roles: vec!["quality_inspector".into()],
                    min_approvals: 1,
                    sla_hours: Some(24),
                    escalation_role: None,
                    escalation_user_id: None,
                }],
                required_checklist: vec![EcoWorkflowChecklistTemplate {
                    label: "Drawing redlines verified".into(),
                    required: true,
                    linked_rule_id: None,
                }],
                required_artifacts: Vec::new(),
                block_self_approval: true,
                is_default: false,
            },
        )
        .expect("create workflow");

        // Stage Rev B 3D mesh (unlinked) and Rev B 2D drawing PDF (linked to the ECO).
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-CAD-B".into(),
            company: company.clone(),
            filename: "BRK-100_RevB.mesh".into(),
            mime_type: "application/json".into(),
            sha256: "sha-cad-b".into(),
            size_bytes: 512,
            storage_rel_path: "files/FILE-CAD-B".into(),
            linked_entity_kind: None,
            linked_entity_id: None,
            uploaded_by: "eng-1".into(),
            created_at: "2026-06-01T00:00:00Z".into(),
            doc_number: Some("CAD-BRK-100".into()),
            revision: Some("B".into()),
            pdm_state: "in_work".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: Some("ECO-LINK-1".into()),
        })
        .expect("insert Rev B CAD");
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-DWG-B".into(),
            company: company.clone(),
            filename: "BRK-100_RevB.pdf".into(),
            mime_type: "application/pdf".into(),
            sha256: "sha-dwg-b".into(),
            size_bytes: 256,
            storage_rel_path: "files/FILE-DWG-B".into(),
            linked_entity_kind: Some("eco".into()),
            linked_entity_id: Some("ECO-LINK-1".into()),
            uploaded_by: "eng-1".into(),
            created_at: "2026-06-01T00:01:00Z".into(),
            doc_number: Some("DWG-BRK-100".into()),
            revision: Some("B".into()),
            pdm_state: "in_work".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: Some("ECO-LINK-1".into()),
        })
        .expect("insert Rev B PDF");

        let create_req: CreateEcoRequest = serde_json::from_value(json!({
            "company": "US01",
            "eco_id": "ECO-LINK-1",
            "part_id": "BRK-100",
            "from_rev": "A",
            "to_rev": "B",
            "title": "Reinforce mounting flange",
            "workflow_id": "WF-QA-1",
            "after_file_id": "FILE-CAD-B"
        }))
        .expect("create eco req");
        create_eco(&db, &eng, create_req).expect("create eco");

        let sub = submit_eco(
            &db,
            &eng,
            "ECO-LINK-1",
            SubmitEcoRequest {
                company: Some("US01".into()),
                workflow_id: None,
                note: None,
            },
        )
        .expect("submit eco");
        let item_id = sub.data["checklist"][0]["id"]
            .as_str()
            .expect("checklist item id")
            .to_string();

        patch_checklist_item(
            &db,
            &eng,
            "ECO-LINK-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: true,
                label: None,
                required: None,
                note: Some("Checked flange thickness callout".into()),
            },
        )
        .expect("complete checklist item");

        let signed = signoff_eco(
            &db,
            &qa,
            "ECO-LINK-1",
            EcoSignoffRequest {
                company: Some("US01".into()),
                stage_id: "stg-qa".into(),
                stage_name: None,
                role: Some("quality_inspector".into()),
                decision: "approved".into(),
                comment: Some("Looks good".into()),
                single_owner_override: false,
            },
        )
        .expect("signoff eco");
        assert_eq!(signed.data["auto_approved"], true);
        assert_eq!(signed.data["eco"]["status"], "approved");

        let eco_events = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("eco".into()),
                aggregate_id: Some("ECO-LINK-1".into()),
                ..Default::default()
            })
            .expect("query eco events");

        let chk_ev = eco_events
            .iter()
            .find(|e| e.event_type == "eco.checklist_item_updated")
            .expect("checklist update audit event emitted");
        assert_eq!(chk_ev.payload["item_id"], item_id);
        assert_eq!(chk_ev.payload["label"], "Drawing redlines verified");
        assert_eq!(chk_ev.payload["completed"], true);
        assert_eq!(chk_ev.payload["completed_by"], "eng-1");
        assert_eq!(chk_ev.payload["note"], "Checked flange thickness callout");

        let appr_ev = eco_events
            .iter()
            .find(|e| e.event_type == "eco.approved")
            .expect("explicit eco.approved audit event emitted");
        assert_eq!(appr_ev.payload["approved_by"], "qa-1");
        assert_eq!(appr_ev.payload["stage_id"], "stg-qa");
        assert_eq!(appr_ev.payload["previous_status"], "in_review");

        implement_eco(
            &db,
            &qa,
            "ECO-LINK-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                ..Default::default()
            },
        )
        .expect("implement eco");

        for fid in ["FILE-CAD-B", "FILE-DWG-B"] {
            let row = db
                .get_tenant_file(fid)
                .expect("get file")
                .expect("file exists");
            assert_eq!(row.pdm_state, "released", "fid={fid}");
            assert_eq!(row.revision.as_deref(), Some("B"), "fid={fid}");
            assert_eq!(row.linked_entity_kind.as_deref(), Some("item"), "fid={fid}");
            assert_eq!(row.linked_entity_id.as_deref(), Some("BRK-100"), "fid={fid}");
        }
        let part_files = db
            .list_files_for_entity(&company, Some("item"), "BRK-100")
            .expect("part-scoped vault query");
        assert_eq!(part_files.len(), 2);
    }

    fn seed_approved_redline_eco(
        db: &TenantDb,
        company: &CompanyCode,
        eng: &EcmCaller<'_>,
        qa: &EcmCaller<'_>,
        eco_id: &str,
        bom_changes: &[EcoBomChangeRecord],
        routing_changes: &[EcoRoutingChangeRecord],
    ) {
        let bom: BomRecord = serde_json::from_value(json!({
            "id": format!("BOM-{eco_id}-A"),
            "company": company.as_str(),
            "plant_id": "P100",
            "parent_item_id": "ASM-BRK",
            "revision": "A",
            "base_qty": "1",
            "lines": [{ "component_item_id": "BOLT-M6", "qty_per": "4", "unit": "ea" }],
        }))
        .expect("bom");
        let routing: RoutingRecord = serde_json::from_value(json!({
            "id": format!("RT-{eco_id}-A"),
            "company": company.as_str(),
            "plant_id": "P100",
            "item_id": "ASM-BRK",
            "revision": "A",
            "ops": [{
                "op_seq": 10,
                "name": "CNC Mill",
                "work_center_id": "WC-CNC",
                "setup_minutes": "15",
                "run_minutes_per_unit": "5",
            }],
        }))
        .expect("routing");
        let make_item = |id: &str, kind: &str, cost: &str| -> ItemRecord {
            serde_json::from_value(json!({
                "id": id,
                "company": company.as_str(),
                "sku": id,
                "name": id,
                "kind": kind,
                "base_unit": "ea",
                "standard_unit_cost_6dp": cost,
                "default_sell_price": "0",
            }))
            .expect("item")
        };
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: company.clone(),
                    name: "Austin".into(),
                    address: PostalAddress::default(),
                    country_iso2: "US".into(),
                    timezone: "UTC".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            MasterStore::create(tx, &make_item("ASM-BRK", "manufactured", "50.000000"))?;
            MasterStore::create(tx, &make_item("BOLT-M6", "purchased", "0.800000"))?;
            MasterStore::create(tx, &make_item("BOLT-M8", "purchased", "1.200000"))?;
            MasterStore::create(tx, &make_item("BOLT-UNAPPROVED", "purchased", "9.990000"))?;
            MasterStore::create(tx, &bom)?;
            MasterStore::create(tx, &routing)?;
            Ok(())
        })
        .expect("seed master records");

        create_workflow(
            db,
            qa,
            UpsertEcoWorkflowRequest {
                company: Some(company.as_str().into()),
                workflow_id: Some("WF-QA-LOCK".into()),
                name: "QA Redline Lock".into(),
                lane: "standard_ccb".into(),
                mode: None,
                sla_hours: Some(24),
                stages: vec![EcoWorkflowStage {
                    stage_id: "stg-qa".into(),
                    name: "Quality Approval".into(),
                    order: 1,
                    mode: "sequential".into(),
                    roles: vec!["quality_inspector".into()],
                    min_approvals: 1,
                    sla_hours: Some(24),
                    escalation_role: None,
                    escalation_user_id: None,
                }],
                required_checklist: Vec::new(),
                required_artifacts: Vec::new(),
                block_self_approval: true,
                is_default: false,
            },
        )
        .expect("create workflow");

        let create_req: CreateEcoRequest = serde_json::from_value(json!({
            "company": company.as_str(),
            "eco_id": eco_id,
            "part_id": "ASM-BRK",
            "from_rev": "A",
            "to_rev": "B",
            "title": "Upgrade mounting hardware",
            "workflow_id": "WF-QA-LOCK",
            "bom_changes": bom_changes,
            "routing_changes": routing_changes,
        }))
        .expect("create eco req");
        create_eco(db, eng, create_req).expect("create eco");
        submit_eco(
            db,
            eng,
            eco_id,
            SubmitEcoRequest {
                company: Some(company.as_str().into()),
                workflow_id: None,
                note: None,
            },
        )
        .expect("submit eco");
        let signed = signoff_eco(
            db,
            qa,
            eco_id,
            EcoSignoffRequest {
                company: Some(company.as_str().into()),
                stage_id: "stg-qa".into(),
                stage_name: None,
                role: Some("quality_inspector".into()),
                decision: "approved".into(),
                comment: Some("Approved for release".into()),
                single_owner_override: false,
            },
        )
        .expect("signoff eco");
        assert_eq!(signed.data["eco"]["status"], "approved");
    }

    #[test]
    fn implement_eco_rejects_post_approval_bom_or_routing_redline_overrides() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        let eng_actor = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let qa_actor = Actor {
            id: "qa-1".into(),
            display_name: "Quinn Quality".into(),
            roles: vec![Role::QualityInspector, Role::Admin],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let eng = make_caller(&eng_actor, &roots, &names, &resolver);
        let qa = make_caller(&qa_actor, &roots, &names, &resolver);

        let approved_bom = vec![EcoBomChangeRecord {
            action: "replace_part".into(),
            part_id: PartId::new("BOLT-M6"),
            replacement_part_id: Some(PartId::new("BOLT-M8")),
            qty_per: Some(Decimal::from(4)),
            unit: Some(Unit::Ea),
            note: None,
        }];
        let approved_routing = vec![EcoRoutingChangeRecord {
            action: "update".into(),
            seq: 10,
            op_name: Some("CNC Mill Approved".into()),
            work_center: Some("WC-CNC".into()),
            setup_min: Some(Decimal::from(10)),
            run_min_per_unit: Some(Decimal::from(4)),
            instructions: None,
            note: None,
        }];
        seed_approved_redline_eco(
            &db,
            &company,
            &eng,
            &qa,
            "ECO-LOCK-1",
            &approved_bom,
            &approved_routing,
        );

        let expected_msg = "Approved ECO redlines are locked; request changes and re-approve before modifying BOM or routing redlines";

        let bom_override = vec![EcoBomChangeRecord {
            action: "replace_part".into(),
            part_id: PartId::new("BOLT-M6"),
            replacement_part_id: Some(PartId::new("BOLT-UNAPPROVED")),
            qty_per: Some(Decimal::from(12)),
            unit: Some(Unit::Ea),
            note: None,
        }];
        let bom_err = implement_eco(
            &db,
            &qa,
            "ECO-LOCK-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                place_mes_hold: Some(false),
                bom_changes: bom_override,
                ..Default::default()
            },
        )
        .expect_err("modified bom_changes rejected");
        assert!(matches!(
            bom_err,
            EcmServiceError::Conflict { ref message, details: None } if message == expected_msg
        ));

        let eco_after_bom_err = find_company_eco(&db, &company, "ECO-LOCK-1").expect("load eco");
        assert_eq!(eco_after_bom_err.status, "approved");
        assert_eq!(eco_after_bom_err.bom_changes, approved_bom);
        assert_eq!(
            list_all_master::<BomRecord>(&db, &company)
                .expect("boms")
                .len(),
            1
        );

        let routing_override = vec![EcoRoutingChangeRecord {
            action: "update".into(),
            seq: 10,
            op_name: Some("Unapproved Op".into()),
            work_center: Some("WC-ROGUE".into()),
            setup_min: Some(Decimal::from(1)),
            run_min_per_unit: Some(Decimal::from(1)),
            instructions: None,
            note: None,
        }];
        let routing_err = implement_eco(
            &db,
            &qa,
            "ECO-LOCK-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                place_mes_hold: Some(false),
                routing_changes: routing_override,
                ..Default::default()
            },
        )
        .expect_err("modified routing_changes rejected");
        assert!(matches!(
            routing_err,
            EcmServiceError::Conflict { ref message, details: None } if message == expected_msg
        ));

        let eco_after_rt_err = find_company_eco(&db, &company, "ECO-LOCK-1").expect("load eco");
        assert_eq!(eco_after_rt_err.status, "approved");
        assert_eq!(eco_after_rt_err.routing_changes, approved_routing);
        assert_eq!(
            list_all_master::<RoutingRecord>(&db, &company)
                .expect("routings")
                .len(),
            1
        );

        let out = implement_eco(
            &db,
            &qa,
            "ECO-LOCK-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                place_mes_hold: Some(false),
                ..Default::default()
            },
        )
        .expect("implement with approved redlines");
        assert_eq!(out.data["eco"]["status"], "implemented");

        let persisted = find_company_eco(&db, &company, "ECO-LOCK-1").expect("load implemented eco");
        assert_eq!(persisted.status, "implemented");
        assert_eq!(persisted.bom_changes, approved_bom);
        assert_eq!(persisted.routing_changes, approved_routing);

        let boms = list_all_master::<BomRecord>(&db, &company).expect("boms");
        let rev_b_bom = boms
            .iter()
            .find(|b| b.revision == Revision::new("B"))
            .expect("rev B bom");
        assert_eq!(rev_b_bom.lines.len(), 1);
        assert_eq!(rev_b_bom.lines[0].component_item_id, PartId::new("BOLT-M8"));
        assert_eq!(rev_b_bom.lines[0].qty_per, Decimal::from(4));

        let routings = list_all_master::<RoutingRecord>(&db, &company).expect("routings");
        let rev_b_rt = routings
            .iter()
            .find(|r| r.revision == Revision::new("B"))
            .expect("rev B routing");
        assert_eq!(rev_b_rt.ops.len(), 1);
        assert_eq!(rev_b_rt.ops[0].name, "CNC Mill Approved");
        assert_eq!(rev_b_rt.ops[0].work_center_id, "WC-CNC");
        assert_eq!(rev_b_rt.ops[0].setup_minutes, Decimal::from(10));
        assert_eq!(rev_b_rt.ops[0].run_minutes_per_unit, Decimal::from(4));
    }

    #[test]
    fn implement_eco_accepts_identical_approved_redlines_and_blocks_unapproved_injection() {
        let company = CompanyCode::new("US01");
        let eng_actor = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let qa_actor = Actor {
            id: "qa-1".into(),
            display_name: "Quinn Quality".into(),
            roles: vec![Role::QualityInspector, Role::Admin],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let eng = make_caller(&eng_actor, &roots, &names, &resolver);
        let qa = make_caller(&qa_actor, &roots, &names, &resolver);

        let approved_bom = vec![EcoBomChangeRecord {
            action: "replace_part".into(),
            part_id: PartId::new("BOLT-M6"),
            replacement_part_id: Some(PartId::new("BOLT-M8")),
            qty_per: Some(Decimal::from(4)),
            unit: Some(Unit::Ea),
            note: None,
        }];
        let approved_routing = vec![EcoRoutingChangeRecord {
            action: "update".into(),
            seq: 10,
            op_name: Some("CNC Mill Approved".into()),
            work_center: Some("WC-CNC".into()),
            setup_min: Some(Decimal::from(10)),
            run_min_per_unit: Some(Decimal::from(4)),
            instructions: None,
            note: None,
        }];

        let db_match = TenantDb::open_in_memory().expect("in-memory db");
        seed_approved_redline_eco(
            &db_match,
            &company,
            &eng,
            &qa,
            "ECO-MATCH-1",
            &approved_bom,
            &approved_routing,
        );
        let matching_bom = vec![EcoBomChangeRecord {
            qty_per: Some("4.00".parse().expect("decimal")),
            ..approved_bom[0].clone()
        }];
        let ok = implement_eco(
            &db_match,
            &qa,
            "ECO-MATCH-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                place_mes_hold: Some(false),
                bom_changes: matching_bom,
                routing_changes: approved_routing.clone(),
                ..Default::default()
            },
        )
        .expect("identical approved redlines succeed");
        assert_eq!(ok.data["eco"]["status"], "implemented");

        let db_empty = TenantDb::open_in_memory().expect("in-memory db");
        seed_approved_redline_eco(&db_empty, &company, &eng, &qa, "ECO-EMPTY-1", &[], &[]);
        let inject_bom = implement_eco(
            &db_empty,
            &qa,
            "ECO-EMPTY-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                place_mes_hold: Some(false),
                bom_changes: approved_bom,
                ..Default::default()
            },
        )
        .expect_err("injecting bom_changes onto empty approved ECO rejected");
        assert!(matches!(inject_bom, EcmServiceError::Conflict { .. }));

        let inject_rt = implement_eco(
            &db_empty,
            &qa,
            "ECO-EMPTY-1",
            ImplementEcoRequest {
                company: Some("US01".into()),
                place_mes_hold: Some(false),
                routing_changes: approved_routing,
                ..Default::default()
            },
        )
        .expect_err("injecting routing_changes onto empty approved ECO rejected");
        assert!(matches!(inject_rt, EcmServiceError::Conflict { .. }));
        assert_eq!(
            find_company_eco(&db_empty, &company, "ECO-EMPTY-1")
                .expect("load eco")
                .status,
            "approved"
        );
    }
}
