use axum::http::StatusCode;
use bomcad_ledger::MovementType;
use bomcad_ledger::inventory_service::remnants::{
    RemnantsQuery, cut_remnant, list_remnants, receive_remnant,
};
use bomcad_ledger::inventory_service::stock::{
    ListMovementsQuery, PostMovementBody, ReconcileLedgerQuery, StockLedgerQuery, get_stock,
    list_movements, post_movement, reconcile_ledger,
};
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerServiceError};
use bomcad_ledger::service::opening::{
    OpeningStockRequest, OpeningStockResult, OpeningStockRow, post_opening_stock,
};
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, QueryParams,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_object_schema, object_schema,
    qp_bool, qp_str, qp_usize,
};

fn ledger_caller(ctx: &TenantContext) -> LedgerCaller<'_> {
    LedgerCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_ledger_err(err: LedgerServiceError) -> ApiError {
    match err {
        LedgerServiceError::Validation(msg) => ApiError::validation(msg),
        LedgerServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        LedgerServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        LedgerServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        LedgerServiceError::Erp(e) => e.into(),
    }
}

impl QuerySchema for StockLedgerQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "plant"),
            qp_str(reg, "part_id"),
        ]
    }
}

impl QuerySchema for ListMovementsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "plant"),
            qp_str(reg, "part_id"),
            qp_str(reg, "order_id"),
            qp_usize(reg, "limit"),
        ]
    }
}

impl QuerySchema for ReconcileLedgerQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl QuerySchema for RemnantsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "plant"),
            qp_str(reg, "part_id"),
            qp_bool(reg, "available_only"),
        ]
    }
}

impl ApiSchema for PostMovementBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PostMovementBody", |r| {
            object_schema(vec![
                ("movement_type", String::schema(r), true),
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("qty", String::schema(r), false),
                ("expected_on_hand", String::schema(r), false),
                ("expected_reserved", String::schema(r), false),
                ("unit", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("bucket", JsonValue::schema(r), false),
                ("dest_plant", String::schema(r), false),
                ("dest_storage_location", String::schema(r), false),
                ("dest_bucket", JsonValue::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("unit_cost", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("fx_rate", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("serial_no", String::schema(r), false),
                ("reference", String::schema(r), false),
                ("order_id", String::schema(r), false),
                ("po_id", String::schema(r), false),
                ("so_id", String::schema(r), false),
                ("sto_id", String::schema(r), false),
                ("source_plant", String::schema(r), false),
                ("source_storage_location", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
                ("cost_center", String::schema(r), false),
                ("reason", String::schema(r), false),
                ("reverses_event_id", String::schema(r), false),
                ("service_fee_total", String::schema(r), false),
                ("dest_inventory_class", String::schema(r), false),
                ("target_layer_id", String::schema(r), false),
            ])
        })
    }
}

impl_object_schema!(OpeningStockRow, "OpeningStockRow", {
    "part_id": String,
    "name": String,
    "storage_location": String,
    "qty": String,
    "unit": String,
    "unit_cost": String,
    "sell_price": String => opt,
});

impl_object_schema!(OpeningStockRequest, "OpeningStockRequest", {
    "company": String,
    "plant": String,
    "posting_date": String,
    "rows": Vec<OpeningStockRow>,
});

impl_object_schema!(OpeningStockResult, "OpeningStockResult", {
    "items": usize,
    "total_value": String,
    "currency": String,
});

pub async fn post_ledger_opening_stock(
    ctx: TenantContext,
    JsonBody(body): JsonBody<OpeningStockRequest>,
) -> ApiCreatedResult<OpeningStockResult> {
    let company = body.company.trim().to_owned();
    let result = post_opening_stock(&ctx.db, ledger_caller(&ctx), body).map_err(map_ledger_err)?;
    let movement = MovementType::OpeningStock;
    ctx.publish_event(serde_json::json!({
        "kind": movement.event_type(), "sap_code": movement.sap_code(),
        "company": company, "actor": ctx.actor().id, "items": result.items,
    }));
    Ok(ApiCreated::new(result).with_tenant(ctx.tenant()))
}

pub async fn get_ledger_stock(
    ctx: TenantContext,
    QueryParams(query): QueryParams<StockLedgerQuery>,
) -> ApiResult<JsonValue> {
    let data = get_stock(&ctx.db, ledger_caller(&ctx), &query).map_err(map_ledger_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_ledger_movements(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListMovementsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_movements(&ctx.db, ledger_caller(&ctx), &query).map_err(map_ledger_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_ledger_movement(
    ctx: TenantContext,
    JsonBody(body): JsonBody<PostMovementBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = post_movement(&ctx.db, ledger_caller(&ctx), body).map_err(map_ledger_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_ledger_reconcile(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ReconcileLedgerQuery>,
) -> ApiResult<JsonValue> {
    let data = reconcile_ledger(&ctx.db, ledger_caller(&ctx), &query).map_err(map_ledger_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_ledger_remnants(
    ctx: TenantContext,
    QueryParams(query): QueryParams<RemnantsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_remnants(&ctx.db, ledger_caller(&ctx), &query).map_err(map_ledger_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_receive_remnant(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = receive_remnant(&ctx.db, ledger_caller(&ctx), body).map_err(map_ledger_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_cut_remnant(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = cut_remnant(&ctx.db, ledger_caller(&ctx), body).map_err(map_ledger_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
