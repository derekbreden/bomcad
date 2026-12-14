use axum::http::StatusCode;
use bomcad_mes::service::{
    ListMesExecutionsQuery, MesCaller, MesClockRequest, MesOutcome, MesServiceError,
    list_executions, record_clock,
};
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

fn mes_caller(ctx: &TenantContext) -> MesCaller<'_> {
    MesCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_mes_err(err: MesServiceError) -> ApiError {
    match err {
        MesServiceError::Validation(msg) => ApiError::validation(msg),
        MesServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        MesServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        MesServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        MesServiceError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: MesOutcome) -> JsonValue {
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

impl QuerySchema for ListMesExecutionsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "work_order_id")]
    }
}

impl ApiSchema for MesClockRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("MesClockRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("scrap_reason", String::schema(r), false),
                ("station_name", String::schema(r), false),
                ("action", String::schema(r), true),
                ("work_order_id", String::schema(r), true),
                ("routing_step_seq", u32::schema(r), true),
            ])
        })
    }
}

pub async fn get_mes_executions(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListMesExecutionsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_executions(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_clock(
    ctx: TenantContext,
    JsonBody(body): JsonBody<MesClockRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = record_clock(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
