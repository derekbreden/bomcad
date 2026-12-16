use super::*;
use bomcad_erp_core::ErpError;
use bomcad_issues::{
    AddCommentRequest, CreateIssueRequest, CreateSprintRequest, IssueEngine, Resolution,
    TransitionIssueRequest,
};

#[derive(serde::Deserialize)]
struct SoftwareProject {
    project: Value,
    sprints: Vec<CreateSprintRequest>,
    issues: Vec<Ticket>,
}

#[derive(serde::Deserialize)]
struct Ticket {
    sprint: Option<usize>,
    status: String,
    comment: Option<String>,
    #[serde(flatten)]
    fields: Value,
}

pub(super) fn seed(
    db: &TenantDb,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<()> {
    let mut board: SoftwareProject =
        serde_json::from_str(include_str!("../software_project.json")).map_err(ErpError::from)?;
    board.project["company"] = json!(company);
    let project = IssueEngine::create_project(
        db,
        actor,
        serde_json::from_value(board.project).map_err(ErpError::from)?,
    )?;
    let until_friday = (4 - i64::from(today.weekday().num_days_from_monday())).rem_euclid(7);
    let mut sprints = Vec::new();
    for (index, mut req) in board.sprints.into_iter().enumerate() {
        let friday = today + ChronoDuration::days(until_friday + index as i64 * 7);
        req.start_date = Some(friday - ChronoDuration::days(4));
        req.end_date = Some(friday);
        let sprint = IssueEngine::create_sprint(db, actor, &project.key, req)?;
        if index == 0 {
            IssueEngine::start_sprint(db, actor, &project.key, &sprint.id)?;
        }
        sprints.push(sprint);
    }
    for mut ticket in board.issues {
        ticket.fields["project_key"] = json!(&project.key);
        let mut req: CreateIssueRequest =
            serde_json::from_value(ticket.fields).map_err(ErpError::from)?;
        if let Some(index) = ticket.sprint {
            let sprint = sprints.get(index).ok_or_else(|| {
                ErpError::Validation("Unknown sprint on sample ticket".to_owned())
            })?;
            req.sprint_id = Some(Some(sprint.id.clone()));
            req.due_date = sprint.end_date;
        }
        let mut detail = IssueEngine::create_issue(db, actor, req)?;
        let author = detail.issue.assignee_id.as_ref().map(|name| Actor {
            id: name.clone(),
            display_name: name.clone(),
            roles: vec![],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        });
        let reporter = author.as_ref().unwrap_or(actor);
        let steps: &[&str] = match ticket.status.as_str() {
            "todo" => &[],
            "review" => &["Start work", "Request review"],
            "in_progress" => &["Start work"],
            "done" => &["Resolve"],
            _ => return Err(ErpError::Validation("Unknown software ticket status".into()).into()),
        };
        for &action in steps {
            detail = IssueEngine::transition_issue(
                db,
                reporter,
                &detail.issue.key,
                TransitionIssueRequest {
                    budget_available_cents: None,
                    fit_verification: None,
                    expected_version: detail.issue.version,
                    action: action.to_owned(),
                    resolution: (action == "Resolve").then_some(Resolution::Fixed),
                    comment: None,
                },
            )?;
        }
        if let Some(body) = ticket.comment {
            IssueEngine::add_comment(
                db,
                reporter,
                &detail.issue.key,
                AddCommentRequest {
                    body,
                    internal_only: false,
                },
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friday_board_keeps_both_reports_open_and_links_the_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let db = TenantDb::open(tmp.path().join("workspace.sqlite")).unwrap();
        let company = CompanyCode::new("SE01");
        let actor = ActionSignOff::owner_confirmed("owner")
            .require_confirmed(&company, "seed")
            .unwrap();
        seed(
            &db,
            &company,
            &actor,
            NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
        )
        .unwrap();
        let board = IssueEngine::board_view(&db, &actor, "APP", None).unwrap();
        assert_eq!(
            board.active_sprint.unwrap().end_date,
            NaiveDate::from_ymd_opt(2026, 12, 18)
        );
        assert_eq!(board.planned_sprints.len(), 1);
        assert_eq!(board.backlog_count, 2);
        let lead = IssueEngine::get_issue(&db, &actor, "APP-1").unwrap();
        let duplicate = IssueEngine::get_issue(&db, &actor, "APP-2").unwrap();
        assert_eq!(lead.issue.assignee_id.as_deref(), Some("Maya Chen"));
        assert_eq!(lead.issue.status, "in_progress");
        assert_eq!(duplicate.issue.status, "todo");
        assert_eq!(lead.links.len(), 2);
        assert_eq!(duplicate.links.len(), 1);
        assert_eq!(
            IssueEngine::project_metrics(&db, &actor, "APP", None)
                .unwrap()
                .open_issues,
            9
        );
    }
}
