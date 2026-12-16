use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Actor, ErpError, ErpResult, Role};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::engine::{IssueEngine, ensure_company_scope, is_agent_actor, validate_non_empty};
use crate::model::{
    Issue, IssueProject, IssueType, Resolution, Sprint, SprintState, StatusCategory,
    TransitionIssueRequest, WorkflowPreset,
};
use crate::schema::ensure_issues_schema;
use crate::store::{ISSUE_SELECT_COLUMNS, format_utc, load_project, load_sprint, read_issue_row};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseTicket {
    pub key: String,
    pub title: String,
    pub version: u64,
    pub in_scope: bool,
    pub assignee_id: Option<String>,
    pub story_points: Option<u32>,
    pub due_date: Option<NaiveDate>,
    pub status: String,
    pub resolution: Option<Resolution>,
    pub check: bool,
    #[serde(default)]
    pub support: bool,
    pub verified_by: Option<String>,
    pub verified_at: Option<DateTime<Utc>>,
    pub requires: Vec<String>,
    pub duplicate_of: Vec<String>,
    pub parent: Option<String>,
    pub hold: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseDecision {
    pub approved: bool,
    pub actor_id: String,
    pub by: String,
    pub at: DateTime<Utc>,
    pub reason: String,
    pub tickets: Vec<ReleaseTicket>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseReview {
    pub stamp: String,
    pub can_decide: bool,
    pub can_go: bool,
    pub tickets: Vec<ReleaseTicket>,
    pub decisions: Vec<ReleaseDecision>,
    pub delivery: crate::ReleaseDelivery,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecideReleaseRequest {
    pub stamp: String,
    pub approved: bool,
    pub reason: String,
}

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.into())
}

fn check(issue: &Issue) -> bool {
    issue
        .labels
        .iter()
        .any(|tag| tag.eq_ignore_ascii_case("qa"))
}

fn positive(outcome: Option<Resolution>) -> bool {
    matches!(outcome, Some(Resolution::Fixed | Resolution::Done))
}

/// Completion is distinct from closing a duplicate or cancelling work.
pub(crate) fn record_check(
    conn: &Connection,
    project: &IssueProject,
    issue: &mut Issue,
    actor: &Actor,
    req: &TransitionIssueRequest,
    now: DateTime<Utc>,
) -> ErpResult<bool> {
    if !positive(req.resolution) || !project.workflow.follows(WorkflowPreset::Software) {
        return Ok(false);
    }
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM issues_items WHERE parent_key = ?1
         AND issue_type = 'subtask' AND status_category != 'done')",
        [&issue.key],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(invalid(
            "Finish the open subtasks before marking this work done or fixed.",
        ));
    }
    if !check(issue) {
        return Ok(false);
    }
    if is_agent_actor(actor) || req.comment.as_deref().unwrap_or_default().trim().is_empty() {
        return Err(invalid(
            "A person must record what they tested and the result.",
        ));
    }
    let dependencies = prerequisites(conn, issue)?;
    issue
        .custom_fields
        .entry("review_log".into())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| invalid("Cannot read previous checks."))?
        .push(
            json!({"action": "Verify check", "actorId": actor.id, "by": actor.display_name,
            "at": format_utc(now), "version": issue.version + 1, "tested": dependencies}),
        );
    Ok(true)
}

fn prerequisites(conn: &Connection, ticket: &Issue) -> ErpResult<BTreeMap<String, u64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT issue_key, version FROM issues_items WHERE company = ?1 AND issue_key IN (
           SELECT target_key FROM issues_links WHERE issue_key = ?2 AND relation = 'is_blocked_by'
           UNION SELECT issue_key FROM issues_links WHERE target_key = ?2 AND relation = 'blocks'
        )",
    )?;
    Ok(stmt
        .query_map(params![ticket.company.as_str(), &ticket.key], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?)
}

fn evidence(
    conn: &Connection,
    sprint: &Sprint,
    project: &IssueProject,
) -> ErpResult<Vec<ReleaseTicket>> {
    let mut stmt = conn.prepare(&format!(
        "WITH scope AS (SELECT issue_key FROM issues_items WHERE sprint_id = ?1 AND project_key = ?2),
         related AS (
           SELECT issue_key FROM scope
           UNION SELECT issue_key FROM issues_items WHERE parent_key IN scope AND issue_type = 'subtask'
           UNION SELECT issue_key FROM issues_links WHERE target_key IN scope AND relation IN ('duplicates','duplicated_by','blocks','is_blocked_by')
           UNION SELECT target_key FROM issues_links WHERE issue_key IN scope AND relation IN ('duplicates','duplicated_by','blocks','is_blocked_by')
         )
         SELECT {ISSUE_SELECT_COLUMNS} FROM issues_items i
         WHERE i.company = ?3 AND i.issue_key IN related ORDER BY i.issue_key"
    ))?;
    let items = stmt
        .query_map(
            params![&sprint.id, &project.key, project.company.as_str()],
            read_issue_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut duplicates = conn.prepare_cached(
        "SELECT issue_key FROM issues_items WHERE company = ?1 AND issue_key IN (
            SELECT target_key FROM issues_links WHERE issue_key = ?2 AND relation = 'duplicates'
            UNION SELECT issue_key FROM issues_links WHERE target_key = ?2 AND relation = 'duplicated_by'
        ) ORDER BY issue_key"
    )?;
    let mut tickets = Vec::new();
    for issue in items {
        let tested = prerequisites(conn, &issue)?;
        let duplicate_of = duplicates
            .query_map(params![project.company.as_str(), &issue.key], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let qa = check(&issue);
        let verified = issue
            .custom_fields
            .get("review_log")
            .and_then(Value::as_array)
            .and_then(|log| log.last())
            .filter(|entry| {
                qa && positive(issue.resolution)
                    && entry["action"] == "Verify check"
                    && entry["version"] == issue.version
                    && entry["tested"] == json!(tested)
            });
        let parent = issue.parent_key.filter(|key| {
            issue.issue_type == IssueType::Subtask && key.starts_with(&format!("{}-", project.key))
        });
        let requires = tested.into_keys().collect();
        let hold = if !issue.blocked_by.is_empty() {
            Some(format!("Waiting on {}", issue.blocked_by.join(", ")))
        } else if issue.status_category != StatusCategory::Done {
            Some(
                if qa {
                    "Verification open"
                } else if !duplicate_of.is_empty() {
                    "Report needs a disposition"
                } else if issue.status == "review" {
                    "Review pending"
                } else {
                    "Work open"
                }
                .into(),
            )
        } else if qa && verified.is_none() {
            Some(
                if positive(issue.resolution) {
                    "Verify again against the current work"
                } else {
                    "No passing result"
                }
                .into(),
            )
        } else {
            None
        };
        tickets.push(ReleaseTicket {
            key: issue.key,
            title: issue.title,
            version: issue.version,
            assignee_id: issue.assignee_id,
            in_scope: issue.sprint_id.as_deref() == Some(&sprint.id),
            story_points: issue.story_points,
            due_date: issue.due_date,
            status: issue.status,
            resolution: issue.resolution,
            check: qa,
            support: issue
                .labels
                .iter()
                .any(|l| l.eq_ignore_ascii_case("support")),
            verified_by: verified.and_then(|e| e["by"].as_str()).map(str::to_owned),
            verified_at: verified.and(issue.resolved_at),
            requires,
            duplicate_of,
            parent,
            hold,
        });
    }
    let scope: BTreeSet<_> = tickets
        .iter()
        .filter(|t| t.in_scope)
        .map(|t| t.key.clone())
        .collect();
    let dependencies: BTreeSet<_> = tickets
        .iter()
        .filter(|t| t.in_scope)
        .flat_map(|t| t.requires.iter().cloned())
        .collect();
    let originals: BTreeSet<_> = tickets
        .iter()
        .filter(|t| t.in_scope)
        .flat_map(|t| t.duplicate_of.iter().cloned())
        .collect();
    tickets.retain_mut(|t| {
        if t.in_scope
            || t.parent.as_ref().is_some_and(|p| scope.contains(p))
            || t.check && t.requires.iter().any(|k| scope.contains(k))
            || dependencies.contains(&t.key)
        {
            return true;
        }
        t.hold = None;
        originals.contains(&t.key) || t.duplicate_of.iter().any(|k| scope.contains(k))
    });
    Ok(tickets)
}

pub(crate) fn read(
    conn: &Connection,
    actor: &Actor,
    project_key: &str,
    sprint_id: &str,
) -> ErpResult<ReleaseReview> {
    let project = load_project(conn, project_key)?;
    ensure_company_scope(actor, &project.company, "read_release")?;
    if !project.workflow.follows(WorkflowPreset::Software) {
        return Err(invalid("Choose a software project to review a release."));
    }
    let sprint = load_sprint(conn, project_key, sprint_id)?;
    let tickets = evidence(conn, &sprint, &project)?;
    let mut decisions = vec![];
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'issues_release_decisions')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let mut stmt = conn.prepare(
            "SELECT decision FROM issues_release_decisions WHERE sprint_id = ?1 ORDER BY id DESC",
        )?;
        for row in stmt.query_map([&sprint.id], |r| r.get::<_, String>(0))? {
            decisions.push(serde_json::from_str::<ReleaseDecision>(&row?)?);
        }
    }
    let human = !project.archived && !is_agent_actor(actor);
    let lead = human
        && (project.lead_id.as_ref() == Some(&actor.id) || actor.roles.contains(&Role::Admin));
    let can_decide = sprint.state == SprintState::Active && lead;
    let can_go = !tickets.iter().any(|t| t.hold.is_some())
        && tickets.iter().any(|t| {
            t.in_scope
                && !t.check
                && t.duplicate_of.is_empty()
                && t.parent.is_none()
                && positive(t.resolution)
        });
    let approved = can_go
        && decisions
            .first()
            .is_some_and(|d| d.approved && d.tickets == tickets);
    let delivery = crate::delivery::delivery(
        conn,
        sprint_id,
        &tickets,
        &decisions,
        approved,
        approved && lead,
        human,
    )?;
    let stamp = hex::encode(Sha256::digest(serde_json::to_vec(&(
        &project.key,
        &sprint,
        &tickets,
        decisions.len(),
        delivery.deployments.len(),
        delivery.replies.len(),
    ))?));
    Ok(ReleaseReview {
        delivery,
        stamp,
        tickets,
        decisions,
        can_decide,
        can_go,
    })
}

impl IssueEngine {
    pub fn release_review(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: &str,
    ) -> ErpResult<ReleaseReview> {
        db.with_reader(|conn| {
            let tx = conn.unchecked_transaction()?;
            let review = read(&tx, actor, project_key, sprint_id)?;
            tx.commit()?;
            Ok(review)
        })
    }

    pub fn decide_release(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: &str,
        request: DecideReleaseRequest,
    ) -> ErpResult<ReleaseReview> {
        let reason = validate_non_empty(&request.reason, "Decision reason", 2000)?;
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let review = read(tx, actor, project_key, sprint_id)?;
            if !review.can_decide {
                return Err(invalid(
                    "Only the project lead or an administrator can decide an active release.",
                ));
            }
            if request.stamp != review.stamp {
                return Err(invalid(
                    "The release changed. Review the current work and decide again.",
                ));
            }
            if request.approved && !review.can_go {
                return Err(invalid(
                    "Resolve the open work and verify every check before approving this release.",
                ));
            }
            let decision = ReleaseDecision {
                approved: request.approved,
                actor_id: actor.id.clone(),
                by: actor.display_name.clone(),
                at: Utc::now(),
                reason,
                tickets: review.tickets,
            };
            tx.execute(
                "INSERT INTO issues_release_decisions(sprint_id,decision) VALUES (?1,?2)",
                params![sprint_id, serde_json::to_string(&decision)?],
            )?;
            read(tx, actor, project_key, sprint_id)
        })
    }
}
