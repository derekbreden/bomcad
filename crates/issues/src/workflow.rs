use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::LazyLock;

use bomcad_erp_core::{Actor, ErpError, ErpResult};

use crate::engine::is_agent_actor;
use crate::model::{
    Issue, IssueProject, Resolution, StatusCategory, TransitionIssueRequest, Workflow,
    WorkflowPreset, WorkflowStatus, WorkflowTransition,
};

pub fn preset_workflow(preset: WorkflowPreset) -> Workflow {
    static PRESETS: LazyLock<BTreeMap<WorkflowPreset, Workflow>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../workflows.json")).expect("ticket workflows")
    });
    PRESETS[&preset].clone()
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

    let mut actions = BTreeSet::new();
    for tr in &workflow.transitions {
        if tr.name.trim() != tr.name || !actions.insert(tr.name.to_lowercase()) {
            return Err(ErpError::Validation(format!(
                "Choose a unique action name without extra spaces for ‘{}’.",
                tr.name
            )));
        }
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
        if tr.require_resolution && tr.outcome.is_some() {
            return Err(ErpError::Validation(format!(
                "Choose either a fixed or a selectable outcome for ‘{}’.",
                tr.name
            )));
        }
        if (tr.outcome.is_some() || tr.require_resolution)
            && !find_status(workflow, &tr.to).is_some_and(|st| st.category == StatusCategory::Done)
        {
            return Err(ErpError::Validation(format!(
                "Only a closing action can set a resolution for ‘{}’.",
                tr.name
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

impl Workflow {
    pub(crate) fn apply_software_review_note(&mut self) {
        let Some(index) = self.transitions.iter().position(|action| {
            action.name == "Return to work" && !action.require_comment && !action.comment_internal_only
        }) else {
            return;
        };
        let mut policy = self.clone();
        policy.transitions[index].require_comment = true;
        policy.transitions[index].comment_internal_only = true;
        if policy == preset_workflow(WorkflowPreset::Software) {
            *self = policy;
        }
    }

    pub(crate) fn follows(&self, preset: WorkflowPreset) -> bool {
        let expected = preset_workflow(preset);
        expected.transitions == self.transitions
            && self.statuses.len() == expected.statuses.len()
            && expected.statuses.iter().all(|status| {
                self.statuses.iter().any(|s| {
                    s.key == status.key
                        && s.category == status.category
                        && s.is_initial == status.is_initial
                })
            })
    }

    pub(crate) fn requires_lead(&self) -> bool {
        self.transitions.iter().any(|action| action.lead_only)
    }
}

impl WorkflowTransition {
    fn starts_from(&self, status: &str) -> bool {
        self.to != status && (self.from.is_empty() || self.from.iter().any(|s| s == status))
    }

    fn permits(&self, project: &IssueProject, actor: &Actor) -> bool {
        if self.lead_only {
            return !is_agent_actor(actor) && project.lead_id.as_ref() == Some(&actor.id);
        }
        !self.human_only || !is_agent_actor(actor)
    }

    fn blocked(&self, project: &IssueProject, issue: &Issue) -> bool {
        !issue.blocked_by.is_empty()
            && (self.require_clear
                || find_status(&project.workflow, &self.to)
                    .is_some_and(|st| st.category == StatusCategory::Done))
    }
}

pub fn allowed_transitions(
    project: &IssueProject,
    issue: &Issue,
    actor: &Actor,
) -> Vec<WorkflowTransition> {
    project
        .workflow
        .transitions
        .iter()
        .filter(|tr| {
            tr.starts_from(&issue.status)
                && crate::review::action_applies(issue, &tr.name)
                && crate::support::action_applies(issue, &tr.name)
                && tr.permits(project, actor)
                && !tr.blocked(project, issue)
        })
        .cloned()
        .collect()
}

pub struct ValidatedTransition<'a> {
    pub transition: &'a WorkflowTransition,
    pub target_status: &'a WorkflowStatus,
    pub effective_resolution: Option<Resolution>,
}

pub fn validate_transition<'a>(
    project: &'a IssueProject,
    issue: &Issue,
    actor: &Actor,
    request: &TransitionIssueRequest,
) -> ErpResult<ValidatedTransition<'a>> {
    if !crate::support::action_applies(issue, &request.action) {
        return Err(ErpError::Validation(
            "Finish or cancel the return visit, then record the answer for the customer.".into(),
        ));
    }
    let mut matches = project
        .workflow
        .transitions
        .iter()
        .filter(|tr| tr.name == request.action && tr.starts_from(&issue.status) && crate::review::action_applies(issue, &tr.name));
    let Some(chosen) = matches.next().filter(|_| matches.next().is_none()) else {
        return Err(ErpError::Validation(format!(
            "Choose an available action for {}.",
            issue.key
        )));
    };
    if !chosen.permits(project, actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: if chosen.lead_only {
                "project lead"
            } else {
                "human reviewer"
            }
            .into(),
            company: issue.company.to_string(),
        });
    }
    if chosen.blocked(project, issue) {
        return Err(ErpError::Validation(format!(
            "{} is waiting on {}.",
            issue.key,
            issue.blocked_by.join(", ")
        )));
    }
    let target_status = find_status(&project.workflow, &chosen.to)
        .ok_or_else(|| ErpError::Validation("The action no longer has a destination.".into()))?;
    let comment = request.comment.as_deref().unwrap_or_default().trim();
    if chosen.require_comment && comment.is_empty() {
        return Err(ErpError::Validation(format!(
            "Add a note for ‘{}’.",
            chosen.name
        )));
    }
    if comment.len() > 16_000 {
        return Err(ErpError::Validation(
            "Shorten the note to 16,000 bytes or fewer.".into(),
        ));
    }
    if let Some(value) = request.resolution {
        if !chosen.require_resolution
            || matches!(
                value,
                Resolution::Approved | Resolution::Declined | Resolution::LimitedApproval
            )
        {
            return Err(ErpError::Validation(format!(
                "That resolution doesn't apply to ‘{}’.",
                chosen.name
            )));
        }
    } else if chosen.require_resolution {
        return Err(ErpError::Validation(format!(
            "Choose a resolution for ‘{}’.",
            chosen.name
        )));
    }
    let effective_resolution = (target_status.category == StatusCategory::Done).then_some(
        chosen
            .outcome
            .or(request.resolution)
            .unwrap_or(Resolution::Done),
    );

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
