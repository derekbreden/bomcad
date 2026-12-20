use bomcad_ops::service::execution::{
    CancelWorkOrderBody, CompleteWorkOrderBody, ConfirmWorkOrderBody, KitLineInput,
    KitWorkOrderBody, OutsideProcessReceiveBody, OutsideProcessSendBody, RescheduleWorkOrderBody,
    ScrapRemakeBody, WorkOrderRemnantReturnBody, cancel_work_order, complete_work_order,
    confirm_work_order, kit_work_order, outside_process_receive, outside_process_send,
    remnant_return, reschedule_work_order, scrap_remake,
};
use bomcad_ops::service::split_mto::{
    ReleaseMtoWoBody, SplitWorkOrderBody, release_mto_work_order, split_work_order,
};
use bomcad_ops::service::work_orders::{
    CreateWorkOrderBody, ListWorkOrdersQuery, ReleaseWorkOrderBody, UpdateWorkOrderComponentsBody,
    WorkOrderAvailabilityQuery, WorkOrderCostingQuery, create_work_order,
    get_work_order_availability, get_work_order_costing, list_work_orders, release_work_order,
    update_work_order_components,
};
use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiOk, ApiResult, JsonBody, OptionalJsonBody, PathParams,
    QueryParams,
};
use crate::handlers::ops::{map_ops_err, ops_caller};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_str,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

#[derive(Debug, Deserialize)]
pub struct WorkOrderIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct SalesOrderLinePath {
    pub id: String,
    pub line_no: u32,
}

impl QuerySchema for ListWorkOrdersQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "plant"),
            qp_str(reg, "status"),
        ]
    }
}

impl QuerySchema for WorkOrderAvailabilityQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl QuerySchema for WorkOrderCostingQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "quoted_revenue"),
            qp_str(reg, "quoted_cost"),
        ]
    }
}

impl ApiSchema for CreateWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateWorkOrderBody", |r| {
            object_schema(vec![
                ("id", String::schema(r), false),
                ("company", String::schema(r), false),
                ("plant_id", String::schema(r), false),
                ("item_id", String::schema(r), true),
                ("revision", String::schema(r), false),
                ("qty_ordered", JsonValue::schema(r), true),
                ("start_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("sales_order_id", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
                ("bom_id", String::schema(r), false),
                ("routing_id", String::schema(r), false),
                ("cad_commit", String::schema(r), false),
                ("quoted_total", JsonValue::schema(r), false),
                ("priority", String::schema(r), false),
                ("is_rush", bool::schema(r), false),
                ("auto_release", bool::schema(r), false),
                ("allow_missing_parts_override", bool::schema(r), false),
                ("override_reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpdateWorkOrderComponentsBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpdateWorkOrderComponentsBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("components", Vec::<JsonValue>::schema(r), true),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ReleaseWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReleaseWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("release_date", String::schema(r), false),
                ("allow_missing_parts_override", bool::schema(r), false),
                ("override_reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for KitLineInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("KitLineInput", |r| {
            object_schema(vec![
                ("item_id", String::schema(r), true),
                (
                    "qty",
                    serde_json::json!({ "type": "string", "description": "Decimal quantity string" }),
                    true,
                ),
                ("lot_id", String::schema(r), false),
                (
                    "unit_cost",
                    serde_json::json!({ "type": "string", "description": "Optional decimal unit cost string" }),
                    false,
                ),
            ])
        })
    }
}

impl ApiSchema for KitWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("KitWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("lines", Vec::<KitLineInput>::schema(r), false),
                ("expected_version", u64::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for WorkOrderRemnantReturnBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("WorkOrderRemnantReturnBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("remnant_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("remaining_length_in", JsonValue::schema(r), true),
                ("unit_cost_per_in", JsonValue::schema(r), false),
                ("rack_location", String::schema(r), false),
                ("return_date", String::schema(r), false),
                ("notes", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for OutsideProcessSendBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("OutsideProcessSendBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("op_seq", u32::schema(r), false),
                ("vendor_id", String::schema(r), true),
                ("qty", JsonValue::schema(r), true),
                ("transferred_wip_value", JsonValue::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("po_id", String::schema(r), false),
                ("process_spec", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for OutsideProcessReceiveBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("OutsideProcessReceiveBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("op_seq", u32::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("qty", JsonValue::schema(r), true),
                ("unit_charge", JsonValue::schema(r), false),
                ("outside_service_cost", JsonValue::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("cert_ref", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ConfirmWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ConfirmWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("seq", u32::schema(r), false),
                ("actual_setup_minutes", JsonValue::schema(r), false),
                ("actual_run_minutes", JsonValue::schema(r), false),
                ("actual_labor_minutes", JsonValue::schema(r), false),
                ("actual_machine_minutes", JsonValue::schema(r), false),
                ("good_qty", JsonValue::schema(r), false),
                ("scrap_qty", JsonValue::schema(r), false),
                ("scrap_reason", String::schema(r), false),
                ("scrap_category", String::schema(r), false),
                ("scrap_reason_code", String::schema(r), false),
                ("confirmed_at", String::schema(r), false),
                ("expected_version", u64::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CompleteWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CompleteWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("good_qty", JsonValue::schema(r), true),
                ("scrap_qty", JsonValue::schema(r), false),
                ("completion_date", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("backflush_remaining", bool::schema(r), false),
                ("close_when_complete", bool::schema(r), false),
                ("serials", Vec::<String>::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RescheduleWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RescheduleWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("start_date", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CancelWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CancelWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ScrapRemakeBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ScrapRemakeBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("seq", u32::schema(r), true),
                ("scrap_qty", String::schema(r), true),
                ("reason", String::schema(r), true),
                ("scrap_category", String::schema(r), false),
                ("scrap_reason_code", String::schema(r), false),
                ("scrap_date", String::schema(r), true),
                ("replacement_materials", Vec::<JsonValue>::schema(r), false),
                ("accrued_unit_wip_cost_override", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ReleaseMtoWoBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReleaseMtoWoBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("wo_id", String::schema(r), false),
                ("start_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("is_rush", bool::schema(r), false),
                ("release_immediately", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SplitWorkOrderBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SplitWorkOrderBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("split_qty", JsonValue::schema(r), true),
                ("child_wo_id", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("is_rush", bool::schema(r), false),
                ("reason", String::schema(r), false),
                ("release_child", bool::schema(r), false),
            ])
        })
    }
}

pub async fn get_work_orders(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListWorkOrdersQuery>,
) -> ApiResult<JsonValue> {
    let data = list_work_orders(&ctx.db, ops_caller(&ctx), &query).map_err(map_ops_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_create_work_order(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateWorkOrderBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_work_order(&ctx.db, ops_caller(&ctx), body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn put_work_order_components(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<UpdateWorkOrderComponentsBody>,
) -> ApiResult<JsonValue> {
    let outcome = update_work_order_components(&ctx.db, ops_caller(&ctx), &path.id, body)
        .map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_work_order_availability_view(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    QueryParams(query): QueryParams<WorkOrderAvailabilityQuery>,
) -> ApiResult<JsonValue> {
    let data = get_work_order_availability(&ctx.db, ops_caller(&ctx), &path.id, &query)
        .map_err(map_ops_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_release_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ReleaseWorkOrderBody>,
) -> ApiResult<JsonValue> {
    let outcome =
        release_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_work_order_costing_view(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    QueryParams(query): QueryParams<WorkOrderCostingQuery>,
) -> ApiResult<JsonValue> {
    let data = get_work_order_costing(&ctx.db, ops_caller(&ctx), &path.id, &query)
        .map_err(map_ops_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_kit_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<KitWorkOrderBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = kit_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_remnant_return(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<WorkOrderRemnantReturnBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = remnant_return(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_outside_process_send(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<OutsideProcessSendBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        outside_process_send(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_outside_process_receive(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<OutsideProcessReceiveBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        outside_process_receive(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_confirm_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<ConfirmWorkOrderBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        confirm_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_complete_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<CompleteWorkOrderBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        complete_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_reschedule_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<RescheduleWorkOrderBody>,
) -> ApiResult<JsonValue> {
    let outcome =
        reschedule_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_cancel_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<CancelWorkOrderBody>,
) -> ApiResult<JsonValue> {
    let outcome =
        cancel_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_split_work_order(
    ctx: TenantContext,
    PathParams(path): PathParams<WorkOrderIdPath>,
    JsonBody(body): JsonBody<SplitWorkOrderBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome =
        split_work_order(&ctx.db, ops_caller(&ctx), &path.id, body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_scrap_remake(
    ctx: TenantContext,
    JsonBody(body): JsonBody<ScrapRemakeBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = scrap_remake(&ctx.db, ops_caller(&ctx), body).map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_release_mto_wo(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderLinePath>,
    OptionalJsonBody(body): OptionalJsonBody<ReleaseMtoWoBody>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = release_mto_work_order(&ctx.db, ops_caller(&ctx), &path.id, path.line_no, body)
        .map_err(map_ops_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
