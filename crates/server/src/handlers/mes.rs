use axum::http::StatusCode;
use bomcad_mes::service::{
    AckOutboxRequest, BindGenealogyRequest, CreateStationRequest, DispatchStationRequest,
    FreezeGenealogyRequest, GetOeeQuery, ListExternalOutboxQuery, ListGatesQuery,
    ListGenealogyQuery, ListMesExecutionsQuery, ListReasonsQuery, ListStationsQuery, MesCaller,
    MesClockRequest, MesServiceError, MesTransferRequest, RecordMachineEventRequest,
    RecordQaMeasureRequest, StationSessionRequest, UnlockQaGateRequest, UpsertExternalOrderRequest,
    ack_external_outbox, bind_genealogy, create_station, dispatch_station_work, freeze_genealogy,
    get_oee, list_executions, list_external_outbox, list_gates, list_genealogy, list_reasons,
    list_stations, record_clock, record_machine_event, record_qa_measure, record_transfer,
    station_session, unlock_qa_gate, upsert_external_order,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_bool, qp_str,
    qp_usize,
};

#[derive(Debug, Deserialize)]
pub struct StationIdPath {
    pub station_id: String,
}

#[derive(Debug, Deserialize)]
pub struct OutboxEventIdPath {
    pub event_id: String,
}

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

// ---------------------------------------------------------------- Query schemas

impl QuerySchema for ListMesExecutionsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "work_order_id")]
    }
}

impl QuerySchema for ListStationsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "plant"),
            qp_str(reg, "work_center_id"),
        ]
    }
}

impl QuerySchema for ListGatesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "work_order_id"),
            qp_bool(reg, "blocked_only"),
        ]
    }
}

impl QuerySchema for ListGenealogyQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "work_order_id"),
            qp_str(reg, "parent_serial"),
        ]
    }
}

impl QuerySchema for ListReasonsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl QuerySchema for GetOeeQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "work_center_id"),
            qp_str(reg, "from"),
            qp_str(reg, "to"),
        ]
    }
}

impl QuerySchema for ListExternalOutboxQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "system"),
            qp_str(reg, "status"),
            qp_usize(reg, "limit"),
        ]
    }
}

// ---------------------------------------------------------------- Request body schemas

impl ApiSchema for MesClockRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("MesClockRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("scrap_reason", String::schema(r), false),
                ("scrap_category", String::schema(r), false),
                ("scrap_reason_code", String::schema(r), false),
                ("category", String::schema(r), false),
                ("reason_code", String::schema(r), false),
                ("report_breakdown", bool::schema(r), false),
                ("station_name", String::schema(r), false),
                ("action", String::schema(r), true),
                ("work_order_id", String::schema(r), true),
                ("routing_step_seq", u32::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for MesTransferRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("MesTransferRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("from_seq", u32::schema(r), true),
                ("to_seq", u32::schema(r), false),
                ("qty", JsonValue::schema(r), true),
                ("parent_serial", String::schema(r), false),
                ("transferred_at", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateStationRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateStationRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("station_id", String::schema(r), true),
                ("work_center_id", String::schema(r), true),
                ("display_name", String::schema(r), true),
                ("touch_kiosk_mode", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for StationSessionRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("StationSessionRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("action", String::schema(r), true),
                ("timestamp", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for DispatchStationRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("DispatchStationRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("routing_step_seq", u32::schema(r), true),
                ("priority", String::schema(r), false),
                ("scene_mesh_filename", String::schema(r), false),
                ("highlight_solids", Vec::<String>::schema(r), false),
                ("fit_overlay_targets", Vec::<JsonValue>::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RecordQaMeasureRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RecordQaMeasureRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("inspection_id", String::schema(r), false),
                ("station_id", String::schema(r), true),
                ("work_order_id", String::schema(r), true),
                ("routing_step_seq", u32::schema(r), true),
                ("next_step_seq", u32::schema(r), false),
                ("plan_id", String::schema(r), true),
                ("parent_serial", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("measured_at", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("affected_qty", JsonValue::schema(r), false),
                ("git_commit", String::schema(r), false),
                ("measurements", Vec::<JsonValue>::schema(r), false),
                ("digital_checks", Vec::<JsonValue>::schema(r), false),
                ("fail_severity", String::schema(r), false),
                ("ncr_id_override", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UnlockQaGateRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UnlockQaGateRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("routing_step_seq", u32::schema(r), true),
                ("parent_serial", String::schema(r), false),
                ("ncr_id", String::schema(r), true),
                ("unlocked_at", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for BindGenealogyRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BindGenealogyRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("parent_serial", String::schema(r), true),
                ("component_part", String::schema(r), true),
                ("child_lot_or_serial", JsonValue::schema(r), true),
                ("qty", JsonValue::schema(r), true),
                ("unit", String::schema(r), false),
                ("solid_name", String::schema(r), true),
                ("revision", String::schema(r), false),
                ("description", String::schema(r), false),
                ("station_id", String::schema(r), false),
                ("routing_step_seq", u32::schema(r), false),
                ("firmware_version", String::schema(r), false),
                ("calibration_cert", String::schema(r), false),
                ("is_wear_part", bool::schema(r), false),
                ("recommended_service_hours", u32::schema(r), false),
                ("bound_at", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FreezeGenealogyRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FreezeGenealogyRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("parent_serial", String::schema(r), true),
                ("parent_lot_id", String::schema(r), false),
                ("root_node_id", String::schema(r), false),
                ("root_solid_names", Vec::<String>::schema(r), false),
                ("assembly_description", String::schema(r), false),
                ("completed_at", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RecordMachineEventRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RecordMachineEventRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("event_key", String::schema(r), true),
                ("work_center_id", String::schema(r), true),
                ("station_id", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("routing_step_seq", u32::schema(r), false),
                ("state", String::schema(r), true),
                ("recorded_at", String::schema(r), false),
                ("duration_seconds", u64::schema(r), true),
                ("cycle_count", u64::schema(r), false),
                ("alarm_code", String::schema(r), false),
                ("alarm_message", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpsertExternalOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpsertExternalOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("system", String::schema(r), true),
                ("external_order_id", String::schema(r), true),
                ("work_order_id", String::schema(r), false),
                ("suppress_local_gl", bool::schema(r), false),
                ("item_id", String::schema(r), true),
                ("revision", String::schema(r), false),
                ("qty_ordered", JsonValue::schema(r), true),
                ("start_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("routing_id", String::schema(r), false),
                ("operations", Vec::<JsonValue>::schema(r), false),
                ("components", Vec::<JsonValue>::schema(r), false),
                ("auto_release", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for AckOutboxRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("AckOutboxRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("ack", bool::schema(r), false),
                ("error", String::schema(r), false),
            ])
        })
    }
}

// ---------------------------------------------------------------- Handlers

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
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_transfer(
    ctx: TenantContext,
    JsonBody(body): JsonBody<MesTransferRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = record_transfer(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_mes_stations(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListStationsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_stations(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_station(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateStationRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_station(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_station_session(
    ctx: TenantContext,
    PathParams(path): PathParams<StationIdPath>,
    JsonBody(body): JsonBody<StationSessionRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        station_session(&ctx.db, mes_caller(&ctx), &path.station_id, body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_station_dispatch(
    ctx: TenantContext,
    PathParams(path): PathParams<StationIdPath>,
    JsonBody(body): JsonBody<DispatchStationRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = dispatch_station_work(&ctx.db, mes_caller(&ctx), &path.station_id, body)
        .map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_mes_gates(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListGatesQuery>,
) -> ApiResult<JsonValue> {
    let data = list_gates(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_qa_measure(
    ctx: TenantContext,
    JsonBody(body): JsonBody<RecordQaMeasureRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = record_qa_measure(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_qa_unlock(
    ctx: TenantContext,
    JsonBody(body): JsonBody<UnlockQaGateRequest>,
) -> ApiResult<JsonValue> {
    let outcome = unlock_qa_gate(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_mes_genealogy(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListGenealogyQuery>,
) -> ApiResult<JsonValue> {
    let data = list_genealogy(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_genealogy_bind(
    ctx: TenantContext,
    JsonBody(body): JsonBody<BindGenealogyRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = bind_genealogy(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_genealogy_freeze(
    ctx: TenantContext,
    JsonBody(body): JsonBody<FreezeGenealogyRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = freeze_genealogy(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_mes_reasons(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListReasonsQuery>,
) -> ApiResult<JsonValue> {
    let data = list_reasons(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_mes_oee(
    ctx: TenantContext,
    QueryParams(query): QueryParams<GetOeeQuery>,
) -> ApiResult<JsonValue> {
    let data = get_oee(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_machine_event(
    ctx: TenantContext,
    JsonBody(body): JsonBody<RecordMachineEventRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = record_machine_event(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_external_order(
    ctx: TenantContext,
    JsonBody(body): JsonBody<UpsertExternalOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = upsert_external_order(&ctx.db, mes_caller(&ctx), body).map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_mes_external_outbox(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListExternalOutboxQuery>,
) -> ApiResult<JsonValue> {
    let data = list_external_outbox(&ctx.db, mes_caller(&ctx), &query).map_err(map_mes_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_mes_external_outbox_ack(
    ctx: TenantContext,
    PathParams(path): PathParams<OutboxEventIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<AckOutboxRequest>,
) -> ApiResult<JsonValue> {
    let outcome = ack_external_outbox(&ctx.db, mes_caller(&ctx), &path.event_id, body)
        .map_err(map_mes_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}
