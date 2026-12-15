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
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    action: String,
    comment: String,
}

pub(super) fn seed(db: &TenantDb, company: &CompanyCode, actor: &Actor) -> SampleResult<()> {
    let boards: Vec<Board> =
        serde_json::from_str(include_str!("../decision_projects.json")).map_err(ErpError::from)?;
    for mut board in boards {
        board.project["company"] = json!(company);
        let project = IssueEngine::create_project(
            db,
            actor,
            serde_json::from_value(board.project).map_err(ErpError::from)?,
        )?;
        for ticket in board.tickets {
            let mut detail = IssueEngine::create_issue(
                db, actor, serde_json::from_value(json!({
                    "project_key": project.key, "title": ticket.title, "description": ticket.description
                })).map_err(ErpError::from)?,
            )?;
            for step in ticket.steps {
                detail = IssueEngine::transition_issue(
                    db,
                    actor,
                    &detail.issue.key,
                    TransitionIssueRequest {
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
