use axum::http::StatusCode;
use bomcad_ops::service::transfers::{
    ExpediteTransferBody, MultiPlantStockQuery, ReceiveTransferBody, ShipTransferBody,
    expedite_transfer, get_multi_plant_stock, receive_transfer, ship_transfer,
};
use bomcad_ops::service::{OpsCaller, OpsOutcome, OpsServiceError};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct TransferIdPath {
    pub id: String,
}

fn ops_caller(ctx: &TenantContext) -> OpsCaller<'_> {
    OpsCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_ops_err(err: OpsServiceError) -> ApiError {
    match err {
        OpsServiceError::Validation(msg) => ApiError::validation(msg),
        OpsServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        OpsServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        OpsServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        OpsServiceError::Unprocessable {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::UNPROCESSABLE_ENTITY, code, message, details),
        OpsServiceError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: OpsOutcome) -> JsonValue {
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

impl QuerySchema for MultiPlantStockQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "part_id"),
            qp_bool(reg, "shortages_only"),
        ]
    }
}

impl ApiSchema for ExpediteTransferBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ExpediteTransferBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("from_plant_id", String::schema(r), true),
                ("to_plant_id", String::schema(r), true),
                ("part_id", String::schema(r), true),
                ("qty", JsonValue::schema(r), true),
                ("required_date", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("linked_work_order_id", String::schema(r), false),
                ("linked_sales_order_id", String::schema(r), false),
                ("notes", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("dest_storage_location", String::schema(r), false),
                ("dispatch_now", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ShipTransferBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ShipTransferBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("source_storage_location", String::schema(r), false),
                ("dest_storage_location", String::schema(r), false),
                ("qty", JsonValue::schema(r), false),
                ("posting_date", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ReceiveTransferBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReceiveTransferBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("qty", JsonValue::schema(r), false),
                ("posting_date", String::schema(r), false),
            ])
        })
    }
}

pub async fn get_multi_plant_stock_view(
    ctx: TenantContext,
    QueryParams(query): QueryParams<MultiPlantStockQuery>,
) -> ApiResult<JsonValue> {
    let data = get_multi_plant_stock(&ctx.db, ops_caller(&ctx), &query).map_err(map_ops_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_expedite_transfer(
    ctx: TenantContext,
    JsonBody(body): JsonBody<ExpediteTransferBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = expedite_transfer(&ctx.db, ops_caller(&ctx), body).map_err(map_ops_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_ship_transfer(
    ctx: TenantContext,
    PathParams(path): PathParams<TransferIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ShipTransferBody>,
) -> ApiResult<JsonValue> {
    let outcome = ship_transfer(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_receive_transfer(
    ctx: TenantContext,
    PathParams(path): PathParams<TransferIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ReceiveTransferBody>,
) -> ApiResult<JsonValue> {
    let outcome =
        receive_transfer(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}
