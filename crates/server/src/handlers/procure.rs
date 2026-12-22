use axum::http::StatusCode;
use bomcad_procure::service::orders::{
    CancelPoRequest, CreatePoRequest, ExpeditePoRequest, IssuePoRequest, PatchPoLineRequest,
    ReschedulePoRequest, cancel_po, create_po, expedite_po, issue_po, patch_po_line, reschedule_po,
};
use bomcad_procure::service::receipts::{
    LandedCostRequest, ReceivePoRequest, capitalize_landed_cost, receive_po,
};
use bomcad_procure::service::requisitions::{
    ApproveOneTimeVendorRequest, BuyerQueueQuery, ConvertRequisitionsRequest,
    CreateNonStockPrRequest, CreateOneTimeVendorRequest, NonStockTraceQuery,
    OneTimeVendorListQuery, RejectOneTimeVendorRequest, approve_one_time_vendor_request,
    convert_requisitions_to_po, convert_single_requisition_to_po, create_non_stock_pr,
    create_one_time_vendor_request, get_buyer_queue, get_non_stock_trace,
    list_one_time_vendor_requests, reject_one_time_vendor_request,
};
use bomcad_procure::service::{ProcureCaller, ProcureServiceError};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_str,
};

#[derive(Debug, Deserialize)]
pub struct PoIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct PoLinePath {
    pub id: String,
    pub line_no: u32,
}

#[derive(Debug, Deserialize)]
pub struct RequisitionIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct NonStockPrPath {
    pub pr_id: String,
}

#[derive(Debug, Deserialize)]
pub struct OtvIdPath {
    pub id: String,
}

fn procure_caller(ctx: &TenantContext) -> ProcureCaller<'_> {
    ProcureCaller {
        actor: ctx.actor(),
        display_name: ctx.display_name(),
        is_agent: ctx.is_agent(),
    }
}

fn map_procure_err(err: ProcureServiceError) -> ApiError {
    match err {
        ProcureServiceError::BadRequest(msg) => {
            ApiError::custom(StatusCode::BAD_REQUEST, "BAD_REQUEST", msg, None)
        }
        ProcureServiceError::Validation(msg) => ApiError::validation(msg),
        ProcureServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        ProcureServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        ProcureServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        ProcureServiceError::Internal(msg) => ApiError::internal(msg),
        ProcureServiceError::Erp(e) => e.into(),
    }
}

impl QuerySchema for OneTimeVendorListQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "status")]
    }
}

impl QuerySchema for BuyerQueueQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "plant")]
    }
}

impl QuerySchema for NonStockTraceQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl ApiSchema for CreatePoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreatePoRequest", |r| {
            object_schema(vec![
                ("id", String::schema(r), false),
                ("company", String::schema(r), false),
                ("plant_id", String::schema(r), false),
                ("vendor_id", String::schema(r), true),
                ("order_date", String::schema(r), false),
                ("expected_date", String::schema(r), false),
                ("required_date", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("fx_rate_to_functional", String::schema(r), false),
                ("status", String::schema(r), false),
                ("is_subcontract", bool::schema(r), false),
                ("parent_wo_id", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for PatchPoLineRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PatchPoLineRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("unit_cost", JsonValue::schema(r), false),
                ("qty_ordered", JsonValue::schema(r), false),
                ("description", String::schema(r), false),
                ("cost_center", String::schema(r), false),
                ("expense_account", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for IssuePoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("IssuePoRequest", |r| {
            object_schema(vec![("company", String::schema(r), false)])
        })
    }
}

impl ApiSchema for ExpeditePoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ExpeditePoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("required_date", String::schema(r), false),
                ("vendor_confirmed_date", String::schema(r), false),
                ("vendor_ack_status", String::schema(r), false),
                ("carrier", String::schema(r), false),
                ("tracking_number", String::schema(r), false),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ReceivePoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReceivePoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("receipt_id", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("delivery_note", String::schema(r), false),
                ("force_direct_expense", bool::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for ReschedulePoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReschedulePoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("expected_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CancelPoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CancelPoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for LandedCostRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("LandedCostRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("po_id", String::schema(r), false),
                ("gr_id", String::schema(r), false),
                ("charges", Vec::<JsonValue>::schema(r), false),
                ("fx_rate_to_functional", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("amount", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("target_layer_id", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
                ("reference", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ConvertRequisitionsRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ConvertRequisitionsRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("requisition_ids", Vec::<String>::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("order_date", String::schema(r), false),
                ("expected_date", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("fx_rate_to_functional", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateNonStockPrRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateNonStockPrRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant_id", String::schema(r), false),
                ("description", String::schema(r), true),
                ("quantity", JsonValue::schema(r), true),
                ("unit", String::schema(r), false),
                ("estimated_unit_cost", JsonValue::schema(r), true),
                ("needed_by_date", String::schema(r), true),
                ("expense_account", String::schema(r), true),
                ("cost_center", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("urgency", String::schema(r), false),
                ("justification", String::schema(r), false),
                ("preferred_vendor_id", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("one_time_vendor", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateOneTimeVendorRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateOneTimeVendorRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("vendor_name", String::schema(r), true),
                ("contact_name", String::schema(r), false),
                ("email", String::schema(r), false),
                ("phone", String::schema(r), false),
                ("tax_id", String::schema(r), false),
                ("payment_terms_days", u32::schema(r), false),
                ("address", JsonValue::schema(r), false),
                ("justification", String::schema(r), false),
                ("notes", String::schema(r), false),
                ("linked_pr_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ApproveOneTimeVendorRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ApproveOneTimeVendorRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("vendor_code", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("payment_terms_days", u32::schema(r), false),
                ("default_expense_account", String::schema(r), false),
                ("notes", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RejectOneTimeVendorRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RejectOneTimeVendorRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), true),
            ])
        })
    }
}

pub async fn post_create_po(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreatePoRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_po(&ctx.db, procure_caller(&ctx), body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn patch_po_line_handler(
    ctx: TenantContext,
    PathParams(path): PathParams<PoLinePath>,
    JsonBody(body): JsonBody<PatchPoLineRequest>,
) -> ApiResult<JsonValue> {
    let outcome = patch_po_line(&ctx.db, procure_caller(&ctx), &path.id, path.line_no, body)
        .map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_issue_po(
    ctx: TenantContext,
    PathParams(path): PathParams<PoIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<IssuePoRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        issue_po(&ctx.db, procure_caller(&ctx), &path.id, body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_expedite_po(
    ctx: TenantContext,
    PathParams(path): PathParams<PoIdPath>,
    JsonBody(body): JsonBody<ExpeditePoRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        expedite_po(&ctx.db, procure_caller(&ctx), &path.id, body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_receive_po(
    ctx: TenantContext,
    PathParams(path): PathParams<PoIdPath>,
    JsonBody(body): JsonBody<ReceivePoRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        receive_po(&ctx.db, procure_caller(&ctx), &path.id, body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_reschedule_po(
    ctx: TenantContext,
    PathParams(path): PathParams<PoIdPath>,
    JsonBody(body): JsonBody<ReschedulePoRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        reschedule_po(&ctx.db, procure_caller(&ctx), &path.id, body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_cancel_po(
    ctx: TenantContext,
    PathParams(path): PathParams<PoIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<CancelPoRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        cancel_po(&ctx.db, procure_caller(&ctx), &path.id, body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_landed_cost(
    ctx: TenantContext,
    JsonBody(body): JsonBody<LandedCostRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        capitalize_landed_cost(&ctx.db, procure_caller(&ctx), body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_convert_requisitions_to_po(
    ctx: TenantContext,
    JsonBody(body): JsonBody<ConvertRequisitionsRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = convert_requisitions_to_po(&ctx.db, procure_caller(&ctx), body)
        .map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_convert_single_requisition_to_po(
    ctx: TenantContext,
    PathParams(path): PathParams<RequisitionIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ConvertRequisitionsRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = convert_single_requisition_to_po(&ctx.db, procure_caller(&ctx), &path.id, body)
        .map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_create_non_stock_pr(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateNonStockPrRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        create_non_stock_pr(&ctx.db, procure_caller(&ctx), body).map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_one_time_vendor_requests(
    ctx: TenantContext,
    QueryParams(query): QueryParams<OneTimeVendorListQuery>,
) -> ApiResult<JsonValue> {
    let outcome = list_one_time_vendor_requests(&ctx.db, procure_caller(&ctx), query)
        .map_err(map_procure_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_create_one_time_vendor_request(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateOneTimeVendorRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_one_time_vendor_request(&ctx.db, procure_caller(&ctx), body)
        .map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_approve_one_time_vendor_request(
    ctx: TenantContext,
    PathParams(path): PathParams<OtvIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ApproveOneTimeVendorRequest>,
) -> ApiResult<JsonValue> {
    let outcome = approve_one_time_vendor_request(&ctx.db, procure_caller(&ctx), &path.id, body)
        .map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_reject_one_time_vendor_request(
    ctx: TenantContext,
    PathParams(path): PathParams<OtvIdPath>,
    JsonBody(body): JsonBody<RejectOneTimeVendorRequest>,
) -> ApiResult<JsonValue> {
    let outcome = reject_one_time_vendor_request(&ctx.db, procure_caller(&ctx), &path.id, body)
        .map_err(map_procure_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_buyer_queue_view(
    ctx: TenantContext,
    QueryParams(query): QueryParams<BuyerQueueQuery>,
) -> ApiResult<JsonValue> {
    let outcome =
        get_buyer_queue(&ctx.db, procure_caller(&ctx), query).map_err(map_procure_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn get_non_stock_trace_view(
    ctx: TenantContext,
    PathParams(path): PathParams<NonStockPrPath>,
    QueryParams(query): QueryParams<NonStockTraceQuery>,
) -> ApiResult<JsonValue> {
    let outcome = get_non_stock_trace(&ctx.db, procure_caller(&ctx), &path.pr_id, query)
        .map_err(map_procure_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}
