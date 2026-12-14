use axum::http::StatusCode;
use bomcad_eto::service::{
    CreateEtoProjectRequest, EtoCaller, EtoOutcome, EtoPhaseTransitionRequest, EtoServiceError,
    ListEtoProjectsQuery, create_project, list_projects, update_project_phase,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct EtoProjectIdPath {
    pub id: String,
}

fn eto_caller(ctx: &TenantContext) -> EtoCaller<'_> {
    EtoCaller {
        user_id: &ctx.principal.user_id,
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_eto_err(err: EtoServiceError) -> ApiError {
    match err {
        EtoServiceError::Validation(msg) => ApiError::validation(msg),
        EtoServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        EtoServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        EtoServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        EtoServiceError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: EtoOutcome) -> JsonValue {
    if let Some(ev) = outcome.notify_event {
        ctx.publish_event(ev);
    }
    outcome.data
}

impl QuerySchema for ListEtoProjectsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![QueryParamSpec {
            name: "company",
            required: false,
            schema: String::schema(reg),
        }]
    }
}

impl ApiSchema for CreateEtoProjectRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateEtoProjectRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("project_id", String::schema(r), false),
                ("root_wbs", String::schema(r), false),
                ("name", String::schema(r), true),
                ("customer_id", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("contract_value", String::schema(r), false),
                ("planned_start", String::schema(r), false),
                ("planned_finish", String::schema(r), false),
                ("elements", Vec::<JsonValue>::schema(r), false),
                ("progressive_bom_lines", Vec::<JsonValue>::schema(r), false),
                ("git_commit", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for EtoPhaseTransitionRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("EtoPhaseTransitionRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("wbs_id", String::schema(r), false),
                ("phase", String::schema(r), false),
                ("status", String::schema(r), false),
                ("percent_complete", String::schema(r), false),
                ("as_of", String::schema(r), false),
                ("bom_action", String::schema(r), false),
                ("git_commit", String::schema(r), false),
                ("revision", String::schema(r), false),
                ("line_nos", Vec::<u32>::schema(r), false),
            ])
        })
    }
}

pub async fn get_eto_projects(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListEtoProjectsQuery>,
) -> ApiResult<JsonValue> {
    let outcome = list_projects(&ctx.db, eto_caller(&ctx), query).map_err(map_eto_err)?;
    Ok(ApiOk::ok(emit_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_eto_project(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateEtoProjectRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_project(&ctx.db, eto_caller(&ctx), body).map_err(map_eto_err)?;
    Ok(ApiCreated::new(emit_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_eto_project_phase(
    ctx: TenantContext,
    PathParams(path): PathParams<EtoProjectIdPath>,
    JsonBody(body): JsonBody<EtoPhaseTransitionRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        update_project_phase(&ctx.db, eto_caller(&ctx), &path.id, body).map_err(map_eto_err)?;
    Ok(ApiOk::ok(emit_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}
