use axum::http::{HeaderName, StatusCode};
use bomcad_copilots::actor_sign_off;
use bomcad_erp_core::{Authorizer, Permission};
use bomcad_integrations::adapters::payments::NachaFileRequest;
use bomcad_integrations::product_url::{
    ProductUrlMetadata, ProductUrlRequest, fetch_product_url_metadata,
};
use bomcad_integrations::service::{
    CreatePaymentLinkInput, IntegrationError, IntegrationSyncInput, JiraExportEcoInput,
    NachaBatchOutput, NexusEvaluateInput, UpsertCredentialInput, compute_nexus_summary,
    create_payment_link, delete_credential, evaluate_nexus, export_eco_to_jira,
    generate_nacha_batch, list_credentials, resolve_company_code, status_catalog, sync_provider,
    upsert_credential,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::caller::{Session, SignedWebhookContext, TenantContext};
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiOkOrBinary, ApiOkOrBinaryResult, ApiResult,
    BinaryReply, JsonBody, OptionalJsonBody, PathParams, QueryParams, RawBody,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_bool, qp_i32, qp_str,
};

pub const PERMS_CREDENTIALS_WRITE: &[Permission] = &[
    Permission::ManageFinanceMaster,
    Permission::ManageProcurementMaster,
    Permission::ManageMasterData,
];
pub const PERMS_POST_INVOICE: &[Permission] = &[Permission::PostInvoice];

#[derive(Debug, Default, Deserialize)]
pub struct IntegrationQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub download: Option<bool>,
    #[serde(default)]
    pub account_label: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct NexusSummaryQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "tax_year")]
    pub year: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct ProviderPath {
    pub provider: String,
}

#[derive(Debug, Deserialize)]
pub struct TenantWebhookPath {
    pub tenant: String,
    pub provider: String,
}

impl QuerySchema for IntegrationQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "format"),
            qp_bool(reg, "download"),
            qp_str(reg, "account_label"),
        ]
    }
}

impl QuerySchema for NexusSummaryQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_i32(reg, "year")]
    }
}

impl ApiSchema for UpsertCredentialInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpsertCredentialInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("account_label", String::schema(r), false),
                ("api_key", String::schema(r), false),
                ("api_secret", String::schema(r), false),
                ("access_token", String::schema(r), false),
                ("client_id", String::schema(r), false),
                ("location_id", String::schema(r), false),
                ("base_url", String::schema(r), false),
                ("webhook_secret", String::schema(r), false),
                ("extra", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for IntegrationSyncInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("IntegrationSyncInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("account_code", String::schema(r), false),
                ("account_label", String::schema(r), false),
                ("account_id", String::schema(r), false),
                ("cursor", String::schema(r), false),
                ("from", String::schema(r), false),
                ("to", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for NexusEvaluateInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("NexusEvaluateInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("as_of", String::schema(r), false),
                ("window", JsonValue::schema(r), false),
                ("sales", JsonValue::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for CreatePaymentLinkInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreatePaymentLinkInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("provider", String::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for JiraExportEcoInput {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("JiraExportEcoInput", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("eco_id", String::schema(r), true),
                ("project_key", String::schema(r), false),
                ("issue_type", String::schema(r), false),
                ("webhook_url", String::schema(r), false),
                ("external_issue_key", String::schema(r), false),
                ("stamp_issue_key", bool::schema(r), false),
                ("base_url", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ProductUrlRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ProductUrlRequest", |r| {
            object_schema(vec![("url", String::schema(r), true)])
        })
    }
}

impl ApiSchema for ProductUrlMetadata {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ProductUrlMetadata", |r| {
            object_schema(vec![
                ("url", String::schema(r), true),
                ("canonical_url", String::schema(r), true),
                ("title", Option::<String>::schema(r), false),
                ("vendor", Option::<String>::schema(r), false),
                ("price", Option::<String>::schema(r), false),
                ("currency", Option::<String>::schema(r), false),
                ("spool_grams", Option::<u32>::schema(r), false),
                ("material", Option::<String>::schema(r), false),
                ("color", Option::<String>::schema(r), false),
                ("image_url", Option::<String>::schema(r), false),
                ("source", String::schema(r), true),
            ])
        })
    }
}

fn map_integration_err(err: IntegrationError) -> ApiError {
    match err {
        IntegrationError::Validation(msg) => ApiError::validation(msg),
        IntegrationError::Unauthorized(msg) => ApiError::unauthenticated(msg),
        IntegrationError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        IntegrationError::NotConfigured { provider, message } => ApiError::custom(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INTEGRATION_NOT_CONFIGURED",
            message,
            Some(json!({ "provider": provider })),
        ),
        IntegrationError::UpstreamStatus { provider, status } => ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_INTEGRATION_ERROR",
            format!("upstream provider '{provider}' returned HTTP {status}"),
            Some(json!({ "provider": provider, "upstream_status": status })),
        ),
        IntegrationError::UpstreamInvalidResponse { provider, message } => ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_INVALID_RESPONSE",
            format!("upstream provider '{provider}' returned invalid response: {message}"),
            Some(json!({ "provider": provider })),
        ),
        IntegrationError::UpstreamTransport => ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_TRANSPORT_ERROR",
            "upstream integration transport request failed",
            None,
        ),
        IntegrationError::Internal(msg) => ApiError::internal(msg),
        IntegrationError::Erp(e) => ApiError::from(e),
    }
}

pub async fn get_status(
    ctx: TenantContext,
    QueryParams(query): QueryParams<IntegrationQuery>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), query.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::ReadAll, &company, None)?;
    let vault = ctx.credential_vault().ok();
    let payload = status_catalog(ctx.tenant(), &company, vault.as_ref());
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn list_tenant_credentials(
    ctx: TenantContext,
    QueryParams(query): QueryParams<IntegrationQuery>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), query.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::ReadAll, &company, None)?;
    let vault = ctx
        .credential_vault()
        .map_err(|e| map_integration_err(IntegrationError::from(e)))?;
    let credentials = list_credentials(&vault).map_err(map_integration_err)?;
    Ok(ApiOk::ok(json!({ "credentials": credentials })).with_tenant(ctx.tenant()))
}

pub async fn put_credential(
    ctx: TenantContext,
    PathParams(path): PathParams<ProviderPath>,
    JsonBody(req): JsonBody<UpsertCredentialInput>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), req.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check_any(ctx.actor(), PERMS_CREDENTIALS_WRITE, &company, None)?;
    let vault = ctx
        .credential_vault()
        .map_err(|e| map_integration_err(IntegrationError::from(e)))?;
    let meta = upsert_credential(&vault, &path.provider, req).map_err(map_integration_err)?;
    ctx.publish_event(json!({
        "kind": "integration.credential_updated",
        "company": company.as_str(),
        "provider": meta.provider,
        "account_label": meta.account_label,
        "configured": true,
        "actor": ctx.actor().id,
    }));
    let body = serde_json::to_value(meta).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

pub async fn remove_credential(
    ctx: TenantContext,
    PathParams(path): PathParams<ProviderPath>,
    QueryParams(query): QueryParams<IntegrationQuery>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), query.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check_any(ctx.actor(), PERMS_CREDENTIALS_WRITE, &company, None)?;
    let vault = ctx
        .credential_vault()
        .map_err(|e| map_integration_err(IntegrationError::from(e)))?;
    let (provider, deleted) =
        delete_credential(&vault, &path.provider, query.account_label.as_deref())
            .map_err(map_integration_err)?;
    ctx.publish_event(json!({
        "kind": "integration.credential_deleted",
        "company": company.as_str(),
        "provider": provider,
        "deleted": deleted,
        "actor": ctx.actor().id,
    }));
    Ok(ApiOk::ok(json!({
        "provider": provider,
        "deleted": deleted,
    }))
    .with_tenant(ctx.tenant()))
}

pub async fn trigger_sync(
    ctx: TenantContext,
    PathParams(path): PathParams<ProviderPath>,
    OptionalJsonBody(req): OptionalJsonBody<IntegrationSyncInput>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), req.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::PostJournal, &company, None)?;
    let tenant_dir = ctx.tenant_dir()?;
    let vault = ctx.credential_vault().ok();
    let sign_off = actor_sign_off(ctx.actor(), ctx.display_name(), ctx.is_agent());

    let result = sync_provider(
        &ctx.db,
        &tenant_dir,
        vault.as_ref(),
        &company,
        &sign_off,
        &path.provider,
        req,
    )
    .await
    .map_err(map_integration_err)?;

    ctx.publish_event(json!({
        "kind": "integration.sync_completed",
        "company": company.as_str(),
        "provider": path.provider,
        "actor": ctx.actor().id,
    }));
    Ok(ApiOk::ok(result).with_tenant(ctx.tenant()))
}

fn nacha_binary_reply(batch: NachaBatchOutput) -> BinaryReply {
    BinaryReply::new(
        "text/plain; charset=utf-8",
        batch.filename,
        batch.output.content.into_bytes(),
    )
    .with_header(
        HeaderName::from_static("x-bomcad-sha256"),
        &batch.output.sha256_hex,
    )
    .with_header(
        HeaderName::from_static("x-bomcad-line-count"),
        &batch.output.line_count.to_string(),
    )
    .with_header(
        HeaderName::from_static("x-bomcad-block-count"),
        &batch.output.block_count.to_string(),
    )
    .with_header(
        HeaderName::from_static("x-bomcad-entry-count"),
        &batch.output.entry_count.to_string(),
    )
    .with_header(
        HeaderName::from_static("x-bomcad-entry-hash"),
        &batch.output.entry_hash.to_string(),
    )
}

pub async fn post_nacha(
    ctx: TenantContext,
    QueryParams(query): QueryParams<IntegrationQuery>,
    body: RawBody,
) -> ApiOkOrBinaryResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), query.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::PostJournal, &company, None)?;
    let req: NachaFileRequest = serde_json::from_slice(&body.bytes)
        .map_err(|e| ApiError::validation(format!("invalid NACHA request JSON: {e}")))?;
    let batch = generate_nacha_batch(&req).map_err(map_integration_err)?;
    let wants_json = query
        .format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("json"))
        || (query.download != Some(true)
            && body.accept().contains("application/json")
            && !body.accept().contains("text/plain"));
    if wants_json {
        let data = serde_json::to_value(batch.output)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        return Ok(ApiOkOrBinary::Json(ApiOk::ok(data).with_tenant(ctx.tenant())));
    }
    Ok(ApiOkOrBinary::Binary(nacha_binary_reply(batch)))
}

pub async fn get_nexus_summary(
    ctx: TenantContext,
    QueryParams(query): QueryParams<NexusSummaryQuery>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), query.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::ReadAll, &company, None)?;
    let tenant_dir = ctx.tenant_dir()?;
    let summary = compute_nexus_summary(&ctx.db, &tenant_dir, &company, query.year)
        .map_err(map_integration_err)?;
    Ok(ApiOk::ok(summary).with_tenant(ctx.tenant()))
}

pub async fn post_evaluate_nexus(
    ctx: TenantContext,
    JsonBody(req): JsonBody<NexusEvaluateInput>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), req.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::ReadAll, &company, None)?;
    let report = evaluate_nexus(&req).map_err(map_integration_err)?;
    let body = serde_json::to_value(report).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiOk::ok(body).with_tenant(ctx.tenant()))
}

pub async fn post_payment_link(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreatePaymentLinkInput>,
) -> ApiCreatedResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), req.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::PostInvoice, &company, None)?;
    let tenant_dir = ctx.tenant_dir()?;
    let vault = ctx.credential_vault().ok();
    let sign_off = actor_sign_off(ctx.actor(), ctx.display_name(), ctx.is_agent());

    let link = create_payment_link(
        &ctx.db,
        &tenant_dir,
        vault.as_ref(),
        &company,
        &sign_off,
        req,
    )
    .await
    .map_err(map_integration_err)?;

    let body = serde_json::to_value(link).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(ApiCreated::new(body).with_tenant(ctx.tenant()))
}

pub async fn post_jira_export_eco(
    ctx: TenantContext,
    JsonBody(req): JsonBody<JiraExportEcoInput>,
) -> ApiResult<JsonValue> {
    let company = resolve_company_code(&ctx.db, ctx.actor(), req.company.as_deref())
        .map_err(map_integration_err)?;
    Authorizer::check(ctx.actor(), Permission::WriteDraft, &company, None)?;
    let result = export_eco_to_jira(&ctx.db, ctx.tenant(), &company, &ctx.actor().id, req)
        .await
        .map_err(map_integration_err)?;

    ctx.publish_event(json!({
        "kind": "eco.jira_exported",
        "company": company.as_str(),
        "eco_id": result.get("eco_id"),
        "mode": result.get("mode"),
        "external_issue_key": result.get("external_issue_key"),
        "webhook_delivered": result.get("webhook_delivered"),
        "actor": ctx.actor().id,
    }));
    Ok(ApiOk::ok(result).with_tenant(ctx.tenant()))
}

pub async fn post_product_url(
    _session: Session,
    JsonBody(req): JsonBody<ProductUrlRequest>,
) -> ApiResult<ProductUrlMetadata> {
    let metadata = fetch_product_url_metadata(&req.url)
        .await
        .map_err(map_integration_err)?;
    Ok(ApiOk::ok(metadata))
}

pub async fn post_tenant_webhook(
    ctx: SignedWebhookContext,
    PathParams(path): PathParams<TenantWebhookPath>,
    body: RawBody,
) -> ApiResult<JsonValue> {
    let headers = body.webhook_headers();
    let outcome = ctx
        .process_tenant_webhook(
            &path.tenant,
            &path.provider,
            &headers,
            &body.bytes,
            Utc::now().timestamp(),
        )
        .map_err(map_integration_err)?;
    Ok(ApiOk::ok(outcome.payload).with_tenant(path.tenant))
}

pub async fn post_global_webhook(
    ctx: SignedWebhookContext,
    PathParams(path): PathParams<ProviderPath>,
    body: RawBody,
) -> ApiResult<JsonValue> {
    let headers = body.webhook_headers();
    let outcome = ctx
        .process_global_webhook(
            &path.provider,
            &headers,
            &body.bytes,
            Utc::now().timestamp(),
        )
        .map_err(map_integration_err)?;
    Ok(ApiOk::ok(outcome.payload))
}
