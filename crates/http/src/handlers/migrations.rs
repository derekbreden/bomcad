use std::collections::BTreeMap;

use axum::http::StatusCode;
use bomcad_integrations::migrate::{
    MigrationEngine, MigrationError, PcMarsMigrationRequest, QuickBooksMigrationRequest,
    SapMigrationRequest,
};
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{ApiError, ApiOk, ApiResult, JsonBody};
use crate::schema::impl_object_schema;

fn map_migration_err(err: MigrationError) -> ApiError {
    match err {
        MigrationError::Forbidden(msg) => ApiError::forbidden("FORBIDDEN", msg),
        MigrationError::Validation(msg) => ApiError::validation(msg),
        MigrationError::TieOutFailed { message, report } => ApiError {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "VALIDATION_ERROR",
            message,
            details: Some(report),
            retryable: false,
        },
        MigrationError::Erp(inner) => ApiError::from(inner),
    }
}

pub async fn post_quickbooks(
    ctx: TenantContext,
    JsonBody(req): JsonBody<QuickBooksMigrationRequest>,
) -> ApiResult<JsonValue> {
    let att_dir = ctx.tenant_dir()?.join("attachments");
    let report = MigrationEngine::run_quickbooks(&ctx.db, ctx.actor(), &att_dir, &req)
        .map_err(map_migration_err)?;
    let data = serde_json::to_value(report).map_err(|e| ApiError::validation(e.to_string()))?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_pcmars(
    ctx: TenantContext,
    JsonBody(req): JsonBody<PcMarsMigrationRequest>,
) -> ApiResult<JsonValue> {
    let report =
        MigrationEngine::run_pcmars(&ctx.db, ctx.actor(), &req).map_err(map_migration_err)?;
    let data = serde_json::to_value(report).map_err(|e| ApiError::validation(e.to_string()))?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_sap(
    ctx: TenantContext,
    JsonBody(req): JsonBody<SapMigrationRequest>,
) -> ApiResult<JsonValue> {
    let report = MigrationEngine::run_sap(&ctx.db, ctx.actor(), &req).map_err(map_migration_err)?;
    let data = serde_json::to_value(report).map_err(|e| ApiError::validation(e.to_string()))?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

impl_object_schema!(QuickBooksMigrationRequest, "QuickBooksMigrationRequest", {
    "company": Option<String> => opt,
    "format": String => opt,
    "payload": Option<String> => opt,
    "content_base64": Option<String> => opt,
    "filename": Option<String> => opt,
    "payload_json": Option<JsonValue> => opt,
    "files": BTreeMap<String, String> => opt,
    "commit": bool => opt,
    "currency": Option<String> => opt,
    "as_of_date": Option<String> => opt,
    "expected_trial_balance_debits": Option<String> => opt,
    "expected_trial_balance_credits": Option<String> => opt,
    "expected_account_balances": BTreeMap<String, String> => opt,
});

impl_object_schema!(PcMarsMigrationRequest, "PcMarsMigrationRequest", {
    "company": Option<String> => opt,
    "payload": Option<String> => opt,
    "content_base64": Option<String> => opt,
    "filename": Option<String> => opt,
    "commit": bool => opt,
    "currency": Option<String> => opt,
    "default_cash_account": Option<String> => opt,
    "expected_trial_balance_debits": Option<String> => opt,
    "expected_trial_balance_credits": Option<String> => opt,
    "expected_account_balances": BTreeMap<String, String> => opt,
});

impl_object_schema!(SapMigrationRequest, "SapMigrationRequest", {
    "company": Option<String> => opt,
    "plant": Option<String> => opt,
    "tables": BTreeMap<String, JsonValue> => opt,
    "b1_tables": BTreeMap<String, JsonValue> => opt,
    "commit": bool => opt,
    "allow_warnings": bool => opt,
    "skip_blocked_entities": bool => opt,
    "currency": Option<String> => opt,
    "as_of_date": Option<String> => opt,
});
