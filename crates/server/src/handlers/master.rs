use axum::http::StatusCode;
use bomcad_erp_core::{AccountCode, AccountType, CompanyCode};
use bomcad_master::{
    AccountsListParams, ApplyCoaTemplateRequest, BusinessProfile, MasterAccount, MasterEngine,
    MasterError, MasterListParams, MasterWriteAction, NextSequenceRequest, SalesOrderRecord,
    UpsertAccountInput,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams, VersionSpec,
};
use crate::handlers::escalations::CompanyQuery;
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_enum_schema, impl_object_schema,
    qparam,
};

#[derive(Debug, Deserialize)]
pub struct MasterKindPath {
    pub kind: String,
}

#[derive(Debug, Deserialize)]
pub struct MasterEntityIdPath {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct AccountCodePath {
    pub code: String,
}

#[derive(Debug, Deserialize)]
pub struct ItemIdPath {
    pub id: String,
}

fn map_master_err(err: MasterError) -> ApiError {
    match err {
        MasterError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        MasterError::Forbidden(msg) => ApiError::forbidden("FORBIDDEN", msg),
        MasterError::Validation(msg) => ApiError::validation(msg),
        MasterError::Conflict { message, details } => ApiError {
            status: StatusCode::CONFLICT,
            code: "CONFLICT",
            message,
            details: Some(details),
            retryable: false,
        },
        MasterError::ReleasedRevisionConflict { message, details } => ApiError {
            status: StatusCode::CONFLICT,
            code: "CONFLICT",
            message,
            details: Some(details),
            retryable: false,
        },
        MasterError::MaterialStatusBlocked { message, details } => ApiError {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "MATERIAL_STATUS_BLOCKED",
            message,
            details: Some(details),
            retryable: false,
        },
        MasterError::Erp(inner) => ApiError::from(inner),
    }
}

fn extract_put_version_and_payload(
    header_or_query: Option<u64>,
    raw_body: JsonValue,
) -> Result<(u64, JsonValue), ApiError> {
    let body_version = raw_body
        .as_object()
        .and_then(|obj| obj.get("expected_version"))
        .and_then(JsonValue::as_u64);
    let expected_version = body_version.or(header_or_query).ok_or_else(|| {
        ApiError::validation("missing required expected_version for optimistic concurrency update")
    })?;
    let payload = match raw_body {
        JsonValue::Object(mut map) => {
            if map.get("data").is_some_and(JsonValue::is_object) {
                map.remove("data").unwrap_or(JsonValue::Null)
            } else {
                map.remove("expected_version");
                JsonValue::Object(map)
            }
        }
        other => other,
    };
    Ok((expected_version, payload))
}

fn extract_optional_version(
    header_or_query: Option<u64>,
    raw_body: &JsonValue,
) -> Option<u64> {
    header_or_query.or_else(|| {
        raw_body
            .as_object()
            .and_then(|obj| obj.get("expected_version"))
            .and_then(JsonValue::as_u64)
    })
}

// ---------------------------------------------------------------- Chart of Accounts & Sequences

pub async fn list_accounts(
    ctx: TenantContext,
    QueryParams(params): QueryParams<AccountsListParams>,
) -> ApiResult<JsonValue> {
    let data = MasterEngine::list_accounts(&ctx.db, ctx.actor(), &params).map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_account(
    ctx: TenantContext,
    PathParams(path): PathParams<AccountCodePath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<MasterAccount> {
    let account =
        MasterEngine::get_account(&ctx.db, ctx.actor(), &path.code, q.company.as_deref())
            .map_err(map_master_err)?;
    Ok(ApiOk::ok(account).with_tenant(ctx.tenant()))
}

pub async fn upsert_account(
    ctx: TenantContext,
    JsonBody(input): JsonBody<UpsertAccountInput>,
) -> ApiCreatedResult<MasterAccount> {
    let account =
        MasterEngine::upsert_account(&ctx.db, ctx.actor(), &input).map_err(map_master_err)?;
    Ok(ApiCreated::new(account).with_tenant(ctx.tenant()))
}

pub async fn put_account(
    ctx: TenantContext,
    PathParams(path): PathParams<AccountCodePath>,
    JsonBody(input): JsonBody<UpsertAccountInput>,
) -> ApiResult<MasterAccount> {
    let account = MasterEngine::put_account(&ctx.db, ctx.actor(), &path.code, &input)
        .map_err(map_master_err)?;
    Ok(ApiOk::ok(account).with_tenant(ctx.tenant()))
}

pub async fn apply_coa_template(
    ctx: TenantContext,
    JsonBody(req): JsonBody<ApplyCoaTemplateRequest>,
) -> ApiResult<JsonValue> {
    let data =
        MasterEngine::apply_coa_template(&ctx.db, ctx.actor(), &req).map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn deactivate_account(
    ctx: TenantContext,
    PathParams(path): PathParams<AccountCodePath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<MasterAccount> {
    let account =
        MasterEngine::deactivate_account(&ctx.db, ctx.actor(), &path.code, q.company.as_deref())
            .map_err(map_master_err)?;
    Ok(ApiOk::ok(account).with_tenant(ctx.tenant()))
}

pub async fn next_sequence_number(
    ctx: TenantContext,
    JsonBody(req): JsonBody<NextSequenceRequest>,
) -> ApiResult<JsonValue> {
    let data =
        MasterEngine::next_sequence_number(&ctx.db, ctx.actor(), &req).map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_item_where_used(
    ctx: TenantContext,
    PathParams(path): PathParams<ItemIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let data = MasterEngine::item_where_used(&ctx.db, ctx.actor(), &path.id, q.company.as_deref())
        .map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Unified 21-Entity Master CRUD

pub async fn list_entities(
    ctx: TenantContext,
    PathParams(path): PathParams<MasterKindPath>,
    QueryParams(params): QueryParams<MasterListParams>,
) -> ApiResult<JsonValue> {
    let data = MasterEngine::list_entities(&ctx.db, ctx.actor(), &path.kind, &params)
        .map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_entity(
    ctx: TenantContext,
    PathParams(path): PathParams<MasterKindPath>,
    JsonBody(payload): JsonBody<JsonValue>,
) -> ApiCreatedResult<JsonValue> {
    let data = MasterEngine::create_entity(&ctx.db, ctx.actor(), &path.kind, payload)
        .map_err(map_master_err)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_entity(
    ctx: TenantContext,
    PathParams(path): PathParams<MasterEntityIdPath>,
) -> ApiResult<JsonValue> {
    let data = MasterEngine::get_entity(&ctx.db, ctx.actor(), &path.kind, &path.id)
        .map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn update_entity(
    ctx: TenantContext,
    PathParams(path): PathParams<MasterEntityIdPath>,
    VersionSpec(version_spec): VersionSpec,
    JsonBody(raw_body): JsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    MasterEngine::check_released_revision_immutability(
        &ctx.db, ctx.actor(), &path.kind, &path.id, MasterWriteAction::Update,
    )
    .map_err(map_master_err)?;
    let (expected_version, payload) = extract_put_version_and_payload(version_spec, raw_body)?;
    let wip_lookup = |co: &CompanyCode, wo_id: &str| {
        bomcad_ops::service::work_orders::load_live_work_order_wip_snapshot(&ctx.db, co, wo_id)
    };
    let data = MasterEngine::update_entity_with_wip(
        &ctx.db, ctx.actor(), &path.kind, &path.id, expected_version, payload, Some(&wip_lookup),
    )
    .map_err(map_master_err)?;
    if path.kind.eq_ignore_ascii_case("sales-orders")
        && let Ok(so) = serde_json::from_value::<SalesOrderRecord>(data["data"].clone())
    {
        let _ = bomcad_sales::workbench::sync_sales_order_lines_to_event_store(
            &ctx.db, &so.company, &so, &ctx.actor().id,
        );
    }
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn archive_entity(
    ctx: TenantContext,
    PathParams(path): PathParams<MasterEntityIdPath>,
    VersionSpec(version_spec): VersionSpec,
    OptionalJsonBody(raw_body): OptionalJsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    MasterEngine::check_released_revision_immutability(
        &ctx.db,
        ctx.actor(),
        &path.kind,
        &path.id,
        MasterWriteAction::Archive,
    )
    .map_err(map_master_err)?;
    let expected_version = extract_optional_version(version_spec, &raw_body).ok_or_else(|| {
        ApiError::validation(
            "missing required expected_version for optimistic concurrency archive",
        )
    })?;
    let wip_lookup = |co: &CompanyCode, wo_id: &str| {
        bomcad_ops::service::work_orders::load_live_work_order_wip_snapshot(&ctx.db, co, wo_id)
    };
    let data = MasterEngine::archive_entity_with_wip(
        &ctx.db,
        ctx.actor(),
        &path.kind,
        &path.id,
        expected_version,
        Some(&wip_lookup),
    )
    .map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn restore_entity(
    ctx: TenantContext,
    PathParams(path): PathParams<MasterEntityIdPath>,
    VersionSpec(version_spec): VersionSpec,
    OptionalJsonBody(raw_body): OptionalJsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    let supplied_version = extract_optional_version(version_spec, &raw_body);
    let data = MasterEngine::restore_entity(
        &ctx.db,
        ctx.actor(),
        &path.kind,
        &path.id,
        supplied_version,
    )
    .map_err(map_master_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Query & OpenAPI schemas

impl QuerySchema for MasterListParams {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("company", String::schema(reg)),
            qparam("status", String::schema(reg)),
            qparam("include_archived", bool::schema(reg)),
            qparam("parent_id", String::schema(reg)),
            qparam("code", String::schema(reg)),
            qparam("search", String::schema(reg)),
            qparam("limit", usize::schema(reg)),
            qparam("offset", usize::schema(reg)),
        ]
    }
}

impl QuerySchema for AccountsListParams {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("company", String::schema(reg)),
            qparam("include_inactive", bool::schema(reg)),
        ]
    }
}

impl ApiSchema for AccountCode {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        serde_json::json!({ "type": "string" })
    }
}

impl_enum_schema!(AccountType, "AccountType", [
    "asset", "liability", "equity", "revenue", "expense", "contra_asset", "clearing"
]);

impl_enum_schema!(BusinessProfile, "BusinessProfile", [
    "ag_farm", "local_service", "smb_general", "hardware_d2c", "cnc_job_shop", "enterprise_mfg"
]);

impl_object_schema!(MasterAccount, "MasterAccount", {
    "code": AccountCode,
    "company": CompanyCode,
    "name": String,
    "account_type": AccountType,
    "parent_code": Option<AccountCode> => opt,
    "role": Option<String> => opt,
    "tax_line_hint": Option<String> => opt,
    "is_control": bool,
    "is_active": bool,
    "updated_at": DateTime<Utc>,
});

impl_object_schema!(UpsertAccountInput, "UpsertAccountInput", {
    "company": CompanyCode,
    "code": AccountCode,
    "name": String,
    "account_type": AccountType,
    "parent_code": Option<AccountCode> => opt,
    "role": Option<String> => opt,
    "tax_line_hint": Option<String> => opt,
    "is_control": bool => opt,
    "is_active": Option<bool> => opt,
});

impl_object_schema!(ApplyCoaTemplateRequest, "ApplyCoaTemplateRequest", {
    "company": String,
    "business_profile": BusinessProfile,
});

impl_object_schema!(NextSequenceRequest, "NextSequenceRequest", {
    "company": String,
    "prefix": String,
    "year": Option<i32> => opt,
});
