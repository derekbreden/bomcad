use axum::http::StatusCode;
use bomcad_sales::orders_service::estimate_convert::{
    ConvertEstimateToSalesOrderRequest, convert_estimate_to_sales_order,
};
use bomcad_sales::orders_service::fulfillment::{
    CancelSalesOrderRequest, RescheduleSalesOrderRequest, ShipSalesOrderRequest, cancel_order,
    reschedule_order, ship_order,
};
use bomcad_sales::orders_service::quotes::{
    AwardSalesQuoteRequest, CreateSalesQuoteRequest, ListSalesQuotesQuery, QuotePdfQuery,
    award_quote, create_quote, evaluate_quote_matrix, list_quotes, render_quote_pdf_bytes,
};
use bomcad_sales::orders_service::{SalesOrdersCaller, SalesOrdersError, SalesOrdersOutcome};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody,
    OptionalJsonBody, PathParams, QueryParams,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema,
};

#[derive(Debug, Deserialize)]
pub struct SalesOrderIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct QuoteIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct EstimateIdPath {
    pub estimate_id: String,
}

fn sales_caller(ctx: &TenantContext) -> SalesOrdersCaller<'_> {
    SalesOrdersCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_sales_err(err: SalesOrdersError) -> ApiError {
    match err {
        SalesOrdersError::Validation(msg) => ApiError::validation(msg),
        SalesOrdersError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        SalesOrdersError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        SalesOrdersError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        SalesOrdersError::Unprocessable {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::UNPROCESSABLE_ENTITY, code, message, Some(details)),
        SalesOrdersError::Internal(msg) => ApiError::internal(msg),
        SalesOrdersError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: SalesOrdersOutcome) -> JsonValue {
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

impl QuerySchema for ListSalesQuotesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "customer_id")]
    }
}

impl QuerySchema for QuotePdfQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl ApiSchema for ShipSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ShipSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("shipment_id", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("carrier", String::schema(r), false),
                ("tracking_no", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for RescheduleSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RescheduleSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("requested_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CancelSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CancelSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateSalesQuoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateSalesQuoteRequest", |r| {
            object_schema(vec![
                ("id", String::schema(r), false),
                ("company", String::schema(r), false),
                ("customer_id", String::schema(r), true),
                ("title", String::schema(r), true),
                ("quote_date", String::schema(r), false),
                ("valid_until", String::schema(r), false),
                ("mode", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), false),
                ("qty_options", Vec::<JsonValue>::schema(r), false),
                ("tax_amount", JsonValue::schema(r), false),
                ("notes", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for AwardSalesQuoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("AwardSalesQuoteRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("selected_qty", JsonValue::schema(r), true),
                ("customer_po", String::schema(r), false),
                ("create_work_order", bool::schema(r), false),
                ("deposit_pct", JsonValue::schema(r), false),
                ("part_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ConvertEstimateToSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ConvertEstimateToSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("customer_id", String::schema(r), false),
                ("customer_name", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("requested_ship_date", String::schema(r), false),
                ("customer_po", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), false),
            ])
        })
    }
}

pub async fn post_ship_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<ShipSalesOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = ship_order(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_reschedule_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<RescheduleSalesOrderRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        reschedule_order(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_cancel_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<CancelSalesOrderRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        cancel_order(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_quote_matrix(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    let outcome =
        evaluate_quote_matrix(&ctx.db, sales_caller(&ctx), body).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn get_sales_quotes(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListSalesQuotesQuery>,
) -> ApiResult<JsonValue> {
    let outcome = list_quotes(&ctx.db, sales_caller(&ctx), query).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_sales_quote(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateSalesQuoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_quote(&ctx.db, sales_caller(&ctx), body).map_err(map_sales_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_award_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    JsonBody(body): JsonBody<AwardSalesQuoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        award_quote(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_sales_quote_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    QueryParams(query): QueryParams<QuotePdfQuery>,
) -> Result<BinaryReply, ApiError> {
    let (bytes, filename) = render_quote_pdf_bytes(&ctx.db, sales_caller(&ctx), &path.id, query)
        .map_err(map_sales_err)?;
    Ok(BinaryReply::new("application/pdf", filename, bytes).inline())
}

pub async fn post_convert_estimate_to_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<EstimateIdPath>,
    JsonBody(body): JsonBody<ConvertEstimateToSalesOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = convert_estimate_to_sales_order(&ctx.db, sales_caller(&ctx), &path.estimate_id, body)
        .map_err(map_sales_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
