use axum::http::StatusCode;
use bomcad_erp_core::{Permission, Role};
use bomcad_quality::service::{
    self, CompleteCapaActionBody, CreateCapaBody, CreateGaugeBody, CreateInspectionBody,
    CreateNcrBody, CreatePlanBody, DispositionNcrBody, LinkQualityRecord, ListCapasQuery,
    ListInspectionsQuery, ListNcrsQuery, ListPlansQuery, QualityCaller, QualityCompanyQuery,
    QualityError, QualityMember, SpawnQualityEcoBody, UpdateCapa8dBody, UpdateGaugeBody,
    VerifyCloseCapaBody,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

pub const PERMS_QUALITY_WRITE: &[Permission] = &[Permission::ManageQuality];
pub const ROLES_CAPA_VERIFY_CLOSE: &[Role] = &[Role::QualityInspector, Role::Admin];

#[derive(Debug, Deserialize)]
pub struct QualityIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct CapaActionPath {
    pub id: String,
    pub action_id: String,
}

fn quality_caller(ctx: &TenantContext) -> QualityCaller {
    QualityCaller {
        actor: ctx.actor().clone(),
        user_id: ctx.principal.user_id.clone(),
        display_name: ctx.display_name().to_string(),
        is_agent: ctx.is_agent(),
    }
}

fn quality_members(ctx: &TenantContext) -> Vec<QualityMember> {
    ctx.tenant_members()
        .unwrap_or_default()
        .into_iter()
        .map(|row| QualityMember {
            user_id: row.user.user_id,
            display_name: row.user.display_name,
            email: row.user.email,
        })
        .collect()
}

fn map_quality_err(err: QualityError) -> ApiError {
    match err {
        QualityError::Validation(msg) => ApiError::validation(msg),
        QualityError::BadRequest(msg) => {
            ApiError::custom(StatusCode::BAD_REQUEST, "BAD_REQUEST", msg, None)
        }
        QualityError::Forbidden(msg) => ApiError::forbidden("FORBIDDEN", msg),
        QualityError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        QualityError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        QualityError::Custom {
            status_code,
            code,
            message,
            details,
        } => {
            let status = StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_REQUEST);
            let det = (!details.is_null()).then_some(details);
            ApiError::custom(status, code, message, det)
        }
        QualityError::Internal(msg) => ApiError::internal(msg),
    }
}

impl QuerySchema for QualityCompanyQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![QueryParamSpec {
            name: "company",
            required: false,
            schema: String::schema(reg),
        }]
    }
}

impl QuerySchema for ListPlansQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "part_id",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for ListInspectionsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "work_order_id",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for ListNcrsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "work_order_id",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for ListCapasQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "ncr_id",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl ApiSchema for CreateGaugeBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateGaugeBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("gauge_id", String::schema(r), false),
                ("name", String::schema(r), true),
                ("serial_no", String::schema(r), true),
                ("calibrated_on", String::schema(r), false),
                ("calibration_due", String::schema(r), true),
                ("cert_ref", String::schema(r), false),
                ("status", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpdateGaugeBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpdateGaugeBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("name", String::schema(r), false),
                ("serial_no", String::schema(r), false),
                ("calibrated_on", String::schema(r), false),
                ("calibration_due", String::schema(r), false),
                ("cert_ref", String::schema(r), false),
                ("status", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreatePlanBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreatePlanBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("plan_id", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("revision", String::schema(r), false),
                ("stage", String::schema(r), false),
                ("title", String::schema(r), false),
                ("characteristics", JsonValue::schema(r), false),
                ("required_digital_checks", JsonValue::schema(r), false),
                ("atex_certificate_ref", String::schema(r), false),
                ("import_from_drawing_file_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateInspectionBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateInspectionBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("inspection_id", String::schema(r), false),
                ("plan_id", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("purchase_order_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("revision", String::schema(r), false),
                ("stage", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("serial_no", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
                ("inspector_id", String::schema(r), false),
                ("inspected_at", String::schema(r), false),
                ("git_commit", String::schema(r), false),
                ("measurements", JsonValue::schema(r), false),
                ("attribute_measurements", JsonValue::schema(r), false),
                ("digital_checks", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateNcrBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateNcrBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("ncr_id", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("inspection_record_id", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("revision", String::schema(r), false),
                ("lot_id", String::schema(r), false),
                ("serial_no", String::schema(r), false),
                ("affected_qty", JsonValue::schema(r), false),
                ("unit", String::schema(r), false),
                ("unit_cost", JsonValue::schema(r), false),
                ("source_inventory_account", String::schema(r), false),
                ("severity", String::schema(r), true),
                ("description", String::schema(r), true),
                ("defect_codes", JsonValue::schema(r), false),
                ("defect_code", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("opened_at", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for DispositionNcrBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("DispositionNcrBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("disposition", String::schema(r), true),
                ("rationale", String::schema(r), false),
                ("concession_approver", String::schema(r), false),
                ("rework_routing_id", String::schema(r), false),
                ("vendor_rma_ref", String::schema(r), false),
                ("decided_at", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SpawnQualityEcoBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SpawnQualityEcoBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("from_rev", String::schema(r), false),
                ("to_rev", String::schema(r), false),
                ("title", String::schema(r), false),
                ("affected_op_seq", u32::schema(r), false),
                ("priority", String::schema(r), false),
                ("assignee", String::schema(r), false),
                ("workflow_id", String::schema(r), false),
                ("bom_changes", JsonValue::schema(r), false),
                ("routing_changes", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for LinkQualityRecord {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("LinkQualityRecord", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("ncr_id", String::schema(r), false),
                ("capa_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateCapaBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateCapaBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("capa_id", String::schema(r), false),
                ("ncr_id", String::schema(r), false),
                ("ncr_ids", JsonValue::schema(r), false),
                ("root_cause", String::schema(r), true),
                ("corrective_action", String::schema(r), false),
                ("corrective_actions", JsonValue::schema(r), false),
                ("containment_action", String::schema(r), false),
                ("preventive_actions", JsonValue::schema(r), false),
                ("owner", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("opened_at", String::schema(r), false),
                ("linked_eco_id", String::schema(r), false),
                ("disciplines_8d", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CompleteCapaActionBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CompleteCapaActionBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("completed_at", String::schema(r), false),
                ("linked_eco_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpdateCapa8dBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpdateCapa8dBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("linked_eco_id", String::schema(r), false),
                ("disciplines_8d", JsonValue::schema(r), false),
                ("d1_team", String::schema(r), false),
                ("d2_problem_statement", String::schema(r), false),
                ("d3_containment", String::schema(r), false),
                ("d4_root_cause_method", String::schema(r), false),
                ("d5_chosen_corrective_action", String::schema(r), false),
                ("d6_implementation_notes", String::schema(r), false),
                ("d7_preventive_measures", String::schema(r), false),
                ("d8_team_recognition", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for VerifyCloseCapaBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("VerifyCloseCapaBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("verified_by", String::schema(r), false),
                ("verified_at", String::schema(r), false),
                ("method", String::schema(r), false),
                ("effective", bool::schema(r), false),
                ("evidence_inspection_ids", JsonValue::schema(r), false),
                ("notes", String::schema(r), false),
            ])
        })
    }
}

fn publish_events(ctx: &TenantContext, events: Vec<JsonValue>) {
    for ev in events {
        ctx.publish_event(ev);
    }
}

pub async fn get_gauges(
    ctx: TenantContext,
    QueryParams(query): QueryParams<QualityCompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let data = service::list_gauges(&ctx.db, &caller, &query).map_err(map_quality_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_gauge(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateGaugeBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let out = service::create_gauge(&ctx.db, &caller, req).map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn put_gauge(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    JsonBody(req): JsonBody<UpdateGaugeBody>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let out = service::update_gauge(&ctx.db, &caller, &path.id, req).map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn get_plans(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListPlansQuery>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let data = service::list_plans(&ctx.db, &caller, &query).map_err(map_quality_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_plan(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreatePlanBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let out = service::create_plan(&ctx.db, &caller, req).map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn get_inspections(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListInspectionsQuery>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let data = service::list_inspections(&ctx.db, &caller, &query).map_err(map_quality_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_inspection(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateInspectionBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let out = service::record_inspection(&ctx.db, &caller, req).map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn get_ncrs(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListNcrsQuery>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let data = service::list_ncrs(&ctx.db, &caller, &members, &query).map_err(map_quality_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_ncr(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateNcrBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::open_ncr(&ctx.db, &caller, &members, req).map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_ncr_disposition(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    JsonBody(req): JsonBody<DispositionNcrBody>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::disposition_ncr(&ctx.db, &caller, &members, &path.id, req)
        .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_ncr_spawn_eco(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<SpawnQualityEcoBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::spawn_eco_from_ncr(&ctx.db, &caller, &members, &path.id, req)
        .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_eco_link(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    JsonBody(req): JsonBody<LinkQualityRecord>,
) -> ApiResult<JsonValue> {
    let out = service::link_quality_record(&ctx.db, &quality_caller(&ctx), &path.id, req)
        .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn get_capas(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListCapasQuery>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let data = service::list_capas(&ctx.db, &caller, &members, &query).map_err(map_quality_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_capa(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateCapaBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::open_capa(&ctx.db, &caller, &members, req).map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_capa_complete_action(
    ctx: TenantContext,
    PathParams(path): PathParams<CapaActionPath>,
    OptionalJsonBody(req): OptionalJsonBody<CompleteCapaActionBody>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out =
        service::complete_capa_action(&ctx.db, &caller, &members, &path.id, &path.action_id, req)
            .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn patch_capa_8d(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    JsonBody(req): JsonBody<UpdateCapa8dBody>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::update_capa_8d(&ctx.db, &caller, &members, &path.id, req)
        .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_capa_verify_close(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<VerifyCloseCapaBody>,
) -> ApiResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::verify_close_capa(&ctx.db, &caller, &members, &path.id, req)
        .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiOk::ok(out.data).with_tenant(ctx.tenant()))
}

pub async fn post_capa_spawn_eco(
    ctx: TenantContext,
    PathParams(path): PathParams<QualityIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<SpawnQualityEcoBody>,
) -> ApiCreatedResult<JsonValue> {
    let caller = quality_caller(&ctx);
    let members = quality_members(&ctx);
    let out = service::spawn_eco_from_capa(&ctx.db, &caller, &members, &path.id, req)
        .map_err(map_quality_err)?;
    publish_events(&ctx, out.events);
    Ok(ApiCreated::new(out.data).with_tenant(ctx.tenant()))
}
