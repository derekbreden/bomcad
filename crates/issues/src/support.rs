use std::collections::BTreeMap;

use bomcad_erp_core::{Actor, ErpError, ErpResult};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engine::{IssueEngine, ensure_company_scope, is_agent_actor, validate_non_empty};
use crate::model::{Issue, IssueDetail, StatusCategory, WorkflowPreset};
use crate::schema::ensure_issues_schema;
use crate::store::{emit_issue_event, format_utc, load_issue, load_project, record_activity};

const LOG: &str = "support_log";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContactAction {
    Plan,
    Reply,
    Ask,
    Withdraw,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordContactRequest {
    pub expected_version: u64,
    pub action: ContactAction,
    pub note: Option<String>,
    pub next_at: Option<DateTime<Utc>>,
    pub next_step: Option<String>,
}

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.into())
}

pub(crate) fn check_fields(
    fields: &BTreeMap<String, Value>,
    previous: Option<&Issue>,
) -> ErpResult<()> {
    if fields.get(LOG) != previous.and_then(|i| i.custom_fields.get(LOG)) {
        return Err(invalid(
            "Use a support action to record contact or a promise.",
        ));
    }
    if let Some(issue) = previous
        && fields.get("conversation") != issue.custom_fields.get("conversation")
    {
        return Err(invalid(
            "A linked conversation stays with its original ticket.",
        ));
    }
    Ok(())
}

fn append(issue: &mut Issue, actor: &Actor, at: DateTime<Utc>, mut record: Value) -> ErpResult<()> {
    record["at"] = json!(format_utc(at));
    record["by"] = json!(actor.display_name);
    record["actorId"] = json!(actor.id);
    issue
        .custom_fields
        .entry(LOG.to_owned())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| invalid("Could not read the support history."))?
        .push(record);
    Ok(())
}

pub(crate) fn stage(
    issue: &mut Issue,
    actor: &Actor,
    at: DateTime<Utc>,
    action: &str,
    comment_id: Option<&str>,
) -> ErpResult<()> {
    append(
        issue,
        actor,
        at,
        json!({"kind":"stage", "action":action, "commentId":comment_id}),
    )
}

fn promised(issue: &Issue) -> bool {
    issue
        .custom_fields
        .get(LOG)
        .and_then(Value::as_array)
        .and_then(|history| {
            history
                .iter()
                .rev()
                .find(|step| step["kind"] != "stage" || step["action"] == "Confirm resolution")
        })
        .is_some_and(|step| step["next_at"].is_string())
}

impl IssueEngine {
    pub fn record_contact(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        request: RecordContactRequest,
    ) -> ErpResult<IssueDetail> {
        let key = db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let mut issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "record_support_contact")?;
            let project = load_project(tx, &issue.project_key)?;
            if !project.workflow.follows(WorkflowPreset::Support) || project.archived
                || issue.status_category == StatusCategory::Done || is_agent_actor(actor) {
                return Err(invalid("A person can record contact on an open support ticket."));
            }
            if issue.version != request.expected_version {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("issue:{}", issue.key),
                    expected: request.expected_version,
                    actual: issue.version,
                });
            }
            let scheduled = request.next_at.is_some();
            let prior = promised(&issue);
            let label = match request.action {
                ContactAction::Plan if !scheduled => return Err(invalid("Choose when to get back to the customer.")),
                ContactAction::Plan if prior => "Changed follow-up",
                ContactAction::Plan => "Planned follow-up",
                ContactAction::Reply => "Recorded contact",
                ContactAction::Ask if issue.status != "follow_up" =>
                    return Err(invalid("Record the answer or verify delivery before asking if it helped.")),
                ContactAction::Ask => "Asked for confirmation",
                ContactAction::Withdraw if !prior || scheduled =>
                    return Err(invalid("Choose an outstanding promise to withdraw.")),
                ContactAction::Withdraw => "Withdrew follow-up",
            };
            if scheduled != request.next_step.is_some() {
                return Err(invalid("Give the next contact a time and a purpose."));
            }
            let next = request.next_step.as_deref().map(|s| validate_non_empty(s, "Next contact", 400)).transpose()?;
            let note = request.note.as_deref().map(|s| validate_non_empty(s, "Internal note", 2000)).transpose()?;
            if note.is_none() && (request.action != ContactAction::Plan || prior) {
                return Err(invalid("Record what happened before changing the next contact."));
            }
            let now = Utc::now();
            append(&mut issue, actor, now, json!({
                "kind": request.action, "note":note, "next_at":request.next_at, "next_step":next,
            }))?;
            tx.execute(
                "UPDATE issues_items SET version=version+1, updated_at=?1, custom_fields_json=?2 WHERE issue_key=?3",
                params![format_utc(now),serde_json::to_string(&issue.custom_fields)?,issue.key],
            )?;
            record_activity(tx, &issue.key, actor, "contact", Some(label), None, request.next_at.map(format_utc), now)?;
            emit_issue_event(tx, &issue.company, actor, "issue", &issue.key, "issue.contact_recorded",
                json!({"issue_key":issue.key,"action":request.action,"version":issue.version+1}))?;
            Ok(issue.key)
        })?;
        Self::get_issue(db, actor, &key)
    }
}
