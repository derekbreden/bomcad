use super::*;
use bomcad_erp_core::ErpError;
use bomcad_issues::{IssueEngine, TransitionIssueRequest};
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
            let mut detail = IssueEngine::create_issue(
                db, &signer(ticket.steps.first()), serde_json::from_value(json!({
                    "project_key": project.key, "title": ticket.title, "description": ticket.description,
                    "custom_fields": ticket.custom_fields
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
        }
    }
    Ok(())
}
