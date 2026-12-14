use bomcad_erp_core::{Actor, ErpError, ErpResult};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde_json::json;
use uuid::Uuid;

use crate::engine::{
    IssueEngine, clean_optional, ensure_company_scope, validate_non_empty, validate_project_key,
};
use crate::model::{
    CompleteSprintRequest, CreateProjectRequest, CreateSprintRequest, IssueProject, Sprint,
    SprintCompletionReport, SprintState, StatusCategory, UpdateProjectRequest, WorkflowPreset,
};
use crate::schema::ensure_issues_schema;
use crate::store::{
    emit_issue_event, format_date, format_utc, load_project, load_sprint, read_project_row,
    read_sprint_row, record_activity,
};
use crate::workflow::{find_status, preset_workflow, validate_workflow};

impl IssueEngine {
    pub fn list_projects(
        db: &TenantDb,
        actor: &Actor,
        include_archived: bool,
    ) -> ErpResult<Vec<IssueProject>> {
        Self::ensure_schema(db)?;
        db.with_reader(|conn| {
            let sql = if include_archived {
                "SELECT project_key, name, description, company, board_kind, lead_id, \
                        default_assignee_id, workflow_json, next_issue_number, archived, \
                        version, created_at, updated_at \
                 FROM issues_projects ORDER BY project_key ASC"
            } else {
                "SELECT project_key, name, description, company, board_kind, lead_id, \
                        default_assignee_id, workflow_json, next_issue_number, archived, \
                        version, created_at, updated_at \
                 FROM issues_projects WHERE archived = 0 ORDER BY project_key ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], read_project_row)?;
            let mut out = Vec::new();
            for item in rows {
                let project = item?;
                if actor.can_access_scope(&project.company, None) {
                    out.push(project);
                }
            }
            Ok(out)
        })
    }

    pub fn get_project(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
    ) -> ErpResult<IssueProject> {
        Self::ensure_schema(db)?;
        db.with_reader(|conn| {
            let project = load_project(conn, project_key)?;
            ensure_company_scope(actor, &project.company, "read_issue_project")?;
            Ok(project)
        })
    }

    pub fn create_project(
        db: &TenantDb,
        actor: &Actor,
        req: CreateProjectRequest,
    ) -> ErpResult<IssueProject> {
        let key = validate_project_key(&req.key)?;
        let name = validate_non_empty(&req.name, "project name", 120)?;
        ensure_company_scope(actor, &req.company, "create_issue_project")?;

        let workflow = match (req.workflow, req.workflow_preset) {
            (Some(wf), _) => wf,
            (None, Some(preset)) => preset_workflow(preset),
            (None, None) => preset_workflow(WorkflowPreset::Standard),
        };
        validate_workflow(&workflow)?;

        let now = Utc::now();
        let workflow_json = serde_json::to_string(&workflow)?;

        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM issues_projects WHERE project_key = ?1",
                    params![&key],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("issue_project:{key}"),
                    expected: 0,
                    actual: 1,
                });
            }

            tx.execute(
                "INSERT INTO issues_projects \
                 (project_key, name, description, company, board_kind, lead_id, \
                  default_assignee_id, workflow_json, next_issue_number, archived, \
                  version, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, 0, 1, ?9, ?9)",
                params![
                    &key,
                    &name,
                    req.description.trim(),
                    req.company.as_str(),
                    req.board_kind.as_str(),
                    clean_optional(req.lead_id.as_deref()),
                    clean_optional(req.default_assignee_id.as_deref()),
                    &workflow_json,
                    format_utc(now),
                ],
            )?;

            emit_issue_event(
                tx,
                &req.company,
                actor,
                "issue_project",
                &key,
                "issue_project.created",
                json!({
                    "project_key": key,
                    "name": name,
                    "board_kind": req.board_kind,
                }),
            )?;

            load_project(tx, &key)
        })
    }

    pub fn update_project(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        req: UpdateProjectRequest,
    ) -> ErpResult<IssueProject> {
        let now = Utc::now();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let mut project = load_project(tx, project_key)?;
            ensure_company_scope(actor, &project.company, "update_issue_project")?;
            if project.version != req.expected_version {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("issue_project:{}", project.key),
                    expected: req.expected_version,
                    actual: project.version,
                });
            }

            if let Some(name) = req.name {
                project.name = validate_non_empty(&name, "project name", 120)?;
            }
            if let Some(desc) = req.description {
                project.description = desc.trim().to_string();
            }
            if let Some(kind) = req.board_kind {
                project.board_kind = kind;
            }
            if let Some(lead) = req.lead_id {
                project.lead_id = clean_optional(lead.as_deref());
            }
            if let Some(assignee) = req.default_assignee_id {
                project.default_assignee_id = clean_optional(assignee.as_deref());
            }
            if let Some(wf) = req.workflow {
                validate_workflow(&wf)?;
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT status FROM issues_items WHERE project_key = ?1",
                )?;
                let existing_statuses = stmt
                    .query_map(params![&project.key], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                for st in existing_statuses {
                    if find_status(&wf, &st).is_none() {
                        return Err(ErpError::Validation(format!(
                            "cannot remove workflow status '{st}' while issues still use it"
                        )));
                    }
                }
                project.workflow = wf;
            }
            if let Some(archived) = req.archived {
                project.archived = archived;
            }

            let next_version = project.version + 1;
            let workflow_json = serde_json::to_string(&project.workflow)?;
            tx.execute(
                "UPDATE issues_projects \
                 SET name = ?1, description = ?2, board_kind = ?3, lead_id = ?4, \
                     default_assignee_id = ?5, workflow_json = ?6, archived = ?7, \
                     version = ?8, updated_at = ?9 \
                 WHERE project_key = ?10",
                params![
                    &project.name,
                    &project.description,
                    project.board_kind.as_str(),
                    &project.lead_id,
                    &project.default_assignee_id,
                    &workflow_json,
                    if project.archived { 1i64 } else { 0i64 },
                    next_version as i64,
                    format_utc(now),
                    &project.key,
                ],
            )?;

            emit_issue_event(
                tx,
                &project.company,
                actor,
                "issue_project",
                &project.key,
                "issue_project.updated",
                json!({ "project_key": project.key, "version": next_version }),
            )?;

            load_project(tx, &project.key)
        })
    }

    pub fn list_sprints(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
    ) -> ErpResult<Vec<Sprint>> {
        Self::ensure_schema(db)?;
        db.with_reader(|conn| {
            let project = load_project(conn, project_key)?;
            ensure_company_scope(actor, &project.company, "read_sprints")?;
            let mut stmt = conn.prepare(
                "SELECT id, project_key, name, goal, state, start_date, end_date, \
                        started_at, completed_at, created_at, updated_at \
                 FROM issues_sprints WHERE project_key = ?1 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map(params![&project.key], read_sprint_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }

    pub fn create_sprint(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        req: CreateSprintRequest,
    ) -> ErpResult<Sprint> {
        let name = validate_non_empty(&req.name, "sprint name", 120)?;
        if let (Some(start), Some(end)) = (req.start_date, req.end_date)
            && end < start
        {
            return Err(ErpError::Validation(
                "sprint end_date cannot precede start_date".into(),
            ));
        }

        let now = Utc::now();
        let id = Uuid::now_v7().to_string();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let project = load_project(tx, project_key)?;
            ensure_company_scope(actor, &project.company, "create_sprint")?;

            tx.execute(
                "INSERT INTO issues_sprints \
                 (id, project_key, name, goal, state, start_date, end_date, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, 'planned', ?5, ?6, ?7, ?7)",
                params![
                    &id,
                    &project.key,
                    &name,
                    req.goal.trim(),
                    req.start_date.map(format_date),
                    req.end_date.map(format_date),
                    format_utc(now),
                ],
            )?;

            emit_issue_event(
                tx,
                &project.company,
                actor,
                "sprint",
                &id,
                "sprint.created",
                json!({ "project_key": project.key, "sprint_id": id, "name": name }),
            )?;

            load_sprint(tx, &project.key, &id)
        })
    }

    pub fn start_sprint(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: &str,
    ) -> ErpResult<Sprint> {
        let now = Utc::now();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let project = load_project(tx, project_key)?;
            ensure_company_scope(actor, &project.company, "start_sprint")?;
            let sprint = load_sprint(tx, &project.key, sprint_id)?;

            if sprint.state != SprintState::Planned {
                return Err(ErpError::Validation(format!(
                    "only planned sprints can be started (sprint '{}' is '{}')",
                    sprint.id,
                    sprint.state.as_str()
                )));
            }

            let active_exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM issues_sprints WHERE project_key = ?1 AND state = 'active'",
                    params![&project.key],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(other_id) = active_exists {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("active_sprint:{}:{other_id}", project.key),
                    expected: 0,
                    actual: 1,
                });
            }

            let now_str = format_utc(now);
            tx.execute(
                "UPDATE issues_sprints SET state = 'active', started_at = ?1, updated_at = ?1 \
                 WHERE id = ?2",
                params![&now_str, &sprint.id],
            )?;

            emit_issue_event(
                tx,
                &project.company,
                actor,
                "sprint",
                &sprint.id,
                "sprint.started",
                json!({ "project_key": project.key, "sprint_id": sprint.id }),
            )?;

            load_sprint(tx, &project.key, &sprint.id)
        })
    }

    pub fn complete_sprint(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: &str,
        req: CompleteSprintRequest,
    ) -> ErpResult<SprintCompletionReport> {
        let now = Utc::now();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let project = load_project(tx, project_key)?;
            ensure_company_scope(actor, &project.company, "complete_sprint")?;
            let sprint = load_sprint(tx, &project.key, sprint_id)?;

            if sprint.state != SprintState::Active {
                return Err(ErpError::Validation(format!(
                    "only active sprints can be completed (sprint '{}' is '{}')",
                    sprint.id,
                    sprint.state.as_str()
                )));
            }

            let rollover_target = match clean_optional(req.rollover_sprint_id.as_deref()) {
                Some(target_id) => {
                    if target_id == sprint.id {
                        return Err(ErpError::Validation(
                            "cannot roll incomplete issues into the same sprint".into(),
                        ));
                    }
                    let target = load_sprint(tx, &project.key, &target_id)?;
                    if target.state != SprintState::Planned {
                        return Err(ErpError::Validation(format!(
                            "rollover target sprint '{}' must be in planned state",
                            target.id
                        )));
                    }
                    Some(target.id)
                }
                None => None,
            };

            let mut stmt = tx.prepare(
                "SELECT issue_key, status_category, story_points \
                 FROM issues_items WHERE sprint_id = ?1 ORDER BY rank ASC",
            )?;
            let rows = stmt
                .query_map(params![&sprint.id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);

            let mut completed_issues = 0u64;
            let mut completed_points = 0u64;
            let mut rolled_over_issues = 0u64;
            let mut rolled_over_points = 0u64;
            let mut rolled_over_keys = Vec::new();
            let now_str = format_utc(now);

            for (issue_key, category, points) in rows {
                let pts = points.unwrap_or(0).max(0) as u64;
                if category == StatusCategory::Done.as_str() {
                    completed_issues += 1;
                    completed_points += pts;
                } else {
                    rolled_over_issues += 1;
                    rolled_over_points += pts;
                    rolled_over_keys.push(issue_key.clone());

                    tx.execute(
                        "UPDATE issues_items SET sprint_id = ?1, version = version + 1, updated_at = ?2 \
                         WHERE issue_key = ?3",
                        params![&rollover_target, &now_str, &issue_key],
                    )?;
                    record_activity(
                        tx,
                        &issue_key,
                        actor,
                        "sprint_rollover",
                        Some("sprint_id"),
                        Some(sprint.id.clone()),
                        rollover_target.clone(),
                        now,
                    )?;
                }
            }

            tx.execute(
                "UPDATE issues_sprints \
                 SET state = 'completed', completed_at = ?1, updated_at = ?1, \
                     completed_issues = ?2, completed_points = ?3, \
                     rolled_over_issues = ?4, rolled_over_points = ?5 \
                 WHERE id = ?6",
                params![
                    &now_str,
                    completed_issues as i64,
                    completed_points as i64,
                    rolled_over_issues as i64,
                    rolled_over_points as i64,
                    &sprint.id,
                ],
            )?;

            emit_issue_event(
                tx,
                &project.company,
                actor,
                "sprint",
                &sprint.id,
                "sprint.completed",
                json!({
                    "project_key": project.key,
                    "sprint_id": sprint.id,
                    "completed_issues": completed_issues,
                    "completed_points": completed_points,
                    "rolled_over_issues": rolled_over_issues,
                    "rollover_sprint_id": rollover_target,
                }),
            )?;

            let updated_sprint = load_sprint(tx, &project.key, &sprint.id)?;
            Ok(SprintCompletionReport {
                sprint: updated_sprint,
                completed_issues,
                completed_points,
                rolled_over_issues,
                rolled_over_points,
                rolled_over_keys,
                rollover_sprint_id: rollover_target,
            })
        })
    }
}
