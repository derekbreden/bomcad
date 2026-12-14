use bomcad_wms::service::{
    WavePickBody, WmsBinsQuery, WmsCaller, WmsOutcome, WmsServiceError, list_bins, pick_wave,
};
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

fn wms_caller(ctx: &TenantContext) -> WmsCaller<'_> {
    WmsCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_wms_err(err: WmsServiceError) -> ApiError {
    match err {
        WmsServiceError::Validation(msg) => ApiError::validation(msg),
        WmsServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        WmsServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        WmsServiceError::Internal(msg) => ApiError::internal(msg),
        WmsServiceError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: WmsOutcome) -> JsonValue {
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

impl QuerySchema for WmsBinsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "plant")]
    }
}

impl ApiSchema for WavePickBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("WavePickBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("wave_id", String::schema(r), false),
                ("strategy", String::schema(r), false),
                ("planning_date", String::schema(r), false),
                ("persist_wave", bool::schema(r), false),
                ("demands", Vec::<JsonValue>::schema(r), true),
            ])
        })
    }
}

pub async fn get_wms_bins(
    ctx: TenantContext,
    QueryParams(query): QueryParams<WmsBinsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_bins(&ctx.db, wms_caller(&ctx), &query).map_err(map_wms_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_wms_wave_pick(
    ctx: TenantContext,
    JsonBody(body): JsonBody<WavePickBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = pick_wave(&ctx.db, wms_caller(&ctx), body).map_err(map_wms_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
