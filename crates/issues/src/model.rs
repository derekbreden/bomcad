use std::collections::BTreeMap;

use bomcad_erp_core::CompanyCode;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Maximum binary attachment payload size accepted per issue attachment (10 MiB).
pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// Planning style of an issue project board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    Kanban,
    Scrum,
}

impl BoardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kanban => "kanban",
            Self::Scrum => "scrum",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "kanban" => Some(Self::Kanban),
            "scrum" => Some(Self::Scrum),
            _ => None,
        }
    }
}

/// High-level workflow status rollup used for board progress, burndown, and velocity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusCategory {
    Todo,
    InProgress,
    Done,
}

impl StatusCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::Done => "done",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "todo" => Some(Self::Todo),
            "in_progress" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// Built-in workflow presets available when creating a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowPreset {
    Service,
    Standard,
    EngineeringQuality,
    Capex,
    Software,
    Support,
}

/// One column/status in a project workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStatus {
    pub key: String,
    pub name: String,
    pub category: StatusCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wip_limit: Option<u32>,
    #[serde(default)]
    pub is_initial: bool,
}

/// One permitted state transition in a project workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowTransition {
    pub name: String,
    /// Source status keys permitted to take this transition; empty allows any status.
    #[serde(default)]
    pub from: Vec<String>,
    pub to: String,
    #[serde(default)]
    pub require_resolution: bool,
    #[serde(default)]
    pub require_comment: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub comment_internal_only: bool,
    /// Restricts execution to human actors, rejecting agent tokens.
    #[serde(default)]
    pub human_only: bool,
    #[serde(default)]
    pub lead_only: bool,
    #[serde(default)]
    pub require_clear: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Resolution>,
}

/// Ordered statuses and allowed transitions for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub statuses: Vec<WorkflowStatus>,
    pub transitions: Vec<WorkflowTransition>,
}

/// Issue project configuration and sequence state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueProject {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub company: CompanyCode,
    pub board_kind: BoardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_assignee_id: Option<String>,
    pub workflow: Workflow,
    pub next_issue_number: u64,
    pub archived: bool,
    pub version: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Sprint lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SprintState {
    Planned,
    Active,
    Completed,
}

impl SprintState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Active => "active",
            Self::Completed => "completed",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "planned" => Some(Self::Planned),
            "active" => Some(Self::Active),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// Time-boxed sprint belonging to a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sprint {
    pub id: String,
    pub project_key: String,
    pub name: String,
    #[serde(default)]
    pub goal: String,
    pub state: SprintState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Classification of an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueType {
    Epic,
    Story,
    Task,
    Bug,
    Subtask,
    ChangeRequest,
}

impl IssueType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::Story => "story",
            Self::Task => "task",
            Self::Bug => "bug",
            Self::Subtask => "subtask",
            Self::ChangeRequest => "change_request",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "epic" => Some(Self::Epic),
            "story" => Some(Self::Story),
            "task" => Some(Self::Task),
            "bug" => Some(Self::Bug),
            "subtask" => Some(Self::Subtask),
            "change_request" => Some(Self::ChangeRequest),
            _ => None,
        }
    }
}

/// Relative urgency ordered from lowest (1) to highest (5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Lowest,
    Low,
    Medium,
    High,
    Highest,
}

impl Priority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lowest => "lowest",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Highest => "highest",
        }
    }

    pub fn weight(self) -> i32 {
        match self {
            Self::Lowest => 1,
            Self::Low => 2,
            Self::Medium => 3,
            Self::High => 4,
            Self::Highest => 5,
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "lowest" => Some(Self::Lowest),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "highest" => Some(Self::Highest),
            _ => None,
        }
    }
}

/// Outcome recorded when an issue enters a terminal status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Done,
    Fixed,
    WontDo,
    Duplicate,
    CannotReproduce,
    Superseded,
    Approved,
    Declined,
    LimitedApproval,
}

impl Resolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Fixed => "fixed",
            Self::WontDo => "wont_do",
            Self::Duplicate => "duplicate",
            Self::CannotReproduce => "cannot_reproduce",
            Self::Superseded => "superseded",
            Self::Approved => "approved",
            Self::Declined => "declined",
            Self::LimitedApproval => "limited_approval",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "done" => Some(Self::Done),
            "fixed" => Some(Self::Fixed),
            "wont_do" => Some(Self::WontDo),
            "duplicate" => Some(Self::Duplicate),
            "cannot_reproduce" => Some(Self::CannotReproduce),
            "superseded" => Some(Self::Superseded),
            "approved" => Some(Self::Approved),
            "declined" => Some(Self::Declined),
            "limited_approval" => Some(Self::LimitedApproval),
            _ => None,
        }
    }
}

/// Full issue record stored in the tenant database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub id: String,
    pub key: String,
    pub project_key: String,
    pub company: CompanyCode,
    pub issue_type: IssueType,
    pub title: String,
    pub description: String,
    pub status: String,
    pub status_category: StatusCategory,
    pub blocked_by: Vec<String>,
    pub priority: Priority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_id: Option<String>,
    pub reporter_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story_points: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_minutes: Option<u32>,
    pub logged_minutes: u32,
    pub rank: i64,
    pub labels: Vec<String>,
    pub components: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    pub custom_fields: BTreeMap<String, serde_json::Value>,
    pub version: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Discussion comment attached to an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueComment {
    pub id: String,
    pub issue_key: String,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    pub internal_only: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Directed relationship between two issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueRelation {
    Blocks,
    IsBlockedBy,
    RelatesTo,
    Duplicates,
    DuplicatedBy,
    Clones,
    Causes,
    CausedBy,
}

impl IssueRelation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocks => "blocks",
            Self::IsBlockedBy => "is_blocked_by",
            Self::RelatesTo => "relates_to",
            Self::Duplicates => "duplicates",
            Self::DuplicatedBy => "duplicated_by",
            Self::Clones => "clones",
            Self::Causes => "causes",
            Self::CausedBy => "caused_by",
        }
    }

    pub fn inverse(self) -> Self {
        match self {
            Self::Blocks => Self::IsBlockedBy,
            Self::IsBlockedBy => Self::Blocks,
            Self::RelatesTo => Self::RelatesTo,
            Self::Duplicates => Self::DuplicatedBy,
            Self::DuplicatedBy => Self::Duplicates,
            Self::Clones => Self::Clones,
            Self::Causes => Self::CausedBy,
            Self::CausedBy => Self::Causes,
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "blocks" => Some(Self::Blocks),
            "is_blocked_by" => Some(Self::IsBlockedBy),
            "relates_to" => Some(Self::RelatesTo),
            "duplicates" => Some(Self::Duplicates),
            "duplicated_by" => Some(Self::DuplicatedBy),
            "clones" => Some(Self::Clones),
            "causes" => Some(Self::Causes),
            "caused_by" => Some(Self::CausedBy),
            _ => None,
        }
    }
}

/// Cross-domain Bomcad entity kind that an issue can reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedEntityKind {
    Part,
    Eco,
    Ncr,
    Capa,
    WorkOrder,
    ServiceVisit,
    SalesOrder,
    PurchaseOrder,
    Customer,
    Drawing,
    CadFile,
    JournalEntry,
    Url,
}

impl LinkedEntityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Part => "part",
            Self::Eco => "eco",
            Self::Ncr => "ncr",
            Self::Capa => "capa",
            Self::WorkOrder => "work_order",
            Self::ServiceVisit => "service_visit",
            Self::SalesOrder => "sales_order",
            Self::PurchaseOrder => "purchase_order",
            Self::Customer => "customer",
            Self::Drawing => "drawing",
            Self::CadFile => "cad_file",
            Self::JournalEntry => "journal_entry",
            Self::Url => "url",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "part" => Some(Self::Part),
            "eco" => Some(Self::Eco),
            "ncr" => Some(Self::Ncr),
            "capa" => Some(Self::Capa),
            "work_order" => Some(Self::WorkOrder),
            "service_visit" => Some(Self::ServiceVisit),
            "sales_order" => Some(Self::SalesOrder),
            "purchase_order" => Some(Self::PurchaseOrder),
            "customer" => Some(Self::Customer),
            "drawing" => Some(Self::Drawing),
            "cad_file" => Some(Self::CadFile),
            "journal_entry" => Some(Self::JournalEntry),
            "url" => Some(Self::Url),
            _ => None,
        }
    }
}

/// Target of a link attached to an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkTarget {
    Issue {
        target_key: String,
        relation: IssueRelation,
    },
    DomainEntity {
        entity_kind: LinkedEntityKind,
        entity_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// Link record visible on an issue (including inverse edges from linked issues).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLink {
    pub id: String,
    pub issue_key: String,
    pub target: LinkTarget,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

/// Metadata for a file attached to an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueAttachmentMeta {
    pub id: String,
    pub issue_key: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub uploaded_by: String,
    pub uploaded_by_name: String,
    pub created_at: DateTime<Utc>,
}

/// Attachment metadata paired with its raw binary payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueAttachment {
    pub meta: IssueAttachmentMeta,
    pub bytes: Vec<u8>,
}

/// Immutable audit entry capturing one change on an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueActivity {
    pub id: String,
    pub issue_key: String,
    pub actor_id: String,
    pub actor_name: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_value: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Complete view of a single issue returned by `get_issue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueDetail {
    pub issue: Issue,
    pub comments: Vec<IssueComment>,
    pub links: Vec<IssueLink>,
    pub attachments: Vec<IssueAttachmentMeta>,
    pub children: Vec<Issue>,
    pub activity: Vec<IssueActivity>,
    pub allowed_transitions: Vec<WorkflowTransition>,
}

/// Paginated issue list result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssuePage {
    pub items: Vec<Issue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub match_sources: BTreeMap<String, String>,
    pub total: u64,
    pub limit: usize,
    pub offset: usize,
}

/// One column on a project board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardColumn {
    pub status: WorkflowStatus,
    pub wip_exceeded: bool,
    pub issues: Vec<Issue>,
}

/// Snapshot of a project's Kanban or Scrum board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardView {
    pub project: IssueProject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_sprint: Option<Sprint>,
    pub planned_sprints: Vec<Sprint>,
    pub columns: Vec<BoardColumn>,
    pub backlog_count: u64,
    pub total_story_points: u64,
}

/// Summary returned when completing a sprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SprintCompletionReport {
    pub sprint: Sprint,
    pub completed_issues: u64,
    pub completed_points: u64,
    pub rolled_over_issues: u64,
    pub rolled_over_points: u64,
    pub rolled_over_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollover_sprint_id: Option<String>,
}

/// Historical sprint delivery figures for project velocity tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SprintVelocityEntry {
    pub sprint_id: String,
    pub sprint_name: String,
    pub completed_at: DateTime<Utc>,
    pub completed_issues: u64,
    pub completed_points: u64,
    pub rolled_over_issues: u64,
    pub rolled_over_points: u64,
}

/// Project-level operational metrics for boards and status reviews.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectMetrics {
    pub project_key: String,
    pub total_issues: u64,
    pub open_issues: u64,
    pub done_issues: u64,
    pub unassigned_open: u64,
    pub overdue_open: u64,
    pub by_category: BTreeMap<String, u64>,
    pub by_priority: BTreeMap<String, u64>,
    pub by_type: BTreeMap<String, u64>,
    pub wip_violations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cycle_hours: Option<f64>,
    pub sprint_velocity: Vec<SprintVelocityEntry>,
}

// ---------------------------------------------------------------- Request DTOs

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub company: CompanyCode,
    #[serde(default = "default_board_kind")]
    pub board_kind: BoardKind,
    #[serde(default)]
    pub lead_id: Option<String>,
    #[serde(default)]
    pub default_assignee_id: Option<String>,
    #[serde(default)]
    pub workflow_preset: Option<WorkflowPreset>,
    #[serde(default)]
    pub workflow: Option<Workflow>,
}

fn default_board_kind() -> BoardKind {
    BoardKind::Kanban
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProjectRequest {
    pub expected_version: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub board_kind: Option<BoardKind>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub lead_id: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub default_assignee_id: Option<Option<String>>,
    #[serde(default)]
    pub workflow: Option<Workflow>,
    #[serde(default)]
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSprintRequest {
    pub name: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub start_date: Option<NaiveDate>,
    #[serde(default)]
    pub end_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompleteSprintRequest {
    #[serde(default)]
    pub rollover_sprint_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIssueRequest {
    pub project_key: String,
    #[serde(default = "default_issue_type")]
    pub issue_type: IssueType,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    #[serde(default)]
    pub assignee_id: Option<String>,
    #[serde(default)]
    pub parent_key: Option<String>,
    /// A subtask inherits its parent's open sprint when omitted. An explicit null selects the backlog.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub sprint_id: Option<Option<String>>,
    #[serde(default)]
    pub story_points: Option<u32>,
    #[serde(default)]
    pub estimate_minutes: Option<u32>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    pub custom_fields: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub initial_links: Vec<LinkTarget>,
}

fn default_issue_type() -> IssueType {
    IssueType::Task
}

fn default_priority() -> Priority {
    Priority::Medium
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateIssueRequest {
    pub expected_version: u64,
    #[serde(default)]
    pub issue_type: Option<IssueType>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub priority: Option<Priority>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub assignee_id: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub parent_key: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub sprint_id: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub story_points: Option<Option<u32>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub estimate_minutes: Option<Option<u32>>,
    #[serde(default)]
    pub add_logged_minutes: Option<u32>,
    #[serde(default)]
    pub rank: Option<i64>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default)]
    pub components: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub due_date: Option<Option<NaiveDate>>,
    #[serde(default)]
    pub custom_fields: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionIssueRequest {
    pub expected_version: u64,
    pub action: String,
    #[serde(default)]
    pub resolution: Option<Resolution>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub budget_available_cents: Option<i64>,
    #[serde(default)]
    pub fit_verification: Option<crate::FitVerification>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddCommentRequest {
    pub body: String,
    #[serde(default)]
    pub internal_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddLinkRequest {
    pub target: LinkTarget,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddAttachmentRequest {
    pub filename: String,
    #[serde(default = "default_content_type")]
    pub content_type: String,
    /// Base64-encoded file contents.
    pub content_base64: String,
}

fn default_content_type() -> String {
    "application/octet-stream".to_string()
}

/// Query filters accepted by `IssueEngine::list_issues`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IssueFilter {
    #[serde(default)]
    pub project_key: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub status_category: Option<StatusCategory>,
    #[serde(default)]
    pub issue_type: Option<IssueType>,
    #[serde(default)]
    pub priority: Option<Priority>,
    #[serde(default)]
    pub assignee_id: Option<String>,
    #[serde(default)]
    pub unassigned_only: bool,
    #[serde(default)]
    pub reporter_id: Option<String>,
    #[serde(default)]
    pub sprint_id: Option<String>,
    #[serde(default)]
    pub backlog_only: bool,
    #[serde(default)]
    pub parent_key: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub component: Option<String>,
    #[serde(default)]
    pub linked_entity_kind: Option<LinkedEntityKind>,
    #[serde(default)]
    pub linked_entity_id: Option<String>,
    #[serde(default)]
    pub overdue_only: bool,
    #[serde(default)]
    pub as_of: Option<NaiveDate>,
    #[serde(default)]
    pub text: Option<String>,
    /// Optional structured query string (e.g. `project = ENG AND priority >= high`).
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: usize,
}
