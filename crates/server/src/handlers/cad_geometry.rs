use bomcad_cad_bridge::service::CompanyOnlyQuery;
use bomcad_cad_bridge::service::geometry::{
    CadClashScanRequest, CadFitRequest, CadSyncRequest, CncAnalyzeRequest, ListFitRulesQuery,
    ListFitRunsQuery, NcAnalyzeRequest, RunFitRulesRequest, UpsertFitRuleRequest, check_fit,
    clash_scan, cnc_analyze, delete_fit_rule, get_model_mesh, list_fit_rules, list_fit_runs,
    nc_analyze, run_fit_rules, sync_project, upsert_fit_rule,
};
use bomcad_cad_bridge::service::print_overlay::{
    CadPrintRequest, MaterialsOverlayQuery, estimate_print, get_materials_stock_overlay,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody, PathParams,
    QueryParams,
};
use crate::handlers::cad_pdm::{FileIdPath, into_binary_reply, with_cad_caller};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_str};

#[derive(Debug, Deserialize)]
pub struct FitRuleIdPath {
    pub rule_id: String,
}

impl QuerySchema for ListFitRulesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "part_id")]
    }
}

impl QuerySchema for ListFitRunsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "part_id"),
            qp_str(reg, "file_id"),
        ]
    }
}

impl QuerySchema for MaterialsOverlayQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "file_id")]
    }
}

impl ApiSchema for CadSyncRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CadSyncRequest", |r| {
            object_schema(vec![
                ("project_root", String::schema(r), true),
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CncAnalyzeRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CncAnalyzeRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("file_id", String::schema(r), false),
                ("scene", JsonValue::schema(r), false),
                ("cad_path", String::schema(r), false),
                ("display_units", String::schema(r), false),
                ("allowances", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for NcAnalyzeRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("NcAnalyzeRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("file_id", String::schema(r), false),
                ("source", String::schema(r), false),
                ("nc_path", String::schema(r), false),
                ("options", JsonValue::schema(r), false),
                ("expected_cad_sha256", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CadFitRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CadFitRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("file_id", String::schema(r), false),
                ("scene", JsonValue::schema(r), false),
                ("cad_path", String::schema(r), false),
                ("part_a", String::schema(r), true),
                ("part_b", String::schema(r), true),
                ("kind", String::schema(r), false),
                ("min_clearance_mm", f64::schema(r), false),
                ("max_clearance_mm", f64::schema(r), false),
                ("pull", Vec::<f64>::schema(r), false),
                ("travel_mm", f64::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CadClashScanRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CadClashScanRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("file_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("scene", JsonValue::schema(r), false),
                ("cad_path", String::schema(r), false),
                ("clearance_threshold_mm", f64::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpsertFitRuleRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpsertFitRuleRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("rule_id", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("name", String::schema(r), true),
                ("solid_a", String::schema(r), true),
                ("solid_b", String::schema(r), true),
                ("min_clearance_mm", f64::schema(r), true),
                ("max_clearance_mm", f64::schema(r), false),
                ("gate_eco", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RunFitRulesRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RunFitRulesRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("file_id", String::schema(r), false),
                ("part_id", String::schema(r), false),
                ("rule_ids", Vec::<String>::schema(r), false),
                ("scene", JsonValue::schema(r), false),
                ("cad_path", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CadPrintRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CadPrintRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("file_id", String::schema(r), false),
                ("scene", JsonValue::schema(r), false),
                ("cad_path", String::schema(r), false),
                ("gcode", String::schema(r), false),
                ("material", String::schema(r), false),
                ("nozzle_mm", f64::schema(r), false),
                ("layer_height_mm", f64::schema(r), false),
                ("infill_pct", f64::schema(r), false),
                ("filament_cost_per_kg", f64::schema(r), false),
                ("machine_rate_per_hr", f64::schema(r), false),
                ("parts_per_bed", u32::schema(r), false),
            ])
        })
    }
}

pub async fn post_cad_sync(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CadSyncRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| sync_project(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn post_cnc_analyze(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CncAnalyzeRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| cnc_analyze(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn post_nc_analyze(
    ctx: TenantContext,
    JsonBody(body): JsonBody<NcAnalyzeRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| nc_analyze(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn get_cad_model_mesh(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> Result<BinaryReply, ApiError> {
    let reply = with_cad_caller(&ctx, |caller| {
        get_model_mesh(&ctx.db, caller, &path.file_id, &query)
    })?;
    Ok(into_binary_reply(reply, format!("{}.mesh", path.file_id)))
}

pub async fn post_cad_fit(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CadFitRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| check_fit(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn post_cad_clash_scan(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CadClashScanRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| clash_scan(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn get_cad_fit_rules(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListFitRulesQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| list_fit_rules(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn post_cad_fit_rule(
    ctx: TenantContext,
    JsonBody(body): JsonBody<UpsertFitRuleRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| upsert_fit_rule(&ctx.db, caller, body))?;
    Ok(ApiCreated::new(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn delete_cad_fit_rule(
    ctx: TenantContext,
    PathParams(path): PathParams<FitRuleIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        delete_fit_rule(&ctx.db, caller, &path.rule_id, &query)
    })?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn post_cad_fit_rules_run(
    ctx: TenantContext,
    JsonBody(body): JsonBody<RunFitRulesRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| run_fit_rules(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn get_cad_fit_runs(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListFitRunsQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| list_fit_runs(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn post_cad_print(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CadPrintRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| estimate_print(&ctx.db, caller, body))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}

pub async fn get_cad_materials_stock_overlay(
    ctx: TenantContext,
    QueryParams(query): QueryParams<MaterialsOverlayQuery>,
) -> ApiResult<JsonValue> {
    let outcome =
        with_cad_caller(&ctx, |caller| get_materials_stock_overlay(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(ctx.emit_events(outcome.data, outcome.notify_event)).with_tenant(ctx.tenant()))
}
