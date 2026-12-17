use bomcad_erp_core::{Actor, ErpError, ErpResult};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction, params, params_from_iter};
use serde_json::json;
use uuid::Uuid;

use crate::engine::{
    IssueEngine, clean_optional, ensure_company_scope, normalize_tags,
    validate_non_empty, validate_optional_points,
};
use crate::model::{
    CreateIssueRequest, Issue, IssueDetail, IssueFilter, IssuePage, IssueType, SprintState,
    StatusCategory, TransitionIssueRequest, UpdateIssueRequest, WorkflowPreset,
};
use crate::query::compile_filter;
use crate::relations::insert_link_in_tx;
use crate::schema::{ensure_issues_schema, has_issues_schema};
use crate::store::{
    ISSUE_SELECT_COLUMNS, build_search_text, emit_issue_event, format_date, format_utc,
    insert_comment_in_tx, load_activity, load_attachments_meta, load_comments, load_issue,
    load_links_for_issue, load_project, load_sprint, read_issue_row, record_activity,
};
use crate::workflow::{
    allowed_transitions, initial_status, validate_transition,
};

impl IssueEngine {
    pub fn list_issues(
        db: &TenantDb,
        actor: &Actor,
        filter: &IssueFilter,
    ) -> ErpResult<IssuePage> {
        let allowed_companies: Vec<String> = actor
            .allowed_companies
            .iter()
            .map(|c| c.as_str().to_string())
            .collect();
        let compiled = compile_filter(filter, &allowed_companies)?;

        db.with_reader(|conn| {
            if !has_issues_schema(conn)? {
                return Ok(IssuePage {
                    items: Vec::new(),
                    match_sources: Default::default(),
                    total: 0,
                    limit: compiled.limit,
                    offset: compiled.offset,
                });
            }
            let count_sql = format!("SELECT COUNT(*) FROM issues_items i {}", compiled.where_sql);
            let total: i64 = conn.query_row(
                &count_sql,
                params_from_iter(compiled.params.iter()),
                |r| r.get(0),
            )?;

            let list_sql = format!(
                "SELECT {ISSUE_SELECT_COLUMNS}, {} AS match_source \
                 FROM issues_items i {} ORDER BY {} LIMIT ? OFFSET ?",
                compiled.match_sql, compiled.where_sql, compiled.order_by_sql
            );
            let mut full_params = compiled.params.clone();
            full_params.push(rusqlite::types::Value::Integer(compiled.limit as i64));
            full_params.push(rusqlite::types::Value::Integer(compiled.offset as i64));

            let mut stmt = conn.prepare(&list_sql)?;
            let mut rows = stmt.query(params_from_iter(full_params.iter()))?;
            let mut items = Vec::new();
            let mut match_sources = std::collections::BTreeMap::new();
            while let Some(row) = rows.next()? {
                let item = read_issue_row(row)?;
                if let Some(source) = row.get::<_, Option<String>>("match_source")?
                    && source != "ticket"
                {
                    match_sources.insert(item.key.clone(), source);
                }
                items.push(item);
            }

            Ok(IssuePage {
                items,
                match_sources,
                total: total.max(0) as u64,
                limit: compiled.limit,
                offset: compiled.offset,
            })
        })
    }

    pub fn get_issue(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
    ) -> ErpResult<IssueDetail> {
        db.with_reader(|conn| {
            let issue = load_issue(conn, issue_key)?;
            ensure_company_scope(actor, &issue.company, "read_issue")?;
            let project = load_project(conn, &issue.project_key)?;

            let comments = load_comments(conn, &issue.key)?;
            let links = load_links_for_issue(conn, &issue.key, actor)?;
            let attachments = load_attachments_meta(conn, &issue.key)?;
            let activity = load_activity(conn, &issue.key)?;

            let child_sql = format!(
                "SELECT {ISSUE_SELECT_COLUMNS} FROM issues_items i \
                 WHERE i.parent_key = ?1 ORDER BY i.rank ASC, i.created_at ASC"
            );
            let mut child_stmt = conn.prepare(&child_sql)?;
            let children = child_stmt
                .query_map(params![&issue.key], read_issue_row)?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|child| actor.can_access_scope(&child.company, None))
                .collect();

            let transitions = allowed_transitions(&project, &issue, actor);

            Ok(IssueDetail {
                issue,
                comments,
                links,
                attachments,
                children,
                activity,
                allowed_transitions: transitions,
            })
        })
    }

    pub fn create_issue(
        db: &TenantDb,
        actor: &Actor,
        mut req: CreateIssueRequest,
    ) -> ErpResult<IssueDetail> {
        let title = validate_non_empty(&req.title, "issue title", 240)?;
        validate_optional_points(req.story_points)?;
        let labels = normalize_tags(&req.labels, "label")?;
        let components = normalize_tags(&req.components, "component")?;
        let now = Utc::now();

        let created_key = db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let project = load_project(tx, &req.project_key)?;
            ensure_company_scope(actor, &project.company, "create_issue")?;
            if project.archived {
                return Err(ErpError::Validation(format!(
                    "project '{}' is archived and does not accept new issues",
                    project.key
                )));
            }

            crate::review::check_submission(tx, &project, &mut req)?;
            crate::purchase::check_submission(&project, &req)?;
            crate::support::check_fields(&req.custom_fields, None)?;
            let assembly = crate::review::assembly_link(&req);
            let initial = initial_status(&project.workflow)?;
            let parent_key = clean_optional(req.parent_key.as_deref())
                .map(|s| s.to_ascii_uppercase());
            let parent = validate_parent_assignment(tx, actor, None, req.issue_type, parent_key.as_deref())?;
            let sprint_id = if let Some(selection) = req.sprint_id {
                let selected = clean_optional(selection.as_deref());
                if let Some(id) = &selected {
                    validate_sprint_assignment(tx, &project.key, id)?;
                }
                selected
            } else if req.issue_type == IssueType::Subtask {
                parent.filter(|p| p.project_key == project.key)
                    .and_then(|p| p.sprint_id)
                    .map(|id| load_sprint(tx, &project.key, &id))
                    .transpose()?
                    .filter(|s| s.state != SprintState::Completed)
                    .map(|s| s.id)
            } else {
                None
            };

            let number = project.next_issue_number;
            let issue_key = format!("{}-{number}", project.key);
            let id = Uuid::now_v7().to_string();

            tx.execute(
                "UPDATE issues_projects SET next_issue_number = ?1, updated_at = ?2 \
                 WHERE project_key = ?3",
                params![(number + 1) as i64, format_utc(now), &project.key],
            )?;

            let max_rank: i64 = tx.query_row(
                "SELECT COALESCE(MAX(rank), 0) FROM issues_items WHERE project_key = ?1",
                params![&project.key],
                |r| r.get(0),
            )?;
            let rank = max_rank + 1000;

            let assignee = clean_optional(req.assignee_id.as_deref())
                .or_else(|| project.default_assignee_id.clone());
            let description = req.description.trim().to_string();
            let search_text =
                build_search_text(&issue_key, &title, &description, &labels, &components, &req.custom_fields);

            tx.execute(
                "INSERT INTO issues_items \
                 (id, issue_key, project_key, company, issue_type, title, description, \
                  status, status_category, priority, priority_weight, resolution, assignee_id, \
                  reporter_id, parent_key, sprint_id, story_points, estimate_minutes, \
                  logged_minutes, rank, labels_json, components_json, due_date, \
                  custom_fields_json, search_text, version, created_at, updated_at, resolved_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13, ?14, ?15, \
                         ?16, ?17, 0, ?18, ?19, ?20, ?21, ?22, ?23, 1, ?24, ?24, NULL)",
                params![
                    &id,
                    &issue_key,
                    &project.key,
                    project.company.as_str(),
                    req.issue_type.as_str(),
                    &title,
                    &description,
                    &initial.key,
                    initial.category.as_str(),
                    req.priority.as_str(),
                    req.priority.weight(),
                    &assignee,
                    &actor.id,
                    &parent_key,
                    &sprint_id,
                    req.story_points.map(i64::from),
                    req.estimate_minutes.map(i64::from),
                    rank,
                    serde_json::to_string(&labels)?,
                    serde_json::to_string(&components)?,
                    req.due_date.map(format_date),
                    serde_json::to_string(&req.custom_fields)?,
                    &search_text,
                    format_utc(now),
                ],
            )?;

            record_activity(
                tx,
                &issue_key,
                actor,
                "created",
                None,
                None,
                Some(title.clone()),
                now,
            )?;

            for target in req.initial_links.iter().chain(assembly.iter()) {
                insert_link_in_tx(tx, &issue_key, target, actor, now)?;
            }

            emit_issue_event(
                tx,
                &project.company,
                actor,
                "issue",
                &issue_key,
                "issue.created",
                json!({
                    "issue_key": issue_key,
                    "project_key": project.key,
                    "issue_type": req.issue_type,
                    "priority": req.priority,
                    "status": initial.key,
                }),
            )?;

            Ok(issue_key)
        })?;

        Self::get_issue(db, actor, &created_key)
    }

    pub fn update_issue(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        req: UpdateIssueRequest,
    ) -> ErpResult<IssueDetail> {
        let now = Utc::now();
        let updated_key = db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let mut issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "update_issue")?;
            if issue.version != req.expected_version {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("issue:{}", issue.key),
                    expected: req.expected_version,
                    actual: issue.version,
                });
            }

            crate::review::check_edit(&issue, &req)?;
            crate::purchase::check_edit(&issue, &req)?;
            if let Some(fields) = &req.custom_fields {
                crate::support::check_fields(fields, Some(&issue))?;
            }
            let mut changed = false;
            let mut issue_type_changed = false;

            if let Some(title) = req.title {
                let clean = validate_non_empty(&title, "issue title", 240)?;
                if clean != issue.title {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "title",
                        Some(issue.title.clone()),
                        Some(clean.clone()),
                        now,
                        &mut changed,
                    )?;
                    issue.title = clean;
                }
            }
            if let Some(desc) = req.description {
                let clean = desc.trim().to_string();
                if clean != issue.description {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "description",
                        Some(issue.description.clone()),
                        Some(clean.clone()),
                        now,
                        &mut changed,
                    )?;
                    issue.description = clean;
                }
            }
            if let Some(kind) = req.issue_type
                && kind != issue.issue_type
            {
                record_field_change(
                    tx,
                    &issue.key,
                    actor,
                    "issue_type",
                    Some(issue.issue_type.as_str().to_string()),
                    Some(kind.as_str().to_string()),
                    now,
                    &mut changed,
                )?;
                issue.issue_type = kind;
                issue_type_changed = true;
            }
            if let Some(priority) = req.priority
                && priority != issue.priority
            {
                record_field_change(
                    tx,
                    &issue.key,
                    actor,
                    "priority",
                    Some(issue.priority.as_str().to_string()),
                    Some(priority.as_str().to_string()),
                    now,
                    &mut changed,
                )?;
                issue.priority = priority;
            }
            if let Some(assignee) = req.assignee_id {
                let clean = clean_optional(assignee.as_deref());
                if clean != issue.assignee_id {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "assignee_id",
                        issue.assignee_id.clone(),
                        clean.clone(),
                        now,
                        &mut changed,
                    )?;
                    issue.assignee_id = clean;
                }
            }
            if let Some(parent_opt) = req.parent_key {
                let clean = clean_optional(parent_opt.as_deref()).map(|s| s.to_ascii_uppercase());
                if clean != issue.parent_key || issue_type_changed {
                    validate_parent_assignment(
                        tx,
                        actor,
                        Some(&issue.key),
                        issue.issue_type,
                        clean.as_deref(),
                    )?;
                }
                if clean != issue.parent_key {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "parent_key",
                        issue.parent_key.clone(),
                        clean.clone(),
                        now,
                        &mut changed,
                    )?;
                    issue.parent_key = clean;
                }
            } else if issue_type_changed {
                validate_parent_assignment(
                    tx,
                    actor,
                    Some(&issue.key),
                    issue.issue_type,
                    issue.parent_key.as_deref(),
                )?;
            }
            if let Some(sprint_opt) = req.sprint_id {
                let clean = clean_optional(sprint_opt.as_deref());
                if clean != issue.sprint_id {
                    if let Some(ref sid) = clean {
                        validate_sprint_assignment(tx, &issue.project_key, sid)?;
                    }
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "sprint_id",
                        issue.sprint_id.clone(),
                        clean.clone(),
                        now,
                        &mut changed,
                    )?;
                    issue.sprint_id = clean;
                }
            }
            if let Some(pts) = req.story_points {
                validate_optional_points(pts)?;
                if pts != issue.story_points {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "story_points",
                        issue.story_points.map(|v| v.to_string()),
                        pts.map(|v| v.to_string()),
                        now,
                        &mut changed,
                    )?;
                    issue.story_points = pts;
                }
            }
            if let Some(est) = req.estimate_minutes
                && est != issue.estimate_minutes
            {
                record_field_change(
                    tx,
                    &issue.key,
                    actor,
                    "estimate_minutes",
                    issue.estimate_minutes.map(|v| v.to_string()),
                    est.map(|v| v.to_string()),
                    now,
                    &mut changed,
                )?;
                issue.estimate_minutes = est;
            }
            if let Some(logged_delta) = req.add_logged_minutes
                && logged_delta > 0
            {
                let next_logged = issue.logged_minutes.saturating_add(logged_delta);
                changed = true;
                record_activity(
                    tx,
                    &issue.key,
                    actor,
                    "worklog",
                    Some("logged_minutes"),
                    Some(issue.logged_minutes.to_string()),
                    Some(next_logged.to_string()),
                    now,
                )?;
                issue.logged_minutes = next_logged;
            }
            if let Some(rank) = req.rank
                && rank != issue.rank
            {
                record_field_change(
                    tx,
                    &issue.key,
                    actor,
                    "rank",
                    Some(issue.rank.to_string()),
                    Some(rank.to_string()),
                    now,
                    &mut changed,
                )?;
                issue.rank = rank;
            }
            if let Some(labels) = req.labels {
                let clean = normalize_tags(&labels, "label")?;
                if clean != issue.labels {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "labels",
                        Some(issue.labels.join(",")),
                        Some(clean.join(",")),
                        now,
                        &mut changed,
                    )?;
                    issue.labels = clean;
                }
            }
            if let Some(components) = req.components {
                let clean = normalize_tags(&components, "component")?;
                if clean != issue.components {
                    record_field_change(
                        tx,
                        &issue.key,
                        actor,
                        "components",
                        Some(issue.components.join(",")),
                        Some(clean.join(",")),
                        now,
                        &mut changed,
                    )?;
                    issue.components = clean;
                }
            }
            if let Some(due) = req.due_date
                && due != issue.due_date
            {
                record_field_change(
                    tx,
                    &issue.key,
                    actor,
                    "due_date",
                    issue.due_date.map(format_date),
                    due.map(format_date),
                    now,
                    &mut changed,
                )?;
                issue.due_date = due;
            }
            if let Some(fields) = req.custom_fields
                && fields != issue.custom_fields
            {
                let old_json = serde_json::to_string(&issue.custom_fields)?;
                let new_json = serde_json::to_string(&fields)?;
                record_field_change(
                    tx,
                    &issue.key,
                    actor,
                    "custom_fields",
                    Some(old_json),
                    Some(new_json),
                    now,
                    &mut changed,
                )?;
                issue.custom_fields = fields;
            }

            if !changed {
                return Ok(issue.key);
            }

            let next_version = issue.version + 1;
            let search_text = build_search_text(
                &issue.key,
                &issue.title,
                &issue.description,
                &issue.labels,
                &issue.components,
                &issue.custom_fields,
            );
            tx.execute(
                "UPDATE issues_items \
                 SET issue_type = ?1, title = ?2, description = ?3, priority = ?4, \
                     priority_weight = ?5, assignee_id = ?6, parent_key = ?7, sprint_id = ?8, \
                     story_points = ?9, estimate_minutes = ?10, logged_minutes = ?11, \
                     rank = ?12, labels_json = ?13, components_json = ?14, due_date = ?15, \
                     custom_fields_json = ?16, search_text = ?17, version = ?18, updated_at = ?19 \
                 WHERE issue_key = ?20",
                params![
                    issue.issue_type.as_str(),
                    &issue.title,
                    &issue.description,
                    issue.priority.as_str(),
                    issue.priority.weight(),
                    &issue.assignee_id,
                    &issue.parent_key,
                    &issue.sprint_id,
                    issue.story_points.map(i64::from),
                    issue.estimate_minutes.map(i64::from),
                    i64::from(issue.logged_minutes),
                    issue.rank,
                    serde_json::to_string(&issue.labels)?,
                    serde_json::to_string(&issue.components)?,
                    issue.due_date.map(format_date),
                    serde_json::to_string(&issue.custom_fields)?,
                    &search_text,
                    next_version as i64,
                    format_utc(now),
                    &issue.key,
                ],
            )?;

            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.updated",
                json!({ "issue_key": issue.key, "version": next_version }),
            )?;

            Ok(issue.key)
        })?;

        Self::get_issue(db, actor, &updated_key)
    }

    pub fn transition_issue(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        req: TransitionIssueRequest,
    ) -> ErpResult<IssueDetail> {
        let transitioned_key = db.with_writer_tx(|tx| {
            let now = Utc::now();
            ensure_issues_schema(tx)?;
            let mut issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "transition_issue")?;
            if issue.version != req.expected_version {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("issue:{}", issue.key),
                    expected: req.expected_version,
                    actual: issue.version,
                });
            }

            let project = load_project(tx, &issue.project_key)?;
            let validated = validate_transition(&project, &issue, actor, &req)?;
            crate::review::record_review(&mut issue, actor, &req, now)?;
            crate::purchase::record(tx, &mut issue, actor, &req, now)?;
            let verified = crate::release::record_check(tx, &project, &mut issue, actor, &req, now)?;

            let support = project.workflow.follows(WorkflowPreset::Support);
            let comment = clean_optional(req.comment.as_deref()).map(|body| {
                let internal = validated.transition.comment_internal_only
                    || support || verified || issue.custom_fields.contains_key("purchase");
                insert_comment_in_tx(tx, &issue.key, actor, &body, internal, now)
            }).transpose()?;
            if support {
                crate::support::stage(&mut issue, actor, now, &req.action, comment.as_ref().map(|c| c.id.as_str()))?;
            }
            let next_version = issue.version + 1;
            let resolved_at = if validated.target_status.category == StatusCategory::Done {
                Some(format_utc(now))
            } else {
                None
            };
            let resolution_str = validated.effective_resolution.map(|r| r.as_str());

            tx.execute(
                "UPDATE issues_items \
                 SET status = ?1, status_category = ?2, resolution = ?3, \
                     resolved_at = ?4, version = ?5, updated_at = ?6, custom_fields_json = ?8 \
                 WHERE issue_key = ?7",
                params![
                    &validated.target_status.key,
                    validated.target_status.category.as_str(),
                    resolution_str,
                    &resolved_at,
                    next_version as i64,
                    format_utc(now),
                    &issue.key,
                    serde_json::to_string(&issue.custom_fields)?,
                ],
            )?;

            record_activity(
                tx,
                &issue.key,
                actor,
                "transitioned",
                Some(&validated.transition.name),
                Some(issue.status.clone()),
                Some(validated.target_status.key.clone()),
                now,
            )?;

            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.transitioned",
                json!({
                    "issue_key": issue.key,
                    "from_status": issue.status,
                    "to_status": validated.target_status.key,
                    "transition": validated.transition.name,
                    "resolution": resolution_str,
                    "version": next_version,
                }),
            )?;

            Ok(issue.key)
        })?;

        Self::get_issue(db, actor, &transitioned_key)
    }
}

#[allow(clippy::too_many_arguments)]
fn record_field_change(
    tx: &Transaction<'_>,
    issue_key: &str,
    actor: &Actor,
    field: &str,
    old_value: Option<String>,
    new_value: Option<String>,
    now: DateTime<Utc>,
    changed: &mut bool,
) -> ErpResult<()> {
    *changed = true;
    record_activity(
        tx,
        issue_key,
        actor,
        "updated",
        Some(field),
        old_value,
        new_value,
        now,
    )
}

fn validate_sprint_assignment(conn: &Connection, project_key: &str, sprint_id: &str) -> ErpResult<()> {
    let sprint = load_sprint(conn, project_key, sprint_id)?;
    if sprint.state == SprintState::Completed {
        return Err(ErpError::Validation(format!(
            "cannot assign an issue to completed sprint '{}'",
            sprint.id
        )));
    }
    Ok(())
}

fn validate_parent_assignment(
    conn: &Connection,
    actor: &Actor,
    self_key: Option<&str>,
    issue_type: IssueType,
    parent_key: Option<&str>,
) -> ErpResult<Option<Issue>> {
    let Some(parent_key) = parent_key else {
        if issue_type == IssueType::Subtask {
            return Err(ErpError::Validation(
                "subtask issues require a parent_key".into(),
            ));
        }
        return Ok(None);
    };

    if self_key == Some(parent_key) {
        return Err(ErpError::Validation(
            "an issue cannot be its own parent".into(),
        ));
    }

    let parent = load_issue(conn, parent_key)?;
    ensure_company_scope(actor, &parent.company, "update_issue")?;
    if parent.issue_type == IssueType::Subtask {
        return Err(ErpError::Validation(
            "a subtask cannot have child issues".into(),
        ));
    }
    if issue_type == IssueType::Epic {
        return Err(ErpError::Validation(
            "an epic cannot have a parent issue".into(),
        ));
    }

    if let Some(me) = self_key {
        let mut cursor = parent.parent_key.clone();
        let mut hops = 0usize;
        while let Some(ancestor_key) = cursor {
            if ancestor_key == me {
                return Err(ErpError::Validation(format!(
                    "parent assignment '{parent_key}' creates a cycle through '{me}'"
                )));
            }
            hops += 1;
            if hops > 64 {
                return Err(ErpError::Validation(
                    "issue hierarchy exceeds maximum depth".into(),
                ));
            }
            let ancestor = load_issue(conn, &ancestor_key)?;
            ensure_company_scope(actor, &ancestor.company, "update_issue")?;
            cursor = ancestor.parent_key;
        }
    }
    Ok(Some(parent))
}
