use super::*;
use bomcad_erp_core::ErpError;
use bomcad_issues::{ContactAction, IssueEngine, RecordContactRequest, TransitionIssueRequest};
use serde::Deserialize;

#[derive(Deserialize)]
struct Board {
    project: Value,
    tickets: Vec<Ticket>,
}

#[derive(Deserialize)]
struct Ticket {
    title: String,
    description: String,
    #[serde(default)]
    custom_fields: std::collections::BTreeMap<String, Value>,
    steps: Vec<Step>,
    assignee_id: Option<String>,
    contact: Option<Contact>,
}

#[derive(Deserialize)]
struct Contact {
    action: ContactAction,
    note: Option<String>,
    next_step: String,
    minutes: i64,
}

#[derive(Deserialize)]
struct Step {
    action: String,
    by: Option<String>,
    comment: String,
    budget_available_cents: Option<i64>,
}

pub(super) fn seed(db: &TenantDb, company: &CompanyCode, actor: &Actor) -> SampleResult<()> {
    let boards: Vec<Board> =
        serde_json::from_str(include_str!("../decision_projects.json")).map_err(ErpError::from)?;
    let signer = |step: Option<&Step>| {
        let Some(name) = step.and_then(|s| s.by.as_ref()) else {
            return actor.clone();
        };
        Actor {
            id: name.clone(),
            display_name: name.clone(),
            ..actor.clone()
        }
    };
    for mut board in boards {
        board.project["company"] = json!(company);
        let project = IssueEngine::create_project(
            db,
            actor,
            serde_json::from_value(board.project).map_err(ErpError::from)?,
        )?;
        for ticket in board.tickets {
            let author = signer(ticket.steps.first());
            let mut detail = IssueEngine::create_issue(
                db, &author, serde_json::from_value(json!({
                    "project_key": project.key, "title": ticket.title, "description": ticket.description,
                    "custom_fields": ticket.custom_fields, "assignee_id":ticket.assignee_id
                })).map_err(ErpError::from)?,
            )?;
            for step in ticket.steps {
                detail = IssueEngine::transition_issue(
                    db,
                    &signer(Some(&step)),
                    &detail.issue.key,
                    TransitionIssueRequest {
                        budget_available_cents: step.budget_available_cents,
                        fit_verification: None,
                        expected_version: detail.issue.version,
                        action: step.action,
                        resolution: None,
                        comment: Some(step.comment),
                    },
                )?;
            }
            if let Some(contact) = ticket.contact {
                IssueEngine::record_contact(
                    db,
                    &author,
                    &detail.issue.key,
                    RecordContactRequest {
                        expected_version: detail.issue.version,
                        action: contact.action,
                        note: contact.note,
                        next_at: Some(
                            chrono::Utc::now() + ChronoDuration::minutes(contact.minutes),
                        ),
                        next_step: Some(contact.next_step),
                    },
                )?;
            }
        }
    }
    Ok(())
}
