use axum::http::StatusCode;
use bomcad_cad_bridge::service::CompanyOnlyQuery;
use bomcad_ecm::service::compare::{CompareEcoRequest, compare_eco};
use bomcad_ecm::service::ecos::{
    CreateEcoRequest, CreateSpecialOrderRequest, LinkEcoSalesOrderRequest, ListEcosQuery,
    PatchEcoChecklistItemRequest, PatchEcoRequest, PostEcoCommentRequest, create_comment,
    create_eco, create_special_order_request, get_eco_detail, get_special_order_impact,
    link_sales_order, list_comments, list_ecos, patch_checklist_item, patch_eco,
};
use bomcad_ecm::service::implement::{
    ImplementEcoRequest, PushWorkOrdersEcoRequest, implement_eco, push_work_orders,
};
use bomcad_ecm::service::lifecycle::{
    ApproveEcoRequest, EcoSignoffRequest, RejectEcoRequest, RequestChangesEcoRequest,
    SubmitEcoRequest, approve_eco, reject_eco, request_changes_eco, signoff_eco, submit_eco,
};
use bomcad_ecm::service::workflows::{
    ListWorkflowsQuery, UpsertEcoWorkflowRequest, WorkflowAuditQuery, create_workflow,
    delete_workflow, get_workflows_audit, list_workflows, update_workflow,
};
use bomcad_ecm::service::{EcmCaller, EcmServiceError};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_str};

#[derive(Debug, Deserialize)]
pub struct WorkflowIdPath {
    pub workflow_id: String,
}

#[derive(Debug, Deserialize)]
pub struct EcoIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct EcoChecklistItemPath {
    pub id: String,
    pub item_id: String,
}

fn map_ecm_err(err: EcmServiceError) -> ApiError {
    match err {
        EcmServiceError::Validation(msg) => ApiError::validation(msg),
        EcmServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        EcmServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        EcmServiceError::Conflict { message, details } => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", message, details)
        }
        EcmServiceError::Unprocessable {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::UNPROCESSABLE_ENTITY, code, message, details),
        EcmServiceError::Internal(msg) => ApiError::internal(msg),
        EcmServiceError::Erp(e) => e.into(),
    }
}

fn with_ecm_caller<T, F>(ctx: &TenantContext, f: F) -> Result<T, ApiError>
where
    F: FnOnce(&EcmCaller<'_>) -> Result<T, EcmServiceError>,
{
    let host_roots = ctx.cad_host_roots()?;
    let member_names = ctx.member_display_names();
    let active_member_count = ctx.active_member_count();
    let is_local_owner = ctx.is_local_owner();
    let resolve_user = |uid: &str| ctx.resolve_user_display_name(uid);
    let caller = EcmCaller {
        tenant: ctx.tenant(),
        user_id: &ctx.principal.user_id,
        display_name: ctx.display_name(),
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
        is_local_owner,
        active_member_count,
        host_roots: &host_roots,
        resolve_user: &resolve_user,
        member_names: &member_names,
    };
    f(&caller).map_err(map_ecm_err)
}

impl QuerySchema for ListWorkflowsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "lane")]
    }
}

impl QuerySchema for WorkflowAuditQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "workflow_id")]
    }
}

impl QuerySchema for ListEcosQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "status"),
            qp_str(reg, "lane"),
        ]
    }
}

impl ApiSchema for CompareEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CompareEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("from_rev", String::schema(r), false),
                ("to_rev", String::schema(r), false),
                ("title", String::schema(r), false),
                ("description", String::schema(r), false),
                ("reason", JsonValue::schema(r), false),
                ("interchangeability", JsonValue::schema(r), false),
                ("before_scene", JsonValue::schema(r), false),
                ("after_scene", JsonValue::schema(r), false),
                ("before_file_id", String::schema(r), false),
                ("after_file_id", String::schema(r), false),
                ("before_path", String::schema(r), false),
                ("after_path", String::schema(r), false),
                ("before_bom", Vec::<JsonValue>::schema(r), false),
                ("after_bom", Vec::<JsonValue>::schema(r), false),
                ("before_unit_cost", String::schema(r), false),
                ("after_unit_cost", String::schema(r), false),
                ("process_kind", String::schema(r), false),
                ("affected_op_seq", u32::schema(r), false),
                ("wip_op_splits", JsonValue::schema(r), false),
                ("replacement_bar_stock_unit_cost", String::schema(r), false),
                ("change_order_setup_reprogram_fee", String::schema(r), false),
                ("change_order_markup_pct", String::schema(r), false),
                ("extra_work_orders", Vec::<JsonValue>::schema(r), false),
                ("extra_purchase_orders", Vec::<JsonValue>::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpsertEcoWorkflowRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpsertEcoWorkflowRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("workflow_id", String::schema(r), false),
                ("name", String::schema(r), true),
                ("lane", String::schema(r), false),
                ("mode", String::schema(r), false),
                ("sla_hours", u32::schema(r), false),
                ("stages", Vec::<JsonValue>::schema(r), false),
                ("required_checklist", Vec::<JsonValue>::schema(r), false),
                ("required_artifacts", Vec::<String>::schema(r), false),
                ("block_self_approval", bool::schema(r), false),
                ("is_default", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("from_rev", String::schema(r), true),
                ("to_rev", String::schema(r), true),
                ("title", String::schema(r), true),
                ("reason", String::schema(r), false),
                ("process_kind", String::schema(r), false),
                ("before_file_id", String::schema(r), false),
                ("after_file_id", String::schema(r), false),
                ("affected_op_seq", u32::schema(r), false),
                ("bom_changes", Vec::<JsonValue>::schema(r), false),
                ("routing_changes", Vec::<JsonValue>::schema(r), false),
                ("effective_date", String::schema(r), false),
                ("sales_order_id", String::schema(r), false),
                ("customer_id", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
                ("source_ncr_id", String::schema(r), false),
                ("source_capa_id", String::schema(r), false),
                ("workflow_id", String::schema(r), false),
                ("lane", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("assignee", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("external_issue_key", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateSpecialOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateSpecialOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("from_rev", String::schema(r), false),
                ("to_rev", String::schema(r), false),
                ("title", String::schema(r), true),
                ("reason", String::schema(r), false),
                ("notes", String::schema(r), false),
                ("sales_order_id", String::schema(r), false),
                ("customer_id", String::schema(r), false),
                ("before_file_id", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("lane", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PatchEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PatchEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("title", String::schema(r), false),
                ("reason", String::schema(r), false),
                ("from_rev", String::schema(r), false),
                ("to_rev", String::schema(r), false),
                ("process_kind", String::schema(r), false),
                ("before_file_id", String::schema(r), false),
                ("after_file_id", String::schema(r), false),
                ("affected_op_seq", u32::schema(r), false),
                ("bom_changes", Vec::<JsonValue>::schema(r), false),
                ("routing_changes", Vec::<JsonValue>::schema(r), false),
                ("effective_date", String::schema(r), false),
                ("workflow_id", String::schema(r), false),
                ("lane", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("assignee", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("external_issue_key", String::schema(r), false),
                ("sales_order_id", String::schema(r), false),
                ("customer_id", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SubmitEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SubmitEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("workflow_id", String::schema(r), false),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ApproveEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ApproveEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("note", String::schema(r), false),
                ("single_owner_override", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RejectEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RejectEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for RequestChangesEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RequestChangesEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("note", String::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for EcoSignoffRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("EcoSignoffRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("stage_id", String::schema(r), true),
                ("stage_name", String::schema(r), false),
                ("role", String::schema(r), false),
                ("decision", String::schema(r), true),
                ("comment", String::schema(r), false),
                ("single_owner_override", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PatchEcoChecklistItemRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PatchEcoChecklistItemRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("completed", bool::schema(r), true),
                ("label", String::schema(r), false),
                ("required", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PostEcoCommentRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PostEcoCommentRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("body", String::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for PushWorkOrdersEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PushWorkOrdersEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_ids", Vec::<String>::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for ImplementEcoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ImplementEcoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("place_mes_hold", bool::schema(r), false),
                ("bump_item_rev", bool::schema(r), false),
                ("bom_changes", Vec::<JsonValue>::schema(r), false),
                ("routing_changes", Vec::<JsonValue>::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for LinkEcoSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("LinkEcoSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("sales_order_id", String::schema(r), true),
                ("reason", String::schema(r), false),
                ("customer_notified", bool::schema(r), false),
            ])
        })
    }
}

pub async fn post_cad_compare_eco(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CompareEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| compare_eco(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn get_ecm_workflows(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListWorkflowsQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| list_workflows(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_workflow(
    ctx: TenantContext,
    JsonBody(body): JsonBody<UpsertEcoWorkflowRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| create_workflow(&ctx.db, caller, body))?;
    Ok(ApiCreated::new(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn get_ecm_workflows_audit(
    ctx: TenantContext,
    QueryParams(query): QueryParams<WorkflowAuditQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| get_workflows_audit(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn put_ecm_workflow(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkflowIdPath>,
    JsonBody(body): JsonBody<UpsertEcoWorkflowRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        update_workflow(&ctx.db, caller, &path.workflow_id, body)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn delete_ecm_workflow(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkflowIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        delete_workflow(&ctx.db, caller, &path.workflow_id, &query)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn get_ecm_ecos(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListEcosQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| list_ecos(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateEcoRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| create_eco(&ctx.db, caller, body))?;
    Ok(ApiCreated::new(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_special_order_request(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateSpecialOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        create_special_order_request(&ctx.db, caller, body)
    })?;
    Ok(ApiCreated::new(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn patch_ecm_eco(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    JsonBody(body): JsonBody<PatchEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| patch_eco(&ctx.db, caller, &path.id, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn get_ecm_eco_detail(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome =
        with_ecm_caller(&ctx, |caller| get_eco_detail(&ctx.db, caller, &path.id, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_submit(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<SubmitEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| submit_eco(&ctx.db, caller, &path.id, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_approve(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ApproveEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| approve_eco(&ctx.db, caller, &path.id, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_reject(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    JsonBody(body): JsonBody<RejectEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| reject_eco(&ctx.db, caller, &path.id, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_request_changes(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    JsonBody(body): JsonBody<RequestChangesEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        request_changes_eco(&ctx.db, caller, &path.id, body)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_implement(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ImplementEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        with_ecm_caller(&ctx, |caller| implement_eco(&ctx.db, caller, &path.id, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_signoff(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    JsonBody(body): JsonBody<EcoSignoffRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| signoff_eco(&ctx.db, caller, &path.id, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn patch_ecm_eco_checklist_item(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoChecklistItemPath>,
    JsonBody(body): JsonBody<PatchEcoChecklistItemRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        patch_checklist_item(&ctx.db, caller, &path.id, &path.item_id, body)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn get_ecm_eco_comments(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome =
        with_ecm_caller(&ctx, |caller| list_comments(&ctx.db, caller, &path.id, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_comment(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    JsonBody(body): JsonBody<PostEcoCommentRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        with_ecm_caller(&ctx, |caller| create_comment(&ctx.db, caller, &path.id, body))?;
    Ok(ApiCreated::new(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_push_work_orders(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    JsonBody(body): JsonBody<PushWorkOrdersEcoRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        push_work_orders(&ctx.db, caller, &path.id, body)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn post_ecm_eco_link_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
    JsonBody(body): JsonBody<LinkEcoSalesOrderRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        link_sales_order(&ctx.db, caller, &path.id, &query, body)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}

pub async fn get_ecm_eco_special_order_impact(
    ctx: TenantContext,
    PathParams(path): PathParams<EcoIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_ecm_caller(&ctx, |caller| {
        get_special_order_impact(&ctx.db, caller, &path.id, &query)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_events)).with_tenant(ctx.tenant()))
}
