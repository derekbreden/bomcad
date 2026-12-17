use std::collections::BTreeMap;

use bomcad_erp_core::CompanyCode;
use bomcad_issues::{
    AddAttachmentRequest, AddCommentRequest, AddLinkRequest, BoardColumn, BoardKind, BoardView,
    CompleteSprintRequest, CreateIssueRequest, CreateProjectRequest, CreateSprintRequest, FitBody,
    FitSnapshot, FitVerification, Issue,
    IssueActivity, IssueAttachmentMeta, IssueComment, IssueDetail, IssueEngine, IssueFilter,
    IssueLink, IssuePage, IssueProject, IssueRelation, IssueType, LinkTarget, LinkedEntityKind,
    Priority, ProjectMetrics, Resolution, Sprint, SprintCompletionReport, SprintState,
    DecideReleaseRequest, ReleaseDecision, ReleaseReview, ReleaseTicket,
    Deployment, RecordDeploymentRequest, RecordReplyRequest, ReleaseDelivery, ReleaseFollowUps,
    ReportFollowUp, ReportReply,
    AdjustPurchaseBudgetRequest, BudgetEntry, BudgetPurchase, PurchaseBudget, ContactAction, RecordContactRequest,
    SprintVelocityEntry, StatusCategory, TransitionIssueRequest, UpdateIssueRequest,
    UpdateProjectRequest, Workflow, WorkflowPreset, WorkflowStatus, WorkflowTransition,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody, PathParams,
    QueryParams,
};
use crate::handlers::auth::DeletedReply;
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_enum_schema, impl_object_schema,
    object_schema, qparam,
};

#[derive(Debug, Default, Deserialize)]
pub struct ProjectListQuery {
    #[serde(default)]
    pub include_archived: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct BoardQuery {
    #[serde(default)]
    pub sprint_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MetricsQuery {
    pub as_of: Option<NaiveDate>,
}

#[derive(Debug, Deserialize)]
pub struct ProjectPath {
    pub project_key: String,
}

#[derive(Debug, Deserialize)]
pub struct SprintPath {
    pub project_key: String,
    pub sprint_id: String,
}

#[derive(Debug, Deserialize)]
pub struct IssuePath {
    pub issue_key: String,
}

#[derive(Debug, Deserialize)]
pub struct IssueLinkPath {
    pub issue_key: String,
    pub link_id: String,
}

#[derive(Debug, Deserialize)]
pub struct IssueAttachmentPath {
    pub issue_key: String,
    pub attachment_id: String,
}

pub async fn list_projects(
    ctx: TenantContext,
    QueryParams(q): QueryParams<ProjectListQuery>,
) -> ApiResult<Vec<IssueProject>> {
    let projects = IssueEngine::list_projects(&ctx.db, ctx.actor(), q.include_archived)?;
    Ok(ApiOk::ok(projects).with_tenant(ctx.tenant()))
}

pub async fn create_project(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateProjectRequest>,
) -> ApiCreatedResult<IssueProject> {
    let project = IssueEngine::create_project(&ctx.db, ctx.actor(), req)?;
    Ok(ApiCreated::new(project).with_tenant(ctx.tenant()))
}

pub async fn get_project(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
) -> ApiResult<IssueProject> {
    let project = IssueEngine::get_project(&ctx.db, ctx.actor(), &path.project_key)?;
    Ok(ApiOk::ok(project).with_tenant(ctx.tenant()))
}

pub async fn update_project(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
    JsonBody(req): JsonBody<UpdateProjectRequest>,
) -> ApiResult<IssueProject> {
    let project = IssueEngine::update_project(&ctx.db, ctx.actor(), &path.project_key, req)?;
    Ok(ApiOk::ok(project).with_tenant(ctx.tenant()))
}

pub async fn board_view(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
    QueryParams(q): QueryParams<BoardQuery>,
) -> ApiResult<BoardView> {
    let board =
        IssueEngine::board_view(&ctx.db, ctx.actor(), &path.project_key, q.sprint_id.as_deref())?;
    Ok(ApiOk::ok(board).with_tenant(ctx.tenant()))
}

pub async fn project_metrics(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
    QueryParams(q): QueryParams<MetricsQuery>,
) -> ApiResult<ProjectMetrics> {
    let metrics = IssueEngine::project_metrics(&ctx.db, ctx.actor(), &path.project_key, q.as_of)?;
    Ok(ApiOk::ok(metrics).with_tenant(ctx.tenant()))
}

pub async fn list_sprints(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
) -> ApiResult<Vec<Sprint>> {
    let sprints = IssueEngine::list_sprints(&ctx.db, ctx.actor(), &path.project_key)?;
    Ok(ApiOk::ok(sprints).with_tenant(ctx.tenant()))
}

pub async fn create_sprint(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
    JsonBody(req): JsonBody<CreateSprintRequest>,
) -> ApiCreatedResult<Sprint> {
    let sprint = IssueEngine::create_sprint(&ctx.db, ctx.actor(), &path.project_key, req)?;
    Ok(ApiCreated::new(sprint).with_tenant(ctx.tenant()))
}

pub async fn start_sprint(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
) -> ApiResult<Sprint> {
    let sprint =
        IssueEngine::start_sprint(&ctx.db, ctx.actor(), &path.project_key, &path.sprint_id)?;
    Ok(ApiOk::ok(sprint).with_tenant(ctx.tenant()))
}

pub async fn release_review(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
) -> ApiResult<ReleaseReview> {
    let review = IssueEngine::release_review(&ctx.db, ctx.actor(), &path.project_key, &path.sprint_id)?;
    Ok(ApiOk::ok(review).with_tenant(ctx.tenant()))
}

pub async fn purchase_budgets(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
) -> ApiResult<Vec<PurchaseBudget>> {
    let budgets = IssueEngine::purchase_budgets(&ctx.db, ctx.actor(), &path.project_key)?;
    Ok(ApiOk::ok(budgets).with_tenant(ctx.tenant()))
}

pub async fn adjust_purchase_budget(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
    JsonBody(request): JsonBody<AdjustPurchaseBudgetRequest>,
) -> ApiResult<Vec<PurchaseBudget>> {
    let budgets = IssueEngine::adjust_purchase_budget(&ctx.db, ctx.actor(), &path.project_key, request)?;
    Ok(ApiOk::ok(budgets).with_tenant(ctx.tenant()))
}

pub async fn release_follow_ups(
    ctx: TenantContext,
    PathParams(path): PathParams<ProjectPath>,
) -> ApiResult<Vec<ReleaseFollowUps>> {
    let rows = IssueEngine::release_follow_ups(&ctx.db, ctx.actor(), &path.project_key)?;
    Ok(ApiOk::ok(rows).with_tenant(ctx.tenant()))
}

pub async fn record_deployment(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
    JsonBody(request): JsonBody<RecordDeploymentRequest>,
) -> ApiResult<ReleaseReview> {
    let review = IssueEngine::record_deployment(&ctx.db, ctx.actor(), &path.project_key, &path.sprint_id, request)?;
    Ok(ApiOk::ok(review).with_tenant(ctx.tenant()))
}

pub async fn record_release_reply(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
    JsonBody(request): JsonBody<RecordReplyRequest>,
) -> ApiResult<ReleaseReview> {
    let review = IssueEngine::record_release_reply(&ctx.db, ctx.actor(), &path.project_key, &path.sprint_id, request)?;
    Ok(ApiOk::ok(review).with_tenant(ctx.tenant()))
}

pub async fn decide_release(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
    JsonBody(request): JsonBody<DecideReleaseRequest>,
) -> ApiResult<ReleaseReview> {
    let review = IssueEngine::decide_release(&ctx.db, ctx.actor(), &path.project_key, &path.sprint_id, request)?;
    Ok(ApiOk::ok(review).with_tenant(ctx.tenant()))
}

pub async fn complete_sprint(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
    JsonBody(req): JsonBody<CompleteSprintRequest>,
) -> ApiResult<SprintCompletionReport> {
    let report = IssueEngine::complete_sprint(
        &ctx.db,
        ctx.actor(),
        &path.project_key,
        &path.sprint_id,
        req,
    )?;
    Ok(ApiOk::ok(report).with_tenant(ctx.tenant()))
}

pub async fn list_issues(
    ctx: TenantContext,
    QueryParams(filter): QueryParams<IssueFilter>,
) -> ApiResult<IssuePage> {
    let page = IssueEngine::list_issues(&ctx.db, ctx.actor(), &filter)?;
    Ok(ApiOk::ok(page).with_tenant(ctx.tenant()))
}

pub async fn create_issue(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateIssueRequest>,
) -> ApiCreatedResult<IssueDetail> {
    let detail = IssueEngine::create_issue(&ctx.db, ctx.actor(), req)?;
    Ok(ApiCreated::new(detail).with_tenant(ctx.tenant()))
}

pub async fn get_issue(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
) -> ApiResult<IssueDetail> {
    let detail = IssueEngine::get_issue(&ctx.db, ctx.actor(), &path.issue_key)?;
    Ok(ApiOk::ok(detail).with_tenant(ctx.tenant()))
}

pub async fn update_issue(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<UpdateIssueRequest>,
) -> ApiResult<IssueDetail> {
    let detail = IssueEngine::update_issue(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    Ok(ApiOk::ok(detail).with_tenant(ctx.tenant()))
}

pub async fn transition_issue(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<TransitionIssueRequest>,
) -> ApiResult<IssueDetail> {
    let detail = IssueEngine::transition_issue(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    Ok(ApiOk::ok(detail).with_tenant(ctx.tenant()))
}

pub async fn record_contact(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<RecordContactRequest>,
) -> ApiResult<IssueDetail> {
    let detail = IssueEngine::record_contact(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    Ok(ApiOk::ok(detail).with_tenant(ctx.tenant()))
}

pub async fn add_comment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<AddCommentRequest>,
) -> ApiCreatedResult<IssueComment> {
    let comment = IssueEngine::add_comment(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    Ok(ApiCreated::new(comment).with_tenant(ctx.tenant()))
}

pub async fn add_link(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<AddLinkRequest>,
) -> ApiCreatedResult<IssueLink> {
    let link = IssueEngine::add_link(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    Ok(ApiCreated::new(link).with_tenant(ctx.tenant()))
}

pub async fn remove_link(
    ctx: TenantContext,
    PathParams(path): PathParams<IssueLinkPath>,
) -> ApiResult<DeletedReply> {
    let deleted = IssueEngine::remove_link(&ctx.db, ctx.actor(), &path.issue_key, &path.link_id)?;
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}

pub async fn add_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<AddAttachmentRequest>,
) -> ApiCreatedResult<IssueAttachmentMeta> {
    let meta = IssueEngine::add_attachment(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    Ok(ApiCreated::new(meta).with_tenant(ctx.tenant()))
}

pub async fn get_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssueAttachmentPath>,
) -> Result<BinaryReply, ApiError> {
    let att = IssueEngine::get_attachment(&ctx.db, ctx.actor(), &path.issue_key, &path.attachment_id)?;
    Ok(BinaryReply::new(
        att.meta.content_type,
        att.meta.filename,
        att.bytes,
    ))
}

pub async fn delete_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssueAttachmentPath>,
) -> ApiResult<DeletedReply> {
    let deleted =
        IssueEngine::delete_attachment(&ctx.db, ctx.actor(), &path.issue_key, &path.attachment_id)?;
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Issue Tracking OpenAPI schemas

impl_enum_schema!(BoardKind, "BoardKind", ["kanban", "scrum"]);
impl_enum_schema!(StatusCategory, "StatusCategory", ["todo", "in_progress", "done"]);
impl_enum_schema!(WorkflowPreset, "WorkflowPreset", [
    "service", "standard", "engineering_quality", "capex", "software", "support"
]);
impl_enum_schema!(SprintState, "SprintState", ["planned", "active", "completed"]);
impl_enum_schema!(IssueType, "IssueType", [
    "epic", "story", "task", "bug", "subtask", "change_request"
]);
impl_enum_schema!(Priority, "Priority", ["lowest", "low", "medium", "high", "highest"]);
impl_enum_schema!(Resolution, "Resolution", [
    "done", "fixed", "wont_do", "duplicate", "cannot_reproduce", "superseded",
    "approved", "declined", "limited_approval"
]);
impl_enum_schema!(IssueRelation, "IssueRelation", [
    "blocks", "is_blocked_by", "relates_to", "duplicates", "duplicated_by", "clones", "causes", "caused_by"
]);
impl_enum_schema!(LinkedEntityKind, "LinkedEntityKind", [
    "part", "eco", "ncr", "capa", "work_order", "service_visit", "sales_order", "purchase_order",
    "customer", "drawing", "cad_file", "journal_entry", "url"
]);

impl_object_schema!(WorkflowStatus, "WorkflowStatus", {
    "key": String,
    "name": String,
    "category": StatusCategory,
    "wip_limit": Option<u32> => opt,
    "is_initial": bool => opt,
});

impl_object_schema!(WorkflowTransition, "WorkflowTransition", {
    "name": String,
    "from": Vec<String> => opt,
    "to": String,
    "require_resolution": bool => opt,
    "require_comment": bool => opt,
    "comment_internal_only": bool => opt,
    "human_only": bool => opt,
    "lead_only": bool => opt,
    "require_clear": bool => opt,
    "outcome": Option<Resolution> => opt,
});

impl_object_schema!(Workflow, "Workflow", {
    "statuses": Vec<WorkflowStatus>,
    "transitions": Vec<WorkflowTransition>,
});

impl_object_schema!(IssueProject, "IssueProject", {
    "key": String,
    "name": String,
    "description": String,
    "company": CompanyCode,
    "board_kind": BoardKind,
    "lead_id": Option<String> => opt,
    "default_assignee_id": Option<String> => opt,
    "workflow": Workflow,
    "next_issue_number": u64,
    "archived": bool,
    "version": u64,
    "created_at": DateTime<Utc>,
    "updated_at": DateTime<Utc>,
});

impl_object_schema!(Sprint, "Sprint", {
    "id": String,
    "project_key": String,
    "name": String,
    "goal": String,
    "state": SprintState,
    "start_date": Option<NaiveDate> => opt,
    "end_date": Option<NaiveDate> => opt,
    "started_at": Option<DateTime<Utc>> => opt,
    "completed_at": Option<DateTime<Utc>> => opt,
    "created_at": DateTime<Utc>,
    "updated_at": DateTime<Utc>,
});

impl_object_schema!(SprintCompletionReport, "SprintCompletionReport", {
    "sprint": Sprint,
    "completed_issues": u64,
    "completed_points": u64,
    "rolled_over_issues": u64,
    "rolled_over_points": u64,
    "rolled_over_keys": Vec<String>,
    "rollover_sprint_id": Option<String> => opt,
});

impl_object_schema!(Issue, "Issue", {
    "id": String,
    "key": String,
    "project_key": String,
    "company": CompanyCode,
    "issue_type": IssueType,
    "title": String,
    "description": String,
    "status": String,
    "status_category": StatusCategory,
    "blocked_by": Vec<String>,
    "priority": Priority,
    "resolution": Option<Resolution> => opt,
    "assignee_id": Option<String> => opt,
    "reporter_id": String,
    "parent_key": Option<String> => opt,
    "sprint_id": Option<String> => opt,
    "story_points": Option<u32> => opt,
    "estimate_minutes": Option<u32> => opt,
    "logged_minutes": u32,
    "rank": i64,
    "labels": Vec<String>,
    "components": Vec<String>,
    "due_date": Option<NaiveDate> => opt,
    "custom_fields": BTreeMap<String, JsonValue>,
    "version": u64,
    "created_at": DateTime<Utc>,
    "updated_at": DateTime<Utc>,
    "resolved_at": Option<DateTime<Utc>> => opt,
});

impl_object_schema!(IssueComment, "IssueComment", {
    "id": String,
    "issue_key": String,
    "author_id": String,
    "author_name": String,
    "body": String,
    "internal_only": bool,
    "created_at": DateTime<Utc>,
    "updated_at": DateTime<Utc>,
});

impl ApiSchema for LinkTarget {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("LinkTarget", |r| {
            let issue_variant = object_schema(vec![
                ("kind", json!({ "const": "issue" }), true),
                ("target_key", String::schema(r), true),
                ("relation", IssueRelation::schema(r), true),
            ]);
            let domain_variant = object_schema(vec![
                ("kind", json!({ "const": "domain_entity" }), true),
                ("entity_kind", LinkedEntityKind::schema(r), true),
                ("entity_id", String::schema(r), true),
                ("label", Option::<String>::schema(r), false),
            ]);
            json!({ "oneOf": [issue_variant, domain_variant] })
        })
    }
}

impl_object_schema!(IssueLink, "IssueLink", {
    "id": String,
    "issue_key": String,
    "target": LinkTarget,
    "created_by": String,
    "created_at": DateTime<Utc>,
});

impl_object_schema!(IssueAttachmentMeta, "IssueAttachmentMeta", {
    "id": String,
    "issue_key": String,
    "filename": String,
    "content_type": String,
    "size_bytes": u64,
    "sha256": String,
    "uploaded_by": String,
    "uploaded_by_name": String,
    "created_at": DateTime<Utc>,
});

impl_object_schema!(IssueActivity, "IssueActivity", {
    "id": String,
    "issue_key": String,
    "actor_id": String,
    "actor_name": String,
    "action": String,
    "field": Option<String> => opt,
    "old_value": Option<String> => opt,
    "new_value": Option<String> => opt,
    "created_at": DateTime<Utc>,
});

impl_object_schema!(IssueDetail, "IssueDetail", {
    "issue": Issue,
    "comments": Vec<IssueComment>,
    "links": Vec<IssueLink>,
    "attachments": Vec<IssueAttachmentMeta>,
    "children": Vec<Issue>,
    "activity": Vec<IssueActivity>,
    "allowed_transitions": Vec<WorkflowTransition>,
});

impl_object_schema!(IssuePage, "IssuePage", {
    "items": Vec<Issue>,
    "match_sources": BTreeMap<String, String> => opt,
    "total": u64,
    "limit": usize,
    "offset": usize,
});

impl_object_schema!(DecideReleaseRequest, "DecideReleaseRequest", {
    "stamp": String,
    "approved": bool,
    "reason": String,
});

impl_object_schema!(ReleaseTicket, "ReleaseTicket", {
    "key": String,
    "title": String,
    "version": u64,
    "in_scope": bool,
    "assignee_id": Option<String>,
    "story_points": Option<u32>,
    "due_date": Option<NaiveDate>,
    "status": String,
    "resolution": Option<Resolution>,
    "check": bool,
    "support": bool,
    "verified_by": Option<String>,
    "verified_at": Option<DateTime<Utc>>,
    "requires": Vec<String>,
    "duplicate_of": Vec<String>,
    "parent": Option<String>,
    "hold": Option<String>,
});

impl_object_schema!(ReleaseDecision, "ReleaseDecision", {
    "approved": bool,
    "actor_id": String,
    "by": String,
    "at": DateTime<Utc>,
    "reason": String,
    "tickets": Vec<ReleaseTicket>,
});

impl_object_schema!(Deployment, "Deployment", {
    "decision": u64,
    "actor_id": String,
    "by": String,
    "at": DateTime<Utc>,
    "date": NaiveDate,
    "version": String,
    "outcome": String,
    "scope": String,
    "evidence": String,
    "reports": Vec<String>,
});

impl_object_schema!(RecordDeploymentRequest, "RecordDeploymentRequest", {
    "stamp": String,
    "date": NaiveDate,
    "version": String,
    "outcome": String,
    "scope": String,
    "evidence": String,
    "reports": Vec<String>,
});

impl_object_schema!(ReportReply, "ReportReply", {
    "actor_id": String,
    "by": String,
    "at": DateTime<Utc>,
    "date": NaiveDate,
    "deployment": u64,
    "report": String,
    "fix": String,
    "correction": bool,
    "channel": String,
    "note": String,
});

impl_object_schema!(RecordReplyRequest, "RecordReplyRequest", {
    "stamp": String,
    "report": String,
    "channel": String,
    "date": NaiveDate,
    "note": String,
    "confirmed": bool,
});

impl_object_schema!(ReportFollowUp, "ReportFollowUp", {
    "report": String,
    "fix": String,
    "eligible": bool,
    "state": String,
});

impl_object_schema!(ReleaseDelivery, "ReleaseDelivery", {
    "can_record": bool,
    "can_reply": bool,
    "deployments": Vec<Deployment>,
    "replies": Vec<ReportReply>,
    "reports": Vec<ReportFollowUp>,
});

impl_object_schema!(ReleaseFollowUps, "ReleaseFollowUps", {
    "sprint_id": String,
    "ready": u32,
    "corrections": u32,
    "waiting": u32,
});

impl_object_schema!(BudgetEntry, "BudgetEntry", {
    "action": String,
    "key": String,
    "quote": String,
    "revision": u64,
    "amount_cents": i64,
    "by": String,
    "actor_id": String,
    "at": DateTime<Utc>,
    "reason": String,
});

impl_object_schema!(BudgetPurchase, "BudgetPurchase", {
    "key": String,
    "title": String,
    "quote": String,
    "amount_cents": i64,
    "status": String,
});

impl_object_schema!(PurchaseBudget, "PurchaseBudget", {
    "account": String,
    "currency": String,
    "limit_cents": Option<i64>,
    "committed_cents": i64,
    "available_cents": Option<i64>,
    "elsewhere_cents": i64,
    "requests": Vec<BudgetPurchase>,
    "history": Vec<BudgetEntry>,
    "stamp": String,
    "can_adjust": bool,
});

impl_object_schema!(AdjustPurchaseBudgetRequest, "AdjustPurchaseBudgetRequest", {
    "stamp": String,
    "limit_cents": i64,
    "reason": String,
});

impl_object_schema!(ReleaseReview, "ReleaseReview", {
    "stamp": String,
    "can_decide": bool,
    "can_go": bool,
    "tickets": Vec<ReleaseTicket>,
    "decisions": Vec<ReleaseDecision>,
    "delivery": ReleaseDelivery,
});

impl_object_schema!(BoardColumn, "BoardColumn", {
    "status": WorkflowStatus,
    "wip_exceeded": bool,
    "issues": Vec<Issue>,
});

impl_object_schema!(BoardView, "BoardView", {
    "project": IssueProject,
    "active_sprint": Option<Sprint> => opt,
    "planned_sprints": Vec<Sprint>,
    "columns": Vec<BoardColumn>,
    "backlog_count": u64,
    "total_story_points": u64,
});

impl_object_schema!(SprintVelocityEntry, "SprintVelocityEntry", {
    "sprint_id": String,
    "sprint_name": String,
    "completed_at": DateTime<Utc>,
    "completed_issues": u64,
    "completed_points": u64,
    "rolled_over_issues": u64,
    "rolled_over_points": u64,
});

impl_object_schema!(ProjectMetrics, "ProjectMetrics", {
    "project_key": String,
    "total_issues": u64,
    "open_issues": u64,
    "done_issues": u64,
    "unassigned_open": u64,
    "overdue_open": u64,
    "by_category": BTreeMap<String, u64>,
    "by_priority": BTreeMap<String, u64>,
    "by_type": BTreeMap<String, u64>,
    "wip_violations": Vec<String>,
    "avg_cycle_hours": Option<f64> => opt,
    "sprint_velocity": Vec<SprintVelocityEntry>,
});

impl_object_schema!(CreateProjectRequest, "CreateProjectRequest", {
    "key": String,
    "name": String,
    "description": String => opt,
    "company": CompanyCode,
    "board_kind": BoardKind => opt,
    "lead_id": Option<String> => opt,
    "default_assignee_id": Option<String> => opt,
    "workflow_preset": Option<WorkflowPreset> => opt,
    "workflow": Option<Workflow> => opt,
});

impl_object_schema!(UpdateProjectRequest, "UpdateProjectRequest", {
    "expected_version": u64,
    "name": String => opt,
    "description": String => opt,
    "board_kind": BoardKind => opt,
    "lead_id": Option<String> => opt,
    "default_assignee_id": Option<String> => opt,
    "workflow": Workflow => opt,
    "archived": bool => opt,
});

impl_object_schema!(CreateSprintRequest, "CreateSprintRequest", {
    "name": String,
    "goal": String => opt,
    "start_date": Option<NaiveDate> => opt,
    "end_date": Option<NaiveDate> => opt,
});

impl_object_schema!(CompleteSprintRequest, "CompleteSprintRequest", {
    "rollover_sprint_id": Option<String> => opt,
});

impl_object_schema!(CreateIssueRequest, "CreateIssueRequest", {
    "project_key": String,
    "issue_type": IssueType => opt,
    "title": String,
    "description": String => opt,
    "priority": Priority => opt,
    "assignee_id": Option<String> => opt,
    "parent_key": Option<String> => opt,
    "sprint_id": Option<String> => opt,
    "story_points": Option<u32> => opt,
    "estimate_minutes": Option<u32> => opt,
    "labels": Vec<String> => opt,
    "components": Vec<String> => opt,
    "due_date": Option<NaiveDate> => opt,
    "custom_fields": BTreeMap<String, JsonValue> => opt,
    "initial_links": Vec<LinkTarget> => opt,
});

impl_object_schema!(UpdateIssueRequest, "UpdateIssueRequest", {
    "expected_version": u64,
    "issue_type": IssueType => opt,
    "title": String => opt,
    "description": String => opt,
    "priority": Priority => opt,
    "assignee_id": Option<String> => opt,
    "parent_key": Option<String> => opt,
    "sprint_id": Option<String> => opt,
    "story_points": Option<u32> => opt,
    "estimate_minutes": Option<u32> => opt,
    "add_logged_minutes": u32 => opt,
    "rank": i64 => opt,
    "labels": Vec<String> => opt,
    "components": Vec<String> => opt,
    "due_date": Option<NaiveDate> => opt,
    "custom_fields": BTreeMap<String, JsonValue> => opt,
});

impl_object_schema!(FitBody, "FitBody", {
    "index": u32,
    "name": String,
    "bounds": [[f64; 3]; 2],
});

impl_object_schema!(FitSnapshot, "FitSnapshot", {
    "file": String,
    "digest": String,
    "unit": String,
    "part": FitBody,
    "neighbor": FitBody,
    "clearance_mm": Option<f64>,
    "intersection_volume_mm3": Option<f64>,
    "surface_distance_mm": f64,
});

impl_object_schema!(FitVerification, "FitVerification", {
    "baseline": FitSnapshot,
    "candidate": FitSnapshot,
});

impl_object_schema!(TransitionIssueRequest, "TransitionIssueRequest", {
    "expected_version": u64,
    "action": String,
    "resolution": Option<Resolution> => opt,
    "comment": Option<String> => opt,
    "budget_available_cents": Option<i64> => opt,
    "fit_verification": Option<FitVerification> => opt,
});

impl_enum_schema!(ContactAction, "ContactAction", ["plan", "reply", "ask", "withdraw"]);

impl_object_schema!(RecordContactRequest, "RecordContactRequest", {
    "expected_version": u64,
    "action": ContactAction,
    "note": Option<String> => opt,
    "next_at": Option<DateTime<Utc>> => opt,
    "next_step": Option<String> => opt,
});

impl_object_schema!(AddCommentRequest, "AddCommentRequest", {
    "body": String,
    "internal_only": bool => opt,
});

impl_object_schema!(AddLinkRequest, "AddLinkRequest", {
    "target": LinkTarget,
});

impl_object_schema!(AddAttachmentRequest, "AddAttachmentRequest", {
    "filename": String,
    "content_type": String => opt,
    "content_base64": String,
});

impl QuerySchema for ProjectListQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qparam("include_archived", bool::schema(reg))]
    }
}

impl QuerySchema for BoardQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qparam("sprint_id", String::schema(reg))]
    }
}

impl QuerySchema for MetricsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qparam("as_of", NaiveDate::schema(reg))]
    }
}

impl QuerySchema for IssueFilter {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("project_key", String::schema(reg)),
            qparam("status", String::schema(reg)),
            qparam("status_category", StatusCategory::schema(reg)),
            qparam("issue_type", IssueType::schema(reg)),
            qparam("priority", Priority::schema(reg)),
            qparam("assignee_id", String::schema(reg)),
            qparam("unassigned_only", bool::schema(reg)),
            qparam("reporter_id", String::schema(reg)),
            qparam("sprint_id", String::schema(reg)),
            qparam("backlog_only", bool::schema(reg)),
            qparam("parent_key", String::schema(reg)),
            qparam("label", String::schema(reg)),
            qparam("component", String::schema(reg)),
            qparam("linked_entity_kind", LinkedEntityKind::schema(reg)),
            qparam("linked_entity_id", String::schema(reg)),
            qparam("overdue_only", bool::schema(reg)),
            qparam("as_of", NaiveDate::schema(reg)),
            qparam("text", String::schema(reg)),
            qparam("query", String::schema(reg)),
            qparam("limit", usize::schema(reg)),
            qparam("offset", usize::schema(reg)),
        ]
    }
}
