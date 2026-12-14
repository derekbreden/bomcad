use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyCode, EventEnvelope};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const ESCALATION_WRITER_ID: &str = "bomcad-escalations";
pub const AGGREGATE_ESCALATION: &str = "escalation";
pub const EVENT_CREATED: &str = "escalation.created";
pub const EVENT_UPDATED: &str = "escalation.updated";
pub const EVENT_COMMENT_ADDED: &str = "escalation.comment_added";
pub const EVENT_ATTACHMENT_ADDED: &str = "escalation.attachment_added";
pub const EVENT_RESOLVED: &str = "escalation.resolved";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EscalationCreatedPayload {
    pub id: String,
    pub department: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    pub priority: String,
    pub status: String,
    #[serde(default)]
    pub pre_order: bool,
    pub entity_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_role: Option<String>,
    pub sla_hours: u32,
    pub sla_due_at: DateTime<Utc>,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_display_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EscalationUpdatedPayload {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_order: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_kind: Option<String>,
    #[serde(default)]
    pub entity_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub customer_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub customer_name_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_name: Option<String>,
    #[serde(default)]
    pub quote_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    #[serde(default)]
    pub assignee_user_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sla_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sla_due_at: Option<DateTime<Utc>>,
    pub updated_by: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EscalationCommentPayload {
    pub id: String,
    pub escalation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_comment_id: Option<String>,
    pub body: String,
    #[serde(default)]
    pub internal_only: bool,
    pub author_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_display_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EscalationAttachmentPayload {
    pub id: String,
    pub escalation_id: String,
    pub file_id: String,
    pub filename: String,
    pub mime_type: String,
    pub byte_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub uploaded_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploaded_by_display_name: Option<String>,
    pub uploaded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EscalationResolvedPayload {
    pub id: String,
    pub status: String,
    pub resolution_note: String,
    pub resolved_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by_display_name: Option<String>,
    pub resolved_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub(crate) struct EscalationState {
    pub id: String,
    pub company: CompanyCode,
    pub department: String,
    pub title: String,
    pub summary: String,
    pub priority: String,
    pub status: String,
    pub pre_order: bool,
    pub entity_kind: String,
    pub entity_id: Option<String>,
    pub customer_id: Option<String>,
    pub customer_name: Option<String>,
    pub quote_id: Option<String>,
    pub assignee_user_id: Option<String>,
    pub assignee_role: Option<String>,
    pub sla_hours: u32,
    pub sla_due_at: DateTime<Utc>,
    pub created_by: String,
    pub created_by_display_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<String>,
    pub resolved_by_display_name: Option<String>,
    pub resolution_note: Option<String>,
    pub comments: Vec<EscalationCommentPayload>,
    pub attachments: Vec<EscalationAttachmentPayload>,
}

/// Folds canonical escalation events into current ticket state keyed by escalation ID.
pub(crate) fn fold_events(events: Vec<EventEnvelope>) -> BTreeMap<String, EscalationState> {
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
