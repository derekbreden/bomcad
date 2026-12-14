use std::collections::BTreeMap;

use bomcad_erp_core::{Actor, ErpError, ErpResult};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rusqlite::params;

use crate::engine::{IssueEngine, ensure_company_scope};
use crate::model::{
    BoardColumn, BoardKind, BoardView, Issue, ProjectMetrics, Sprint, SprintState,
    SprintVelocityEntry, StatusCategory,
};
use crate::schema::has_issues_schema;
use crate::store::{
    ISSUE_SELECT_COLUMNS, SPRINT_SELECT_COLUMNS, load_project, parse_utc, read_issue_row,
    read_sprint_row,
};

impl IssueEngine {
    pub fn board_view(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: Option<&str>,
    ) -> ErpResult<BoardView> {
        db.with_reader(|conn| {
            if !has_issues_schema(conn)? {
                let normalized = project_key.trim().to_ascii_uppercase();
                return Err(ErpError::NotFound(format!(
                    "issue project '{normalized}' not found"
                )));
            }
            let project = load_project(conn, project_key)?;
            ensure_company_scope(actor, &project.company, "read_issue_board")?;

            let sprint_sql = format!(
                "SELECT {SPRINT_SELECT_COLUMNS} FROM issues_sprints \
                 WHERE project_key = ?1 AND state IN ('active', 'planned') \
                 ORDER BY created_at ASC"
            );
            let mut s_stmt = conn.prepare(&sprint_sql)?;
            let sprints = s_stmt
                .query_map(params![&project.key], read_sprint_row)?
                .collect::<Result<Vec<_>, _>>()?;

            let active_sprint = sprints.iter().find(|s| s.state == SprintState::Active).cloned();
            let planned_sprints: Vec<Sprint> = sprints
                .into_iter()
                .filter(|s| s.state == SprintState::Planned)
                .collect();

            let filter_sprint = sprint_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    if project.board_kind == BoardKind::Scrum {
                        active_sprint.as_ref().map(|s| s.id.clone())
                    } else {
                        None
                    }
                });

            let issues = if let Some(ref sid) = filter_sprint {
                let sql = format!(
                    "SELECT {ISSUE_SELECT_COLUMNS} FROM issues_items i \
                     WHERE i.project_key = ?1 AND i.sprint_id = ?2 \
                     ORDER BY i.rank ASC, i.created_at ASC"
                );
                let mut stmt = conn.prepare(&sql)?;
                stmt.query_map(params![&project.key, sid], read_issue_row)?
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let sql = format!(
                    "SELECT {ISSUE_SELECT_COLUMNS} FROM issues_items i \
                     WHERE i.project_key = ?1 \
                     ORDER BY i.rank ASC, i.created_at ASC"
                );
                let mut stmt = conn.prepare(&sql)?;
                stmt.query_map(params![&project.key], read_issue_row)?
                    .collect::<Result<Vec<_>, _>>()?
            };

            let backlog_count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM issues_items \
                 WHERE project_key = ?1 AND sprint_id IS NULL AND status_category != 'done'",
                params![&project.key],
                |r| r.get(0),
            )?;

            let mut total_story_points = 0u64;
            let mut by_status: BTreeMap<String, Vec<Issue>> = BTreeMap::new();
            for issue in issues {
                total_story_points += u64::from(issue.story_points.unwrap_or(0));
                by_status.entry(issue.status.clone()).or_default().push(issue);
            }

            let columns = project
                .workflow
                .statuses
                .iter()
                .map(|st| {
                    let col_issues = by_status.remove(&st.key).unwrap_or_default();
                    let wip_exceeded = st
                        .wip_limit
                        .is_some_and(|limit| col_issues.len() > limit as usize);
                    BoardColumn {
                        status: st.clone(),
                        wip_exceeded,
                        issues: col_issues,
                    }
                })
                .collect();

            Ok(BoardView {
                project,
                active_sprint,
                planned_sprints,
                columns,
                backlog_count: backlog_count.max(0) as u64,
                total_story_points,
            })
        })
    }

    pub fn project_metrics(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
    ) -> ErpResult<ProjectMetrics> {
        let today = Utc::now().date_naive();

        db.with_reader(|conn| {
            if !has_issues_schema(conn)? {
                let normalized = project_key.trim().to_ascii_uppercase();
                return Err(ErpError::NotFound(format!(
                    "issue project '{normalized}' not found"
                )));
            }
            let project = load_project(conn, project_key)?;
            ensure_company_scope(actor, &project.company, "read_issue_metrics")?;

            let sql = format!(
                "SELECT {ISSUE_SELECT_COLUMNS} FROM issues_items i WHERE i.project_key = ?1"
            );
            let mut stmt = conn.prepare(&sql)?;
            let issues = stmt
                .query_map(params![&project.key], read_issue_row)?
                .collect::<Result<Vec<_>, _>>()?;

            let mut total_issues = 0u64;
            let mut open_issues = 0u64;
            let mut done_issues = 0u64;
            let mut unassigned_open = 0u64;
            let mut overdue_open = 0u64;
            let mut by_category: BTreeMap<String, u64> = BTreeMap::new();
            let mut by_priority: BTreeMap<String, u64> = BTreeMap::new();
            let mut by_type: BTreeMap<String, u64> = BTreeMap::new();
            let mut status_counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut cycle_hours_sum = 0.0f64;
            let mut cycle_samples = 0u64;

            for issue in &issues {
                total_issues += 1;
                *by_category
                    .entry(issue.status_category.as_str().to_string())
                    .or_default() += 1;
                *by_priority
                    .entry(issue.priority.as_str().to_string())
                    .or_default() += 1;
                *by_type
                    .entry(issue.issue_type.as_str().to_string())
                    .or_default() += 1;
                *status_counts.entry(issue.status.clone()).or_default() += 1;

                if issue.status_category == StatusCategory::Done {
                    done_issues += 1;
                    if let Some(resolved_at) = issue.resolved_at {
                        let secs = (resolved_at - issue.created_at).num_seconds().max(0);
                        cycle_hours_sum += (secs as f64) / 3600.0;
                        cycle_samples += 1;
                    }
                } else {
                    open_issues += 1;
                    if issue.assignee_id.is_none() {
                        unassigned_open += 1;
                    }
                    if issue.due_date.is_some_and(|d| d < today) {
                        overdue_open += 1;
                    }
                }
            }

            let wip_violations = project
                .workflow
                .statuses
                .iter()
                .filter_map(|st| {
                    let count = status_counts.get(&st.key).copied().unwrap_or(0);
                    st.wip_limit
                        .filter(|limit| count > *limit as usize)
                        .map(|_| st.key.clone())
                })
                .collect();

            let avg_cycle_hours = if cycle_samples > 0 {
                Some(((cycle_hours_sum / (cycle_samples as f64)) * 100.0).round() / 100.0)
            } else {
                None
            };

            let mut v_stmt = conn.prepare(
                "SELECT id, name, completed_at, completed_issues, completed_points, \
                        rolled_over_issues, rolled_over_points \
                 FROM issues_sprints \
                 WHERE project_key = ?1 AND state = 'completed' AND completed_at IS NOT NULL \
                 ORDER BY completed_at ASC",
            )?;
            let sprint_velocity = v_stmt
                .query_map(params![&project.key], |r| {
                    let done_raw: String = r.get(2)?;
                    let completed_at = parse_utc(&done_raw).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?;
                    Ok(SprintVelocityEntry {
                        sprint_id: r.get(0)?,
                        sprint_name: r.get(1)?,
                        completed_at,
                        completed_issues: r.get::<_, i64>(3)?.max(0) as u64,
                        completed_points: r.get::<_, i64>(4)?.max(0) as u64,
                        rolled_over_issues: r.get::<_, i64>(5)?.max(0) as u64,
                        rolled_over_points: r.get::<_, i64>(6)?.max(0) as u64,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            Ok(ProjectMetrics {
                project_key: project.key,
                total_issues,
                open_issues,
                done_issues,
                unassigned_open,
                overdue_open,
                by_category,
                by_priority,
                by_type,
                wip_violations,
                avg_cycle_hours,
                sprint_velocity,
            })
        })
    }
}
