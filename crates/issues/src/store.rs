use std::collections::BTreeMap;

use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, EventEnvelope};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::model::{
    BoardKind, Issue, IssueActivity, IssueAttachment, IssueAttachmentMeta, IssueComment, IssueLink,
    IssueProject, IssueRelation, IssueType, LinkTarget, LinkedEntityKind, Priority, Resolution,
    Sprint, SprintState, StatusCategory, Workflow,
};
use crate::schema::has_issues_schema;

pub(crate) fn format_utc(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

pub(crate) fn parse_utc(s: &str) -> ErpResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| ErpError::Storage(format!("invalid timestamp '{s}': {e}")))
}

pub(crate) fn format_date(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub(crate) fn parse_date(s: &str) -> ErpResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| ErpError::Storage(format!("invalid date '{s}': {e}")))
}

pub(crate) fn build_search_text(
    key: &str,
    title: &str,
    description: &str,
    labels: &[String],
    components: &[String],
    fields: &BTreeMap<String, JsonValue>,
) -> String {
    let mut parts = vec![
        key.to_ascii_lowercase(),
        title.to_ascii_lowercase(),
        description.to_ascii_lowercase(),
    ];
    parts.extend(labels.iter().map(|s| s.to_ascii_lowercase()));
    parts.extend(components.iter().map(|s| s.to_ascii_lowercase()));
    if let Some(offer) = fields.get("purchase") {
        let prior = fields.get("purchase_log").and_then(JsonValue::as_array)
            .into_iter().flatten().filter(|event| event["action"] == "Submit request")
            .map(|event| &event["offer"]);
        for version in std::iter::once(offer).chain(prior) {
            for field in ["supplier", "quote", "account", "terms"] {
                if let Some(value) = version[field].as_str() {
                    parts.push(value.to_ascii_lowercase());
                }
            }
        }
    }
    parts.join(" ")
}

pub(crate) const PROJECT_SELECT_COLUMNS: &str = "project_key, name, description, company, \
    board_kind, lead_id, default_assignee_id, workflow_json, next_issue_number, archived, \
    version, created_at, updated_at";

pub(crate) fn read_project_row(row: &Row<'_>) -> rusqlite::Result<IssueProject> {
    let key: String = row.get(0)?;
    let name: String = row.get(1)?;
    let description: String = row.get(2)?;
    let company: String = row.get(3)?;
    let board_kind_raw: String = row.get(4)?;
    let lead_id: Option<String> = row.get(5)?;
    let default_assignee_id: Option<String> = row.get(6)?;
    let workflow_json: String = row.get(7)?;
    let next_issue_number: i64 = row.get(8)?;
    let archived: i64 = row.get(9)?;
    let version: i64 = row.get(10)?;
    let created_raw: String = row.get(11)?;
    let updated_raw: String = row.get(12)?;

    let board_kind = BoardKind::from_db(&board_kind_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            format!("invalid board_kind '{board_kind_raw}'").into(),
        )
    })?;
    let mut workflow: Workflow = serde_json::from_str(&workflow_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    workflow.apply_software_review_note();
    let created_at = parse_utc(&created_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let updated_at = parse_utc(&updated_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(IssueProject {
        key,
        name,
        description,
        company: CompanyCode::new(company),
        board_kind,
        lead_id,
        default_assignee_id,
        workflow,
        next_issue_number: next_issue_number.max(1) as u64,
        archived: archived != 0,
        version: version.max(1) as u64,
        created_at,
        updated_at,
    })
}

pub(crate) fn load_project(conn: &Connection, project_key: &str) -> ErpResult<IssueProject> {
    let normalized = project_key.trim().to_ascii_uppercase();
    if !has_issues_schema(conn)? {
        return Err(ErpError::NotFound(format!(
            "issue project '{normalized}' not found"
        )));
    }
    let sql = format!("SELECT {PROJECT_SELECT_COLUMNS} FROM issues_projects WHERE project_key = ?1");
    conn.query_row(&sql, params![normalized], read_project_row)
        .optional()?
        .ok_or_else(|| ErpError::NotFound(format!("issue project '{normalized}' not found")))
}

pub(crate) const SPRINT_SELECT_COLUMNS: &str = "id, project_key, name, goal, state, start_date, \
    end_date, started_at, completed_at, created_at, updated_at";

pub(crate) fn read_sprint_row(row: &Row<'_>) -> rusqlite::Result<Sprint> {
    let id: String = row.get(0)?;
    let project_key: String = row.get(1)?;
    let name: String = row.get(2)?;
    let goal: String = row.get(3)?;
    let state_raw: String = row.get(4)?;
    let start_raw: Option<String> = row.get(5)?;
    let end_raw: Option<String> = row.get(6)?;
    let started_raw: Option<String> = row.get(7)?;
    let completed_raw: Option<String> = row.get(8)?;
    let created_raw: String = row.get(9)?;
    let updated_raw: String = row.get(10)?;

    let state = SprintState::from_db(&state_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            format!("invalid sprint state '{state_raw}'").into(),
        )
    })?;
    let start_date = start_raw
        .as_deref()
        .map(parse_date)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let end_date = end_raw
        .as_deref()
        .map(parse_date)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let started_at = started_raw
        .as_deref()
        .map(parse_utc)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let completed_at = completed_raw
        .as_deref()
        .map(parse_utc)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let created_at = parse_utc(&created_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let updated_at = parse_utc(&updated_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(Sprint {
        id,
        project_key,
        name,
        goal,
        state,
        start_date,
        end_date,
        started_at,
        completed_at,
        created_at,
        updated_at,
    })
}

pub(crate) fn load_sprint(conn: &Connection, project_key: &str, sprint_id: &str) -> ErpResult<Sprint> {
    let project = project_key.trim().to_ascii_uppercase();
    let sql = format!(
        "SELECT {SPRINT_SELECT_COLUMNS} FROM issues_sprints WHERE project_key = ?1 AND id = ?2"
    );
    conn.query_row(&sql, params![project, sprint_id], read_sprint_row)
        .optional()?
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "sprint '{sprint_id}' not found in project '{project}'"
            ))
        })
}

// Both link directions use the same dependency check, including links outside the current sprint.
macro_rules! blockers {
    () => {
        "SELECT b.issue_key, b.company FROM issues_items b
         WHERE b.status_category != 'done' AND b.issue_key IN (
           SELECT l.target_key FROM issues_links l WHERE l.issue_key = i.issue_key AND l.relation = 'is_blocked_by'
           UNION ALL
           SELECT l.issue_key FROM issues_links l WHERE l.target_key = i.issue_key AND l.relation = 'blocks'
         ) ORDER BY b.issue_key"
    };
}

pub(crate) const OPEN_BLOCKERS: &str = blockers!();
pub(crate) const ISSUE_SELECT_COLUMNS: &str = concat!("i.id, i.issue_key, i.project_key, i.company, \
    i.issue_type, i.title, i.description, i.status, i.status_category, i.priority, i.resolution, \
    i.assignee_id, i.reporter_id, i.parent_key, i.sprint_id, i.story_points, i.estimate_minutes, \
    i.logged_minutes, i.rank, i.labels_json, i.components_json, i.due_date, i.custom_fields_json, \
    i.version, i.created_at, i.updated_at, i.resolved_at,
    (SELECT json_group_array(CASE WHEN blocker.company = i.company THEN blocker.issue_key ELSE 'another company’s ticket' END)
        FROM (", blockers!(), ") blocker)");

pub(crate) fn read_issue_row(row: &Row<'_>) -> rusqlite::Result<Issue> {
    let issue_type_raw: String = row.get(4)?;
    let status_cat_raw: String = row.get(8)?;
    let priority_raw: String = row.get(9)?;
    let resolution_raw: Option<String> = row.get(10)?;
    let labels_raw: String = row.get(19)?;
    let components_raw: String = row.get(20)?;
    let due_raw: Option<String> = row.get(21)?;
    let custom_raw: String = row.get(22)?;
    let version: i64 = row.get(23)?;
    let created_raw: String = row.get(24)?;
    let updated_raw: String = row.get(25)?;
    let resolved_raw: Option<String> = row.get(26)?;

    let issue_type = IssueType::from_db(&issue_type_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            format!("invalid issue_type '{issue_type_raw}'").into(),
        )
    })?;
    let status_category = StatusCategory::from_db(&status_cat_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            8,
            rusqlite::types::Type::Text,
            format!("invalid status_category '{status_cat_raw}'").into(),
        )
    })?;
    let priority = Priority::from_db(&priority_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            9,
            rusqlite::types::Type::Text,
            format!("invalid priority '{priority_raw}'").into(),
        )
    })?;
    let resolution = match resolution_raw {
        Some(r) => Some(Resolution::from_db(&r).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                10,
                rusqlite::types::Type::Text,
                format!("invalid resolution '{r}'").into(),
            )
        })?),
        None => None,
    };
    let labels: Vec<String> = serde_json::from_str(&labels_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(19, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let components: Vec<String> = serde_json::from_str(&components_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(20, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let due_date = due_raw.as_deref().map(parse_date).transpose().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(21, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let custom_fields: BTreeMap<String, JsonValue> =
        serde_json::from_str(&custom_raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(22, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let created_at = parse_utc(&created_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(24, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let updated_at = parse_utc(&updated_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(25, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let resolved_at = resolved_raw
        .as_deref()
        .map(parse_utc)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(26, rusqlite::types::Type::Text, Box::new(e))
        })?;

    Ok(Issue {
        id: row.get(0)?,
        key: row.get(1)?,
        project_key: row.get(2)?,
        company: CompanyCode::new(row.get::<_, String>(3)?),
        issue_type,
        title: row.get(5)?,
        description: row.get(6)?,
        status: row.get(7)?,
        blocked_by: serde_json::from_str(&row.get::<_, String>(27)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(27, rusqlite::types::Type::Text, Box::new(e))
        })?,
        status_category,
        priority,
        resolution,
        assignee_id: row.get(11)?,
        reporter_id: row.get(12)?,
        parent_key: row.get(13)?,
        sprint_id: row.get(14)?,
        story_points: row.get::<_, Option<i64>>(15)?.map(|v| v.max(0) as u32),
        estimate_minutes: row.get::<_, Option<i64>>(16)?.map(|v| v.max(0) as u32),
        logged_minutes: row.get::<_, i64>(17)?.max(0) as u32,
        rank: row.get(18)?,
        labels,
        components,
        due_date,
        custom_fields,
        version: version.max(1) as u64,
        created_at,
        updated_at,
        resolved_at,
    })
}

pub(crate) fn load_issue(conn: &Connection, issue_key: &str) -> ErpResult<Issue> {
    let key = issue_key.trim().to_ascii_uppercase();
    if !has_issues_schema(conn)? {
        return Err(ErpError::NotFound(format!("issue '{key}' not found")));
    }
    let sql = format!("SELECT {ISSUE_SELECT_COLUMNS} FROM issues_items i WHERE i.issue_key = ?1");
    conn.query_row(&sql, params![key], read_issue_row)
        .optional()?
        .ok_or_else(|| ErpError::NotFound(format!("issue '{key}' not found")))
}

pub(crate) fn load_comments(conn: &Connection, issue_key: &str) -> ErpResult<Vec<IssueComment>> {
    let mut stmt = conn.prepare(
        "SELECT id, issue_key, author_id, author_name, body, internal_only, created_at, updated_at \
         FROM issues_comments WHERE issue_key = ?1 ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map(params![issue_key], |r| {
        let created_raw: String = r.get(6)?;
        let updated_raw: String = r.get(7)?;
        let created_at = parse_utc(&created_raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?;
        let updated_at = parse_utc(&updated_raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
        })?;
        Ok(IssueComment {
            id: r.get(0)?,
            issue_key: r.get(1)?,
            author_id: r.get(2)?,
            author_name: r.get(3)?,
            body: r.get(4)?,
            internal_only: r.get::<_, i64>(5)? != 0,
            created_at,
            updated_at,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn insert_comment_in_tx(
    tx: &Transaction<'_>,
    issue_key: &str,
    actor: &Actor,
    body: &str,
    internal_only: bool,
    now: DateTime<Utc>,
) -> ErpResult<IssueComment> {
    let id = Uuid::now_v7().to_string();
    let now_str = format_utc(now);
    tx.execute(
        "INSERT INTO issues_comments \
         (id, issue_key, author_id, author_name, body, internal_only, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![
            &id,
            issue_key,
            &actor.id,
            &actor.display_name,
            body,
            if internal_only { 1i64 } else { 0i64 },
            &now_str,
        ],
    )?;
    Ok(IssueComment {
        id,
        issue_key: issue_key.to_string(),
        author_id: actor.id.clone(),
        author_name: actor.display_name.clone(),
        body: body.to_string(),
        internal_only,
        created_at: now,
        updated_at: now,
    })
}

pub(crate) fn load_links_for_issue(
    conn: &Connection,
    issue_key: &str,
    actor: &Actor,
) -> ErpResult<Vec<IssueLink>> {
    let mut out = Vec::new();

    // Direct links owned by this issue (joining target issue company for scope filtering).
    let mut stmt = conn.prepare(
        "SELECT l.id, l.issue_key, l.target_kind, l.relation, l.target_key, l.entity_kind, \
                l.entity_id, l.label, l.created_by, l.created_at, t.company \
         FROM issues_links l \
         LEFT JOIN issues_items t ON l.target_kind = 'issue' AND t.issue_key = l.target_key \
         WHERE l.issue_key = ?1 ORDER BY l.created_at ASC",
    )?;
    let direct = stmt.query_map(params![issue_key], |r| {
        let target_company: Option<String> = r.get(10)?;
        Ok((read_direct_link_row(r)?, target_company))
    })?;
    for item in direct {
        let (link, target_company) = item?;
        if let Some(co) = target_company
            && !actor.can_access_scope(&CompanyCode::new(co), None)
        {
            continue;
        }
        out.push(link);
    }

    // Incoming issue-to-issue links presented with their inverse relation.
    let mut rev_stmt = conn.prepare(
        "SELECT l.id, l.issue_key, l.relation, l.created_by, l.created_at, s.company \
         FROM issues_links l \
         INNER JOIN issues_items s ON s.issue_key = l.issue_key \
         WHERE l.target_kind = 'issue' AND l.target_key = ?1 ORDER BY l.created_at ASC",
    )?;
    let incoming = rev_stmt.query_map(params![issue_key], |r| {
        let rel_raw: String = r.get(2)?;
        let rel = IssueRelation::from_db(&rel_raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                format!("invalid relation '{rel_raw}'").into(),
            )
        })?;
        let created_raw: String = r.get(4)?;
        let created_at = parse_utc(&created_raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?;
        let source_company: String = r.get(5)?;
        Ok((
            IssueLink {
                id: r.get(0)?,
                issue_key: issue_key.to_string(),
                target: LinkTarget::Issue {
                    target_key: r.get(1)?,
                    relation: rel.inverse(),
                },
                created_by: r.get(3)?,
                created_at,
            },
            source_company,
        ))
    })?;
    for item in incoming {
        let (link, source_company) = item?;
        if actor.can_access_scope(&CompanyCode::new(source_company), None) {
            out.push(link);
        }
    }

    Ok(out)
}

fn read_direct_link_row(r: &Row<'_>) -> rusqlite::Result<IssueLink> {
    let target_kind: String = r.get(2)?;
    let created_raw: String = r.get(9)?;
    let created_at = parse_utc(&created_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let target = match target_kind.as_str() {
        "issue" => {
            let rel_raw: String = r.get(3)?;
            let rel = IssueRelation::from_db(&rel_raw).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    format!("invalid relation '{rel_raw}'").into(),
                )
            })?;
            LinkTarget::Issue {
                target_key: r.get(4)?,
                relation: rel,
            }
        }
        "domain_entity" => {
            let ek_raw: String = r.get(5)?;
            let entity_kind = LinkedEntityKind::from_db(&ek_raw).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    format!("invalid entity_kind '{ek_raw}'").into(),
                )
            })?;
            LinkTarget::DomainEntity {
                entity_kind,
                entity_id: r.get(6)?,
                label: r.get(7)?,
            }
        }
        other => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                format!("unknown link target_kind '{other}'").into(),
            ));
        }
    };
    Ok(IssueLink {
        id: r.get(0)?,
        issue_key: r.get(1)?,
        target,
        created_by: r.get(8)?,
        created_at,
    })
}

const ATTACHMENT_META_COLUMNS: &str = "id, issue_key, filename, content_type, size_bytes, \
    sha256, uploaded_by, uploaded_by_name, created_at";

fn read_attachment_meta_row(r: &Row<'_>) -> rusqlite::Result<IssueAttachmentMeta> {
    let created_raw: String = r.get(8)?;
    let created_at = parse_utc(&created_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(IssueAttachmentMeta {
        id: r.get(0)?,
        issue_key: r.get(1)?,
        filename: r.get(2)?,
        content_type: r.get(3)?,
        size_bytes: r.get::<_, i64>(4)?.max(0) as u64,
        sha256: r.get(5)?,
        uploaded_by: r.get(6)?,
        uploaded_by_name: r.get(7)?,
        created_at,
    })
}

pub(crate) fn load_attachments_meta(
    conn: &Connection,
    issue_key: &str,
) -> ErpResult<Vec<IssueAttachmentMeta>> {
    let sql = format!(
        "SELECT {ATTACHMENT_META_COLUMNS} FROM issues_attachments \
         WHERE issue_key = ?1 ORDER BY created_at ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![issue_key], read_attachment_meta_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn load_attachment(
    conn: &Connection,
    issue_key: &str,
    attachment_id: &str,
) -> ErpResult<IssueAttachment> {
    let sql = format!(
        "SELECT {ATTACHMENT_META_COLUMNS}, content_blob FROM issues_attachments \
         WHERE issue_key = ?1 AND id = ?2"
    );
    conn.query_row(&sql, params![issue_key, attachment_id], |r| {
        Ok(IssueAttachment {
            meta: read_attachment_meta_row(r)?,
            bytes: r.get(9)?,
        })
    })
    .optional()?
    .ok_or_else(|| {
        ErpError::NotFound(format!(
            "attachment '{attachment_id}' not found on issue '{issue_key}'"
        ))
    })
}

pub(crate) fn load_activity(conn: &Connection, issue_key: &str) -> ErpResult<Vec<IssueActivity>> {
    let mut stmt = conn.prepare(
        "SELECT id, issue_key, actor_id, actor_name, action, field, old_value, new_value, created_at \
         FROM issues_activity WHERE issue_key = ?1 ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map(params![issue_key], |r| {
        let created_raw: String = r.get(8)?;
        let created_at = parse_utc(&created_raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
        })?;
        Ok(IssueActivity {
            id: r.get(0)?,
            issue_key: r.get(1)?,
            actor_id: r.get(2)?,
            actor_name: r.get(3)?,
            action: r.get(4)?,
            field: r.get(5)?,
            old_value: r.get(6)?,
            new_value: r.get(7)?,
            created_at,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_activity(
    tx: &Transaction<'_>,
    issue_key: &str,
    actor: &Actor,
    action: &str,
    field: Option<&str>,
    old_value: Option<String>,
    new_value: Option<String>,
    now: DateTime<Utc>,
) -> ErpResult<()> {
    tx.execute(
        "INSERT INTO issues_activity \
         (id, issue_key, actor_id, actor_name, action, field, old_value, new_value, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            Uuid::now_v7().to_string(),
            issue_key,
            actor.id,
            actor.display_name,
            action,
            field,
            old_value,
            new_value,
            format_utc(now),
        ],
    )?;
    Ok(())
}

pub(crate) fn emit_issue_event(
    tx: &Transaction<'_>,
    company: &CompanyCode,
    actor: &Actor,
    aggregate_type: &str,
    aggregate_id: &str,
    event_type: &str,
    payload: JsonValue,
) -> ErpResult<()> {
    let ev = EventEnvelope::new(
        company.as_str(),
        None,
        actor.id.clone(),
        "bomcad-issues",
        aggregate_type,
        aggregate_id,
        event_type,
        payload,
    );
    TenantDb::append_events_in_tx(tx, &[ev])?;
    Ok(())
}
