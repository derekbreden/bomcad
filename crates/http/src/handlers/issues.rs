use bomcad_issues::{
    AddAttachmentRequest, AddCommentRequest, AddLinkRequest, BoardView, CompleteSprintRequest,
    CreateIssueRequest, CreateProjectRequest, CreateSprintRequest, IssueAttachmentMeta,
    IssueComment, IssueDetail, IssueEngine, IssueFilter, IssueLink, IssuePage, IssueProject,
    ProjectMetrics, Sprint, SprintCompletionReport, TransitionIssueRequest, UpdateIssueRequest,
    UpdateProjectRequest,
};
use serde::Deserialize;

use crate::caller::TenantContext;
use crate::envelope::{ApiError, ApiOk, ApiResult, BinaryReply, JsonBody, PathParams, QueryParams};
use crate::handlers::auth::DeletedReply;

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
) -> ApiResult<IssueProject> {
    let project = IssueEngine::create_project(&ctx.db, ctx.actor(), req)?;
    ctx.publish("issues", "issue_project.created", &project.key);
    Ok(ApiOk::status_created(project).with_tenant(ctx.tenant()))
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
    ctx.publish("issues", "issue_project.updated", &project.key);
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
) -> ApiResult<ProjectMetrics> {
    let metrics = IssueEngine::project_metrics(&ctx.db, ctx.actor(), &path.project_key)?;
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
) -> ApiResult<Sprint> {
    let sprint = IssueEngine::create_sprint(&ctx.db, ctx.actor(), &path.project_key, req)?;
    ctx.publish("issues", "sprint.created", &sprint.id);
    Ok(ApiOk::status_created(sprint).with_tenant(ctx.tenant()))
}

pub async fn start_sprint(
    ctx: TenantContext,
    PathParams(path): PathParams<SprintPath>,
) -> ApiResult<Sprint> {
    let sprint =
        IssueEngine::start_sprint(&ctx.db, ctx.actor(), &path.project_key, &path.sprint_id)?;
    ctx.publish("issues", "sprint.started", &sprint.id);
    Ok(ApiOk::ok(sprint).with_tenant(ctx.tenant()))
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
    ctx.publish("issues", "sprint.completed", &report.sprint.id);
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
) -> ApiResult<IssueDetail> {
    let detail = IssueEngine::create_issue(&ctx.db, ctx.actor(), req)?;
    ctx.publish("issues", "issue.created", &detail.issue.key);
    Ok(ApiOk::status_created(detail).with_tenant(ctx.tenant()))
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
    ctx.publish("issues", "issue.updated", &detail.issue.key);
    Ok(ApiOk::ok(detail).with_tenant(ctx.tenant()))
}

pub async fn transition_issue(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<TransitionIssueRequest>,
) -> ApiResult<IssueDetail> {
    let detail = IssueEngine::transition_issue(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    ctx.publish("issues", "issue.transitioned", &detail.issue.key);
    Ok(ApiOk::ok(detail).with_tenant(ctx.tenant()))
}

pub async fn add_comment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<AddCommentRequest>,
) -> ApiResult<IssueComment> {
    let comment = IssueEngine::add_comment(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    ctx.publish("issues", "issue.commented", &comment.issue_key);
    Ok(ApiOk::status_created(comment).with_tenant(ctx.tenant()))
}

pub async fn add_link(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<AddLinkRequest>,
) -> ApiResult<IssueLink> {
    let link = IssueEngine::add_link(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    ctx.publish("issues", "issue.linked", &link.issue_key);
    Ok(ApiOk::status_created(link).with_tenant(ctx.tenant()))
}

pub async fn remove_link(
    ctx: TenantContext,
    PathParams(path): PathParams<IssueLinkPath>,
) -> ApiResult<DeletedReply> {
    let deleted = IssueEngine::remove_link(&ctx.db, ctx.actor(), &path.issue_key, &path.link_id)?;
    ctx.publish("issues", "issue.unlinked", &path.issue_key);
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}

pub async fn add_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssuePath>,
    JsonBody(req): JsonBody<AddAttachmentRequest>,
) -> ApiResult<IssueAttachmentMeta> {
    let meta = IssueEngine::add_attachment(&ctx.db, ctx.actor(), &path.issue_key, req)?;
    ctx.publish("issues", "issue.attached", &meta.issue_key);
    Ok(ApiOk::status_created(meta).with_tenant(ctx.tenant()))
}

pub async fn get_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssueAttachmentPath>,
) -> Result<BinaryReply, ApiError> {
    let att = IssueEngine::get_attachment(&ctx.db, ctx.actor(), &path.issue_key, &path.attachment_id)?;
    Ok(BinaryReply {
        content_type: att.meta.content_type,
        filename: att.meta.filename,
        bytes: att.bytes,
    })
}

pub async fn delete_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<IssueAttachmentPath>,
) -> ApiResult<DeletedReply> {
    let deleted =
        IssueEngine::delete_attachment(&ctx.db, ctx.actor(), &path.issue_key, &path.attachment_id)?;
    ctx.publish("issues", "issue.attachment_removed", &path.issue_key);
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}
