//! Issue tracking engine for Bomcad.
//!
//! Stores projects, workflows, sprints, issues, comments, cross-domain links, attachments,
//! and activity logs directly inside each company's [`bomcad_platform_db::TenantDb`].

#![forbid(unsafe_code)]

mod board;
mod budgets;
pub use budgets::{AdjustPurchaseBudgetRequest, BudgetEntry, BudgetPurchase, PurchaseBudget};
mod delivery;
pub use delivery::{
    Deployment, RecordDeploymentRequest, RecordReplyRequest, ReleaseDelivery, ReleaseFollowUps,
    ReportFollowUp, ReportReply,
};
pub mod engine;
mod fit;
mod items;
pub mod model;
mod projects;
mod purchase;
pub mod query;
mod relations;
mod release;
pub use release::{DecideReleaseRequest, ReleaseDecision, ReleaseReview, ReleaseTicket};
mod review;
pub mod schema;
mod store;
mod support;
pub use support::{ContactAction, RecordContactRequest, ReturnAction};
pub mod workflow;

pub use engine::IssueEngine;
pub use fit::{FitBody, FitSnapshot, FitVerification};
pub use relations::LinkedIssue;
pub use review::require_study_approval;
pub use model::{
    AddAttachmentRequest, AddCommentRequest, AddLinkRequest, BoardColumn, BoardKind, BoardView,
    CompleteSprintRequest, CreateIssueRequest, CreateProjectRequest, CreateSprintRequest, Issue,
    IssueActivity, IssueAttachment, IssueAttachmentMeta, IssueComment, IssueDetail, IssueFilter,
    IssueLink, IssuePage, IssueProject, IssueRelation, IssueType, LinkTarget, LinkedEntityKind,
    MAX_ATTACHMENT_BYTES, Priority, ProjectMetrics, Resolution, Sprint, SprintCompletionReport,
    SprintState, SprintVelocityEntry, StatusCategory, TransitionIssueRequest, UpdateIssueRequest,
    UpdateProjectRequest, Workflow, WorkflowPreset, WorkflowStatus, WorkflowTransition,
};
pub use schema::{ISSUES_SCHEMA_SQL, ensure_issues_schema};
pub use workflow::{
    ValidatedTransition, allowed_transitions, preset_workflow,
    validate_transition, validate_workflow,
};
