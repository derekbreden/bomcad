use axum::http::StatusCode;
use bomcad_maintenance::service::{
    ListBreakdownsQuery, MaintenanceCaller, MaintenanceOutcome, MaintenanceServiceError,
    ReportBreakdownRequest, ResolveBreakdownRequest, list_breakdowns, report_breakdown,
    resolve_breakdown,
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
pub struct BreakdownIdPath {
    pub id: String,
}

fn maintenance_caller(ctx: &TenantContext) -> MaintenanceCaller<'_> {
    MaintenanceCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_maint_err(err: MaintenanceServiceError) -> ApiError {
    match err {
        MaintenanceServiceError::Validation(msg) => ApiError::validation(msg),
        MaintenanceServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        MaintenanceServiceError::Forbidden(msg) => {
            ApiError::forbidden("INSUFFICIENT_PERMISSION", msg)
        }
        MaintenanceServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        MaintenanceServiceError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: MaintenanceOutcome) -> JsonValue {
    if let Some(ev) = outcome.notify_event {
        ctx.publish_event(ev);
    }
    outcome.data
}

fn qp_str(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: String::schema(reg),
    }
}

fn qp_bool(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: bool::schema(reg),
    }
}

impl QuerySchema for ListBreakdownsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "plant"),
            qp_bool(reg, "active_only"),
        ]
    }
}

impl ApiSchema for ReportBreakdownRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReportBreakdownRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("order_id", String::schema(r), false),
                ("equipment_id", String::schema(r), false),
                ("work_center_id", String::schema(r), true),
                ("description", String::schema(r), true),
                ("failure_mode", String::schema(r), false),
                ("reported_date", String::schema(r), false),
                ("estimated_repair_end", String::schema(r), false),
                ("estimated_downtime_minutes", u32::schema(r), false),
                ("duration_hours", JsonValue::schema(r), false),
                ("waiting_for_parts", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ResolveBreakdownRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ResolveBreakdownRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("resolved_date", String::schema(r), false),
                ("actual_downtime_minutes", u32::schema(r), false),
                ("root_cause", String::schema(r), false),
                ("resolution", String::schema(r), false),
            ])
        })
    }
}

pub async fn get_maintenance_breakdowns(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListBreakdownsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_breakdowns(&ctx.db, maintenance_caller(&ctx), &query).map_err(map_maint_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_report_breakdown(
    ctx: TenantContext,
    JsonBody(body): JsonBody<ReportBreakdownRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        report_breakdown(&ctx.db, maintenance_caller(&ctx), body).map_err(map_maint_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_resolve_breakdown(
    ctx: TenantContext,
    PathParams(path): PathParams<BreakdownIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ResolveBreakdownRequest>,
) -> ApiResult<JsonValue> {
    let outcome = resolve_breakdown(&ctx.db, maintenance_caller(&ctx), &path.id, body)
        .map_err(map_maint_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}
