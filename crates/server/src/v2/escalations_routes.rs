//! Cross-Department Escalation Hub routes under `/api/v2/tenants/{tenant}/escalations/*`.
//!
//! Provides append-only event-sourced cross-department escalation tickets supporting both
//! entity-linked escalations (Sales Orders, Quotes, Customers, POs, WOs, ECOs, NCRs) and
//! pre-order escalations (requiring no Sales Order), live SLA tracking, validated real-member
//! assignment, threaded comments, tenant file attachments, and resolution auditing.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::decode_base64_payload;
use bomcad_erp_core::{CompanyCode, EventEnvelope, EventFilter, EventStore, Role};
use bomcad_master::{CustomerRecord, MasterStore};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::v2::auth_routes::{
    TenantMemberView, format_friendly_role, load_tenant_members_view, parse_member_role,
};
use crate::v2::finance_routes::{enforce_tenant_read, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

const ESCALATION_WRITER_ID: &str = "v2-escalations";
const AGGREGATE_ESCALATION: &str = "escalation";
const EVENT_CREATED: &str = "escalation.created";
const EVENT_UPDATED: &str = "escalation.updated";
const EVENT_COMMENT_ADDED: &str = "escalation.comment_added";
const EVENT_ATTACHMENT_ADDED: &str = "escalation.attachment_added";
const EVENT_RESOLVED: &str = "escalation.resolved";

const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024; // 10 MB

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/escalations",
            get(list_escalations).post(create_escalation),
        )
        .route(
            "/tenants/{tenant}/escalations/{id}",
            get(get_escalation).patch(patch_escalation),
        )
        .route(
            "/tenants/{tenant}/escalations/{id}/comments",
            post(post_escalation_comment),
        )
        .route(
            "/tenants/{tenant}/escalations/{id}/attachments",
            post(post_escalation_attachment),
        )
        .route(
            "/tenants/{tenant}/escalations/{id}/resolve",
            post(post_escalation_resolve),
        )
}

// ============================================================================
// Authorization & Vocabulary Helpers
// ============================================================================

/// Enforces human non-agent, non-auditor authorization BEFORE parsing any JSON request body
/// so agents and read-only auditors always receive `403 FORBIDDEN`, never `422`.
fn enforce_escalation_human_write(principal: &AuthenticatedPrincipal) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "Agent tokens cannot create or update escalations; a human team member must perform this action",
        ));
    }
    let has_human_write_role = principal.actor.roles.iter().any(|r| {
        matches!(
            r,
            Role::Admin
                | Role::SalesRep
                | Role::Engineer
                | Role::Planner
                | Role::Buyer
                | Role::Accountant
                | Role::QualityInspector
                | Role::ShopFloorOperator
                | Role::WarehouseOperator
        )
    });
    if !has_human_write_role {
        return Err(ApiV2Err::forbidden(
            "Your role is read-only and cannot create or update escalations",
        ));
    }
    Ok(())
}

fn enforce_company_scope(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    if !principal.actor.can_access_scope(company, None) {
        return Err(ApiV2Err::forbidden(format!(
            "Your account does not have access to company '{}'",
            company.as_str()
        )));
    }
    Ok(())
}

fn parse_department(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "finance" => Ok("finance"),
        "engineering" => Ok("engineering"),
        "operations" => Ok("operations"),
        "quality" => Ok("quality"),
        "sales" => Ok("sales"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported department '{other}'. Choose one of: finance, engineering, operations, quality, sales."
        ))),
    }
}

fn default_role_for_department(department: &str) -> &'static str {
    match department {
        "finance" => format_friendly_role(Role::Accountant),
        "engineering" => format_friendly_role(Role::Engineer),
        "operations" => format_friendly_role(Role::Planner),
        "quality" => format_friendly_role(Role::QualityInspector),
        "sales" => format_friendly_role(Role::SalesRep),
        _ => format_friendly_role(Role::Planner),
    }
}

fn parse_status(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" => Ok("open"),
        "in_progress" => Ok("in_progress"),
        "waiting_on_requester" => Ok("waiting_on_requester"),
        "resolved" => Ok("resolved"),
        "closed" => Ok("closed"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported escalation status '{other}'. Choose one of: open, in_progress, waiting_on_requester, resolved, closed."
        ))),
    }
}

fn parse_priority(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => Ok("low"),
        "normal" => Ok("normal"),
        "high" => Ok("high"),
        "urgent" => Ok("urgent"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported priority '{other}'. Choose one of: low, normal, high, urgent."
        ))),
    }
}

fn default_sla_hours_for_priority(priority: &str) -> u32 {
    match priority {
        "urgent" => 4,
        "high" => 8,
        "low" => 72,
        _ => 24,
    }
}

fn priority_sort_rank(priority: &str) -> u8 {
    match priority {
        "urgent" => 0,
        "high" => 1,
        "normal" => 2,
        "low" => 3,
        _ => 4,
    }
}

fn parse_entity_kind(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pre_order" => Ok("pre_order"),
        "sales_order" => Ok("sales_order"),
        "quote" => Ok("quote"),
        "customer" => Ok("customer"),
        "purchase_order" => Ok("purchase_order"),
        "work_order" => Ok("work_order"),
        "eco" => Ok("eco"),
        "ncr" => Ok("ncr"),
        "general" => Ok("general"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported entity kind '{other}'. Choose one of: pre_order, sales_order, quote, customer, purchase_order, work_order, eco, ncr, general."
        ))),
    }
}

fn parse_sla_due_at(raw: &str) -> Result<DateTime<Utc>, ApiV2Err> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = date.and_hms_opt(23, 59, 59)
    {
        return Ok(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
    }
    Err(ApiV2Err::validation(format!(
        "Invalid due date '{trimmed}'. Supply an ISO-8601 timestamp or YYYY-MM-DD date."
    )))
}

fn trim_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn de_double_option_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

fn looks_like_raw_uuid(value: &str) -> bool {
    let t = value.trim();
    uuid::Uuid::parse_str(t).is_ok()
}

fn find_active_member<'a>(
    members: &'a [TenantMemberView],
    query: &str,
) -> Result<&'a TenantMemberView, ApiV2Err> {
    let trimmed = query.trim();
    let matched = members
        .iter()
        .find(|m| m.user_id == trimmed || m.email.eq_ignore_ascii_case(trimmed));
    match matched {
        Some(m) if m.is_active => Ok(m),
        Some(m) => Err(ApiV2Err::validation(format!(
            "Team member '{}' is inactive and cannot be assigned to an escalation",
            m.display_name
        ))),
        None => Err(ApiV2Err::validation(
            "Selected assignee is not an active member of this workspace",
        )),
    }
}

fn resolve_member_display(
    members: &[TenantMemberView],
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

fn sanitize_filename(raw: &str) -> Result<String, ApiV2Err> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiV2Err::validation("Attachment filename must not be empty"));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") || trimmed.contains('\0') {
        return Err(ApiV2Err::validation(
            "Attachment filename must not contain path separators or traversal segments",
        ));
    }
    if trimmed.len() > 255 {
        return Err(ApiV2Err::validation(
            "Attachment filename must be 255 characters or fewer",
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

fn decode_attachment_base64(raw: &str) -> Result<Vec<u8>, ApiV2Err> {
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
        return Err(ApiV2Err::validation(
            "Attachment file content must not be empty",
        ));
    }
    let bytes = decode_base64_payload(&cleaned).map_err(map_erp_err_v2)?;
    if bytes.is_empty() {
        return Err(ApiV2Err::validation(
            "Attachment file content must not be empty",
        ));
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(ApiV2Err::validation(
            "Attachment exceeds the 10 MB maximum file size",
        ));
    }
    Ok(bytes)
}

fn round_1dp(val: f64) -> f64 {
    let r = (val * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

// ============================================================================
// Event Payloads & Projected State
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EscalationCreatedPayload {
    id: String,
    department: String,
    title: String,
    #[serde(default)]
    summary: String,
    priority: String,
    status: String,
    #[serde(default)]
    pre_order: bool,
    entity_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assignee_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assignee_role: Option<String>,
    sla_hours: u32,
    sla_due_at: DateTime<Utc>,
    created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EscalationUpdatedPayload {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    department: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pre_order: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entity_kind: Option<String>,
    #[serde(default)]
    entity_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entity_id: Option<String>,
    #[serde(default)]
    customer_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_id: Option<String>,
    #[serde(default)]
    customer_name_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_name: Option<String>,
    #[serde(default)]
    quote_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_id: Option<String>,
    #[serde(default)]
    assignee_user_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assignee_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assignee_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sla_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sla_due_at: Option<DateTime<Utc>>,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EscalationCommentPayload {
    id: String,
    escalation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_comment_id: Option<String>,
    body: String,
    #[serde(default)]
    internal_only: bool,
    author_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_display_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EscalationAttachmentPayload {
    id: String,
    escalation_id: String,
    file_id: String,
    filename: String,
    mime_type: String,
    byte_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    uploaded_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uploaded_by_display_name: Option<String>,
    uploaded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EscalationResolvedPayload {
    id: String,
    status: String,
    resolution_note: String,
    resolved_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_by_display_name: Option<String>,
    resolved_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct EscalationState {
    id: String,
    company: CompanyCode,
    department: String,
    title: String,
    summary: String,
    priority: String,
    status: String,
    pre_order: bool,
    entity_kind: String,
    entity_id: Option<String>,
    customer_id: Option<String>,
    customer_name: Option<String>,
    quote_id: Option<String>,
    assignee_user_id: Option<String>,
    assignee_role: Option<String>,
    sla_hours: u32,
    sla_due_at: DateTime<Utc>,
    created_by: String,
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
    resolved_by: Option<String>,
    resolved_by_display_name: Option<String>,
    resolution_note: Option<String>,
    comments: Vec<EscalationCommentPayload>,
    attachments: Vec<EscalationAttachmentPayload>,
}

fn apply_escalation_events(events: Vec<EventEnvelope>) -> BTreeMap<String, EscalationState> {
    let mut map: BTreeMap<String, EscalationState> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EVENT_CREATED => {
                if let Ok(p) = serde_json::from_value::<EscalationCreatedPayload>(ev.payload) {
                    map.insert(
                        p.id.clone(),
                        EscalationState {
                            id: p.id,
                            company: ev.company,
                            department: p.department,
                            title: p.title,
                            summary: p.summary,
                            priority: p.priority,
                            status: p.status,
                            pre_order: p.pre_order,
                            entity_kind: p.entity_kind,
                            entity_id: p.entity_id,
                            customer_id: p.customer_id,
                            customer_name: p.customer_name,
                            quote_id: p.quote_id,
                            assignee_user_id: p.assignee_user_id,
                            assignee_role: p.assignee_role,
                            sla_hours: p.sla_hours,
                            sla_due_at: p.sla_due_at,
                            created_by: p.created_by,
                            created_by_display_name: p.created_by_display_name,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                            resolved_at: None,
                            resolved_by: None,
                            resolved_by_display_name: None,
                            resolution_note: None,
                            comments: Vec::new(),
                            attachments: Vec::new(),
                        },
                    );
                }
            }
            EVENT_UPDATED => {
                if let Ok(p) = serde_json::from_value::<EscalationUpdatedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.id)
                {
                    if let Some(title) = p.title {
                        st.title = title;
                    }
                    if let Some(summary) = p.summary {
                        st.summary = summary;
                    }
                    if let Some(dept) = p.department {
                        st.department = dept;
                    }
                    if let Some(status) = p.status {
                        if !matches!(status.as_str(), "resolved" | "closed") {
                            st.resolved_at = None;
                            st.resolved_by = None;
                            st.resolved_by_display_name = None;
                        }
                        st.status = status;
                    }
                    if let Some(priority) = p.priority {
                        st.priority = priority;
                    }
                    if let Some(pre_order) = p.pre_order {
                        st.pre_order = pre_order;
                    }
                    if let Some(entity_kind) = p.entity_kind {
                        st.entity_kind = entity_kind;
                    }
                    if p.entity_id_changed {
                        st.entity_id = p.entity_id;
                    }
                    if p.customer_id_changed {
                        st.customer_id = p.customer_id;
                    }
                    if p.customer_name_changed {
                        st.customer_name = p.customer_name;
                    }
                    if p.quote_id_changed {
                        st.quote_id = p.quote_id;
                    }
                    if p.assignee_user_id_changed {
                        st.assignee_user_id = p.assignee_user_id;
                    }
                    if let Some(role) = p.assignee_role {
                        st.assignee_role = Some(role);
                    }
                    if let Some(sla_hours) = p.sla_hours {
                        st.sla_hours = sla_hours;
                    }
                    if let Some(sla_due_at) = p.sla_due_at {
                        st.sla_due_at = sla_due_at;
                    }
                    st.updated_at = p.updated_at;
                }
            }
            EVENT_COMMENT_ADDED => {
                if let Ok(p) = serde_json::from_value::<EscalationCommentPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.escalation_id)
                {
                    st.updated_at = p.created_at;
                    st.comments.push(p);
                }
            }
            EVENT_ATTACHMENT_ADDED => {
                if let Ok(p) = serde_json::from_value::<EscalationAttachmentPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.escalation_id)
                {
                    st.updated_at = p.uploaded_at;
                    st.attachments.push(p);
                }
            }
            EVENT_RESOLVED => {
                if let Ok(p) = serde_json::from_value::<EscalationResolvedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.id)
                {
                    st.status = p.status;
                    st.resolution_note = Some(p.resolution_note);
                    st.resolved_by = Some(p.resolved_by);
                    st.resolved_by_display_name = p.resolved_by_display_name;
                    st.resolved_at = Some(p.resolved_at);
                    st.updated_at = p.resolved_at;
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_escalations(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, EscalationState>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGGREGATE_ESCALATION.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    Ok(apply_escalation_events(events))
}

fn load_single_escalation(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested_company: Option<&str>,
    id: &str,
) -> Result<EscalationState, ApiV2Err> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(ApiV2Err::not_found("Escalation ticket not found"));
    }
    let preferred_co = resolve_company_code(db, principal, requested_company)?;
    let preferred_events = db
        .query(&EventFilter {
            company: Some(preferred_co.clone()),
            aggregate_type: Some(AGGREGATE_ESCALATION.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    if let Some(found) = apply_escalation_events(preferred_events).remove(trimmed) {
        enforce_company_scope(principal, &found.company)?;
        return Ok(found);
    }

    if requested_company.is_none() {
        let all_events = db
            .query(&EventFilter {
                aggregate_type: Some(AGGREGATE_ESCALATION.to_string()),
                aggregate_id: Some(trimmed.to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        if let Some(found) = apply_escalation_events(all_events).remove(trimmed) {
            enforce_company_scope(principal, &found.company)?;
            return Ok(found);
        }
    }

    Err(ApiV2Err::not_found(format!(
        "Escalation '{trimmed}' was not found"
    )))
}

fn hydrate_comment_json(c: &EscalationCommentPayload, members: &[TenantMemberView]) -> Value {
    let (author_name, author_email) =
        resolve_member_display(members, &c.author_user_id, c.author_display_name.as_deref());
    json!({
        "id": c.id,
        "escalation_id": c.escalation_id,
        "parent_comment_id": c.parent_comment_id,
        "body": c.body,
        "internal_only": c.internal_only,
        "author_user_id": c.author_user_id,
        "author_name": author_name,
        "author_email": author_email,
        "created_at": c.created_at,
    })
}

fn hydrate_attachment_json(
    a: &EscalationAttachmentPayload,
    tenant: &str,
    members: &[TenantMemberView],
) -> Value {
    let (uploaded_by_name, _) =
        resolve_member_display(members, &a.uploaded_by, a.uploaded_by_display_name.as_deref());
    json!({
        "id": a.id,
        "escalation_id": a.escalation_id,
        "file_id": a.file_id,
        "filename": a.filename,
        "mime_type": a.mime_type,
        "byte_size": a.byte_size,
        "label": a.label,
        "uploaded_by": a.uploaded_by,
        "uploaded_by_name": uploaded_by_name,
        "uploaded_at": a.uploaded_at,
        "download_url": format!("/api/v2/tenants/{tenant}/files/{}", a.file_id),
    })
}

fn compute_sla(st: &EscalationState, now: DateTime<Utc>) -> (bool, f64) {
    let is_terminal = matches!(st.status.as_str(), "resolved" | "closed");
    let is_overdue = !is_terminal && now > st.sla_due_at;
    let remaining_hours = round_1dp((st.sla_due_at - now).num_seconds() as f64 / 3600.0);
    (is_overdue, remaining_hours)
}

fn hydrate_ticket_json(
    st: &EscalationState,
    tenant: &str,
    members: &[TenantMemberView],
    include_details: bool,
    now: DateTime<Utc>,
) -> Value {
    let (is_overdue, hours_remaining) = compute_sla(st, now);
    let (created_by_name, created_by_email) =
        resolve_member_display(members, &st.created_by, st.created_by_display_name.as_deref());
    let (assignee_user_name, assignee_user_email) = match st.assignee_user_id.as_deref() {
        Some(uid) => {
            let (name, email) = resolve_member_display(members, uid, None);
            (Some(name), email)
        }
        None => (None, None),
    };
    let resolved_by_name = st.resolved_by.as_deref().map(|uid| {
        resolve_member_display(members, uid, st.resolved_by_display_name.as_deref()).0
    });

    let mut obj = json!({
        "id": st.id,
        "company": st.company.as_str(),
        "department": st.department,
        "title": st.title,
        "summary": st.summary,
        "status": st.status,
        "priority": st.priority,
        "pre_order": st.pre_order,
        "entity_kind": st.entity_kind,
        "entity_id": st.entity_id,
        "customer_id": st.customer_id,
        "customer_name": st.customer_name,
        "quote_id": st.quote_id,
        "assignee_user_id": st.assignee_user_id,
        "assignee_user_name": assignee_user_name,
        "assignee_user_email": assignee_user_email,
        "assignee_role": st.assignee_role,
        "created_by": st.created_by,
        "created_by_name": created_by_name,
        "created_by_email": created_by_email,
        "created_at": st.created_at,
        "updated_at": st.updated_at,
        "sla_hours": st.sla_hours,
        "sla_due_at": st.sla_due_at,
        "is_overdue": is_overdue,
        "hours_remaining": hours_remaining,
        "comment_count": st.comments.len(),
        "attachment_count": st.attachments.len(),
        "resolved_at": st.resolved_at,
        "resolved_by": st.resolved_by,
        "resolved_by_name": resolved_by_name,
        "resolution_note": st.resolution_note,
    });

    if include_details && let Some(map) = obj.as_object_mut() {
        let mut sorted_comments = st.comments.clone();
        sorted_comments.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        let comments_json: Vec<Value> = sorted_comments
            .iter()
            .map(|c| hydrate_comment_json(c, members))
            .collect();

        let mut sorted_attachments = st.attachments.clone();
        sorted_attachments
            .sort_by(|a, b| a.uploaded_at.cmp(&b.uploaded_at).then(a.id.cmp(&b.id)));
        let attachments_json: Vec<Value> = sorted_attachments
            .iter()
            .map(|a| hydrate_attachment_json(a, tenant, members))
            .collect();

        let assignees_json: Vec<Value> = members
            .iter()
            .filter(|m| m.is_active)
            .map(|m| {
                let role_labels: Vec<&'static str> =
                    m.roles.iter().copied().map(format_friendly_role).collect();
                json!({
                    "user_id": m.user_id,
                    "display_name": m.display_name,
                    "email": m.email,
                    "roles": m.roles,
                    "role_labels": role_labels,
                })
            })
            .collect();

        map.insert("comments".to_string(), Value::Array(comments_json));
        map.insert("attachments".to_string(), Value::Array(attachments_json));
        map.insert(
            "available_assignees".to_string(),
            Value::Array(assignees_json),
        );
    }

    obj
}

// ============================================================================
// Request & Query DTOs
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ListEscalationsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    department: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    assignee_user_id: Option<String>,
    #[serde(default)]
    assignee_role: Option<String>,
    #[serde(default)]
    entity_kind: Option<String>,
    #[serde(default)]
    entity_id: Option<String>,
    #[serde(default)]
    overdue_only: bool,
    #[serde(default)]
    pre_order_only: bool,
    #[serde(default)]
    mine: bool,
}

#[derive(Debug, Default, Deserialize)]
struct SingleCompanyQuery {
    #[serde(default)]
    company: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateEscalationBody {
    #[serde(default)]
    company: Option<String>,
    department: String,
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    sla_hours: Option<u32>,
    #[serde(default)]
    sla_due_at: Option<String>,
    #[serde(default)]
    pre_order: bool,
    #[serde(default)]
    entity_kind: Option<String>,
    #[serde(default)]
    entity_id: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    customer_name: Option<String>,
    #[serde(default)]
    quote_id: Option<String>,
    #[serde(default)]
    assignee_user_id: Option<String>,
    #[serde(default)]
    assignee_role: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PatchEscalationBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    department: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    pre_order: Option<bool>,
    #[serde(default)]
    entity_kind: Option<String>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    entity_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    customer_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    customer_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    quote_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    assignee_user_id: Option<Option<String>>,
    #[serde(default)]
    assignee_role: Option<String>,
    #[serde(default)]
    sla_hours: Option<u32>,
    #[serde(default)]
    sla_due_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AddCommentBody {
    #[serde(default)]
    company: Option<String>,
    body: String,
    #[serde(default)]
    parent_comment_id: Option<String>,
    #[serde(default)]
    internal_only: bool,
}

#[derive(Debug, Deserialize)]
struct AddAttachmentBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    content_base64: Option<String>,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResolveEscalationBody {
    #[serde(default)]
    company: Option<String>,
    resolution_note: String,
    #[serde(default)]
    status: Option<String>,
}

// ============================================================================
// Route Handlers
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/escalations`
async fn list_escalations(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListEscalationsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let dept_filter = match trim_opt(query.department.as_deref()) {
        Some(raw) => Some(parse_department(&raw)?),
        None => None,
    };
    let status_filter = match trim_opt(query.status.as_deref()) {
        Some(raw) => Some(parse_status(&raw)?),
        None => None,
    };
    let priority_filter = match trim_opt(query.priority.as_deref()) {
        Some(raw) => Some(parse_priority(&raw)?),
        None => None,
    };
    let entity_kind_filter = match trim_opt(query.entity_kind.as_deref()) {
        Some(raw) => Some(parse_entity_kind(&raw)?),
        None => None,
    };
    let entity_id_filter = trim_opt(query.entity_id.as_deref());
    let assignee_user_filter = trim_opt(query.assignee_user_id.as_deref());
    let assignee_role_filter = match trim_opt(query.assignee_role.as_deref()) {
        Some(raw) => Some(format_friendly_role(parse_member_role(&raw)?)),
        None => None,
    };

    let members = load_tenant_members_view(&state, &tenant)?;
    let caller_role_labels: Vec<&'static str> = principal
        .actor
        .roles
        .iter()
        .copied()
        .map(format_friendly_role)
        .collect();
    let now = Utc::now();

    let all_tickets = load_company_escalations(&db, &company)?;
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
        .filter(|t| !query.pre_order_only || t.pre_order || t.entity_kind == "pre_order")
        .filter(|t| {
            if !query.overdue_only {
                return true;
            }
            compute_sla(t, now).0
        })
        .filter(|t| {
            if !query.mine {
                return true;
            }
            let assigned_to_me = t.assignee_user_id.as_deref() == Some(principal.actor.id.as_str());
            let created_by_me = t.created_by == principal.actor.id;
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
            .then_with(|| {
                priority_sort_rank(&a.priority).cmp(&priority_sort_rank(&b.priority))
            })
            .then_with(|| a.sla_due_at.cmp(&b.sla_due_at))
            .then_with(|| b.created_at.cmp(&a.created_at))
    });

    let mut overdue_count = 0usize;
    let mut pre_order_count = 0usize;
    let mut finance_count = 0usize;
    let mut engineering_count = 0usize;
    let mut operations_count = 0usize;
    let mut quality_count = 0usize;
    let mut sales_count = 0usize;

    let escalations: Vec<Value> = filtered
        .iter()
        .map(|t| {
            if compute_sla(t, now).0 {
                overdue_count += 1;
            }
            if t.pre_order || t.entity_kind == "pre_order" {
                pre_order_count += 1;
            }
            match t.department.as_str() {
                "finance" => finance_count += 1,
                "engineering" => engineering_count += 1,
                "operations" => operations_count += 1,
                "quality" => quality_count += 1,
                "sales" => sales_count += 1,
                _ => {}
            }
            hydrate_ticket_json(t, &tenant, &members, false, now)
        })
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "total": escalations.len(),
        "overdue_count": overdue_count,
        "pre_order_count": pre_order_count,
        "department_counts": {
            "finance": finance_count,
            "engineering": engineering_count,
            "operations": operations_count,
            "quality": quality_count,
            "sales": sales_count,
        },
        "escalations": escalations,
    }))
}

/// `POST /api/v2/tenants/{tenant}/escalations`
async fn create_escalation(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_escalation_human_write(&principal)?;

    let req: CreateEscalationBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_company_scope(&principal, &company)?;

    let department = parse_department(&req.department)?;
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err(ApiV2Err::validation("Escalation title must not be empty"));
    }
    let summary = req.summary.trim().to_string();
    let priority = match trim_opt(req.priority.as_deref()) {
        Some(raw) => parse_priority(&raw)?,
        None => "normal",
    };

    let sla_hours = match req.sla_hours {
        Some(0) => {
            return Err(ApiV2Err::validation(
                "SLA target hours must be at least 1 hour",
            ));
        }
        Some(h) => h,
        None => default_sla_hours_for_priority(priority),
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

    let members = load_tenant_members_view(&state, &tenant)?;
    let assignee_user_id = match trim_opt(req.assignee_user_id.as_deref()) {
        Some(raw) => Some(find_active_member(&members, &raw)?.user_id.clone()),
        None => None,
    };
    let assignee_role = match trim_opt(req.assignee_role.as_deref()) {
        Some(raw) => Some(format_friendly_role(parse_member_role(&raw)?).to_string()),
        None => Some(default_role_for_department(department).to_string()),
    };

    let seq = db
        .next_sequence(&format!("ESC-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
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
        created_by: principal.actor.id.clone(),
        created_by_display_name: Some(principal.display_name.clone()),
        created_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        ESCALATION_WRITER_ID,
        AGGREGATE_ESCALATION,
        &id,
        EVENT_CREATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing escalation event: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EVENT_CREATED,
            "company": company.as_str(),
            "escalation_id": id,
            "department": department,
            "priority": priority,
            "pre_order": pre_order,
            "actor": principal.actor.id,
        }),
    );

    let ticket = load_single_escalation(&db, &principal, Some(company.as_str()), &id)?;
    created_v2(hydrate_ticket_json(&ticket, &tenant, &members, true, Utc::now()))
}

/// `GET /api/v2/tenants/{tenant}/escalations/{id}`
async fn get_escalation(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<SingleCompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let ticket = load_single_escalation(&db, &principal, query.company.as_deref(), &id)?;
    enforce_tenant_read(&principal, &ticket.company)?;

    let members = load_tenant_members_view(&state, &tenant)?;
    ok_v2(hydrate_ticket_json(&ticket, &tenant, &members, true, Utc::now()))
}

/// `PATCH /api/v2/tenants/{tenant}/escalations/{id}`
async fn patch_escalation(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_escalation_human_write(&principal)?;

    let req: PatchEscalationBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let existing = load_single_escalation(&db, &principal, req.company.as_deref(), &id)?;
    let company = existing.company.clone();
    enforce_company_scope(&principal, &company)?;

    let members = load_tenant_members_view(&state, &tenant)?;

    let title = match req.title {
        Some(t) => {
            let trimmed = t.trim().to_string();
            if trimmed.is_empty() {
                return Err(ApiV2Err::validation("Escalation title must not be empty"));
            }
            Some(trimmed)
        }
        None => None,
    };
    let summary = req.summary.map(|s| s.trim().to_string());
    let department = match trim_opt(req.department.as_deref()) {
        Some(raw) => Some(parse_department(&raw)?.to_string()),
        None => None,
    };
    let status = match trim_opt(req.status.as_deref()) {
        Some(raw) => Some(parse_status(&raw)?.to_string()),
        None => None,
    };
    let priority = match trim_opt(req.priority.as_deref()) {
        Some(raw) => Some(parse_priority(&raw)?.to_string()),
        None => None,
    };
    let entity_kind = match trim_opt(req.entity_kind.as_deref()) {
        Some(raw) => Some(parse_entity_kind(&raw)?.to_string()),
        None => None,
    };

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
            let member = find_active_member(&members, &raw)?;
            (true, Some(member.user_id.clone()))
        }
    };

    let assignee_role = match trim_opt(req.assignee_role.as_deref()) {
        Some(raw) => Some(format_friendly_role(parse_member_role(&raw)?).to_string()),
        None => None,
    };

    if req.sla_hours == Some(0) {
        return Err(ApiV2Err::validation(
            "SLA target hours must be at least 1 hour",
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
        updated_by: principal.actor.id.clone(),
        updated_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        ESCALATION_WRITER_ID,
        AGGREGATE_ESCALATION,
        &existing.id,
        EVENT_UPDATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing escalation update: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EVENT_UPDATED,
            "company": company.as_str(),
            "escalation_id": existing.id,
            "actor": principal.actor.id,
        }),
    );

    let updated = load_single_escalation(&db, &principal, Some(company.as_str()), &existing.id)?;
    ok_v2(hydrate_ticket_json(&updated, &tenant, &members, true, Utc::now()))
}

/// `POST /api/v2/tenants/{tenant}/escalations/{id}/comments`
async fn post_escalation_comment(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_escalation_human_write(&principal)?;

    let req: AddCommentBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let existing = load_single_escalation(&db, &principal, req.company.as_deref(), &id)?;
    let company = existing.company.clone();
    enforce_company_scope(&principal, &company)?;

    let comment_body = req.body.trim().to_string();
    if comment_body.is_empty() {
        return Err(ApiV2Err::validation("Comment body must not be empty"));
    }

    let parent_comment_id = trim_opt(req.parent_comment_id.as_deref());
    if let Some(ref pid) = parent_comment_id
        && !existing.comments.iter().any(|c| &c.id == pid)
    {
        return Err(ApiV2Err::validation(format!(
            "Parent comment '{pid}' does not exist on escalation '{}'",
            existing.id
        )));
    }

    let seq = db
        .next_sequence(&format!("ESCCMT-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let comment_id = format!("CMT-{seq:05}");
    let now = Utc::now();

    let payload = EscalationCommentPayload {
        id: comment_id.clone(),
        escalation_id: existing.id.clone(),
        parent_comment_id,
        body: comment_body,
        internal_only: req.internal_only,
        author_user_id: principal.actor.id.clone(),
        author_display_name: Some(principal.display_name.clone()),
        created_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        ESCALATION_WRITER_ID,
        AGGREGATE_ESCALATION,
        &existing.id,
        EVENT_COMMENT_ADDED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing escalation comment: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EVENT_COMMENT_ADDED,
            "company": company.as_str(),
            "escalation_id": existing.id,
            "comment_id": comment_id,
            "actor": principal.actor.id,
        }),
    );

    let members = load_tenant_members_view(&state, &tenant)?;
    let updated = load_single_escalation(&db, &principal, Some(company.as_str()), &existing.id)?;
    created_v2(json!({
        "comment": hydrate_comment_json(&payload, &members),
        "escalation": hydrate_ticket_json(&updated, &tenant, &members, true, Utc::now()),
    }))
}

/// `POST /api/v2/tenants/{tenant}/escalations/{id}/attachments`
async fn post_escalation_attachment(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_escalation_human_write(&principal)?;

    let req: AddAttachmentBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let existing = load_single_escalation(&db, &principal, req.company.as_deref(), &id)?;
    let company = existing.company.clone();
    enforce_company_scope(&principal, &company)?;

    let now = Utc::now();
    let label = trim_opt(req.label.as_deref());

    let (file_id, filename, mime_type, byte_size) = if let Some(raw_b64) =
        trim_opt(req.content_base64.as_deref())
    {
        let fname = sanitize_filename(req.filename.as_deref().unwrap_or(""))?;
        let mime = infer_mime_type(&fname, req.mime_type.as_deref());
        let bytes = decode_attachment_base64(&raw_b64)?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));

        let files_dir = state
            .tenants
            .tenant_dir(&tenant)
            .map_err(map_erp_err_v2)?
            .join("files");
        std::fs::create_dir_all(&files_dir)
            .map_err(|e| ApiV2Err::internal(format!("creating tenant files directory: {e}")))?;
        let blob_path = files_dir.join(&sha256);
        if !blob_path.exists() {
            std::fs::write(&blob_path, &bytes)
                .map_err(|e| ApiV2Err::internal(format!("storing attachment file: {e}")))?;
        }

        let fseq = db
            .next_sequence(&format!("FILE-{}", company.as_str()))
            .map_err(map_erp_err_v2)?;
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
            uploaded_by: principal.actor.id.clone(),
            created_at: now.to_rfc3339(),
            doc_number: None,
            revision: None,
            pdm_state: "in_work".to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        };
        db.insert_tenant_file(&row).map_err(map_erp_err_v2)?;
        (fid, fname, mime, size)
    } else if let Some(fid) = trim_opt(req.file_id.as_deref()) {
        let row = db
            .get_tenant_file(&fid)
            .map_err(map_erp_err_v2)?
            .filter(|r| r.company == company)
            .ok_or_else(|| ApiV2Err::not_found(format!("File '{fid}' was not found")))?;
        (row.file_id, row.filename, row.mime_type, row.size_bytes)
    } else {
        return Err(ApiV2Err::validation(
            "Provide either an existing 'file_id' or inline 'filename' and 'content_base64'",
        ));
    };

    let aseq = db
        .next_sequence(&format!("ESCATT-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let att_id = format!("ATT-{aseq:05}");

    let payload = EscalationAttachmentPayload {
        id: att_id.clone(),
        escalation_id: existing.id.clone(),
        file_id,
        filename,
        mime_type,
        byte_size,
        label,
        uploaded_by: principal.actor.id.clone(),
        uploaded_by_display_name: Some(principal.display_name.clone()),
        uploaded_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        ESCALATION_WRITER_ID,
        AGGREGATE_ESCALATION,
        &existing.id,
        EVENT_ATTACHMENT_ADDED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing escalation attachment: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EVENT_ATTACHMENT_ADDED,
            "company": company.as_str(),
            "escalation_id": existing.id,
            "attachment_id": att_id,
            "actor": principal.actor.id,
        }),
    );

    let members = load_tenant_members_view(&state, &tenant)?;
    let updated = load_single_escalation(&db, &principal, Some(company.as_str()), &existing.id)?;
    created_v2(json!({
        "attachment": hydrate_attachment_json(&payload, &tenant, &members),
        "escalation": hydrate_ticket_json(&updated, &tenant, &members, true, Utc::now()),
    }))
}

/// `POST /api/v2/tenants/{tenant}/escalations/{id}/resolve`
async fn post_escalation_resolve(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_escalation_human_write(&principal)?;

    let req: ResolveEscalationBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let existing = load_single_escalation(&db, &principal, req.company.as_deref(), &id)?;
    let company = existing.company.clone();
    enforce_company_scope(&principal, &company)?;

    let resolution_note = req.resolution_note.trim().to_string();
    if resolution_note.is_empty() {
        return Err(ApiV2Err::validation(
            "A resolution note is required when resolving an escalation",
        ));
    }
    let status = match trim_opt(req.status.as_deref()) {
        None => "resolved",
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "resolved" => "resolved",
            "closed" => "closed",
            other => {
                return Err(ApiV2Err::validation(format!(
                    "Invalid resolve status '{other}'. Choose 'resolved' or 'closed'."
                )));
            }
        },
    };

    let now = Utc::now();
    let payload = EscalationResolvedPayload {
        id: existing.id.clone(),
        status: status.to_string(),
        resolution_note,
        resolved_by: principal.actor.id.clone(),
        resolved_by_display_name: Some(principal.display_name.clone()),
        resolved_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        ESCALATION_WRITER_ID,
        AGGREGATE_ESCALATION,
        &existing.id,
        EVENT_RESOLVED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing escalation resolution: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EVENT_RESOLVED,
            "company": company.as_str(),
            "escalation_id": existing.id,
            "status": status,
            "actor": principal.actor.id,
        }),
    );

    let members = load_tenant_members_view(&state, &tenant)?;
    let updated = load_single_escalation(&db, &principal, Some(company.as_str()), &existing.id)?;
    ok_v2(hydrate_ticket_json(&updated, &tenant, &members, true, Utc::now()))
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn req_json_cookie(
        app: &Router,
        method: Method,
        uri: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, cookie);
        let req_body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn req_raw_bearer(
        app: &Router,
        method: Method,
        uri: &str,
        bearer: &str,
        raw_body: &str,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(raw_body.as_bytes().to_vec()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn escalation_pre_order_lifecycle_comments_attachments_resolve_and_rbac() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@esc.example", "Morgan Admin", "AdminPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sam@esc.example", "Sam Sales", "SalesPass!2026")
            .unwrap();
        let eng = state
            .auth
            .register_user("elena@esc.example", "Elena Engineer", "EngPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("aud@esc.example", "Alex Auditor", "AudPass!2026")
            .unwrap();

        let admin_sess = state
            .auth
            .authenticate_password("admin@esc.example", "AdminPass!2026")
            .unwrap();
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);
        let app = v2_router(state.clone());

        let (st_t, t_json) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "esc-hub",
                "legal_name": "Escalation Hub Inc",
                "company_code": "US01",
                "business_profile": "cnc_job_shop",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_json}");

        state
            .auth
            .grant_membership(&sales.user_id, "esc-hub", vec![Role::SalesRep], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&eng.user_id, "esc-hub", vec![Role::Engineer], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&auditor.user_id, "esc-hub", vec![Role::Auditor], vec![], vec![])
            .unwrap();

        let agent_tok = state
            .auth
            .mint_agent_token(&admin.user_id, "esc-hub", "triage-bot", vec![], vec![], None)
            .unwrap();

        let sales_sess = state
            .auth
            .authenticate_password("sam@esc.example", "SalesPass!2026")
            .unwrap();
        let sales_cookie = format!("{SESSION_COOKIE_NAME}={}", sales_sess.raw_token);
        let eng_sess = state
            .auth
            .authenticate_password("elena@esc.example", "EngPass!2026")
            .unwrap();
        let eng_cookie = format!("{SESSION_COOKIE_NAME}={}", eng_sess.raw_token);
        let aud_sess = state
            .auth
            .authenticate_password("aud@esc.example", "AudPass!2026")
            .unwrap();
        let aud_cookie = format!("{SESSION_COOKIE_NAME}={}", aud_sess.raw_token);

        // 1. Agent & Auditor blocked with 403 BEFORE JSON body parse (even on invalid JSON!).
        let (st_agent, _) = req_raw_bearer(
            &app,
            Method::POST,
            "/api/v2/tenants/esc-hub/escalations",
            &agent_tok.raw_token,
            "{not valid json",
        )
        .await;
        assert_eq!(st_agent, StatusCode::FORBIDDEN);

        let aud_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/tenants/esc-hub/escalations")
            .header(header::COOKIE, &aud_cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{broken"))
            .unwrap();
        let aud_resp = app.clone().oneshot(aud_req).await.unwrap();
        assert_eq!(aud_resp.status(), StatusCode::FORBIDDEN);

        // 2. Reject unknown assignee with 422.
        let (st_bad_assignee, _) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/esc-hub/escalations",
            &sales_cookie,
            Some(json!({
                "department": "engineering",
                "title": "Need custom tolerance review",
                "pre_order": true,
                "assignee_user_id": "nobody@esc.example"
            })),
        )
        .await;
        assert_eq!(st_bad_assignee, StatusCode::UNPROCESSABLE_ENTITY);

        // 3. Sales creates a pre-order escalation (no SO required!) assigned by email to Elena.
        let (st_create, created) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/esc-hub/escalations",
            &sales_cookie,
            Some(json!({
                "department": "engineering",
                "title": "Confirm 7075-T6 wall thickness before quoting",
                "summary": "Prospect requests 1.2mm rib on 5-axis housing",
                "priority": "urgent",
                "pre_order": true,
                "customer_name": "Orbital Robotics",
                "quote_id": "QT-2026-0009",
                "assignee_user_id": "elena@esc.example"
            })),
        )
        .await;
        assert_eq!(st_create, StatusCode::CREATED, "{created}");
        let esc_id = created["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["data"]["pre_order"], true);
        assert_eq!(created["data"]["entity_kind"], "pre_order");
        assert_eq!(created["data"]["sla_hours"], 4);
        assert_eq!(created["data"]["assignee_user_name"], "Elena Engineer");
        assert_eq!(created["data"]["assignee_user_email"], "elena@esc.example");
        assert_eq!(created["data"]["created_by_name"], "Sam Sales");
        assert_eq!(created["data"]["assignee_role"], "engineer");

        // 4. Create an overdue finance escalation to test overdue_only + department_counts.
        let past_due = (Utc::now() - Duration::hours(5)).to_rfc3339();
        let (st_fin, fin_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/esc-hub/escalations",
            &sales_cookie,
            Some(json!({
                "department": "finance",
                "title": "Credit limit review for Orbital Robotics",
                "priority": "high",
                "entity_kind": "customer",
                "entity_id": "CUST-01",
                "sla_due_at": past_due
            })),
        )
        .await;
        assert_eq!(st_fin, StatusCode::CREATED, "{fin_res}");
        assert_eq!(fin_res["data"]["is_overdue"], true);

        // 5. List with department_counts & filters.
        let (st_list, list_res) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/esc-hub/escalations",
            &aud_cookie,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        assert_eq!(list_res["data"]["total"], 2);
        assert_eq!(list_res["data"]["overdue_count"], 1);
        assert_eq!(list_res["data"]["pre_order_count"], 1);
        assert_eq!(list_res["data"]["department_counts"]["engineering"], 1);
        assert_eq!(list_res["data"]["department_counts"]["finance"], 1);

        let (st_over, over_res) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/esc-hub/escalations?overdue_only=true",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_over, StatusCode::OK);
        assert_eq!(over_res["data"]["total"], 1);

        // 6. Add threaded comments + invalid parent check.
        let (st_c1, c1_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}/comments"),
            &eng_cookie,
            Some(json!({
                "body": "1.2mm rib is feasible with 2-flute ball endmill.",
                "internal_only": true
            })),
        )
        .await;
        assert_eq!(st_c1, StatusCode::CREATED, "{c1_res}");
        let c1_id = c1_res["data"]["comment"]["id"].as_str().unwrap().to_string();
        assert_eq!(c1_res["data"]["comment"]["author_name"], "Elena Engineer");

        let (st_bad_parent, _) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}/comments"),
            &sales_cookie,
            Some(json!({
                "body": "Reply to ghost",
                "parent_comment_id": "CMT-99999"
            })),
        )
        .await;
        assert_eq!(st_bad_parent, StatusCode::UNPROCESSABLE_ENTITY);

        let (st_c2, c2_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}/comments"),
            &sales_cookie,
            Some(json!({
                "body": "Thanks! Adding 25 minutes cycle time to the quote.",
                "parent_comment_id": c1_id
            })),
        )
        .await;
        assert_eq!(st_c2, StatusCode::CREATED, "{c2_res}");
        assert_eq!(c2_res["data"]["escalation"]["comment_count"], 2);

        // 7. Inline base64 attachment upload + existing file_id attach.
        let (st_att, att_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}/attachments"),
            &eng_cookie,
            Some(json!({
                "filename": "rib-fea-notes.txt",
                "content_base64": "MS4ybW0gcmliIHBhc3NlZCBGRUEgYXQgMnggbG9hZA==",
                "label": "FEA Check"
            })),
        )
        .await;
        assert_eq!(st_att, StatusCode::CREATED, "{att_res}");
        let file_id = att_res["data"]["attachment"]["file_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(att_res["data"]["attachment"]["uploaded_by_name"], "Elena Engineer");
        assert_eq!(
            att_res["data"]["attachment"]["download_url"],
            format!("/api/v2/tenants/esc-hub/files/{file_id}")
        );

        // 8. PATCH ticket: link pre-order escalation to newly created SO and clear assignee with null.
        let (st_patch, patch_res) = req_json_cookie(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}"),
            &sales_cookie,
            Some(json!({
                "status": "in_progress",
                "entity_kind": "sales_order",
                "entity_id": "SO-2026-0042",
                "assignee_user_id": null
            })),
        )
        .await;
        assert_eq!(st_patch, StatusCode::OK, "{patch_res}");
        assert_eq!(patch_res["data"]["entity_kind"], "sales_order");
        assert_eq!(patch_res["data"]["entity_id"], "SO-2026-0042");
        assert_eq!(patch_res["data"]["pre_order"], false);
        assert!(patch_res["data"]["assignee_user_id"].is_null());

        // 9. Resolve escalation and verify GET detail persistence replay.
        let (st_res, res_json) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}/resolve"),
            &eng_cookie,
            Some(json!({
                "resolution_note": "Approved 1.2mm rib geometry and linked to SO-2026-0042."
            })),
        )
        .await;
        assert_eq!(st_res, StatusCode::OK, "{res_json}");
        assert_eq!(res_json["data"]["status"], "resolved");
        assert_eq!(res_json["data"]["resolved_by_name"], "Elena Engineer");
        assert_eq!(res_json["data"]["is_overdue"], false);

        let (st_get, get_json) = req_json_cookie(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}"),
            &aud_cookie,
            None,
        )
        .await;
        assert_eq!(st_get, StatusCode::OK, "{get_json}");
        assert_eq!(get_json["data"]["comments"].as_array().unwrap().len(), 2);
        assert_eq!(get_json["data"]["attachments"].as_array().unwrap().len(), 1);
        assert!(get_json["data"]["available_assignees"].as_array().unwrap().len() >= 3);

        // 10. Attach existing file_id & verify 404 for unknown escalation.
        let (st_att2, att2_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/esc-hub/escalations/{esc_id}/attachments"),
            &sales_cookie,
            Some(json!({
                "file_id": file_id,
                "label": "Referenced FEA Check"
            })),
        )
        .await;
        assert_eq!(st_att2, StatusCode::CREATED, "{att2_res}");
        assert_eq!(att2_res["data"]["escalation"]["attachment_count"], 2);

        let (st_missing, _) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/esc-hub/escalations/ESC-99999",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_missing, StatusCode::NOT_FOUND);
    }
}
