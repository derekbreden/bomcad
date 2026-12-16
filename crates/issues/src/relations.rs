use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_erp_core::{Actor, ErpError, ErpResult};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::engine::{IssueEngine, clean_optional, ensure_company_scope, validate_non_empty};
use crate::model::{
    AddAttachmentRequest, AddCommentRequest, AddLinkRequest, IssueAttachment, IssueAttachmentMeta,
    IssueComment, IssueLink, IssueRelation, LinkTarget, LinkedEntityKind, MAX_ATTACHMENT_BYTES,
};
use crate::schema::ensure_issues_schema;
use crate::store::{
    emit_issue_event, format_utc, insert_comment_in_tx, load_attachment, load_issue,
    record_activity,
};

#[derive(Debug, Clone, serde::Serialize)]
pub struct LinkedIssue {
    pub key: String,
    pub title: String,
    pub description: String,
    pub open: bool,
    pub note: Option<String>,
}

impl IssueEngine {
    /// Read the current state of linked issues in the caller's company and transaction.
    pub fn issues_for_records(
        conn: &rusqlite::Connection,
        company: &bomcad_erp_core::CompanyCode,
        kind: LinkedEntityKind,
        id: Option<&str>,
    ) -> ErpResult<std::collections::BTreeMap<String, Vec<LinkedIssue>>> {
        let mut result = std::collections::BTreeMap::<String, Vec<LinkedIssue>>::new();
        if !crate::schema::has_issues_schema(conn)? {
            return Ok(result);
        }
        let mut stmt = conn.prepare(
            "SELECT l.entity_id, i.issue_key, i.title,
                COALESCE(json_extract(i.custom_fields_json, '$.purchase.terms'), i.description), i.status_category,
                (SELECT c.body FROM issues_comments c
                 WHERE c.issue_key = i.issue_key AND c.internal_only = 0
                 ORDER BY c.created_at DESC LIMIT 1)
             FROM issues_links l JOIN issues_items i ON i.issue_key = l.issue_key
             WHERE l.entity_kind = ?1 AND i.company = ?2 AND (?3 IS NULL OR l.entity_id = ?3)
             ORDER BY i.status_category = 'done', i.updated_at DESC",
        )?;
        let mut rows = stmt.query(params![kind.as_str(), company.as_str(), id])?;
        while let Some(row) = rows.next()? {
            result.entry(row.get(0)?).or_default().push(LinkedIssue {
                key: row.get(1)?,
                title: row.get(2)?,
                description: row.get(3)?,
                open: row.get::<_, String>(4)? != "done",
                note: row.get(5)?,
            });
        }
        Ok(result)
    }

    pub fn add_comment(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        req: AddCommentRequest,
    ) -> ErpResult<IssueComment> {
        let body = validate_non_empty(&req.body, "comment body", 16_000)?;
        let now = Utc::now();

        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "comment_issue")?;

            let comment = insert_comment_in_tx(tx, &issue.key, actor, &body, req.internal_only, now)?;
            tx.execute(
                "UPDATE issues_items SET updated_at = ?1 WHERE issue_key = ?2",
                params![format_utc(now), &issue.key],
            )?;

            record_activity(tx, &issue.key, actor, "commented", None, None, None, now)?;
            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.commented",
                json!({ "issue_key": issue.key, "comment_id": comment.id }),
            )?;

            Ok(comment)
        })
    }

    pub fn add_link(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        req: AddLinkRequest,
    ) -> ErpResult<IssueLink> {
        let now = Utc::now();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "link_issue")?;
            crate::support::reject_return_blocker(&issue, &req.target)?;

            let link = insert_link_in_tx(tx, &issue.key, &req.target, actor, now)?;
            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.linked",
                json!({ "issue_key": issue.key, "link_id": link.id, "target": link.target }),
            )?;
            Ok(link)
        })
    }

    pub fn remove_link(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        link_id: &str,
    ) -> ErpResult<bool> {
        let now = Utc::now();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "unlink_issue")?;

            let link_row: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT issue_key, COALESCE(entity_kind, target_kind), COALESCE(target_key, entity_id) \
                     FROM issues_links \
                     WHERE id = ?1 AND (issue_key = ?2 OR target_key = ?2)",
                    params![link_id, &issue.key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((src_key, target_kind, target_key)) = link_row else {
                return Err(ErpError::NotFound(format!(
                    "link '{link_id}' not found on issue '{}'",
                    issue.key
                )));
            };
            crate::review::protect_assembly_link(&issue, &target_kind, &target_key)?;
            crate::support::protect_original(&issue, &target_kind, &target_key)?;
            if target_kind == "issue" {
                let other_key = if src_key == issue.key {
                    target_key.as_str()
                } else {
                    src_key.as_str()
                };
                if let Ok(other) = load_issue(tx, other_key) {
                    ensure_company_scope(actor, &other.company, "unlink_issue")?;
                }
            }

            tx.execute("DELETE FROM issues_links WHERE id = ?1", params![link_id])?;
            record_activity(
                tx,
                &issue.key,
                actor,
                "unlinked",
                Some("link"),
                Some(link_id.to_string()),
                None,
                now,
            )?;
            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.unlinked",
                json!({ "issue_key": issue.key, "link_id": link_id }),
            )?;
            Ok(true)
        })
    }

    pub fn add_attachment(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        req: AddAttachmentRequest,
    ) -> ErpResult<IssueAttachmentMeta> {
        let filename = sanitize_filename(&req.filename)?;
        let content_type = sanitize_content_type(&req.content_type)?;
        let bytes = BASE64
            .decode(req.content_base64.trim())
            .map_err(|e| ErpError::Validation(format!("invalid base64 attachment payload: {e}")))?;
        if bytes.is_empty() {
            return Err(ErpError::Validation("attachment payload cannot be empty".into()));
        }
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(ErpError::Validation(format!(
                "attachment exceeds maximum size of {MAX_ATTACHMENT_BYTES} bytes"
            )));
        }

        let sha256 = hex::encode(Sha256::digest(&bytes));
        let now = Utc::now();
        let id = Uuid::now_v7().to_string();

        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "attach_issue_file")?;

            let now_str = format_utc(now);
            tx.execute(
                "INSERT INTO issues_attachments \
                 (id, issue_key, filename, content_type, size_bytes, sha256, content_blob, \
                  uploaded_by, uploaded_by_name, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    &id,
                    &issue.key,
                    &filename,
                    &content_type,
                    bytes.len() as i64,
                    &sha256,
                    &bytes,
                    &actor.id,
                    &actor.display_name,
                    &now_str,
                ],
            )?;
            record_activity(
                tx,
                &issue.key,
                actor,
                "attached",
                Some("attachment"),
                None,
                Some(filename.clone()),
                now,
            )?;
            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.attached",
                json!({
                    "issue_key": issue.key,
                    "attachment_id": id,
                    "filename": filename,
                    "size_bytes": bytes.len(),
                    "sha256": sha256,
                }),
            )?;

            Ok(IssueAttachmentMeta {
                id,
                issue_key: issue.key,
                filename,
                content_type,
                size_bytes: bytes.len() as u64,
                sha256,
                uploaded_by: actor.id.clone(),
                uploaded_by_name: actor.display_name.clone(),
                created_at: now,
            })
        })
    }

    pub fn get_attachment(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        attachment_id: &str,
    ) -> ErpResult<IssueAttachment> {
        db.with_reader(|conn| {
            let issue = load_issue(conn, issue_key)?;
            ensure_company_scope(actor, &issue.company, "read_issue_attachment")?;
            load_attachment(conn, &issue.key, attachment_id)
        })
    }

    pub fn delete_attachment(
        db: &TenantDb,
        actor: &Actor,
        issue_key: &str,
        attachment_id: &str,
    ) -> ErpResult<bool> {
        let now = Utc::now();
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let issue = load_issue(tx, issue_key)?;
            ensure_company_scope(actor, &issue.company, "delete_issue_attachment")?;

            let deleted = tx.execute(
                "DELETE FROM issues_attachments WHERE issue_key = ?1 AND id = ?2",
                params![&issue.key, attachment_id],
            )?;
            if deleted == 0 {
                return Err(ErpError::NotFound(format!(
                    "attachment '{attachment_id}' not found on issue '{}'",
                    issue.key
                )));
            }
            record_activity(
                tx,
                &issue.key,
                actor,
                "removed_attachment",
                Some("attachment"),
                Some(attachment_id.to_string()),
                None,
                now,
            )?;
            emit_issue_event(
                tx,
                &issue.company,
                actor,
                "issue",
                &issue.key,
                "issue.attachment_removed",
                json!({ "issue_key": issue.key, "attachment_id": attachment_id }),
            )?;
            Ok(true)
        })
    }
}

fn check_dependency(tx: &Transaction<'_>, waiting: &str, prerequisite: &str) -> ErpResult<()> {
    let cycle: bool = tx.query_row(
        "WITH RECURSIVE dependencies(key) AS (
           VALUES (?1)
           UNION
           SELECT l.target_key FROM dependencies d JOIN issues_links l ON l.issue_key = d.key
            WHERE l.relation = 'is_blocked_by'
           UNION
           SELECT l.issue_key FROM dependencies d JOIN issues_links l ON l.target_key = d.key
            WHERE l.relation = 'blocks'
         ) SELECT EXISTS (SELECT 1 FROM dependencies WHERE key = ?2)",
        params![prerequisite, waiting],
        |row| row.get(0),
    )?;
    if cycle {
        return Err(ErpError::Validation(format!(
            "That would create a circular dependency between {waiting} and {prerequisite}."
        )));
    }
    Ok(())
}

pub(crate) fn insert_link_in_tx(
    tx: &Transaction<'_>,
    issue_key: &str,
    target: &LinkTarget,
    actor: &Actor,
    now: DateTime<Utc>,
) -> ErpResult<IssueLink> {
    let id = Uuid::now_v7().to_string();
    let now_str = format_utc(now);

    match target {
        LinkTarget::Issue {
            target_key,
            relation,
        } => {
            let target_norm = target_key.trim().to_ascii_uppercase();
            if target_norm == issue_key {
                return Err(ErpError::Validation(
                    "an issue cannot link to itself".into(),
                ));
            }
            let target_issue = load_issue(tx, &target_norm)?;
            ensure_company_scope(actor, &target_issue.company, "link_issue")?;
            match relation {
                IssueRelation::Blocks => check_dependency(tx, &target_norm, issue_key)?,
                IssueRelation::IsBlockedBy => check_dependency(tx, issue_key, &target_norm)?,
                _ => {}
            }
            let dup: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM issues_links \
                     WHERE target_kind = 'issue' AND \
                           ((issue_key = ?1 AND target_key = ?2 AND relation = ?3) OR \
                            (issue_key = ?2 AND target_key = ?1 AND relation = ?4))",
                    params![
                        issue_key,
                        &target_norm,
                        relation.as_str(),
                        relation.inverse().as_str(),
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            if dup.is_some() {
                return Err(ErpError::Validation(format!(
                    "issue '{issue_key}' already has this link to '{target_norm}'"
                )));
            }

            tx.execute(
                "INSERT INTO issues_links \
                 (id, issue_key, target_kind, relation, target_key, created_by, created_at) \
                 VALUES (?1, ?2, 'issue', ?3, ?4, ?5, ?6)",
                params![&id, issue_key, relation.as_str(), &target_norm, &actor.id, &now_str],
            )?;
            record_activity(
                tx,
                issue_key,
                actor,
                "linked",
                Some("issue_link"),
                None,
                Some(format!("{} {target_norm}", relation.as_str())),
                now,
            )?;

            Ok(IssueLink {
                id,
                issue_key: issue_key.to_string(),
                target: LinkTarget::Issue {
                    target_key: target_norm,
                    relation: *relation,
                },
                created_by: actor.id.clone(),
                created_at: now,
            })
        }
        LinkTarget::DomainEntity {
            entity_kind,
            entity_id,
            label,
        } => {
            let clean_id = validate_non_empty(entity_id, "entity_id", 256)?;
            if *entity_kind == LinkedEntityKind::Url
                && !clean_id.starts_with("https://")
                && !clean_id.starts_with("http://")
            {
                return Err(ErpError::Validation(
                    "url links must start with 'https://' or 'http://'".into(),
                ));
            }
            let clean_label = clean_optional(label.as_deref());
            let dup: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM issues_links \
                     WHERE issue_key = ?1 AND target_kind = 'domain_entity' \
                       AND entity_kind = ?2 AND entity_id = ?3",
                    params![issue_key, entity_kind.as_str(), &clean_id],
                    |r| r.get(0),
                )
                .optional()?;
            if dup.is_some() {
                return Err(ErpError::Validation(format!(
                    "issue '{issue_key}' is already linked to {} '{clean_id}'",
                    entity_kind.as_str()
                )));
            }

            tx.execute(
                "INSERT INTO issues_links \
                 (id, issue_key, target_kind, entity_kind, entity_id, label, created_by, created_at) \
                 VALUES (?1, ?2, 'domain_entity', ?3, ?4, ?5, ?6, ?7)",
                params![
                    &id,
                    issue_key,
                    entity_kind.as_str(),
                    &clean_id,
                    &clean_label,
                    &actor.id,
                    &now_str,
                ],
            )?;
            record_activity(
                tx,
                issue_key,
                actor,
                "linked",
                Some(entity_kind.as_str()),
                None,
                Some(clean_id.clone()),
                now,
            )?;

            Ok(IssueLink {
                id,
                issue_key: issue_key.to_string(),
                target: LinkTarget::DomainEntity {
                    entity_kind: *entity_kind,
                    entity_id: clean_id,
                    label: clean_label,
                },
                created_by: actor.id.clone(),
                created_at: now,
            })
        }
    }
}

fn sanitize_filename(raw: &str) -> ErpResult<String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 200 {
        return Err(ErpError::Validation(
            "attachment filename must be 1..=200 bytes".into(),
        ));
    }
    if name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name == "."
        || name.contains("..")
    {
        return Err(ErpError::Validation(format!(
            "invalid attachment filename '{name}'"
        )));
    }
    Ok(name.to_string())
}

fn sanitize_content_type(raw: &str) -> ErpResult<String> {
    let ct = raw.trim();
    if ct.is_empty() || ct.len() > 128 || ct.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ErpError::Validation(
            "attachment content_type must be a valid MIME type".into(),
        ));
    }
    Ok(ct.to_string())
}
