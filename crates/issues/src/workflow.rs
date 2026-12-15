use std::collections::{BTreeSet, VecDeque};

use bomcad_erp_core::{ErpError, ErpResult};

use crate::model::{
    Resolution, StatusCategory, Workflow, WorkflowPreset, WorkflowStatus, WorkflowTransition,
};

/// Returns one of the built-in workflow presets.
pub fn preset_workflow(preset: WorkflowPreset) -> Workflow {
    match preset {
        WorkflowPreset::Service => Workflow {
            statuses: vec![
                status("open", "Open", StatusCategory::Todo, None, true),
                status("in_progress", "In progress", StatusCategory::InProgress, None, false),
                status("resolved", "Resolved", StatusCategory::Done, None, false),
            ],
            transitions: vec![
                transition("Start work", &["open"], "in_progress", false, false, false),
                transition("Resolve issue", &["open", "in_progress"], "resolved", true, false, false),
                transition("Reopen", &["resolved"], "open", false, false, false),
            ],
        },
        WorkflowPreset::Standard => Workflow {
            statuses: vec![
                status("backlog", "Backlog", StatusCategory::Todo, None, true),
                status("todo", "To Do", StatusCategory::Todo, None, false),
                status("in_progress", "In Progress", StatusCategory::InProgress, Some(5), false),
                status("in_review", "In Review", StatusCategory::InProgress, Some(4), false),
                status("blocked", "Blocked", StatusCategory::InProgress, None, false),
                status("done", "Done", StatusCategory::Done, None, false),
                status("cancelled", "Cancelled", StatusCategory::Done, None, false),
            ],
            transitions: vec![
                transition("Move to Backlog", &["todo", "in_progress", "blocked"], "backlog", false, false, false),
                transition("Ready for Work", &["backlog", "blocked", "in_progress", "done", "cancelled"], "todo", false, false, false),
                transition("Start Work", &["backlog", "todo", "in_review", "blocked"], "in_progress", false, false, false),
                transition("Submit for Review", &["in_progress"], "in_review", false, false, false),
                transition("Block", &["todo", "in_progress", "in_review"], "blocked", false, true, false),
                transition("Complete", &["in_progress", "in_review", "todo"], "done", true, false, false),
                transition("Cancel", &[], "cancelled", true, true, true),
            ],
        },
        WorkflowPreset::EngineeringQuality => Workflow {
            statuses: vec![
                status("triage", "Triage", StatusCategory::Todo, None, true),
                status("investigating", "Investigating", StatusCategory::InProgress, Some(6), false),
                status("in_design", "In Design", StatusCategory::InProgress, Some(6), false),
                status("verification", "Verification", StatusCategory::InProgress, Some(5), false),
                status("mrb_review", "MRB / CCB Review", StatusCategory::InProgress, None, false),
                status("closed", "Closed", StatusCategory::Done, None, false),
                status("rejected", "Rejected", StatusCategory::Done, None, false),
            ],
            transitions: vec![
                transition("Investigate", &["triage", "in_design", "verification"], "investigating", false, false, false),
                transition("Start Design", &["triage", "investigating", "verification", "mrb_review"], "in_design", false, false, false),
                transition("Submit for Verification", &["investigating", "in_design"], "verification", false, false, false),
                transition("Send to MRB / CCB", &["investigating", "verification"], "mrb_review", false, false, false),
                transition("Approve and Close", &["verification", "mrb_review"], "closed", true, false, true),
                transition("Reject", &["triage", "investigating", "mrb_review"], "rejected", true, true, true),
                transition("Reopen", &["closed", "rejected"], "triage", false, true, true),
            ],
        },
        WorkflowPreset::CustomerEscalation => Workflow {
            statuses: vec![
                status("new", "New", StatusCategory::Todo, None, true),
                status("triaged", "Triaged", StatusCategory::Todo, None, false),
                status("in_progress", "In Progress", StatusCategory::InProgress, Some(8), false),
                status("waiting_on_customer", "Waiting on Customer", StatusCategory::InProgress, None, false),
                status("resolved", "Resolved", StatusCategory::Done, None, false),
                status("closed", "Closed", StatusCategory::Done, None, false),
            ],
            transitions: vec![
                transition("Triage", &["new", "in_progress"], "triaged", false, false, false),
                transition("Work Escalation", &["new", "triaged", "waiting_on_customer", "resolved"], "in_progress", false, false, false),
                transition("Wait on Customer", &["triaged", "in_progress"], "waiting_on_customer", false, true, false),
                transition("Resolve", &["triaged", "in_progress", "waiting_on_customer"], "resolved", true, false, false),
                transition("Close", &["resolved"], "closed", false, false, true),
                transition("Reopen", &["resolved", "closed"], "triaged", false, true, false),
            ],
        },
    }
}

fn status(
    key: &str,
    name: &str,
    category: StatusCategory,
    wip_limit: Option<u32>,
    is_initial: bool,
) -> WorkflowStatus {
    WorkflowStatus {
        key: key.to_string(),
        name: name.to_string(),
        category,
        wip_limit,
        is_initial,
    }
}

fn transition(
    name: &str,
    from: &[&str],
    to: &str,
    require_resolution: bool,
    require_comment: bool,
    human_only: bool,
) -> WorkflowTransition {
    WorkflowTransition {
        name: name.to_string(),
        from: from.iter().map(|s| (*s).to_string()).collect(),
        to: to.to_string(),
        require_resolution,
        require_comment,
        human_only,
    }
}

/// Validates workflow structural invariants: unique keys, one initial status, one done status,
/// valid transition endpoints, and reachability of every status from the initial status.
pub fn validate_workflow(workflow: &Workflow) -> ErpResult<()> {
    if workflow.statuses.len() < 2 {
        return Err(ErpError::Validation(
            "workflow requires at least two statuses".into(),
        ));
    }

    let mut keys = BTreeSet::new();
    let mut initial_count = 0usize;
    let mut done_count = 0usize;

    for st in &workflow.statuses {
        validate_slug(&st.key, "status key")?;
        if st.name.trim().is_empty() || st.name.len() > 64 {
            return Err(ErpError::Validation(format!(
                "status '{}' name must be 1..=64 characters",
                st.key
            )));
        }
        if st.wip_limit == Some(0) {
            return Err(ErpError::Validation(format!(
                "status '{}' wip_limit must be at least 1",
                st.key
            )));
        }
        if !keys.insert(st.key.as_str()) {
            return Err(ErpError::Validation(format!(
                "duplicate workflow status key '{}'",
                st.key
            )));
        }
        if st.is_initial {
            initial_count += 1;
        }
        if st.category == StatusCategory::Done {
            done_count += 1;
        }
    }

    if initial_count != 1 {
        return Err(ErpError::Validation(format!(
            "workflow requires exactly one initial status, found {initial_count}"
        )));
    }
    if done_count == 0 {
        return Err(ErpError::Validation(
            "workflow requires at least one status in the 'done' category".into(),
        ));
    }
    if workflow.transitions.is_empty() {
        return Err(ErpError::Validation(
            "workflow requires at least one transition".into(),
        ));
    }

    for tr in &workflow.transitions {
        if tr.name.trim().is_empty() || tr.name.len() > 64 {
            return Err(ErpError::Validation(
                "transition name must be 1..=64 characters".into(),
            ));
        }
        if !keys.contains(tr.to.as_str()) {
            return Err(ErpError::Validation(format!(
                "transition '{}' references unknown target status '{}'",
                tr.name, tr.to
            )));
        }
        for src in &tr.from {
            if !keys.contains(src.as_str()) {
                return Err(ErpError::Validation(format!(
                    "transition '{}' references unknown source status '{}'",
                    tr.name, src
                )));
            }
            if src == &tr.to {
                return Err(ErpError::Validation(format!(
                    "transition '{}' cannot loop from '{}' to itself",
                    tr.name, src
                )));
            }
        }
    }

    // Verify every status is reachable from the initial status.
    let initial = initial_status(workflow)?.key.as_str();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(initial);
    queue.push_back(initial);

    while let Some(curr) = queue.pop_front() {
        for tr in &workflow.transitions {
            let matches_curr =
                (tr.from.is_empty() && tr.to != curr) || tr.from.iter().any(|s| s == curr);
            if matches_curr && visited.insert(tr.to.as_str()) {
                queue.push_back(tr.to.as_str());
            }
        }
    }

    for key in &keys {
        if !visited.contains(key) {
            return Err(ErpError::Validation(format!(
                "workflow status '{key}' is unreachable from initial status '{initial}'"
            )));
        }
    }

    Ok(())
}

/// Returns the single initial status of a validated workflow.
pub fn initial_status(workflow: &Workflow) -> ErpResult<&WorkflowStatus> {
    workflow
        .statuses
        .iter()
        .find(|s| s.is_initial)
        .ok_or_else(|| ErpError::Validation("workflow has no initial status".into()))
}

/// Finds a status by key.
pub fn find_status<'a>(workflow: &'a Workflow, key: &str) -> Option<&'a WorkflowStatus> {
    workflow.statuses.iter().find(|s| s.key == key)
}

/// Lists all transitions permitted from `from_status`, respecting `is_agent`.
pub fn allowed_transitions(
    workflow: &Workflow,
    from_status: &str,
    is_agent: bool,
) -> Vec<WorkflowTransition> {
    workflow
        .transitions
        .iter()
        .filter(|tr| {
            if tr.to == from_status {
                return false;
            }
            if is_agent && tr.human_only {
                return false;
            }
            tr.from.is_empty() || tr.from.iter().any(|s| s == from_status)
        })
        .cloned()
        .collect()
}

/// Outcome of validating a requested status transition against a workflow.
pub struct ValidatedTransition<'a> {
    pub transition: &'a WorkflowTransition,
    pub target_status: &'a WorkflowStatus,
    pub effective_resolution: Option<Resolution>,
}

/// Inputs required to validate an issue status transition against a workflow.
pub struct TransitionInput<'a> {
    pub from_status: &'a str,
    pub to_status: &'a str,
    pub resolution: Option<Resolution>,
    pub comment: Option<&'a str>,
    pub is_agent: bool,
    pub actor_id: &'a str,
    pub company: &'a str,
}

/// Checks whether transitioning an issue from `from_status` to `to_status` is permitted.
pub fn validate_transition<'a>(
    workflow: &'a Workflow,
    input: TransitionInput<'_>,
) -> ErpResult<ValidatedTransition<'a>> {
    let target_status = find_status(workflow, input.to_status).ok_or_else(|| {
        ErpError::Validation(format!("unknown workflow status '{}'", input.to_status))
    })?;

    if input.from_status == input.to_status {
        return Err(ErpError::Validation(format!(
            "issue is already in status '{}'",
            input.to_status
        )));
    }

    let matching: Vec<&WorkflowTransition> = workflow
        .transitions
        .iter()
        .filter(|tr| {
            tr.to == input.to_status
                && (tr.from.is_empty() || tr.from.iter().any(|s| s == input.from_status))
        })
        .collect();

    if matching.is_empty() {
        return Err(ErpError::Validation(format!(
            "transition from '{}' to '{}' is not allowed by workflow",
            input.from_status, input.to_status
        )));
    }

    let chosen = matching
        .iter()
        .copied()
        .find(|tr| !input.is_agent || !tr.human_only)
        .ok_or_else(|| ErpError::Unauthorized {
            actor: input.actor_id.to_string(),
            permission: format!("transition:{}:human_only", input.to_status),
            company: input.company.to_string(),
        })?;

    if chosen.require_comment && input.comment.is_none_or(|c| c.trim().is_empty()) {
        return Err(ErpError::Validation(format!(
            "transition '{}' to '{}' requires a non-empty comment",
            chosen.name, input.to_status
        )));
    }

    let effective_resolution = if target_status.category == StatusCategory::Done {
        if chosen.require_resolution {
            Some(input.resolution.ok_or_else(|| {
                ErpError::Validation(format!(
                    "transition '{}' to '{}' requires a resolution",
                    chosen.name, input.to_status
                ))
            })?)
        } else {
            input.resolution.or(Some(Resolution::Done))
        }
    } else {
        None
    };

    Ok(ValidatedTransition {
        transition: chosen,
        target_status,
        effective_resolution,
    })
}

pub(crate) fn validate_slug(value: &str, label: &str) -> ErpResult<()> {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return Err(ErpError::Validation(format!(
            "{label} must be 1..=48 characters matching [a-z0-9_-]"
        )));
    }
    if !bytes[0].is_ascii_lowercase() {
        return Err(ErpError::Validation(format!(
            "{label} '{value}' must start with a lowercase letter"
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    {
        return Err(ErpError::Validation(format!(
            "{label} '{value}' may only contain lowercase letters, digits, '_' or '-'"
        )));
    }
    Ok(())
}
