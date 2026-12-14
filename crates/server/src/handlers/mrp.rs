use axum::http::StatusCode;
use bomcad_copilots::mrp_service::{
    self, BatchConvertPlannedOrdersRequest, Cm25Query, ConvertPlannedOrderRequest,
    DispatchCm25Request, ExecuteExceptionRequest, FirmPlannedOrderRequest, Md04Query, Md07Query,
    MrpCaller, MrpError, PeggingQuery, RunMrpRequest, SaveTriageRequest, SplitPlannedOrderRequest,
    TriageQuery, WhatIfRequest,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct PartIdPath {
    pub part_id: String,
}

#[derive(Debug, Deserialize)]
pub struct DocIdPath {
    pub doc_id: String,
}

#[derive(Debug, Deserialize)]
pub struct PlannedOrderIdPath {
    pub id: String,
}

fn mrp_caller(ctx: &TenantContext) -> MrpCaller {
    MrpCaller {
        actor: ctx.actor().clone(),
        is_agent: ctx.is_agent(),
    }
}

fn map_mrp_err(err: MrpError) -> ApiError {
    match err {
        MrpError::Validation(msg) => ApiError::validation(msg),
        MrpError::Forbidden(msg) => ApiError::forbidden("FORBIDDEN", msg),
        MrpError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        MrpError::Conflict(msg) => ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None),
        MrpError::Internal(msg) => ApiError::internal(msg),
    }
}

fn publish_events(ctx: &TenantContext, events: Vec<JsonValue>) {
    for ev in events {
        ctx.publish_event(ev);
    }
}

impl QuerySchema for Md04Query {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "planning_date",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "part_id",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "limit",
                required: false,
                schema: usize::schema(reg),
            },
            QueryParamSpec {
                name: "offset",
                required: false,
                schema: usize::schema(reg),
            },
        ]
    }
}

impl QuerySchema for Md07Query {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "controller",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "planning_date",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "part_id",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "limit",
                required: false,
                schema: usize::schema(reg),
            },
            QueryParamSpec {
                name: "offset",
                required: false,
                schema: usize::schema(reg),
            },
        ]
    }
}

impl QuerySchema for PeggingQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "planning_date",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for TriageQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for Cm25Query {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "planning_date",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl ApiSchema for RunMrpRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RunMrpRequest", |r| {
            object_schema(vec![
                ("mode", String::schema(r), false),
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SaveTriageRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SaveTriageRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("exception_key", String::schema(r), true),
                ("status", String::schema(r), true),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ExecuteExceptionRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ExecuteExceptionRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("exception_code", String::schema(r), false),
                ("reference_id", String::schema(r), true),
                ("action", String::schema(r), true),
                ("target_date", String::schema(r), false),
                ("reason", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("quantity", JsonValue::schema(r), false),
                ("planning_date", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for DispatchCm25Request {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("DispatchCm25Request", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("planned_order_id", String::schema(r), false),
                ("work_center_id", String::schema(r), true),
                ("op_seq", u32::schema(r), false),
                ("start_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for WhatIfRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("WhatIfRequest", |r| {
            object_schema(vec![
                ("scenario_name", String::schema(r), false),
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("deltas", JsonValue::schema(r), false),
                ("include_aps", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ConvertPlannedOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ConvertPlannedOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("target", String::schema(r), false),
                ("is_subcontract", bool::schema(r), false),
                ("status", String::schema(r), false),
                ("issue_immediately", bool::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("source_plant", String::schema(r), false),
                ("buyer", String::schema(r), false),
                ("routing_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("qty", String::schema(r), false),
                ("start_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("auto_release", bool::schema(r), false),
                ("allow_missing_parts_override", bool::schema(r), false),
                ("override_reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FirmPlannedOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FirmPlannedOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("start_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("qty", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SplitPlannedOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SplitPlannedOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("split_qty", JsonValue::schema(r), true),
                ("second_due_date", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for BatchConvertPlannedOrdersRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BatchConvertPlannedOrdersRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("conversions", JsonValue::schema(r), true),
            ])
        })
    }
}

pub async fn get_md04(
    ctx: TenantContext,
    QueryParams(query): QueryParams<Md04Query>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let data = mrp_service::get_md04(&ctx.db, &caller, &query).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_md04_for_part(
    ctx: TenantContext,
    PathParams(path): PathParams<PartIdPath>,
    QueryParams(mut query): QueryParams<Md04Query>,
) -> ApiResult<JsonValue> {
    query.part_id = Some(path.part_id);
    let caller = mrp_caller(&ctx);
    let data = mrp_service::get_md04(&ctx.db, &caller, &query).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_md07(
    ctx: TenantContext,
    QueryParams(query): QueryParams<Md07Query>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let data = mrp_service::get_md07(&ctx.db, &caller, &query).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_run(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<RunMrpRequest>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out = mrp_service::run_mrp(&ctx.db, &caller, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn get_pegging(
    ctx: TenantContext,
    PathParams(path): PathParams<DocIdPath>,
    QueryParams(query): QueryParams<PeggingQuery>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let data =
        mrp_service::get_pegging(&ctx.db, &caller, &path.doc_id, &query).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_exception_triage(
    ctx: TenantContext,
    QueryParams(query): QueryParams<TriageQuery>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let data = mrp_service::list_exception_triage(&ctx.db, &caller, &query).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_exception_triage(
    ctx: TenantContext,
    JsonBody(req): JsonBody<SaveTriageRequest>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out = mrp_service::save_exception_triage(&ctx.db, &caller, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_exception_execute(
    ctx: TenantContext,
    JsonBody(req): JsonBody<ExecuteExceptionRequest>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out = mrp_service::execute_exception(&ctx.db, &caller, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn get_cm25(
    ctx: TenantContext,
    QueryParams(query): QueryParams<Cm25Query>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let data = mrp_service::get_cm25(&ctx.db, &caller, &query).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_cm25_dispatch(
    ctx: TenantContext,
    JsonBody(req): JsonBody<DispatchCm25Request>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out = mrp_service::dispatch_cm25(&ctx.db, &caller, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_what_if(
    ctx: TenantContext,
    JsonBody(req): JsonBody<WhatIfRequest>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let data = mrp_service::run_what_if(&ctx.db, &caller, req).map_err(map_mrp_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_convert_planned_order(
    ctx: TenantContext,
    PathParams(path): PathParams<PlannedOrderIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<ConvertPlannedOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out = mrp_service::convert_planned_order(&ctx.db, &caller, &path.id, req)
        .map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_firm_planned_order(
    ctx: TenantContext,
    PathParams(path): PathParams<PlannedOrderIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<FirmPlannedOrderRequest>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out =
        mrp_service::firm_planned_order(&ctx.db, &caller, &path.id, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_unfirm_planned_order(
    ctx: TenantContext,
    PathParams(path): PathParams<PlannedOrderIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<FirmPlannedOrderRequest>,
) -> ApiResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out =
        mrp_service::unfirm_planned_order(&ctx.db, &caller, &path.id, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_split_planned_order(
    ctx: TenantContext,
    PathParams(path): PathParams<PlannedOrderIdPath>,
    JsonBody(req): JsonBody<SplitPlannedOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out =
        mrp_service::split_planned_order(&ctx.db, &caller, &path.id, req).map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_batch_convert_planned_orders(
    ctx: TenantContext,
    JsonBody(req): JsonBody<BatchConvertPlannedOrdersRequest>,
) -> ApiCreatedResult<JsonValue> {
    let caller = mrp_caller(&ctx);
    let out = mrp_service::batch_convert_planned_orders(&ctx.db, &caller, req)
        .map_err(map_mrp_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}
