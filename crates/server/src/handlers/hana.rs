use axum::http::StatusCode;
use bomcad_erp_core::Permission;
use bomcad_sap_bridge::SapBridgeError;
use bomcad_sap_bridge::hana::service::{
    self, ChangeAuditQuery, CustomTablePageQuery, FinanceControllingQuery, FinanceGrIrQuery,
    FinanceLedgersQuery, HanaCompareSourceRequest, HanaImportRequest, HanaServiceError,
    MrpPlanQuery, OpsWmPmQmQuery, SearchExtensionsQuery, SimulateReleaseRequest, SpecialStockQuery,
    TreasuryQuery, ValidatePlantOrderRequest,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::caller::TenantContext;
use crate::envelope::{
    ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody, PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

pub const PERMS_HANA_ADMIN: &[Permission] = &[
    Permission::ManageFinanceMaster,
    Permission::EditPlanningParams,
    Permission::ManageMasterData,
];

#[derive(Debug, Deserialize)]
pub struct TablePath {
    pub table: String,
}

#[derive(Debug, Deserialize)]
pub struct LineagePath {
    pub entity: String,
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct IdPath {
    pub id: String,
}

fn map_hana_err(err: HanaServiceError) -> ApiError {
    match err {
        HanaServiceError::Validation(msg) => ApiError::validation(msg),
        HanaServiceError::Forbidden(msg) => ApiError::forbidden("FORBIDDEN", msg),
        HanaServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        HanaServiceError::PlantMaterialBlocked { message, details } => ApiError::custom(
            StatusCode::UNPROCESSABLE_ENTITY,
            "PLANT_MATERIAL_BLOCKED",
            message,
            Some(details),
        ),
        HanaServiceError::Internal(msg) => ApiError::internal(msg),
        HanaServiceError::Sap(SapBridgeError::Erp(e)) => e.into(),
        HanaServiceError::Sap(other) => ApiError::validation(other.to_string()),
        HanaServiceError::Erp(e) => e.into(),
    }
}

impl ApiSchema for HanaImportRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("HanaImportRequest", |r| {
            object_schema(vec![
                ("source_kind", String::schema(r), false),
                ("mandt", String::schema(r), false),
                ("mask_pii", bool::schema(r), false),
                ("pii_secret_key", String::schema(r), false),
                ("as_of_date", String::schema(r), false),
                ("commit", bool::schema(r), false),
                ("source_path", String::schema(r), false),
                ("url", String::schema(r), false),
                ("connection_url", String::schema(r), false),
                ("schema", String::schema(r), false),
                ("bearer_token", String::schema(r), false),
                ("basic_user", String::schema(r), false),
                ("basic_pass", String::schema(r), false),
                ("fiscal_year_from", i32::schema(r), false),
                ("posting_date_from", String::schema(r), false),
                ("table_allowlist", Vec::<String>::schema(r), false),
                ("table_denylist", Vec::<String>::schema(r), false),
                ("exclude_tables", Vec::<String>::schema(r), false),
                ("allow_gdpr_sensitive_tables", bool::schema(r), false),
                ("chunk_size", usize::schema(r), false),
                ("tables", JsonValue::schema(r), false),
                ("sandbox_id", String::schema(r), false),
                ("target_kurst", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for HanaCompareSourceRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("HanaCompareSourceRequest", |r| {
            object_schema(vec![
                ("source_kind", String::schema(r), false),
                ("source_path", String::schema(r), false),
                ("url", String::schema(r), false),
                ("connection_url", String::schema(r), false),
                ("schema", String::schema(r), false),
                ("mandt", String::schema(r), false),
                ("bearer_token", String::schema(r), false),
                ("basic_user", String::schema(r), false),
                ("basic_pass", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SimulateReleaseRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SimulateReleaseRequest", |r| {
            object_schema(vec![
                ("release", bool::schema(r), false),
                ("note", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ValidatePlantOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ValidatePlantOrderRequest", |r| {
            object_schema(vec![
                ("material", String::schema(r), true),
                ("plant", String::schema(r), true),
                ("order_type", String::schema(r), false),
                ("qty", String::schema(r), false),
                ("as_of", String::schema(r), false),
            ])
        })
    }
}

impl QuerySchema for CustomTablePageQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "limit",
                required: false,
                schema: usize::schema(reg),
            },
            QueryParamSpec {
                name: "offset",
                required: false,
                schema: usize::schema(reg),
            },
        ]
    }
}

impl QuerySchema for SearchExtensionsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "q",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "limit",
                required: false,
                schema: usize::schema(reg),
            },
        ]
    }
}

impl QuerySchema for SpecialStockQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "material",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "as_of",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for MrpPlanQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "as_of",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for FinanceLedgersQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "ledger",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "as_of",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "from",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for FinanceGrIrQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "as_of",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for FinanceControllingQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "ledger",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "from",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "to",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "as_of",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "plant",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "cost_center",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "profit_center",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "wbs",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "product_line",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "segment",
                required: false,
                schema: String::schema(reg),
            },
        ]
    }
}

impl QuerySchema for TreasuryQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![QueryParamSpec {
            name: "company",
            required: false,
            schema: String::schema(reg),
        }]
    }
}

impl QuerySchema for ChangeAuditQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "table",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "limit",
                required: false,
                schema: usize::schema(reg),
            },
        ]
    }
}

impl QuerySchema for OpsWmPmQmQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![QueryParamSpec {
            name: "plant",
            required: false,
            schema: String::schema(reg),
        }]
    }
}

pub async fn import_sandbox(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<HanaImportRequest>,
) -> ApiResult<JsonValue> {
    let commit = req.commit;
    let roots = ctx.hana_host_roots()?;
    let report = service::import_sandbox(&ctx.db, ctx.tenant(), &roots, req)
        .await
        .map_err(map_hana_err)?;

    if commit {
        ctx.publish_event(json!({
            "event_type": "hana.sandbox.imported",
            "tenant": ctx.tenant(),
            "run_id": report.run_id,
            "sandbox_id": report.sandbox_id,
            "mandt": report.mandt,
            "pii_masked": report.pii_masked,
            "tables_imported": report.scorecard.tables_imported,
            "columns_discovered": report.scorecard.columns_discovered,
            "timestamp": Utc::now().to_rfc3339(),
        }));
    }

    let payload = serde_json::to_value(report).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_coverage(ctx: TenantContext) -> ApiResult<JsonValue> {
    let payload = service::get_coverage(&ctx.db).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_custom_table_page(
    ctx: TenantContext,
    PathParams(path): PathParams<TablePath>,
    QueryParams(query): QueryParams<CustomTablePageQuery>,
) -> ApiResult<JsonValue> {
    let payload =
        service::get_custom_table_page(&ctx.db, &path.table, &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_lineage(
    ctx: TenantContext,
    PathParams(path): PathParams<LineagePath>,
) -> ApiResult<JsonValue> {
    let payload = service::get_lineage(&ctx.db, &path.entity, &path.id).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn search_extensions(
    ctx: TenantContext,
    QueryParams(query): QueryParams<SearchExtensionsQuery>,
) -> ApiResult<JsonValue> {
    let payload = service::search_extensions(&ctx.db, &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn list_sales_orders(ctx: TenantContext) -> ApiResult<JsonValue> {
    let payload = service::list_sales_orders(&ctx.db).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn simulate_sales_release(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    OptionalJsonBody(req): OptionalJsonBody<SimulateReleaseRequest>,
) -> ApiResult<JsonValue> {
    let out = service::simulate_sales_release(&ctx.db, &ctx.actor().id, &path.id, req)
        .map_err(map_hana_err)?;

    ctx.publish_event(json!({
        "event_type": "hana.sandbox.credit_release_simulated",
        "tenant": ctx.tenant(),
        "order_id": out.order_id,
        "delta_id": out.delta_id,
        "cmgst": out.cmgst,
        "credit_blocked": out.credit_blocked,
        "timestamp": Utc::now().to_rfc3339(),
    }));

    Ok(ApiOk::ok(out.payload).with_tenant(ctx.tenant()))
}

pub async fn get_mrp_special_stock(
    ctx: TenantContext,
    QueryParams(query): QueryParams<SpecialStockQuery>,
) -> ApiResult<JsonValue> {
    let payload = service::get_mrp_special_stock(&ctx.db, &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_mrp_plan(
    ctx: TenantContext,
    QueryParams(query): QueryParams<MrpPlanQuery>,
) -> ApiResult<JsonValue> {
    let payload = service::get_mrp_plan(&ctx.db, &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_procure_orders(ctx: TenantContext) -> ApiResult<JsonValue> {
    let payload = service::get_procure_orders(&ctx.db).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_finance_ledgers(
    ctx: TenantContext,
    QueryParams(query): QueryParams<FinanceLedgersQuery>,
) -> ApiResult<JsonValue> {
    let payload =
        service::get_finance_ledgers(&ctx.db, ctx.actor(), &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_finance_gr_ir(
    ctx: TenantContext,
    QueryParams(query): QueryParams<FinanceGrIrQuery>,
) -> ApiResult<JsonValue> {
    let payload = service::get_finance_gr_ir(&ctx.db, ctx.actor(), &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_finance_controlling(
    ctx: TenantContext,
    QueryParams(query): QueryParams<FinanceControllingQuery>,
) -> ApiResult<JsonValue> {
    let payload =
        service::get_finance_controlling(&ctx.db, ctx.actor(), &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_finance_treasury(
    ctx: TenantContext,
    QueryParams(query): QueryParams<TreasuryQuery>,
) -> ApiResult<JsonValue> {
    let payload =
        service::get_finance_treasury(&ctx.db, ctx.actor(), &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_finance_change_audit(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ChangeAuditQuery>,
) -> ApiResult<JsonValue> {
    let payload =
        service::get_finance_change_audit(&ctx.db, ctx.actor(), &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_ops_wm_pm_qm(
    ctx: TenantContext,
    QueryParams(query): QueryParams<OpsWmPmQmQuery>,
) -> ApiResult<JsonValue> {
    let payload = service::get_ops_wm_pm_qm(&ctx.db, &query).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_engineering_plm(ctx: TenantContext) -> ApiResult<JsonValue> {
    let payload = service::get_engineering_plm(&ctx.db).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn validate_engineering_order(
    ctx: TenantContext,
    JsonBody(req): JsonBody<ValidatePlantOrderRequest>,
) -> ApiResult<JsonValue> {
    let payload = service::validate_engineering_order(&ctx.db, req).map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn get_compare_source(ctx: TenantContext) -> ApiResult<JsonValue> {
    let roots = ctx.hana_host_roots()?;
    let payload = service::compare_source(&ctx.db, &roots, None)
        .await
        .map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn post_compare_source(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<HanaCompareSourceRequest>,
) -> ApiResult<JsonValue> {
    let roots = ctx.hana_host_roots()?;
    let payload = service::compare_source(&ctx.db, &roots, Some(req))
        .await
        .map_err(map_hana_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn reset_snapshot(ctx: TenantContext) -> ApiResult<JsonValue> {
    let report = service::reset_snapshot(&ctx.db).map_err(map_hana_err)?;

    ctx.publish_event(json!({
        "event_type": "hana.sandbox.snapshot_reset",
        "tenant": ctx.tenant(),
        "reverted_delta_count": report.reverted_delta_count,
        "reverted_event_count": report.reverted_event_count,
        "restored_master_rows": report.restored_master_rows,
        "restored_domain_projections": report.restored_domain_projections,
        "local_delta_count": 0,
        "timestamp": Utc::now().to_rfc3339(),
    }));

    Ok(ApiOk::ok(json!({
        "reset": true,
        "reverted_delta_count": report.reverted_delta_count,
        "reverted_event_count": report.reverted_event_count,
        "restored_master_rows": report.restored_master_rows,
        "restored_domain_projections": report.restored_domain_projections,
        "local_delta_count": 0,
    }))
    .with_tenant(ctx.tenant()))
}
