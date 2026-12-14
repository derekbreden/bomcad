use axum::http::StatusCode;
use bomcad_ledger::inventory_service::remnants::{
    RemnantsQuery, cut_remnant, list_remnants, receive_remnant,
};
use bomcad_ledger::inventory_service::stock::{
    ListMovementsQuery, PostMovementBody, ReconcileLedgerQuery, StockLedgerQuery, get_stock,
    list_movements, post_movement, reconcile_ledger,
};
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerOutcome, LedgerServiceError};
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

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

fn emit_outcome(ctx: &TenantContext, outcome: LedgerOutcome) -> JsonValue {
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

fn qp_usize(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: usize::schema(reg),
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
    let data = emit_outcome(&ctx, outcome);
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
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_cut_remnant(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = cut_remnant(&ctx.db, ledger_caller(&ctx), body).map_err(map_ledger_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
