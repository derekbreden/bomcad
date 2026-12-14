use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore};
use bomcad_master::{CustomerRecord, MasterStore};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};

use crate::events::{
    AGGREGATE_ESCALATION, ESCALATION_WRITER_ID, EVENT_ATTACHMENT_ADDED, EVENT_COMMENT_ADDED,
    EVENT_CREATED, EVENT_RESOLVED, EVENT_UPDATED, EscalationAttachmentPayload,
    EscalationCommentPayload, EscalationCreatedPayload, EscalationResolvedPayload, EscalationState,
    EscalationUpdatedPayload, fold_events,
};
use crate::model::{
    AddAttachmentRequest, AddAttachmentResponse, AddCommentRequest, AddCommentResponse,
    AssigneeOption, CreateEscalationRequest, DepartmentCounts, EscalationAttachment,
    EscalationComment, EscalationListFilter, EscalationListResponse, EscalationView,
    MAX_ATTACHMENT_BYTES, MemberDirectoryEntry, ResolveEscalationRequest, UpdateEscalationRequest,
    default_role_for_department, default_sla_hours, format_role_label, parse_department,
    parse_entity_kind, parse_priority, parse_role_label, parse_sla_due_at, parse_status,
    priority_sort_rank, resolve_company, trim_opt,
};

/// Context passed into [`EscalationEngine`] calls from the transport layer.
pub struct EscalationContext<'a> {
    pub actor: &'a Actor,
    pub members: &'a [MemberDirectoryEntry],
    /// Base URL prefix for attachment downloads (e.g. `"/api/tenants/acme/files"`).
    pub file_url_prefix: &'a str,
}

/// Stateless domain engine for cross-department escalations backed by [`TenantDb`].
pub struct EscalationEngine;

impl EscalationEngine {
    pub fn list(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        filter: &EscalationListFilter,
    ) -> ErpResult<EscalationListResponse> {
        let known = db.known_companies()?;
        let company = resolve_company(&known, &ctx.actor.allowed_companies, filter.company.as_deref())?;
        ensure_company_scope(ctx.actor, &company, "read_escalations")?;

        let dept_filter = trim_opt(filter.department.as_deref())
            .as_deref()
            .map(parse_department)
            .transpose()?;
        let status_filter = trim_opt(filter.status.as_deref())
            .as_deref()
            .map(parse_status)
            .transpose()?;
        let priority_filter = trim_opt(filter.priority.as_deref())
            .as_deref()
            .map(parse_priority)
            .transpose()?;
        let entity_kind_filter = trim_opt(filter.entity_kind.as_deref())
            .as_deref()
            .map(parse_entity_kind)
            .transpose()?;
        let entity_id_filter = trim_opt(filter.entity_id.as_deref());
        let assignee_user_filter = trim_opt(filter.assignee_user_id.as_deref());
        let assignee_role_filter = trim_opt(filter.assignee_role.as_deref())
            .as_deref()
            .map(parse_role_label)
            .transpose()?
            .map(format_role_label);

        let caller_role_labels: Vec<&'static str> = ctx
            .actor
            .roles
            .iter()
            .copied()
            .map(format_role_label)
            .collect();
        let now = Utc::now();

        let all_tickets = load_company_escalations(db, &company)?;
        let mut filtered: Vec<EscalationState> = all_tickets
            .into_values()
            .filter(|t| dept_filter.is_none_or(|d| t.department == d))
            .filter(|t| status_filter.is_none_or(|s| t.status == s))
            .filter(|t| priority_filter.is_none_or(|p| t.priority == p))
            .filter(|t| entity_kind_filter.is_none_or(|k| t.entity_kind == k))
            .filter(|t| {
                entity_id_filter
                    .as_deref()
                    .is_none_or(|eid| t.entity_id.as_deref() == Some(eid))
            })
            .filter(|t| {
                assignee_user_filter
                    .as_deref()
                    .is_none_or(|uid| t.assignee_user_id.as_deref() == Some(uid))
            })
            .filter(|t| {
                assignee_role_filter
                    .is_none_or(|role| t.assignee_role.as_deref() == Some(role))
            })
            .filter(|t| !filter.pre_order_only || t.pre_order || t.entity_kind == "pre_order")
            .filter(|t| !filter.overdue_only || compute_sla(t, now).0)
            .filter(|t| {
                if !filter.mine {
                    return true;
                }
                let assigned_to_me = t.assignee_user_id.as_deref() == Some(ctx.actor.id.as_str());
                let created_by_me = t.created_by == ctx.actor.id;
                let in_my_role_queue = t.assignee_user_id.is_none()
                    && t.assignee_role
                        .as_deref()
                        .is_some_and(|r| caller_role_labels.contains(&r));
                assigned_to_me || created_by_me || in_my_role_queue
            })
            .collect();

        filtered.sort_by(|a, b| {
            let a_over = compute_sla(a, now).0;
            let b_over = compute_sla(b, now).0;
            b_over
                .cmp(&a_over)
                .then_with(|| priority_sort_rank(&a.priority).cmp(&priority_sort_rank(&b.priority)))
                .then_with(|| a.sla_due_at.cmp(&b.sla_due_at))
                .then_with(|| b.created_at.cmp(&a.created_at))
        });

        let mut overdue_count = 0usize;
        let mut pre_order_count = 0usize;
        let mut counts = DepartmentCounts::default();

        let escalations: Vec<EscalationView> = filtered
            .iter()
            .map(|t| {
                if compute_sla(t, now).0 {
                    overdue_count += 1;
                }
                if t.pre_order || t.entity_kind == "pre_order" {
                    pre_order_count += 1;
                }
                match t.department.as_str() {
                    "finance" => counts.finance += 1,
                    "engineering" => counts.engineering += 1,
                    "operations" => counts.operations += 1,
                    "quality" => counts.quality += 1,
                    "sales" => counts.sales += 1,
                    _ => {}
                }
                hydrate_view(t, ctx, false, now)
            })
            .collect();

        Ok(EscalationListResponse {
            company: company.as_str().to_string(),
            total: escalations.len(),
            overdue_count,
            pre_order_count,
            department_counts: counts,
            escalations,
        })
    }

    pub fn get(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        id: &str,
        company: Option<&str>,
    ) -> ErpResult<EscalationView> {
        let ticket = load_single_escalation(db, ctx.actor, company, id)?;
        Ok(hydrate_view(&ticket, ctx, true, Utc::now()))
    }

    pub fn create(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        req: CreateEscalationRequest,
    ) -> ErpResult<EscalationView> {
        let known = db.known_companies()?;
        let company = resolve_company(&known, &ctx.actor.allowed_companies, req.company.as_deref())?;
        ensure_company_scope(ctx.actor, &company, "create_escalation")?;

        let department = parse_department(&req.department)?;
        let title = req.title.trim().to_string();
        if title.is_empty() {
            return Err(ErpError::Validation("escalation title cannot be empty".into()));
        }
        let summary = req.summary.trim().to_string();
        let priority = match trim_opt(req.priority.as_deref()) {
            Some(raw) => parse_priority(&raw)?,
            None => "normal",
        };
        let sla_hours = match req.sla_hours {
            Some(0) => {
                return Err(ErpError::Validation(
                    "SLA target hours must be at least 1 hour".into(),
                ));
            }
            Some(h) => h,
            None => default_sla_hours(priority),
        };

        let now = Utc::now();
        let sla_due_at = match trim_opt(req.sla_due_at.as_deref()) {
            Some(raw) => parse_sla_due_at(&raw)?,
            None => now + Duration::hours(i64::from(sla_hours)),
        };

        let entity_kind = match trim_opt(req.entity_kind.as_deref()) {
            Some(raw) => parse_entity_kind(&raw)?,
            None if req.pre_order => "pre_order",
            None => "general",
        };
        let pre_order = req.pre_order || entity_kind == "pre_order";
        let entity_id = trim_opt(req.entity_id.as_deref());
        let customer_id = trim_opt(req.customer_id.as_deref());
        let quote_id = trim_opt(req.quote_id.as_deref());

        let mut customer_name = trim_opt(req.customer_name.as_deref());
        if customer_name.is_none()
            && let Some(ref cid) = customer_id
            && let Ok(Some(cust)) = db.with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, cid))
            && cust.data.company == company
        {
            customer_name = Some(cust.data.name);
        }

        let assignee_user_id = match trim_opt(req.assignee_user_id.as_deref()) {
            Some(raw) => Some(find_active_member(ctx.members, &raw)?.user_id.clone()),
            None => None,
        };
        let assignee_role = match trim_opt(req.assignee_role.as_deref()) {
            Some(raw) => Some(format_role_label(parse_role_label(&raw)?).to_string()),
            None => Some(default_role_for_department(department).to_string()),
        };

        let seq = db.next_sequence(&format!("ESC-{}", company.as_str()))?;
        let id = format!("ESC-{seq:05}");

        let payload = EscalationCreatedPayload {
            id: id.clone(),
            department: department.to_string(),
            title,
            summary,
            priority: priority.to_string(),
            status: "open".to_string(),
            pre_order,
            entity_kind: entity_kind.to_string(),
            entity_id,
            customer_id,
            customer_name,
            quote_id,
            assignee_user_id,
            assignee_role,
            sla_hours,
            sla_due_at,
            created_by: ctx.actor.id.clone(),
            created_by_display_name: Some(ctx.actor.display_name.clone()),
            created_at: now,
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            ESCALATION_WRITER_ID,
            AGGREGATE_ESCALATION,
            &id,
            EVENT_CREATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let ticket = load_single_escalation(db, ctx.actor, Some(company.as_str()), &id)?;
        Ok(hydrate_view(&ticket, ctx, true, Utc::now()))
    }

    pub fn update(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        id: &str,
        req: UpdateEscalationRequest,
    ) -> ErpResult<EscalationView> {
        let existing = load_single_escalation(db, ctx.actor, req.company.as_deref(), id)?;
        let company = existing.company.clone();
        ensure_company_scope(ctx.actor, &company, "update_escalation")?;

        let title = match req.title {
            Some(t) => {
                let trimmed = t.trim().to_string();
                if trimmed.is_empty() {
                    return Err(ErpError::Validation("escalation title cannot be empty".into()));
                }
                Some(trimmed)
            }
            None => None,
        };
        let summary = req.summary.map(|s| s.trim().to_string());
        let department = trim_opt(req.department.as_deref())
            .as_deref()
            .map(parse_department)
            .transpose()?
            .map(ToString::to_string);
        let status = trim_opt(req.status.as_deref())
            .as_deref()
            .map(parse_status)
            .transpose()?
            .map(ToString::to_string);
        let priority = trim_opt(req.priority.as_deref())
            .as_deref()
            .map(parse_priority)
            .transpose()?
            .map(ToString::to_string);
        let entity_kind = trim_opt(req.entity_kind.as_deref())
            .as_deref()
            .map(parse_entity_kind)
            .transpose()?
            .map(ToString::to_string);

        let pre_order = match (req.pre_order, entity_kind.as_deref()) {
            (Some(flag), _) => Some(flag),
            (None, Some("pre_order")) => Some(true),
            (None, Some(_)) if existing.pre_order => Some(false),
            _ => None,
        };

        let (entity_id_changed, entity_id) = match req.entity_id {
            None => (false, None),
            Some(inner) => (true, trim_opt(inner.as_deref())),
        };
        let (customer_id_changed, customer_id) = match req.customer_id {
            None => (false, None),
            Some(inner) => (true, trim_opt(inner.as_deref())),
        };
        let (mut customer_name_changed, mut customer_name) = match req.customer_name {
            None => (false, None),
            Some(inner) => (true, trim_opt(inner.as_deref())),
        };
        if customer_id_changed
            && !customer_name_changed
            && let Some(ref cid) = customer_id
            && let Ok(Some(cust)) = db.with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, cid))
            && cust.data.company == company
        {
            customer_name_changed = true;
            customer_name = Some(cust.data.name);
        }
        let (quote_id_changed, quote_id) = match req.quote_id {
            None => (false, None),
            Some(inner) => (true, trim_opt(inner.as_deref())),
        };

        let (assignee_user_id_changed, assignee_user_id) = match req.assignee_user_id {
            None => (false, None),
            Some(None) => (true, None),
            Some(Some(raw)) if raw.trim().is_empty() => (true, None),
            Some(Some(raw)) => {
                let member = find_active_member(ctx.members, &raw)?;
                (true, Some(member.user_id.clone()))
            }
        };

        let assignee_role = trim_opt(req.assignee_role.as_deref())
            .as_deref()
            .map(parse_role_label)
            .transpose()?
            .map(|r| format_role_label(r).to_string());

        if req.sla_hours == Some(0) {
            return Err(ErpError::Validation(
                "SLA target hours must be at least 1 hour".into(),
            ));
        }
        let sla_hours = req.sla_hours;
        let sla_due_at = match trim_opt(req.sla_due_at.as_deref()) {
            Some(raw) => Some(parse_sla_due_at(&raw)?),
            None => sla_hours.map(|h| existing.created_at + Duration::hours(i64::from(h))),
        };

        let now = Utc::now();
        let payload = EscalationUpdatedPayload {
            id: existing.id.clone(),
            title,
            summary,
            department,
            status,
            priority,
            pre_order,
            entity_kind,
            entity_id_changed,
            entity_id,
            customer_id_changed,
            customer_id,
            customer_name_changed,
            customer_name,
            quote_id_changed,
            quote_id,
            assignee_user_id_changed,
            assignee_user_id,
            assignee_role,
            sla_hours,
            sla_due_at,
            updated_by: ctx.actor.id.clone(),
            updated_at: now,
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            ESCALATION_WRITER_ID,
            AGGREGATE_ESCALATION,
            &existing.id,
            EVENT_UPDATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_escalation(db, ctx.actor, Some(company.as_str()), &existing.id)?;
        Ok(hydrate_view(&updated, ctx, true, Utc::now()))
    }

    pub fn add_comment(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        id: &str,
        req: AddCommentRequest,
    ) -> ErpResult<AddCommentResponse> {
        let existing = load_single_escalation(db, ctx.actor, req.company.as_deref(), id)?;
        let company = existing.company.clone();
        ensure_company_scope(ctx.actor, &company, "comment_escalation")?;

        let body = req.body.trim().to_string();
        if body.is_empty() {
            return Err(ErpError::Validation("comment body cannot be empty".into()));
        }

        let parent_comment_id = trim_opt(req.parent_comment_id.as_deref());
        if let Some(ref pid) = parent_comment_id
            && !existing.comments.iter().any(|c| &c.id == pid)
        {
            return Err(ErpError::Validation(format!(
                "parent comment '{pid}' does not exist on escalation '{}'",
                existing.id
            )));
        }

        let seq = db.next_sequence(&format!("ESCCMT-{}", company.as_str()))?;
        let comment_id = format!("CMT-{seq:05}");
        let now = Utc::now();

        let payload = EscalationCommentPayload {
            id: comment_id,
            escalation_id: existing.id.clone(),
            parent_comment_id,
            body,
            internal_only: req.internal_only,
            author_user_id: ctx.actor.id.clone(),
            author_display_name: Some(ctx.actor.display_name.clone()),
            created_at: now,
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            ESCALATION_WRITER_ID,
            AGGREGATE_ESCALATION,
            &existing.id,
            EVENT_COMMENT_ADDED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_escalation(db, ctx.actor, Some(company.as_str()), &existing.id)?;
        Ok(AddCommentResponse {
            comment: hydrate_comment(&payload, ctx.members),
            escalation: hydrate_view(&updated, ctx, true, Utc::now()),
        })
    }

    pub fn add_attachment(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        tenant_files_dir: &Path,
        id: &str,
        req: AddAttachmentRequest,
    ) -> ErpResult<AddAttachmentResponse> {
        let existing = load_single_escalation(db, ctx.actor, req.company.as_deref(), id)?;
        let company = existing.company.clone();
        ensure_company_scope(ctx.actor, &company, "attach_escalation_file")?;

        let now = Utc::now();
        let label = trim_opt(req.label.as_deref());

        let (file_id, filename, mime_type, byte_size) =
            if let Some(raw_b64) = trim_opt(req.content_base64.as_deref()) {
                let fname = sanitize_filename(req.filename.as_deref().unwrap_or(""))?;
                let mime = infer_mime_type(&fname, req.mime_type.as_deref());
                let bytes = decode_attachment_base64(&raw_b64)?;
                let sha256 = hex::encode(Sha256::digest(&bytes));

                std::fs::create_dir_all(tenant_files_dir)?;
                let blob_path = tenant_files_dir.join(&sha256);
                if !blob_path.exists() {
                    std::fs::write(&blob_path, &bytes)?;
                }

                let fseq = db.next_sequence(&format!("FILE-{}", company.as_str()))?;
                let fid = format!("FILE-{fseq:06}");
                let size = bytes.len() as u64;

                let row = TenantFileRow {
                    file_id: fid.clone(),
                    company: company.clone(),
                    filename: fname.clone(),
                    mime_type: mime.clone(),
                    sha256: sha256.clone(),
                    size_bytes: size,
                    storage_rel_path: format!("files/{sha256}"),
                    linked_entity_kind: Some(AGGREGATE_ESCALATION.to_string()),
                    linked_entity_id: Some(existing.id.clone()),
                    uploaded_by: ctx.actor.id.clone(),
                    created_at: now.to_rfc3339(),
                    doc_number: None,
                    revision: None,
                    pdm_state: "in_work".to_string(),
                    checked_out_by: None,
                    checked_out_at: None,
                    supersedes_file_id: None,
                    eco_id: None,
                };
                db.insert_tenant_file(&row)?;
                (fid, fname, mime, size)
            } else if let Some(fid) = trim_opt(req.file_id.as_deref()) {
                let row = db
                    .get_tenant_file(&fid)?
                    .filter(|r| r.company == company)
                    .ok_or_else(|| ErpError::NotFound(format!("file '{fid}' was not found")))?;
                (row.file_id, row.filename, row.mime_type, row.size_bytes)
            } else {
                return Err(ErpError::Validation(
                    "provide either an existing 'file_id' or inline 'filename' and 'content_base64'"
                        .into(),
                ));
            };

        let aseq = db.next_sequence(&format!("ESCATT-{}", company.as_str()))?;
        let att_id = format!("ATT-{aseq:05}");

        let payload = EscalationAttachmentPayload {
            id: att_id,
            escalation_id: existing.id.clone(),
            file_id,
            filename,
            mime_type,
            byte_size,
            label,
            uploaded_by: ctx.actor.id.clone(),
            uploaded_by_display_name: Some(ctx.actor.display_name.clone()),
            uploaded_at: now,
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            ESCALATION_WRITER_ID,
            AGGREGATE_ESCALATION,
            &existing.id,
            EVENT_ATTACHMENT_ADDED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_escalation(db, ctx.actor, Some(company.as_str()), &existing.id)?;
        Ok(AddAttachmentResponse {
            attachment: hydrate_attachment(&payload, ctx),
            escalation: hydrate_view(&updated, ctx, true, Utc::now()),
        })
    }

    pub fn resolve(
        db: &TenantDb,
        ctx: &EscalationContext<'_>,
        id: &str,
        req: ResolveEscalationRequest,
    ) -> ErpResult<EscalationView> {
        let existing = load_single_escalation(db, ctx.actor, req.company.as_deref(), id)?;
        let company = existing.company.clone();
        ensure_company_scope(ctx.actor, &company, "resolve_escalation")?;

        let resolution_note = req.resolution_note.trim().to_string();
        if resolution_note.is_empty() {
            return Err(ErpError::Validation(
                "a resolution note is required when resolving an escalation".into(),
            ));
        }
        let status = match trim_opt(req.status.as_deref()) {
            None => "resolved",
            Some(raw) => match raw.to_ascii_lowercase().as_str() {
                "resolved" => "resolved",
                "closed" => "closed",
                other => {
                    return Err(ErpError::Validation(format!(
                        "invalid resolve status '{other}': choose 'resolved' or 'closed'"
                    )));
                }
            },
        };

        let now = Utc::now();
        let payload = EscalationResolvedPayload {
            id: existing.id.clone(),
            status: status.to_string(),
            resolution_note,
            resolved_by: ctx.actor.id.clone(),
            resolved_by_display_name: Some(ctx.actor.display_name.clone()),
            resolved_at: now,
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            ESCALATION_WRITER_ID,
            AGGREGATE_ESCALATION,
            &existing.id,
            EVENT_RESOLVED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_escalation(db, ctx.actor, Some(company.as_str()), &existing.id)?;
        Ok(hydrate_view(&updated, ctx, true, Utc::now()))
    }
}

// ---------------------------------------------------------------- Internal Helpers

fn ensure_company_scope(actor: &Actor, company: &CompanyCode, action: &str) -> ErpResult<()> {
    if !actor.can_access_scope(company, None) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: action.to_string(),
            company: company.to_string(),
        });
    }
    Ok(())
}

fn load_company_escalations(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, EscalationState>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGGREGATE_ESCALATION.to_string()),
        ..Default::default()
    })?;
    Ok(fold_events(events))
}

fn load_single_escalation(
    db: &TenantDb,
    actor: &Actor,
    requested_company: Option<&str>,
    id: &str,
) -> ErpResult<EscalationState> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(ErpError::NotFound("escalation ticket not found".into()));
    }
    let known = db.known_companies()?;
    let preferred_co = resolve_company(&known, &actor.allowed_companies, requested_company)?;
    let preferred_events = db.query(&EventFilter {
        company: Some(preferred_co),
        aggregate_type: Some(AGGREGATE_ESCALATION.to_string()),
        aggregate_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    if let Some(found) = fold_events(preferred_events).remove(trimmed) {
        ensure_company_scope(actor, &found.company, "read_escalation")?;
        return Ok(found);
    }

    if requested_company.is_none() {
        let all_events = db.query(&EventFilter {
            aggregate_type: Some(AGGREGATE_ESCALATION.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })?;
        if let Some(found) = fold_events(all_events).remove(trimmed) {
            ensure_company_scope(actor, &found.company, "read_escalation")?;
            return Ok(found);
        }
    }

    Err(ErpError::NotFound(format!(
        "escalation '{trimmed}' was not found"
    )))
}

fn looks_like_raw_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value.trim()).is_ok()
}

fn find_active_member<'a>(
    members: &'a [MemberDirectoryEntry],
    query: &str,
) -> ErpResult<&'a MemberDirectoryEntry> {
    let trimmed = query.trim();
    let matched = members
        .iter()
        .find(|m| m.user_id == trimmed || m.email.eq_ignore_ascii_case(trimmed));
    match matched {
        Some(m) if m.is_active => Ok(m),
        Some(m) => Err(ErpError::Validation(format!(
            "team member '{}' is inactive and cannot be assigned to an escalation",
            m.display_name
        ))),
        None => Err(ErpError::Validation(
            "selected assignee is not an active member of this workspace".into(),
        )),
    }
}

fn resolve_member_display(
    members: &[MemberDirectoryEntry],
    user_id: &str,
    fallback_name: Option<&str>,
) -> (String, Option<String>) {
    if let Some(member) = members
        .iter()
        .find(|m| m.user_id == user_id || m.email.eq_ignore_ascii_case(user_id))
    {
        let name = if !member.display_name.trim().is_empty()
            && !looks_like_raw_uuid(&member.display_name)
        {
            member.display_name.clone()
        } else if !member.email.trim().is_empty() {
            member.email.clone()
        } else {
            "Team Member".to_string()
        };
        return (name, Some(member.email.clone()));
    }
    if let Some(fb) = fallback_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !looks_like_raw_uuid(s))
    {
        return (fb.to_string(), None);
    }
    if !user_id.trim().is_empty() && !looks_like_raw_uuid(user_id) {
        return (user_id.trim().to_string(), None);
    }
    ("Team Member".to_string(), None)
}

fn compute_sla(st: &EscalationState, now: DateTime<Utc>) -> (bool, f64) {
    let is_terminal = matches!(st.status.as_str(), "resolved" | "closed");
    let is_overdue = !is_terminal && now > st.sla_due_at;
    let remaining_hours = round_1dp((st.sla_due_at - now).num_seconds() as f64 / 3600.0);
    (is_overdue, remaining_hours)
}

fn round_1dp(val: f64) -> f64 {
    let r = (val * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

fn hydrate_comment(
    c: &EscalationCommentPayload,
    members: &[MemberDirectoryEntry],
) -> EscalationComment {
    let (author_name, author_email) =
        resolve_member_display(members, &c.author_user_id, c.author_display_name.as_deref());
    EscalationComment {
        id: c.id.clone(),
        escalation_id: c.escalation_id.clone(),
        parent_comment_id: c.parent_comment_id.clone(),
        body: c.body.clone(),
        internal_only: c.internal_only,
        author_user_id: c.author_user_id.clone(),
        author_name,
        author_email,
        created_at: c.created_at,
    }
}

fn hydrate_attachment(
    a: &EscalationAttachmentPayload,
    ctx: &EscalationContext<'_>,
) -> EscalationAttachment {
    let (uploaded_by_name, _) =
        resolve_member_display(ctx.members, &a.uploaded_by, a.uploaded_by_display_name.as_deref());
    let prefix = ctx.file_url_prefix.trim_end_matches('/');
    EscalationAttachment {
        id: a.id.clone(),
        escalation_id: a.escalation_id.clone(),
        file_id: a.file_id.clone(),
        filename: a.filename.clone(),
        mime_type: a.mime_type.clone(),
        byte_size: a.byte_size,
        label: a.label.clone(),
        uploaded_by: a.uploaded_by.clone(),
        uploaded_by_name,
        uploaded_at: a.uploaded_at,
        download_url: format!("{prefix}/{}", a.file_id),
    }
}

fn hydrate_view(
    st: &EscalationState,
    ctx: &EscalationContext<'_>,
    include_details: bool,
    now: DateTime<Utc>,
) -> EscalationView {
    let (is_overdue, hours_remaining) = compute_sla(st, now);
    let (created_by_name, created_by_email) =
        resolve_member_display(ctx.members, &st.created_by, st.created_by_display_name.as_deref());
    let (assignee_user_name, assignee_user_email) = match st.assignee_user_id.as_deref() {
        Some(uid) => {
            let (name, email) = resolve_member_display(ctx.members, uid, None);
            (Some(name), email)
        }
        None => (None, None),
    };
    let resolved_by_name = st.resolved_by.as_deref().map(|uid| {
        resolve_member_display(ctx.members, uid, st.resolved_by_display_name.as_deref()).0
    });

    let (comments, attachments, available_assignees) = if include_details {
        let mut sorted_comments = st.comments.clone();
        sorted_comments.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        let comments: Vec<EscalationComment> = sorted_comments
            .iter()
            .map(|c| hydrate_comment(c, ctx.members))
            .collect();

        let mut sorted_attachments = st.attachments.clone();
        sorted_attachments.sort_by(|a, b| a.uploaded_at.cmp(&b.uploaded_at).then(a.id.cmp(&b.id)));
        let attachments: Vec<EscalationAttachment> = sorted_attachments
            .iter()
            .map(|a| hydrate_attachment(a, ctx))
            .collect();

        let assignees: Vec<AssigneeOption> = ctx
            .members
            .iter()
            .filter(|m| m.is_active)
            .map(|m| AssigneeOption {
                user_id: m.user_id.clone(),
                display_name: m.display_name.clone(),
                email: m.email.clone(),
                roles: m.roles.clone(),
                role_labels: m
                    .roles
                    .iter()
                    .copied()
                    .map(|r| format_role_label(r).to_string())
                    .collect(),
            })
            .collect();

        (Some(comments), Some(attachments), Some(assignees))
    } else {
        (None, None, None)
    };

    EscalationView {
        id: st.id.clone(),
        company: st.company.as_str().to_string(),
        department: st.department.clone(),
        title: st.title.clone(),
        summary: st.summary.clone(),
        status: st.status.clone(),
        priority: st.priority.clone(),
        pre_order: st.pre_order,
        entity_kind: st.entity_kind.clone(),
        entity_id: st.entity_id.clone(),
        customer_id: st.customer_id.clone(),
        customer_name: st.customer_name.clone(),
        quote_id: st.quote_id.clone(),
        assignee_user_id: st.assignee_user_id.clone(),
        assignee_user_name,
        assignee_user_email,
        assignee_role: st.assignee_role.clone(),
        created_by: st.created_by.clone(),
        created_by_name,
        created_by_email,
        created_at: st.created_at,
        updated_at: st.updated_at,
        sla_hours: st.sla_hours,
        sla_due_at: st.sla_due_at,
        is_overdue,
        hours_remaining,
        comment_count: st.comments.len(),
        attachment_count: st.attachments.len(),
        resolved_at: st.resolved_at,
        resolved_by: st.resolved_by.clone(),
        resolved_by_name,
        resolution_note: st.resolution_note.clone(),
        comments,
        attachments,
        available_assignees,
    }
}

fn sanitize_filename(raw: &str) -> ErpResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ErpError::Validation("attachment filename cannot be empty".into()));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") || trimmed.contains('\0') {
        return Err(ErpError::Validation(
            "attachment filename cannot contain path separators or traversal segments".into(),
        ));
    }
    if trimmed.len() > 255 {
        return Err(ErpError::Validation(
            "attachment filename exceeds 255 characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn infer_mime_type(filename: &str, explicit: Option<&str>) -> String {
    if let Some(m) = trim_opt(explicit) {
        return m;
    }
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        "application/pdf".to_string()
    } else if lower.ends_with(".png") {
        "image/png".to_string()
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg".to_string()
    } else if lower.ends_with(".webp") {
        "image/webp".to_string()
    } else if lower.ends_with(".csv") {
        "text/csv".to_string()
    } else if lower.ends_with(".txt") || lower.ends_with(".log") {
        "text/plain".to_string()
    } else if lower.ends_with(".json") {
        "application/json".to_string()
    } else if lower.ends_with(".step") || lower.ends_with(".stp") {
        "model/step".to_string()
    } else if lower.ends_with(".stl") {
        "model/stl".to_string()
    } else {
        "application/octet-stream".to_string()
    }
}

fn decode_attachment_base64(raw: &str) -> ErpResult<Vec<u8>> {
    let trimmed = raw.trim();
    let payload_part = match trimmed.split_once(";base64,") {
        Some((_, rest)) => rest,
        None => trimmed,
    };
    let cleaned: String = payload_part
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(ErpError::Validation("attachment content cannot be empty".into()));
    }
    let bytes = BASE64
        .decode(&cleaned)
        .map_err(|e| ErpError::Validation(format!("invalid base64 attachment content: {e}")))?;
    if bytes.is_empty() {
        return Err(ErpError::Validation("attachment content cannot be empty".into()));
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(ErpError::Validation(
            "attachment exceeds the 10 MiB size limit".into(),
        ));
    }
    Ok(bytes)
}
