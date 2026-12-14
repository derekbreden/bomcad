//! Cross-department escalation engine backed by a tenant's [`bomcad_platform_db::TenantDb`].

#![forbid(unsafe_code)]

pub mod engine;
mod events;
pub mod model;

pub use engine::{EscalationContext, EscalationEngine};
pub use events::{
    AGGREGATE_ESCALATION, EVENT_ATTACHMENT_ADDED, EVENT_COMMENT_ADDED, EVENT_CREATED,
    EVENT_RESOLVED, EVENT_UPDATED,
};
pub use model::{
    AddAttachmentRequest, AddAttachmentResponse, AddCommentRequest, AddCommentResponse,
    AssigneeOption, CreateEscalationRequest, DepartmentCounts, EscalationAttachment,
    EscalationComment, EscalationListFilter, EscalationListResponse, EscalationView,
    MAX_ATTACHMENT_BYTES, MemberDirectoryEntry, ResolveEscalationRequest, UpdateEscalationRequest,
};
