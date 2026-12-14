use axum::http::StatusCode;
use bomcad_copilots::{
    BatchDecisionInput, ListProposalsFilter, ProposalService, StageProposalInput,
};
use bomcad_erp_core::ErpError;
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct ProposalIdPath {
    pub id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct DecisionNoteBody {
    #[serde(default, alias = "decision_note")]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RejectProposalBody {
    #[serde(alias = "note", alias = "decision_note")]
    pub reason: String,
}

impl QuerySchema for ListProposalsFilter {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "area",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "status",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl ApiSchema for StageProposalInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("StageProposalInput", |r| {
            object_schema(vec![
                ("id", String::schema(r), false),
                ("area", String::schema(r), false),
                ("kind", String::schema(r), true),
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("title", String::schema(r), true),
                ("summary", String::schema(r), false),
                ("source", JsonValue::schema(r), false),
                ("required_roles", JsonValue::schema(r), false),
                ("payload", JsonValue::schema(r), false),
                ("idempotent", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for BatchDecisionInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BatchDecisionInput", |r| {
            object_schema(vec![
                ("proposal_ids", Vec::<String>::schema(r), true),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for DecisionNoteBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("DecisionNoteBody", |r| {
            object_schema(vec![("note", String::schema(r), false)])
        })
    }
}

impl ApiSchema for RejectProposalBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RejectProposalBody", |r| {
            object_schema(vec![("reason", String::schema(r), true)])
        })
    }
}

fn map_execute_error(err: ErpError) -> ApiError {
    if let ErpError::Validation(ref msg) = err
        && msg.to_ascii_lowercase().contains("already executed")
    {
        return ApiError::custom(
            StatusCode::CONFLICT,
            "PROPOSAL_ALREADY_EXECUTED",
            msg.clone(),
            None,
        );
    }
    ApiError::from(err)
}

pub async fn list_proposals(
    ctx: TenantContext,
    QueryParams(filter): QueryParams<ListProposalsFilter>,
) -> ApiResult<JsonValue> {
    let out = ProposalService::list(&ctx.db, ctx.actor(), &filter)?;
    let body = serde_json::to_value(out).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

pub async fn stage_proposal(
    ctx: TenantContext,
    JsonBody(req): JsonBody<StageProposalInput>,
) -> ApiCreatedResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let record = ProposalService::stage(
        &ctx.db,
        ctx.actor(),
        ctx.is_agent(),
        ctx.tenant(),
        &tenant_dir,
        ctx.workspace_root(),
        req,
    )?;

    ctx.publish_event(json!({
        "kind": "proposal.created",
        "proposal_id": record.id,
        "area": record.area.as_str(),
        "proposal_kind": record.kind,
        "company": record.company.as_str(),
        "status": record.status.as_str(),
        "verification_passed": record.verification.as_ref().is_some_and(|v| v.passed),
        "deep_link": record.deep_link,
        "actor": ctx.actor().id,
    }));

    Ok(ApiCreated::new(json!({
        "proposal": &record,
        "verification": &record.verification,
        "deep_link": &record.deep_link,
    }))
    .with_tenant(ctx.tenant()))
}

pub async fn batch_approve(
    ctx: TenantContext,
    JsonBody(req): JsonBody<BatchDecisionInput>,
) -> ApiResult<JsonValue> {
    let out = ProposalService::batch_approve(&ctx.db, ctx.actor(), ctx.is_agent(), req)?;
    let ids: Vec<&str> = out.proposals.iter().map(|p| p.id.as_str()).collect();
    ctx.publish_event(json!({
        "kind": "proposal.batch_approved",
        "approved_count": out.approved_count,
        "proposal_ids": ids,
        "actor": ctx.actor().id,
    }));
    let body = serde_json::to_value(out).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

fn publish_batch_execution_events(
    ctx: &TenantContext,
    out: &bomcad_copilots::BatchApproveExecuteOutput,
) {
    for prop in out
        .proposals
        .iter()
        .filter(|p| out.executed_ids.iter().any(|id| id == &p.id))
    {
        ctx.publish_event(json!({
            "kind": "proposal.executed",
            "proposal_id": prop.id,
            "company": prop.company.as_str(),
            "status": prop.status.as_str(),
            "execution_result": prop.execution_result,
            "actor": ctx.actor().id,
        }));
    }
    ctx.publish_event(json!({
        "kind": "proposal.batch_approved_and_executed",
        "approved_count": out.approved_count,
        "executed_count": out.executed_count,
        "failed_count": out.failed_count,
        "approved_ids": out.approved_ids,
        "executed_ids": out.executed_ids,
        "actor": ctx.actor().id,
    }));
}

pub async fn batch_approve_and_execute(
    ctx: TenantContext,
    JsonBody(req): JsonBody<BatchDecisionInput>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let out = ProposalService::batch_approve_and_execute(
        &ctx.db,
        ctx.actor(),
        ctx.display_name(),
        ctx.is_agent(),
        &tenant_dir,
        req,
    )?;
    publish_batch_execution_events(&ctx, &out);
    let body = serde_json::to_value(out).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

pub async fn approve_proposal(
    ctx: TenantContext,
    PathParams(path): PathParams<ProposalIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<DecisionNoteBody>,
) -> ApiResult<JsonValue> {
    let proposal =
        ProposalService::approve(&ctx.db, ctx.actor(), ctx.is_agent(), &path.id, req.note)?;
    ctx.publish_event(json!({
        "kind": "proposal.approved",
        "proposal_id": proposal.id,
        "company": proposal.company.as_str(),
        "status": proposal.status.as_str(),
        "actor": ctx.actor().id,
    }));
    Ok(ApiOk::ok(json!({ "proposal": proposal })).with_tenant(ctx.tenant()))
}

pub async fn reject_proposal(
    ctx: TenantContext,
    PathParams(path): PathParams<ProposalIdPath>,
    JsonBody(req): JsonBody<RejectProposalBody>,
) -> ApiResult<JsonValue> {
    let proposal =
        ProposalService::reject(&ctx.db, ctx.actor(), ctx.is_agent(), &path.id, req.reason)?;
    ctx.publish_event(json!({
        "kind": "proposal.rejected",
        "proposal_id": proposal.id,
        "company": proposal.company.as_str(),
        "status": proposal.status.as_str(),
        "actor": ctx.actor().id,
    }));
    Ok(ApiOk::ok(json!({ "proposal": proposal })).with_tenant(ctx.tenant()))
}

pub async fn execute_proposal(
    ctx: TenantContext,
    PathParams(path): PathParams<ProposalIdPath>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let proposal = ProposalService::execute(
        &ctx.db,
        ctx.actor(),
        ctx.display_name(),
        ctx.is_agent(),
        &tenant_dir,
        &path.id,
    )
    .map_err(map_execute_error)?;

    ctx.publish_event(json!({
        "kind": "proposal.executed",
        "proposal_id": proposal.id,
        "company": proposal.company.as_str(),
        "status": proposal.status.as_str(),
        "execution_result": proposal.execution_result,
        "actor": ctx.actor().id,
    }));
    Ok(ApiOk::ok(json!({ "proposal": proposal })).with_tenant(ctx.tenant()))
}
