use bomcad_erp_core::Role;
use bomcad_escalations::{
    AddAttachmentRequest, AddAttachmentResponse, AddCommentRequest, AddCommentResponse,
    AssigneeOption, CreateEscalationRequest, DepartmentCounts, EscalationAttachment,
    EscalationComment, EscalationContext, EscalationEngine, EscalationListFilter,
    EscalationListResponse, EscalationView, MemberDirectoryEntry, ResolveEscalationRequest,
    UpdateEscalationRequest,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiOk, ApiResult, JsonBody, PathParams, QueryParams,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_object_schema, qparam,
};

#[derive(Debug, Deserialize)]
pub struct EscalationIdPath {
    pub id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct CompanyQuery {
    #[serde(default)]
    pub company: Option<String>,
}

fn load_member_directory(ctx: &TenantContext) -> Result<Vec<MemberDirectoryEntry>, crate::ApiError> {
    let rows = ctx.tenant_members()?;
    Ok(rows
        .into_iter()
        .map(|row| MemberDirectoryEntry {
            user_id: row.user.user_id,
            display_name: row.user.display_name,
            email: row.user.email,
            roles: row.membership.roles,
            is_active: row.user.is_active,
        })
        .collect())
}

fn file_url_prefix(tenant: &str) -> String {
    format!("/api/tenants/{tenant}/files")
}

pub async fn list_escalations(
    ctx: TenantContext,
    QueryParams(filter): QueryParams<EscalationListFilter>,
) -> ApiResult<EscalationListResponse> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::list(&ctx.db, &eng_ctx, &filter)?;
    Ok(ApiOk::ok(res).with_tenant(ctx.tenant()))
}

pub async fn get_escalation(
    ctx: TenantContext,
    PathParams(path): PathParams<EscalationIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<EscalationView> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::get(&ctx.db, &eng_ctx, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(res).with_tenant(ctx.tenant()))
}

pub async fn create_escalation(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateEscalationRequest>,
) -> ApiCreatedResult<EscalationView> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::create(&ctx.db, &eng_ctx, req)?;
    Ok(ApiCreated::new(res).with_tenant(ctx.tenant()))
}

pub async fn update_escalation(
    ctx: TenantContext,
    PathParams(path): PathParams<EscalationIdPath>,
    JsonBody(req): JsonBody<UpdateEscalationRequest>,
) -> ApiResult<EscalationView> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::update(&ctx.db, &eng_ctx, &path.id, req)?;
    Ok(ApiOk::ok(res).with_tenant(ctx.tenant()))
}

pub async fn add_comment(
    ctx: TenantContext,
    PathParams(path): PathParams<EscalationIdPath>,
    JsonBody(req): JsonBody<AddCommentRequest>,
) -> ApiCreatedResult<AddCommentResponse> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::add_comment(&ctx.db, &eng_ctx, &path.id, req)?;
    Ok(ApiCreated::new(res).with_tenant(ctx.tenant()))
}

pub async fn add_attachment(
    ctx: TenantContext,
    PathParams(path): PathParams<EscalationIdPath>,
    JsonBody(req): JsonBody<AddAttachmentRequest>,
) -> ApiCreatedResult<AddAttachmentResponse> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let files_dir = ctx.tenant_dir()?.join("files");
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::add_attachment(&ctx.db, &eng_ctx, &files_dir, &path.id, req)?;
    Ok(ApiCreated::new(res).with_tenant(ctx.tenant()))
}

pub async fn resolve_escalation(
    ctx: TenantContext,
    PathParams(path): PathParams<EscalationIdPath>,
    JsonBody(req): JsonBody<ResolveEscalationRequest>,
) -> ApiResult<EscalationView> {
    let members = load_member_directory(&ctx)?;
    let prefix = file_url_prefix(ctx.tenant());
    let eng_ctx = EscalationContext {
        actor: ctx.actor(),
        members: &members,
        file_url_prefix: &prefix,
    };
    let res = EscalationEngine::resolve(&ctx.db, &eng_ctx, &path.id, req)?;
    Ok(ApiOk::ok(res).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Query & OpenAPI schemas

impl QuerySchema for CompanyQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qparam("company", String::schema(reg))]
    }
}

impl QuerySchema for EscalationListFilter {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("company", String::schema(reg)),
            qparam("department", String::schema(reg)),
            qparam("status", String::schema(reg)),
            qparam("priority", String::schema(reg)),
            qparam("assignee_user_id", String::schema(reg)),
            qparam("assignee_role", String::schema(reg)),
            qparam("entity_kind", String::schema(reg)),
            qparam("entity_id", String::schema(reg)),
            qparam("overdue_only", bool::schema(reg)),
            qparam("pre_order_only", bool::schema(reg)),
            qparam("mine", bool::schema(reg)),
        ]
    }
}

impl_object_schema!(AssigneeOption, "EscalationAssigneeOption", {
    "user_id": String,
    "display_name": String,
    "email": String,
    "roles": Vec<Role>,
    "role_labels": Vec<String>,
});

impl_object_schema!(EscalationComment, "EscalationComment", {
    "id": String,
    "escalation_id": String,
    "parent_comment_id": Option<String> => opt,
    "body": String,
    "internal_only": bool,
    "author_user_id": String,
    "author_name": String,
    "author_email": Option<String> => opt,
    "created_at": DateTime<Utc>,
});

impl_object_schema!(EscalationAttachment, "EscalationAttachment", {
    "id": String,
    "escalation_id": String,
    "file_id": String,
    "filename": String,
    "mime_type": String,
    "byte_size": u64,
    "label": Option<String> => opt,
    "uploaded_by": String,
    "uploaded_by_name": String,
    "uploaded_at": DateTime<Utc>,
    "download_url": String,
});

impl_object_schema!(EscalationView, "EscalationView", {
    "id": String,
    "company": String,
    "department": String,
    "title": String,
    "summary": String,
    "status": String,
    "priority": String,
    "pre_order": bool,
    "entity_kind": String,
    "entity_id": Option<String>,
    "customer_id": Option<String>,
    "customer_name": Option<String>,
    "quote_id": Option<String>,
    "assignee_user_id": Option<String>,
    "assignee_user_name": Option<String>,
    "assignee_user_email": Option<String>,
    "assignee_role": Option<String>,
    "created_by": String,
    "created_by_name": String,
    "created_by_email": Option<String>,
    "created_at": DateTime<Utc>,
    "updated_at": DateTime<Utc>,
    "sla_hours": u32,
    "sla_due_at": DateTime<Utc>,
    "is_overdue": bool,
    "hours_remaining": f64,
    "comment_count": usize,
    "attachment_count": usize,
    "resolved_at": Option<DateTime<Utc>>,
    "resolved_by": Option<String>,
    "resolved_by_name": Option<String>,
    "resolution_note": Option<String>,
    "comments": Option<Vec<EscalationComment>> => opt,
    "attachments": Option<Vec<EscalationAttachment>> => opt,
    "available_assignees": Option<Vec<AssigneeOption>> => opt,
});

impl_object_schema!(DepartmentCounts, "EscalationDepartmentCounts", {
    "finance": usize,
    "engineering": usize,
    "operations": usize,
    "quality": usize,
    "sales": usize,
});

impl_object_schema!(EscalationListResponse, "EscalationListResponse", {
    "company": String,
    "total": usize,
    "overdue_count": usize,
    "pre_order_count": usize,
    "department_counts": DepartmentCounts,
    "escalations": Vec<EscalationView>,
});

impl_object_schema!(AddCommentResponse, "EscalationAddCommentResponse", {
    "comment": EscalationComment,
    "escalation": EscalationView,
});

impl_object_schema!(AddAttachmentResponse, "EscalationAddAttachmentResponse", {
    "attachment": EscalationAttachment,
    "escalation": EscalationView,
});

impl_object_schema!(CreateEscalationRequest, "CreateEscalationRequest", {
    "company": Option<String> => opt,
    "department": String,
    "title": String,
    "summary": String => opt,
    "priority": Option<String> => opt,
    "sla_hours": Option<u32> => opt,
    "sla_due_at": Option<String> => opt,
    "pre_order": bool => opt,
    "entity_kind": Option<String> => opt,
    "entity_id": Option<String> => opt,
    "customer_id": Option<String> => opt,
    "customer_name": Option<String> => opt,
    "quote_id": Option<String> => opt,
    "assignee_user_id": Option<String> => opt,
    "assignee_role": Option<String> => opt,
});

impl_object_schema!(UpdateEscalationRequest, "UpdateEscalationRequest", {
    "company": Option<String> => opt,
    "title": Option<String> => opt,
    "summary": Option<String> => opt,
    "department": Option<String> => opt,
    "status": Option<String> => opt,
    "priority": Option<String> => opt,
    "pre_order": Option<bool> => opt,
    "entity_kind": Option<String> => opt,
    "entity_id": Option<String> => opt,
    "customer_id": Option<String> => opt,
    "customer_name": Option<String> => opt,
    "quote_id": Option<String> => opt,
    "assignee_user_id": Option<String> => opt,
    "assignee_role": Option<String> => opt,
    "sla_hours": Option<u32> => opt,
    "sla_due_at": Option<String> => opt,
});

impl_object_schema!(AddCommentRequest, "EscalationAddCommentRequest", {
    "company": Option<String> => opt,
    "body": String,
    "parent_comment_id": Option<String> => opt,
    "internal_only": bool => opt,
});

impl_object_schema!(AddAttachmentRequest, "EscalationAddAttachmentRequest", {
    "company": Option<String> => opt,
    "file_id": Option<String> => opt,
    "filename": Option<String> => opt,
    "mime_type": Option<String> => opt,
    "content_base64": Option<String> => opt,
    "label": Option<String> => opt,
});

impl_object_schema!(ResolveEscalationRequest, "ResolveEscalationRequest", {
    "company": Option<String> => opt,
    "resolution_note": String,
    "status": Option<String> => opt,
});
