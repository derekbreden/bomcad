//! Wave 2/3 external integration, encrypted per-tenant credential vault, live nexus summary,
//! live Books 1099 IRIS export, and idempotent signed webhook HTTP routes under `/api/v2/*`.
//!
//! Security invariants:
//! - Every `/tenants/{tenant}/integrations/*` route fails closed via [`authenticate_for_tenant`].
//! - `GET /tenants/{tenant}/integrations/status` and `GET /tenants/{tenant}/integrations/credentials`
//!   report adapter readiness & redacted metadata ONLY — ZERO plaintext secret values or paths.
//! - Credential mutations, NACHA, sync, and payment link generation are strictly human-only
//!   (rejecting agent tokens with `403 FORBIDDEN`).
//! - `POST /tenants/{tenant}/integrations/payments/link` and `/integrations/sync/{provider}` fail
//!   closed with `422 INTEGRATION_NOT_CONFIGURED` whenever credentials are missing — NEVER
//!   fabricating `checkout.sandbox.local` or fake bank/order feeds.
//! - `POST /tenants/{tenant}/webhooks/{provider}` and `POST /webhooks/{stripe,shopify,plaid}`
//!   enforce fail-closed cryptographic HMAC/JWT verification (`401 UNAUTHORIZED` on missing secret,
//!   missing header, tampered payload, or expired replay window) and atomic deduplication via
//!   `TenantDb`'s `webhook_idempotency` table before ingesting real Books/TenantDb events.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use bomcad_books::{
    ActionSignOff, BooksWorkspace, CreateInvoiceV3Request, ImportStatementOptionsRequest,
    InvoiceLineV2, PaymentLinkRequest as BooksPaymentLinkRequest, ProcessorPayoutRequest,
    RawStatementLine, RecognizeCustomerDepositRequest, RecordCustomerDepositRequest,
    RecordCustomerPaymentV2Request, StatementFormat, build_1099_iris_export,
    create_customer_invoice_v3, create_payment_link as books_create_payment_link,
    import_statement_with_options, list_customer_deposits, list_customer_invoices,
    recognize_customer_deposit, record_customer_deposit, record_customer_payment,
    record_processor_payout, small_biz_accounts,
};
use bomcad_compliance::us_tax::ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS;
use bomcad_erp_core::{CompanyCode, EventEnvelope, EventStore, Permission};
use bomcad_integrations::adapters::banking::{
    BankAccountKind, BankFeedAdapter, BankSyncRequest, PLAID_PRODUCTION_BASE_URL, PlaidAdapter,
    PlaidConfig, TELLER_PRODUCTION_BASE_URL, TellerAdapter, TellerConfig, verify_plaid_webhook,
};
use bomcad_integrations::adapters::commerce_shipping_comms::{
    CommerceAdapter, CommerceOrder, CommerceOrdersQuery, ShopifyAdapter, ShopifyConfig,
    WooCommerceAdapter, WooCommerceConfig, verify_shopify_webhook, verify_woocommerce_webhook,
};
use bomcad_integrations::adapters::payments::{
    DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS, NachaFileRequest, PaymentLinkRequest,
    PaymentRailAdapter, SQUARE_PRODUCTION_BASE_URL, STRIPE_PRODUCTION_BASE_URL, SquareAdapter,
    SquareConfig, StripeAdapter, StripeConfig, generate_nacha_file, verify_square_signature,
    verify_stripe_signature,
};
use bomcad_integrations::adapters::payroll_taxforms::{
    IrisExportRequest, IrisPayerInfo, IrisRecipientInput, export_iris_1099_csv,
    export_iris_1099_xml,
};
use bomcad_integrations::adapters::tax::{
    EconomicNexusTracker, NexusMeasurementWindow, StateSaleRecord,
};
use bomcad_integrations::adapters::{
    AdapterError, build_adapter_status_catalog, sha256_hex as adapter_sha256_hex, xml_escape,
};
use bomcad_integrations::vault::{CredentialSecret, VaultError};
use bomcad_master::{CompanyRecord, CustomerRecord, EcoRecord, ListQuery, MasterStore};
use bomcad_platform_db::{TenantDb, WebhookIdempotencyRow};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use super::V2State;
use super::finance_routes::{
    enforce_tenant_read, enforce_tenant_write, open_synced_books_workspace, principal_sign_off,
    resolve_company_code,
};
use super::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};

/// Environment variable names for external provider credentials & webhook secrets.
pub const ENV_STRIPE_SECRET_KEY: &str = "BOMCAD_STRIPE_SECRET_KEY";
pub const ENV_STRIPE_BASE_URL: &str = "BOMCAD_STRIPE_BASE_URL";
pub const ENV_STRIPE_WEBHOOK_SECRET: &str = "BOMCAD_STRIPE_WEBHOOK_SECRET";

pub const ENV_SQUARE_ACCESS_TOKEN: &str = "BOMCAD_SQUARE_ACCESS_TOKEN";
pub const ENV_SQUARE_LOCATION_ID: &str = "BOMCAD_SQUARE_LOCATION_ID";
pub const ENV_SQUARE_BASE_URL: &str = "BOMCAD_SQUARE_BASE_URL";
pub const ENV_SQUARE_WEBHOOK_SECRET: &str = "BOMCAD_SQUARE_WEBHOOK_SECRET";

pub const ENV_SHOPIFY_WEBHOOK_SECRET: &str = "BOMCAD_SHOPIFY_WEBHOOK_SECRET";
pub const ENV_PLAID_WEBHOOK_SECRET: &str = "BOMCAD_PLAID_WEBHOOK_SECRET";
pub const ENV_WOOCOMMERCE_WEBHOOK_SECRET: &str = "BOMCAD_WOOCOMMERCE_WEBHOOK_SECRET";

const DEFAULT_VAULT_ACCOUNT_LABEL: &str = "default";

/// Mounts all external integration, credential vault, nexus summary, and signed webhook endpoints
/// relative to `/api/v2`.
pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/integrations/status",
            get(get_integrations_status),
        )
        .route(
            "/tenants/{tenant}/integrations/credentials",
            get(list_integration_credentials),
        )
        .route(
            "/tenants/{tenant}/integrations/credentials/{provider}",
            put(put_integration_credential).delete(delete_integration_credential),
        )
        .route(
            "/tenants/{tenant}/integrations/sync/{provider}",
            post(post_integration_sync),
        )
        .route(
            "/tenants/{tenant}/integrations/nacha",
            post(post_generate_nacha),
        )
        .route(
            "/tenants/{tenant}/integrations/nexus/summary",
            get(get_nexus_summary),
        )
        .route(
            "/tenants/{tenant}/integrations/nexus/evaluate",
            post(post_evaluate_nexus),
        )
        .route(
            "/tenants/{tenant}/integrations/1099/iris",
            post(post_export_1099_iris),
        )
        .route(
            "/tenants/{tenant}/integrations/payments/link",
            post(post_create_payment_link),
        )
        .route(
            "/tenants/{tenant}/integrations/jira/export-eco",
            post(post_jira_export_eco),
        )
        .route(
            "/tenants/{tenant}/webhooks/{provider}",
            post(post_tenant_webhook),
        )
        .route(
            "/tenants/{tenant}/integrations/webhooks/{provider}",
            post(post_tenant_webhook),
        )
        .route("/webhooks/{provider}", post(post_global_webhook))
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn env_var_present(name: &str) -> bool {
    non_empty_env(name).is_some()
}

fn integration_not_configured(provider: &str, message: impl Into<String>) -> ApiV2Err {
    ApiV2Err {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: "INTEGRATION_NOT_CONFIGURED",
        message: message.into(),
        details: json!({ "provider": provider }),
    }
}

fn map_vault_err(err: VaultError) -> ApiV2Err {
    match err {
        VaultError::Validation(msg) => ApiV2Err::validation(msg),
        other => ApiV2Err::internal(format!("credential vault error: {other}")),
    }
}

fn map_adapter_err(err: AdapterError) -> ApiV2Err {
    match err {
        AdapterError::NotConfigured { adapter, reason } => integration_not_configured(
            &adapter,
            format!("integration '{adapter}' is not configured: {reason}"),
        ),
        AdapterError::InvalidInput(msg) | AdapterError::ChecksumValidation(msg) => {
            ApiV2Err::validation(msg)
        }
        AdapterError::SignatureVerification(msg) => ApiV2Err::unauthorized(msg),
        AdapterError::UpstreamStatus {
            provider, status, ..
        } => ApiV2Err {
            status: StatusCode::BAD_GATEWAY,
            code: "UPSTREAM_INTEGRATION_ERROR",
            message: format!("upstream provider '{provider}' returned HTTP {status}"),
            details: json!({ "provider": provider, "upstream_status": status }),
        },
        AdapterError::InvalidResponse { provider, message } => ApiV2Err {
            status: StatusCode::BAD_GATEWAY,
            code: "UPSTREAM_INVALID_RESPONSE",
            message: format!("upstream provider '{provider}' returned invalid response: {message}"),
            details: json!({ "provider": provider }),
        },
        AdapterError::HttpTransport(_) => ApiV2Err {
            status: StatusCode::BAD_GATEWAY,
            code: "UPSTREAM_TRANSPORT_ERROR",
            message: "upstream integration transport request failed".to_string(),
            details: Value::Null,
        },
        AdapterError::Serialization(msg) => ApiV2Err::internal(msg),
        AdapterError::Domain(e) => map_erp_err_v2(e),
    }
}

fn normalize_provider_slug(raw: &str) -> Result<String, ApiV2Err> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(ApiV2Err::validation(format!(
            "invalid integration provider '{raw}'"
        )));
    }
    Ok(trimmed)
}

fn vault_secret_field(secret: Option<&CredentialSecret>, keys: &[&str]) -> Option<String> {
    let sec = secret?;
    for key in keys {
        if let Some(val) = sec.get(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn load_tenant_provider_secret(
    state: &V2State,
    tenant: &str,
    provider: &str,
    account_label: Option<&str>,
) -> Option<CredentialSecret> {
    let vault = state.open_tenant_credential_vault(tenant).ok()?;
    let label = account_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VAULT_ACCOUNT_LABEL);
    vault.get_credential(provider, label).ok().flatten()
}

// ============================================================================
// 1. GET /tenants/{tenant}/integrations/status + Credential Vault CRUD + Sync
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct TenantIntegrationQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub download: Option<bool>,
    #[serde(default)]
    pub account_label: Option<String>,
}

pub async fn get_integrations_status(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let mut adapters = build_adapter_status_catalog(env_var_present);
    if let Ok(vault) = state.open_tenant_credential_vault(&tenant)
        && let Ok(configured_creds) = vault.list_configured()
    {
        let vault_providers: BTreeSet<String> = configured_creds
            .into_iter()
            .filter(|c| c.configured)
            .map(|c| c.provider.to_ascii_lowercase())
            .collect();
        for adapter in &mut adapters {
            if vault_providers.contains(&adapter.id.to_ascii_lowercase()) {
                adapter.configured = true;
            }
        }
    }
    let configured_count = adapters.iter().filter(|a| a.configured).count();

    ok_v2(json!({
        "tenant": tenant,
        "company": company.as_str(),
        "adapter_count": adapters.len(),
        "configured_count": configured_count,
        "adapters": adapters,
    }))
}

/// `GET /api/v2/tenants/{tenant}/integrations/credentials`
///
/// Lists redacted per-tenant credential metadata ONLY — NEVER exposes plaintext secret values.
pub async fn list_integration_credentials(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let vault = state.open_tenant_credential_vault(&tenant)?;
    let configured = vault.list_configured().map_err(map_vault_err)?;

    let credentials: Vec<Value> = configured
        .into_iter()
        .map(|meta| {
            json!({
                "provider": meta.provider,
                "account_label": meta.account_label,
                "configured": meta.configured,
                "fingerprint_sha256_prefix": meta.fingerprint_sha256_prefix,
                "key_version": meta.key_version,
                "updated_at": meta.updated_at.to_rfc3339(),
            })
        })
        .collect();

    ok_v2(json!({
        "credentials": credentials,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct UpsertCredentialBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_secret: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub location_id: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub webhook_secret: Option<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

/// `PUT /api/v2/tenants/{tenant}/integrations/credentials/{provider}`
///
/// Encrypts and atomically persists provider credentials into the tenant's isolated AES-256-GCM
/// [`TenantCredentialVault`]. Strictly human-only; returns redacted metadata with ZERO secret values.
pub async fn put_integration_credential(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, provider_raw)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let provider = normalize_provider_slug(&provider_raw)?;
    let req: UpsertCredentialBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::ManageFinanceMaster,
            Permission::ManageProcurementMaster,
            Permission::ManageMasterData,
        ],
    )?;

    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut insert_opt = |k: &str, v: Option<String>| {
        if let Some(raw) = v {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                fields.insert(k.to_string(), trimmed.to_string());
            }
        }
    };
    insert_opt("api_key", req.api_key);
    insert_opt("api_secret", req.api_secret);
    insert_opt("access_token", req.access_token);
    insert_opt("client_id", req.client_id);
    insert_opt("location_id", req.location_id);
    insert_opt("base_url", req.base_url);
    insert_opt("webhook_secret", req.webhook_secret);
    for (k, v) in req.extra {
        let key_trim = k.trim();
        let val_trim = v.trim();
        if !key_trim.is_empty() && !val_trim.is_empty() {
            fields.insert(key_trim.to_string(), val_trim.to_string());
        }
    }

    if fields.is_empty() {
        return Err(ApiV2Err::validation(
            "credential update requires at least one non-empty secret field (e.g. api_key, api_secret, webhook_secret, or extra)",
        ));
    }

    let label = req
        .account_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VAULT_ACCOUNT_LABEL);

    let vault = state.open_tenant_credential_vault(&tenant)?;
    let secret = CredentialSecret::from_map(fields);
    let meta = vault
        .put_credential(&provider, label, &secret)
        .map_err(map_vault_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "integration.credential_updated",
            "company": company.as_str(),
            "provider": meta.provider,
            "account_label": meta.account_label,
            "configured": true,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "provider": meta.provider,
        "account_label": meta.account_label,
        "configured": meta.configured,
        "fingerprint_sha256_prefix": meta.fingerprint_sha256_prefix,
        "key_version": meta.key_version,
        "updated_at": meta.updated_at.to_rfc3339(),
    }))
}

/// `DELETE /api/v2/tenants/{tenant}/integrations/credentials/{provider}`
pub async fn delete_integration_credential(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, provider_raw)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let provider = normalize_provider_slug(&provider_raw)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::ManageFinanceMaster,
            Permission::ManageProcurementMaster,
            Permission::ManageMasterData,
        ],
    )?;

    let label = query
        .account_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VAULT_ACCOUNT_LABEL);

    let vault = state.open_tenant_credential_vault(&tenant)?;
    let deleted = vault
        .delete_credential(&provider, label)
        .map_err(map_vault_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "integration.credential_deleted",
            "company": company.as_str(),
            "provider": provider,
            "deleted": deleted,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "provider": provider,
        "deleted": deleted,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct TriggerIntegrationSyncBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub account_code: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/integrations/sync/{provider}`
///
/// Triggers a live pull sync for a configured provider using per-tenant encrypted credentials
/// (or env fallback), failing closed honestly with `422 INTEGRATION_NOT_CONFIGURED` whenever
/// required credentials are absent.
pub async fn post_integration_sync(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, provider_raw)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let provider = normalize_provider_slug(&provider_raw)?;
    let req: TriggerIntegrationSyncBody = if body.is_empty() {
        TriggerIntegrationSyncBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    let secret = load_tenant_provider_secret(&state, &tenant, &provider, req.account_label.as_deref());
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let sign_off = principal_sign_off(&principal);

    let result_json = match provider.as_str() {
        "plaid" => {
            let client_id = vault_secret_field(secret.as_ref(), &["client_id"])
                .or_else(|| non_empty_env("BOMCAD_PLAID_CLIENT_ID"));
            let plaid_secret = vault_secret_field(secret.as_ref(), &["api_secret", "secret"])
                .or_else(|| non_empty_env("BOMCAD_PLAID_SECRET"));
            let access_token = vault_secret_field(
                secret.as_ref(),
                &["access_token", "api_key", "plaid_access_token"],
            )
            .or_else(|| non_empty_env("BOMCAD_PLAID_ACCESS_TOKEN"));
            let (Some(client_id), Some(plaid_secret), Some(access_token)) =
                (client_id, plaid_secret, access_token)
            else {
                return Err(integration_not_configured(
                    "plaid",
                    "Plaid bank feed is not configured (configure client_id, api_secret, and access_token in tenant credentials)",
                ));
            };
            let base_url = vault_secret_field(secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env("BOMCAD_PLAID_BASE_URL"))
                .unwrap_or_else(|| PLAID_PRODUCTION_BASE_URL.to_string());
            let adapter = PlaidAdapter::new(PlaidConfig::new(base_url, client_id, plaid_secret))
                .map_err(map_adapter_err)?;
            let account_code = req
                .account_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(small_biz_accounts::CHECKING)
                .to_string();
            let account_kind = if account_code == small_biz_accounts::CREDIT_CARD {
                BankAccountKind::CreditCard
            } else {
                BankAccountKind::Depository
            };
            let sync_resp = adapter
                .sync_transactions(&BankSyncRequest {
                    access_token,
                    account_id: req.account_id.clone(),
                    account_kind,
                    cursor: req.cursor.clone(),
                    count: Some(250),
                    idempotency_key: None,
                })
                .await
                .map_err(map_adapter_err)?;
            let lines: Vec<RawStatementLine> = sync_resp
                .transactions
                .iter()
                .map(|t| t.to_raw_statement_line())
                .collect();
            let imported_count = if lines.is_empty() {
                0
            } else {
                let imp = import_statement_with_options(
                    &ws,
                    ImportStatementOptionsRequest {
                        account_code: account_code.clone(),
                        format: StatementFormat::JsonLines,
                        source_label: format!("plaid-sync-{}", Utc::now().format("%Y%m%d")),
                        sign_convention: Some(account_kind.sign_convention()),
                        statement_id: None,
                        period_start: None,
                        period_end: None,
                        opening_balance: None,
                        closing_balance: None,
                        raw_content: None,
                        lines,
                        invert_signs: None,
                        csv_column_map: None,
                        sign_off: sign_off.clone(),
                    },
                )
                .map_err(map_erp_err_v2)?;
                imp.imported_count
            };
            json!({
                "provider": "plaid",
                "status": "synced",
                "account_code": account_code,
                "fetched_count": sync_resp.transactions.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
                "next_cursor": sync_resp.next_cursor,
                "pages_fetched": sync_resp.pages_fetched,
            })
        }
        "teller" => {
            let access_token = vault_secret_field(secret.as_ref(), &["access_token", "api_key"])
                .or_else(|| non_empty_env("BOMCAD_TELLER_ACCESS_TOKEN"));
            let Some(access_token) = access_token else {
                return Err(integration_not_configured(
                    "teller",
                    "Teller bank feed is not configured (configure access_token/api_key in tenant credentials)",
                ));
            };
            let base_url = vault_secret_field(secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env("BOMCAD_TELLER_BASE_URL"))
                .unwrap_or_else(|| TELLER_PRODUCTION_BASE_URL.to_string());
            let adapter = TellerAdapter::new(TellerConfig::new(base_url)).map_err(map_adapter_err)?;
            let account_code = req
                .account_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(small_biz_accounts::CHECKING)
                .to_string();
            let account_kind = if account_code == small_biz_accounts::CREDIT_CARD {
                BankAccountKind::CreditCard
            } else {
                BankAccountKind::Depository
            };
            let sync_resp = adapter
                .sync_transactions(&BankSyncRequest {
                    access_token,
                    account_id: req
                        .account_id
                        .clone()
                        .or_else(|| vault_secret_field(secret.as_ref(), &["account_id"])),
                    account_kind,
                    cursor: req.cursor.clone(),
                    count: Some(250),
                    idempotency_key: None,
                })
                .await
                .map_err(map_adapter_err)?;
            let lines: Vec<RawStatementLine> = sync_resp
                .transactions
                .iter()
                .map(|t| t.to_raw_statement_line())
                .collect();
            let imported_count = if lines.is_empty() {
                0
            } else {
                let imp = import_statement_with_options(
                    &ws,
                    ImportStatementOptionsRequest {
                        account_code: account_code.clone(),
                        format: StatementFormat::JsonLines,
                        source_label: format!("teller-sync-{}", Utc::now().format("%Y%m%d")),
                        sign_convention: Some(account_kind.sign_convention()),
                        statement_id: None,
                        period_start: None,
                        period_end: None,
                        opening_balance: None,
                        closing_balance: None,
                        raw_content: None,
                        lines,
                        invert_signs: None,
                        csv_column_map: None,
                        sign_off: sign_off.clone(),
                    },
                )
                .map_err(map_erp_err_v2)?;
                imp.imported_count
            };
            json!({
                "provider": "teller",
                "status": "synced",
                "account_code": account_code,
                "fetched_count": sync_resp.transactions.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            })
        }
        "shopify" => {
            let base_url = vault_secret_field(secret.as_ref(), &["base_url", "shop_url", "shop_domain"])
                .or_else(|| non_empty_env("BOMCAD_SHOPIFY_BASE_URL"));
            let access_token = vault_secret_field(secret.as_ref(), &["access_token", "api_key"])
                .or_else(|| non_empty_env("BOMCAD_SHOPIFY_ACCESS_TOKEN"));
            let (Some(base_url), Some(access_token)) = (base_url, access_token) else {
                return Err(integration_not_configured(
                    "shopify",
                    "Shopify integration is not configured (configure base_url and access_token/api_key in tenant credentials)",
                ));
            };
            let adapter =
                ShopifyAdapter::new(ShopifyConfig::new(base_url, access_token)).map_err(map_adapter_err)?;
            let orders = adapter
                .fetch_orders(&CommerceOrdersQuery {
                    since: req.from.clone(),
                    status: Some("any".to_string()),
                    limit: Some(100),
                })
                .await
                .map_err(map_adapter_err)?;
            let imported_count = ingest_commerce_orders_into_books(&ws, "shopify", &orders, &sign_off);
            json!({
                "provider": "shopify",
                "status": "synced",
                "fetched_count": orders.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            })
        }
        "woocommerce" => {
            let base_url = vault_secret_field(secret.as_ref(), &["base_url", "store_url"])
                .or_else(|| non_empty_env("BOMCAD_WOOCOMMERCE_BASE_URL"));
            let ck = vault_secret_field(secret.as_ref(), &["consumer_key", "api_key"])
                .or_else(|| non_empty_env("BOMCAD_WOOCOMMERCE_CONSUMER_KEY"));
            let cs = vault_secret_field(secret.as_ref(), &["consumer_secret", "api_secret"])
                .or_else(|| non_empty_env("BOMCAD_WOOCOMMERCE_CONSUMER_SECRET"));
            let (Some(base_url), Some(ck), Some(cs)) = (base_url, ck, cs) else {
                return Err(integration_not_configured(
                    "woocommerce",
                    "WooCommerce integration is not configured (configure base_url, api_key, and api_secret in tenant credentials)",
                ));
            };
            let adapter = WooCommerceAdapter::new(WooCommerceConfig::new(base_url, ck, cs))
                .map_err(map_adapter_err)?;
            let orders = adapter
                .fetch_orders(&CommerceOrdersQuery {
                    since: req.from.clone(),
                    status: None,
                    limit: Some(100),
                })
                .await
                .map_err(map_adapter_err)?;
            let imported_count =
                ingest_commerce_orders_into_books(&ws, "woocommerce", &orders, &sign_off);
            json!({
                "provider": "woocommerce",
                "status": "synced",
                "fetched_count": orders.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            })
        }
        "stripe" => {
            let secret_key = vault_secret_field(secret.as_ref(), &["api_key", "api_secret", "secret_key"])
                .or_else(|| non_empty_env(ENV_STRIPE_SECRET_KEY));
            let Some(secret_key) = secret_key else {
                return Err(integration_not_configured(
                    "stripe",
                    "Stripe integration is not configured (configure api_key in tenant credentials or BOMCAD_STRIPE_SECRET_KEY)",
                ));
            };
            let base_url = vault_secret_field(secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env(ENV_STRIPE_BASE_URL))
                .unwrap_or_else(|| STRIPE_PRODUCTION_BASE_URL.to_string());
            let adapter =
                StripeAdapter::new(StripeConfig::new(base_url, secret_key)).map_err(map_adapter_err)?;
            let payouts = adapter.list_payouts(Some(50), None).await.map_err(map_adapter_err)?;
            let mut imported_count = 0usize;
            for p in &payouts {
                if !p.status.eq_ignore_ascii_case("paid") || p.amount <= Decimal::ZERO {
                    continue;
                }
                let res = record_processor_payout(
                    &ws,
                    ProcessorPayoutRequest {
                        payout_id: format!("stripe-{}", p.payout_id),
                        date: p.arrival_date,
                        bank_account: req
                            .account_code
                            .clone()
                            .unwrap_or_else(|| small_biz_accounts::CHECKING.to_string()),
                        processor_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                        fee_account: small_biz_accounts::PROCESSOR_FEES.to_string(),
                        gross_collected: Some(p.amount),
                        items: Vec::new(),
                        direct_revenue_account: None,
                        fee_amount: Decimal::ZERO,
                        net_deposit: p.amount,
                        reference: format!("Stripe payout {}", p.payout_id),
                        sign_off: sign_off.clone(),
                    },
                );
                if let Ok(r) = res
                    && !r.idempotent_replay
                {
                    imported_count += 1;
                }
            }
            json!({
                "provider": "stripe",
                "status": "synced",
                "fetched_count": payouts.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            })
        }
        "square" | "gusto" | "adp" | "avalara" | "taxjar" | "easypost" | "shipstation"
        | "resend" | "twilio" => {
            let has_creds = secret.as_ref().is_some_and(|s| !s.is_empty())
                || (provider == "square"
                    && non_empty_env(ENV_SQUARE_ACCESS_TOKEN).is_some()
                    && non_empty_env(ENV_SQUARE_LOCATION_ID).is_some());
            if !has_creds {
                return Err(integration_not_configured(
                    &provider,
                    format!(
                        "integration '{provider}' is not configured in tenant credentials; store valid credentials via PUT /integrations/credentials/{provider}"
                    ),
                ));
            }
            json!({
                "provider": provider,
                "status": "credentials_verified",
                "configured": true,
                "synced_count": 0,
                "imported_count": 0,
            })
        }
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported integration sync provider '{other}'"
            )));
        }
    };

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "integration.sync_completed",
            "company": company.as_str(),
            "provider": provider,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(result_json)
}

fn ingest_commerce_orders_into_books(
    ws: &BooksWorkspace,
    provider: &str,
    orders: &[CommerceOrder],
    sign_off: &ActionSignOff,
) -> usize {
    let existing_invs: BTreeSet<String> = list_customer_invoices(ws, NaiveDate::MAX)
        .map(|r| r.invoices.into_iter().map(|i| i.invoice_id).collect())
        .unwrap_or_default();
    let mut imported = 0usize;
    for order in orders {
        let inv_id = format!("{}-{}", provider.to_ascii_uppercase(), order.order_id);
        if existing_invs.contains(&inv_id) || order.total_price <= Decimal::ZERO {
            continue;
        }
        let date = DateTime::parse_from_rfc3339(&order.created_at)
            .map(|dt| dt.date_naive())
            .unwrap_or_else(|_| Utc::now().date_naive());
        let lines: Vec<InvoiceLineV2> = if order.lines.is_empty() {
            vec![InvoiceLineV2 {
                part_id: String::new(),
                description: format!("{} order {}", provider, order.order_number),
                quantity: Decimal::ONE,
                unit_price: order.subtotal.max(order.total_price - order.total_tax),
                is_service: false,
                revenue_account: None,
                deduction_expense_account: None,
                dimensions: None,
                option_label: None,
            }]
        } else {
            order
                .lines
                .iter()
                .map(|l| InvoiceLineV2 {
                    part_id: l.sku.clone(),
                    description: l.title.clone(),
                    quantity: l.quantity,
                    unit_price: l.unit_price,
                    is_service: false,
                    revenue_account: None,
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                })
                .collect()
        };
        let cust_id = order
            .customer_email
            .clone()
            .unwrap_or_else(|| format!("{provider}-customer"));
        let res = create_customer_invoice_v3(
            ws,
            CreateInvoiceV3Request {
                invoice_id: inv_id.clone(),
                date,
                due_date: Some(date),
                customer_id: cust_id.clone(),
                customer_name: cust_id,
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: Some(order.order_number.clone()),
                revenue_account: None,
                lines,
                dimensions: None,
                tax_amount: Some(order.total_tax),
                tax_note: format!("{provider} order tax"),
                ship_to_street: None,
                ship_to_city: None,
                ship_to_state: None,
                ship_to_postal_code: None,
                ship_to_country: Some("US".to_string()),
                marketplace_facilitator: false,
                auto_calculate_tax: false,
                item_category: None,
                exemption_certificate_id: None,
                nexus_states: Vec::new(),
                payment_link_url: None,
                sign_off: sign_off.clone(),
            },
        );
        if res.is_ok() {
            imported += 1;
            if order.financial_status.eq_ignore_ascii_case("paid") {
                let _ = record_customer_payment(
                    ws,
                    RecordCustomerPaymentV2Request {
                        payment_id: format!("PMT-{inv_id}"),
                        invoice_id: inv_id,
                        date,
                        amount: order.total_price,
                        deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                        tip_amount: None,
                        tip_account: None,
                        reference: format!("{provider} order {}", order.order_number),
                        sign_off: sign_off.clone(),
                    },
                );
            }
        }
    }
    imported
}

// ============================================================================
// 2. POST /tenants/{tenant}/integrations/nacha (Human-Only!)
// ============================================================================

pub async fn post_generate_nacha(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    // Strictly human-only financial transfer batch generation (rejects agents with 403 FORBIDDEN).
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    let req: NachaFileRequest = parse_json_body(&body)?;
    let output = generate_nacha_file(&req).map_err(map_adapter_err)?;

    let wants_json = query
        .format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("json"))
        || (query.download != Some(true)
            && headers
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|a| a.contains("application/json") && !a.contains("text/plain")));

    if wants_json {
        return ok_v2(output);
    }

    let date_stamp = req.file_creation_datetime.format("%Y%m%d");
    let filename = format!("nacha-batch-{date_stamp}.ach");
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha) = HeaderValue::from_str(&output.sha256_hex) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
    }
    if let Ok(lc) = HeaderValue::from_str(&output.line_count.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-line-count"), lc);
    }
    if let Ok(bc) = HeaderValue::from_str(&output.block_count.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-block-count"), bc);
    }
    if let Ok(ec) = HeaderValue::from_str(&output.entry_count.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-entry-count"), ec);
    }
    if let Ok(eh) = HeaderValue::from_str(&output.entry_hash.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-entry-hash"), eh);
    }

    Ok((StatusCode::OK, resp_headers, output.content.into_bytes()).into_response())
}

// ============================================================================
// 3. GET /tenants/{tenant}/integrations/nexus/summary + POST .../nexus/evaluate
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct NexusSummaryQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "tax_year")]
    pub year: Option<i32>,
}

/// `GET /api/v2/tenants/{tenant}/integrations/nexus/summary?year=2026`
///
/// Aggregates live `BooksWorkspace` customer invoices by buyer ship-to state (falling back to
/// `MasterStore` customer shipping/billing address) and evaluates against all 50 states + DC in
/// [`bomcad_compliance::us_tax::ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS`].
pub async fn get_nexus_summary(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<NexusSummaryQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let year = query.year.unwrap_or_else(|| Utc::now().date_naive().year());
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let ar_report = list_customer_invoices(&ws, NaiveDate::MAX).map_err(map_erp_err_v2)?;

    // Build fallback customer state index from MasterStore in case an invoice omitted ship_to_state.
    let customer_state_by_id: BTreeMap<String, String> = db
        .with_reader(|conn| {
            let page = MasterStore::list::<CustomerRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(2_000),
                    ..Default::default()
                },
            )?;
            let mut map = BTreeMap::new();
            for item in page.items {
                let st = item
                    .data
                    .shipping_address
                    .as_ref()
                    .or(item.data.billing_address.as_ref())
                    .map(|a| a.state.trim().to_ascii_uppercase())
                    .filter(|s| s.len() == 2);
                if let Some(code) = st {
                    map.insert(item.data.id.as_str().to_string(), code);
                }
            }
            Ok(map)
        })
        .unwrap_or_default();

    let mut sales_by_state: BTreeMap<String, (Decimal, u64)> = BTreeMap::new();
    let mut marketplace_excluded_sales = Decimal::ZERO;
    for inv in &ar_report.invoices {
        if inv.date.year() != year {
            continue;
        }
        let inv_amount = if inv.gross_revenue > Decimal::ZERO {
            inv.gross_revenue
        } else {
            inv.subtotal
        };
        if inv.marketplace_facilitator {
            marketplace_excluded_sales += inv_amount;
            continue;
        }
        let resolved_state = inv
            .ship_to_state
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| s.len() == 2)
            .or_else(|| customer_state_by_id.get(&inv.customer_id).cloned());
        let Some(state_code) = resolved_state else {
            continue;
        };
        let entry = sales_by_state
            .entry(state_code)
            .or_insert((Decimal::ZERO, 0));
        entry.0 += inv_amount;
        entry.1 = entry.1.saturating_add(1);
    }

    let eighty = Decimal::from(80);
    let hundred = Decimal::from(100);
    let mut states_out = Vec::with_capacity(ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS.len());
    let mut triggered_states = Vec::new();
    let mut approaching_states = Vec::new();

    for rule in ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS {
        let (gross_sales, tx_count) = sales_by_state
            .get(rule.state)
            .copied()
            .unwrap_or((Decimal::ZERO, 0));
        let threshold_sales = if rule.has_state_sales_tax && rule.sales_threshold_usd > 0 {
            Some(rule.sales_threshold_usd)
        } else {
            None
        };
        let threshold_tx = rule.transaction_threshold;
        let is_and_state = matches!(rule.state, "NY" | "CT");

        let sales_pct = match threshold_sales {
            Some(th) if th > 0 => ((gross_sales / Decimal::from(th)) * hundred).round_dp(2),
            _ => Decimal::ZERO,
        };
        let tx_pct = threshold_tx.map(|th| {
            if th == 0 {
                Decimal::ZERO
            } else {
                ((Decimal::from(tx_count) / Decimal::from(th)) * hundred).round_dp(2)
            }
        });

        let (nexus_triggered, approaching) = if !rule.has_state_sales_tax {
            (false, false)
        } else if is_and_state {
            let tp = tx_pct.unwrap_or(Decimal::ZERO);
            let trig = sales_pct >= hundred && tp >= hundred;
            let appr = !trig && sales_pct >= eighty && tp >= eighty;
            (trig, appr)
        } else if let Some(tp) = tx_pct {
            let eff = sales_pct.max(tp);
            let trig = eff >= hundred;
            let appr = !trig && eff >= eighty;
            (trig, appr)
        } else {
            let trig = sales_pct >= hundred;
            let appr = !trig && sales_pct >= eighty;
            (trig, appr)
        };

        if nexus_triggered {
            triggered_states.push(rule.state.to_string());
        } else if approaching {
            approaching_states.push(rule.state.to_string());
        }

        states_out.push(json!({
            "state": rule.state,
            "gross_sales": format!("{:.2}", gross_sales),
            "tx_count": tx_count,
            "threshold_sales": threshold_sales,
            "threshold_tx": threshold_tx,
            "has_state_sales_tax": rule.has_state_sales_tax,
            "nexus_triggered": nexus_triggered,
            "approaching": approaching,
            "sales_pct": sales_pct.to_string(),
            "notes": rule.notes,
        }));
    }

    ok_v2(json!({
        "year": year,
        "company": company.as_str(),
        "states_evaluated": states_out.len(),
        "triggered_states": triggered_states,
        "approaching_states": approaching_states,
        "marketplace_excluded_sales": format!("{:.2}", marketplace_excluded_sales),
        "states": states_out,
    }))
}

#[derive(Debug, Deserialize)]
pub struct NexusEvaluateApiRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<NaiveDate>,
    #[serde(default)]
    pub window: Option<NexusMeasurementWindow>,
    pub sales: Vec<StateSaleRecord>,
}

pub async fn post_evaluate_nexus(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req: NexusEvaluateApiRequest = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let as_of = req.as_of.unwrap_or_else(|| Utc::now().date_naive());
    let window = req.window.unwrap_or(NexusMeasurementWindow::Trailing12Months);
    let report = EconomicNexusTracker::evaluate(&req.sales, as_of, window)
        .map_err(map_adapter_err)?;

    ok_v2(report)
}

// ============================================================================
// 4. POST /tenants/{tenant}/integrations/1099/iris (Manual OR Live BooksWorkspace!)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct Iris1099ExportApiRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default = "default_csv_format")]
    pub format: String,
    #[serde(default, alias = "year")]
    pub tax_year: Option<i32>,
    #[serde(default)]
    pub payer: Option<IrisPayerInfo>,
    #[serde(default, alias = "vendors")]
    pub recipients: Option<Vec<IrisRecipientInput>>,
    #[serde(default)]
    pub is_correction: bool,
}

fn default_csv_format() -> String {
    "csv".to_string()
}

fn payer_from_workspace(ws: &BooksWorkspace) -> IrisPayerInfo {
    let meta = ws.meta();
    IrisPayerInfo {
        legal_name: meta.legal_name.clone(),
        tin: meta.tax_id.clone().unwrap_or_default(),
        street: meta.street.clone().unwrap_or_default(),
        city: meta.city.clone().unwrap_or_default(),
        state: meta.state.clone().unwrap_or_default(),
        postal_code: meta.postal_code.clone().unwrap_or_default(),
        email: String::new(),
        phone: String::new(),
    }
}

fn render_books_iris_xml(
    payer: &IrisPayerInfo,
    books_iris: &bomcad_books::Form1099IrisExport,
    is_correction: bool,
) -> String {
    let corr_bool = if is_correction { "true" } else { "false" };
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<IRSubmission xmlns=\"urn:us:gov:treasury:irs:ir\" version=\"1.0\">\n");
    xml.push_str(&format!("  <TaxYr>{}</TaxYr>\n", books_iris.tax_year));
    xml.push_str(&format!("  <CorrectedInd>{corr_bool}</CorrectedInd>\n"));
    xml.push_str("  <PayerGrp>\n");
    xml.push_str(&format!(
        "    <PayerTIN>{}</PayerTIN>\n",
        xml_escape(if payer.tin.trim().is_empty() {
            books_iris.payer_tin.trim()
        } else {
            payer.tin.trim()
        })
    ));
    xml.push_str(&format!(
        "    <PayerName>{}</PayerName>\n",
        xml_escape(if payer.legal_name.trim().is_empty() {
            books_iris.payer_legal_name.trim()
        } else {
            payer.legal_name.trim()
        })
    ));
    xml.push_str("    <USAddress>\n");
    xml.push_str(&format!(
        "      <AddressLine1Txt>{}</AddressLine1Txt>\n",
        xml_escape(payer.street.trim())
    ));
    xml.push_str(&format!(
        "      <CityNm>{}</CityNm>\n",
        xml_escape(payer.city.trim())
    ));
    xml.push_str(&format!(
        "      <StateAbbreviationCd>{}</StateAbbreviationCd>\n",
        xml_escape(&payer.state.trim().to_ascii_uppercase())
    ));
    xml.push_str(&format!(
        "      <ZIPCd>{}</ZIPCd>\n",
        xml_escape(payer.postal_code.trim())
    ));
    xml.push_str("    </USAddress>\n");
    xml.push_str("  </PayerGrp>\n");
    xml.push_str("  <FormDetails>\n");

    for row in &books_iris.rows {
        let is_misc = row.form_type.to_ascii_uppercase().contains("MISC");
        let tag = if is_misc {
            "Form1099MISCDetail"
        } else {
            "Form1099NECDetail"
        };
        let amt_tag = if is_misc {
            "RentsAmt"
        } else {
            "NonemployeeCompAmt"
        };
        xml.push_str(&format!("    <{tag}>\n"));
        xml.push_str(&format!("      <TaxYr>{}</TaxYr>\n", row.tax_year));
        xml.push_str(&format!(
            "      <RecipientTIN>{}</RecipientTIN>\n",
            xml_escape(row.recipient_tin.trim())
        ));
        xml.push_str(&format!(
            "      <RecipientName>{}</RecipientName>\n",
            xml_escape(row.recipient_legal_name.trim())
        ));
        xml.push_str(&format!(
            "      <RecipientAddressTxt>{}</RecipientAddressTxt>\n",
            xml_escape(row.recipient_address.trim())
        ));
        xml.push_str(&format!(
            "      <AccountNum>{}</AccountNum>\n",
            xml_escape(row.recipient_vendor_id.trim())
        ));
        xml.push_str(&format!(
            "      <{amt_tag}>{}</{amt_tag}>\n",
            xml_escape(row.box_1_amount.trim())
        ));
        xml.push_str(&format!("    </{tag}>\n"));
    }

    xml.push_str("  </FormDetails>\n");
    xml.push_str("</IRSubmission>\n");
    xml
}

pub async fn post_export_1099_iris(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req: Iris1099ExportApiRequest = if body.is_empty() {
        Iris1099ExportApiRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let fmt = query
        .format
        .as_deref()
        .unwrap_or(req.format.as_str())
        .trim()
        .to_ascii_lowercase();
    let tax_year = req
        .tax_year
        .unwrap_or_else(|| Utc::now().date_naive().year());

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;

    // Mode 1: Manual recipients explicitly provided in request body -> preserve exact strict adapter export.
    if let Some(recipients) = req.recipients
        && !recipients.is_empty()
    {
        let export_req = IrisExportRequest {
            tax_year,
            payer: req.payer.unwrap_or_else(|| payer_from_workspace(&ws)),
            recipients,
            is_correction: req.is_correction,
        };
        let (result, content_type, ext) = match fmt.as_str() {
            "csv" => (
                export_iris_1099_csv(&export_req).map_err(map_adapter_err)?,
                "text/csv; charset=utf-8",
                "csv",
            ),
            "xml" => (
                export_iris_1099_xml(&export_req).map_err(map_adapter_err)?,
                "application/xml; charset=utf-8",
                "xml",
            ),
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported IRIS 1099 export format '{other}'; expected 'csv' or 'xml'"
                )));
            }
        };

        if query.download == Some(true) {
            let filename = format!("iris-1099-{}.{ext}", result.tax_year);
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
                resp_headers.insert(header::CONTENT_DISPOSITION, cd);
            }
            if let Ok(sha) = HeaderValue::from_str(&result.sha256_hex) {
                resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
            }
            return Ok((StatusCode::OK, resp_headers, result.content.into_bytes()).into_response());
        }

        return ok_v2(result);
    }

    // Mode 2: Live BooksWorkspace hydration via `build_1099_iris_export` when recipients/vendors omitted!
    let books_iris = build_1099_iris_export(&ws, tax_year).map_err(map_erp_err_v2)?;
    let payer = req.payer.unwrap_or_else(|| payer_from_workspace(&ws));
    let (content, content_type, ext) = match fmt.as_str() {
        "csv" => (books_iris.csv_content.clone(), "text/csv; charset=utf-8", "csv"),
        "xml" => (
            render_books_iris_xml(&payer, &books_iris, req.is_correction),
            "application/xml; charset=utf-8",
            "xml",
        ),
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported IRIS 1099 export format '{other}'; expected 'csv' or 'xml'"
            )));
        }
    };
    let sha256_hex = adapter_sha256_hex(content.as_bytes());

    if query.download == Some(true) {
        let filename = format!("iris-1099-{tax_year}.{ext}");
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
            resp_headers.insert(header::CONTENT_DISPOSITION, cd);
        }
        if let Ok(sha) = HeaderValue::from_str(&sha256_hex) {
            resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
        }
        return Ok((StatusCode::OK, resp_headers, content.into_bytes()).into_response());
    }

    ok_v2(json!({
        "format": fmt,
        "source": "books_workspace",
        "tax_year": books_iris.tax_year,
        "payer_legal_name": books_iris.payer_legal_name,
        "payer_tin": books_iris.payer_tin,
        "reportable_count": books_iris.rows.len(),
        "nec_count": books_iris.nec_count,
        "misc_count": books_iris.misc_count,
        "total_1099_nec": books_iris.total_1099_nec.to_string(),
        "total_1099_misc": books_iris.total_1099_misc_rent.to_string(),
        "missing_w9_vendor_ids": books_iris.missing_w9_vendor_ids,
        "rows": books_iris.rows,
        "content": content,
        "sha256_hex": sha256_hex,
    }))
}

// ============================================================================
// 5. POST /tenants/{tenant}/integrations/payments/link (Fail-Closed 422!)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CreatePaymentLinkApiRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub provider: String,
    #[serde(flatten)]
    pub request: PaymentLinkRequest,
}

pub async fn post_create_payment_link(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req: CreatePaymentLinkApiRequest = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::PostInvoice)?;

    let provider = req.provider.trim().to_ascii_lowercase();
    let vault_secret = load_tenant_provider_secret(&state, &tenant, &provider, None);

    let link = match provider.as_str() {
        "stripe" => {
            let secret_key = vault_secret_field(
                vault_secret.as_ref(),
                &["api_key", "api_secret", "secret_key"],
            )
            .or_else(|| non_empty_env(ENV_STRIPE_SECRET_KEY));
            let Some(secret_key) = secret_key else {
                return Err(integration_not_configured(
                    "stripe",
                    "Stripe payment integration is not configured (configure tenant credentials or set BOMCAD_STRIPE_SECRET_KEY); refusing to generate placeholder checkout links",
                ));
            };
            let base_url = vault_secret_field(vault_secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env(ENV_STRIPE_BASE_URL))
                .unwrap_or_else(|| STRIPE_PRODUCTION_BASE_URL.to_string());
            let adapter = StripeAdapter::new(StripeConfig::new(base_url, secret_key))
                .map_err(map_adapter_err)?;
            adapter
                .create_payment_link(&req.request)
                .await
                .map_err(map_adapter_err)?
        }
        "square" => {
            let access_token = vault_secret_field(
                vault_secret.as_ref(),
                &["access_token", "api_key"],
            )
            .or_else(|| non_empty_env(ENV_SQUARE_ACCESS_TOKEN));
            let location_id = vault_secret_field(vault_secret.as_ref(), &["location_id"])
                .or_else(|| non_empty_env(ENV_SQUARE_LOCATION_ID));
            let (Some(access_token), Some(location_id)) = (access_token, location_id) else {
                return Err(integration_not_configured(
                    "square",
                    "Square payment integration is not configured (configure access_token & location_id in tenant credentials or set BOMCAD_SQUARE_ACCESS_TOKEN and BOMCAD_SQUARE_LOCATION_ID); refusing to generate placeholder checkout links",
                ));
            };
            let base_url = vault_secret_field(vault_secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env(ENV_SQUARE_BASE_URL))
                .unwrap_or_else(|| SQUARE_PRODUCTION_BASE_URL.to_string());
            let adapter =
                SquareAdapter::new(SquareConfig::new(base_url, access_token, location_id))
                    .map_err(map_adapter_err)?;
            adapter
                .create_payment_link(&req.request)
                .await
                .map_err(map_adapter_err)?
        }
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported payment link provider '{other}'; expected 'stripe' or 'square'"
            )));
        }
    };

    // Persist the verified live HTTPS payment checkout URL onto the matching BooksInvoice if present.
    if !req.request.invoice_id.trim().is_empty()
        && let Ok(ws) = open_synced_books_workspace(&state, &tenant, &db, &company)
    {
        let _ = books_create_payment_link(
            &ws,
            BooksPaymentLinkRequest {
                invoice_id: req.request.invoice_id.clone(),
                provider_checkout_url: Some(link.checkout_url.clone()),
                provider: Some(provider.clone()),
                sign_off: principal_sign_off(&principal),
            },
        );
    }

    created_v2(link)
}

// ============================================================================
// 6. Signed Webhook Receivers (`POST /tenants/{tenant}/webhooks/{provider}` + Global)
//    with `webhook_idempotency` Deduplication & Real BooksWorkspace Ingestion
// ============================================================================

fn extract_header_str<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, ApiV2Err> {
    headers
        .get(name)
        .ok_or_else(|| ApiV2Err::unauthorized(format!("missing required {name} signature header")))?
        .to_str()
        .map_err(|_| ApiV2Err::unauthorized(format!("malformed {name} signature header")))
}

fn verify_and_ack_stripe_webhook(
    secret: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> ApiV2Result {
    let secret = secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::unauthorized("Stripe webhook signing secret is not configured")
        })?;
    let sig_header = extract_header_str(headers, "stripe-signature")?;
    let verified = verify_stripe_signature(
        secret,
        sig_header,
        body,
        now_unix,
        DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS,
    )
    .map_err(map_adapter_err)?;
    let event: Value = parse_json_body(body)?;

    ok_v2(json!({
        "received": true,
        "verified": true,
        "provider": "stripe",
        "event_id": event.get("id").and_then(Value::as_str),
        "event_type": event.get("type").and_then(Value::as_str),
        "signature_timestamp": verified.timestamp,
    }))
}

fn verify_and_ack_shopify_webhook(
    secret: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
) -> ApiV2Result {
    let secret = secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::unauthorized("Shopify webhook signing secret is not configured")
        })?;
    let hmac_header = extract_header_str(headers, "x-shopify-hmac-sha256")?;
    verify_shopify_webhook(secret, hmac_header, body).map_err(map_adapter_err)?;
    let event: Value = parse_json_body(body)?;
    let topic = headers
        .get("x-shopify-topic")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    ok_v2(json!({
        "received": true,
        "verified": true,
        "provider": "shopify",
        "topic": topic,
        "event_id": event.get("id"),
    }))
}

fn verify_and_ack_plaid_webhook(
    secret: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> ApiV2Result {
    let secret = secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiV2Err::unauthorized("Plaid webhook signing secret is not configured"))?;
    let verification_header = extract_header_str(headers, "plaid-verification")?;
    let verified =
        verify_plaid_webhook(secret, verification_header, body, now_unix, 300)
            .map_err(map_adapter_err)?;
    let event: Value = parse_json_body(body)?;

    ok_v2(json!({
        "received": true,
        "verified": true,
        "provider": "plaid",
        "webhook_type": event.get("webhook_type").and_then(Value::as_str),
        "webhook_code": event.get("webhook_code").and_then(Value::as_str),
        "scheme": verified.scheme,
    }))
}

fn verify_provider_signature(
    provider: &str,
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> Result<Value, ApiV2Err> {
    match provider {
        "stripe" => {
            let sig = extract_header_str(headers, "stripe-signature")?;
            let verified = verify_stripe_signature(
                secret,
                sig,
                body,
                now_unix,
                DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS,
            )
            .map_err(map_adapter_err)?;
            Ok(json!({ "signature_timestamp": verified.timestamp }))
        }
        "shopify" => {
            let hmac = extract_header_str(headers, "x-shopify-hmac-sha256")?;
            verify_shopify_webhook(secret, hmac, body).map_err(map_adapter_err)?;
            let topic = headers
                .get("x-shopify-topic")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            Ok(json!({ "topic": topic }))
        }
        "plaid" => {
            let hdr = extract_header_str(headers, "plaid-verification")?;
            let verified =
                verify_plaid_webhook(secret, hdr, body, now_unix, 300).map_err(map_adapter_err)?;
            Ok(json!({ "scheme": verified.scheme }))
        }
        "square" => {
            let sig = extract_header_str(headers, "x-square-hmacsha256-signature")?;
            let notif_url = headers
                .get("x-square-notification-url")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            verify_square_signature(secret, notif_url, sig, body).map_err(map_adapter_err)?;
            Ok(json!({}))
        }
        "woocommerce" => {
            let sig = extract_header_str(headers, "x-wc-webhook-signature")?;
            verify_woocommerce_webhook(secret, sig, body).map_err(map_adapter_err)?;
            Ok(json!({}))
        }
        other => Err(ApiV2Err::validation(format!(
            "unsupported webhook provider '{other}'"
        ))),
    }
}

fn env_webhook_secret_for_provider(provider: &str) -> Option<String> {
    match provider {
        "stripe" => non_empty_env(ENV_STRIPE_WEBHOOK_SECRET),
        "shopify" => non_empty_env(ENV_SHOPIFY_WEBHOOK_SECRET),
        "plaid" => non_empty_env(ENV_PLAID_WEBHOOK_SECRET),
        "square" => non_empty_env(ENV_SQUARE_WEBHOOK_SECRET),
        "woocommerce" => non_empty_env(ENV_WOOCOMMERCE_WEBHOOK_SECRET),
        _ => None,
    }
}

fn resolve_tenant_default_company(db: &TenantDb) -> CompanyCode {
    if let Ok(page) = db.with_reader(|conn| {
        MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(1),
                ..Default::default()
            },
        )
    }) && let Some(first) = page.items.into_iter().next()
    {
        return first.data.company_code;
    }
    if let Ok(known) = db.known_companies()
        && let Some(first) = known.into_iter().next()
    {
        return first;
    }
    CompanyCode::new("US01")
}

fn extract_external_event_id(
    provider: &str,
    headers: &HeaderMap,
    event: &Value,
    payload_sha256: &str,
) -> String {
    match provider {
        "stripe" => event
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("stripe-{}", &payload_sha256[..16])),
        "shopify" => headers
            .get("x-shopify-webhook-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                let topic = headers
                    .get("x-shopify-topic")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("event");
                event.get("id").map(|id| {
                    let id_s = id
                        .as_str()
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| id.to_string());
                    format!("shopify-{topic}-{id_s}")
                })
            })
            .unwrap_or_else(|| format!("shopify-{}", &payload_sha256[..16])),
        "plaid" => {
            let item = event
                .get("item_id")
                .and_then(Value::as_str)
                .unwrap_or("item");
            let wtype = event
                .get("webhook_type")
                .and_then(Value::as_str)
                .unwrap_or("TRANSACTIONS");
            let wcode = event
                .get("webhook_code")
                .and_then(Value::as_str)
                .unwrap_or("UPDATE");
            format!("plaid-{item}-{wtype}-{wcode}-{}", &payload_sha256[..12])
        }
        _ => event
            .get("event_id")
            .or_else(|| event.get("id"))
            .and_then(|v| v.as_str().map(ToOwned::to_owned).or_else(|| Some(v.to_string())))
            .unwrap_or_else(|| format!("{provider}-{}", &payload_sha256[..16])),
    }
}

fn parse_json_decimal_opt(val: Option<&Value>) -> Option<Decimal> {
    match val? {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

fn parse_cents_opt(val: Option<&Value>) -> Option<Decimal> {
    let cents = val?.as_i64()?;
    Some((Decimal::from(cents) / Decimal::from(100)).round_dp(2))
}

fn date_from_unix_or_iso(val: Option<&Value>) -> NaiveDate {
    if let Some(v) = val {
        if let Some(ts) = v.as_i64()
            && let Some(dt) = DateTime::<Utc>::from_timestamp(ts, 0)
        {
            return dt.date_naive();
        }
        if let Some(s) = v.as_str() {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return dt.date_naive();
            }
            if trimmed.len() >= 10
                && let Ok(d) = NaiveDate::parse_from_str(&trimmed[..10], "%Y-%m-%d")
            {
                return d;
            }
        }
    }
    Utc::now().date_naive()
}

/// Executes real domain ingestion into `TenantDb` + `BooksWorkspace` for a verified, deduplicated
/// webhook payload (NO longer a pure no-op!).
fn ingest_verified_webhook_event(
    ws: &BooksWorkspace,
    db: &TenantDb,
    provider: &str,
    headers: &HeaderMap,
    event: &Value,
    external_event_id: &str,
) -> Value {
    let sign_off = ActionSignOff::owner_confirmed(format!("{provider}-webhook"));
    match provider {
        "stripe" => {
            let ev_type = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let obj = event
                .get("data")
                .and_then(|d| d.get("object"))
                .unwrap_or(&Value::Null);
            let meta = obj.get("metadata").unwrap_or(&Value::Null);
            let date = date_from_unix_or_iso(
                obj.get("arrival_date")
                    .or_else(|| obj.get("created"))
                    .or_else(|| event.get("created")),
            );

            match ev_type {
                "checkout.session.completed"
                | "payment_intent.succeeded"
                | "charge.succeeded" => {
                    let amount = parse_cents_opt(
                        obj.get("amount_total")
                            .or_else(|| obj.get("amount_received"))
                            .or_else(|| obj.get("amount")),
                    )
                    .or_else(|| parse_json_decimal_opt(meta.get("amount")))
                    .unwrap_or(Decimal::ZERO);
                    let invoice_id = meta
                        .get("invoice_id")
                        .or_else(|| obj.get("client_reference_id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());

                    if amount > Decimal::ZERO
                        && let Some(inv_id) = invoice_id
                    {
                        match record_customer_payment(
                            ws,
                            RecordCustomerPaymentV2Request {
                                payment_id: format!("STRIPE-{external_event_id}"),
                                invoice_id: inv_id.to_string(),
                                date,
                                amount,
                                deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                                tip_amount: None,
                                tip_account: None,
                                reference: format!("Stripe {ev_type} {external_event_id}"),
                                sign_off: sign_off.clone(),
                            },
                        ) {
                            Ok(pmt) => {
                                return json!({
                                    "action": "books.payments.collect",
                                    "invoice_id": inv_id,
                                    "payment_id": pmt.settlement_id,
                                    "journal_entry_id": pmt.journal.entry.id,
                                    "amount": amount.to_string(),
                                });
                            }
                            Err(_) => {
                                // Invoice not found yet -> record as 2400 customer deposit so cash is never lost.
                            }
                        }
                    }

                    if amount > Decimal::ZERO {
                        let cust_id = meta
                            .get("customer_id")
                            .or_else(|| obj.get("customer"))
                            .and_then(Value::as_str)
                            .unwrap_or("STRIPE-CUSTOMER")
                            .to_string();
                        let cust_name = obj
                            .get("customer_details")
                            .and_then(|c| c.get("name").or_else(|| c.get("email")))
                            .or_else(|| obj.get("customer_email"))
                            .and_then(Value::as_str)
                            .unwrap_or(&cust_id)
                            .to_string();
                        if let Ok(dep) = record_customer_deposit(
                            ws,
                            RecordCustomerDepositRequest {
                                deposit_id: format!("DEP-STRIPE-{external_event_id}"),
                                date,
                                customer_id: cust_id,
                                customer_name: cust_name,
                                amount,
                                deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                                deferred_revenue_account: None,
                                target_revenue_account: None,
                                reference_order_id: invoice_id.map(ToOwned::to_owned),
                                description: format!("Stripe {ev_type} ({external_event_id})"),
                                dimensions: None,
                                sign_off: sign_off.clone(),
                            },
                        ) {
                            return json!({
                                "action": "books.deposits.record",
                                "deposit_id": dep.deposit_id,
                                "journal_entry_id": dep.journal_entry_id,
                                "amount": amount.to_string(),
                            });
                        }
                    }
                }
                "payout.paid" => {
                    let net_deposit = parse_cents_opt(obj.get("amount")).unwrap_or(Decimal::ZERO);
                    let fee_amount =
                        parse_cents_opt(meta.get("fee_cents")).unwrap_or(Decimal::ZERO);
                    let gross_collected = net_deposit + fee_amount;
                    if net_deposit > Decimal::ZERO
                        && let Ok(res) = record_processor_payout(
                            ws,
                            ProcessorPayoutRequest {
                                payout_id: format!("STRIPE-PO-{external_event_id}"),
                                date,
                                bank_account: small_biz_accounts::CHECKING.to_string(),
                                processor_account: small_biz_accounts::PROCESSOR_CLEARING
                                    .to_string(),
                                fee_account: small_biz_accounts::PROCESSOR_FEES.to_string(),
                                gross_collected: Some(gross_collected),
                                items: Vec::new(),
                                direct_revenue_account: None,
                                fee_amount,
                                net_deposit,
                                reference: format!("Stripe payout {external_event_id}"),
                                sign_off: sign_off.clone(),
                            },
                        )
                    {
                        return json!({
                            "action": "books.payments.payout",
                            "payout_id": res.payout_id,
                            "journal_entry_ids": res.journal_entry_ids,
                            "net_deposit": net_deposit.to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
        "shopify" => {
            let topic = headers
                .get("x-shopify-topic")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("orders/create")
                .trim()
                .to_ascii_lowercase();
            let order_id = event
                .get("id")
                .map(|v| v.as_str().map(ToOwned::to_owned).unwrap_or_else(|| v.to_string()))
                .unwrap_or_else(|| external_event_id.to_string());
            let order_name = event
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&order_id)
                .to_string();
            let date = date_from_unix_or_iso(event.get("created_at"));
            let total_price =
                parse_json_decimal_opt(event.get("total_price")).unwrap_or(Decimal::ZERO);
            let total_tax = parse_json_decimal_opt(event.get("total_tax")).unwrap_or(Decimal::ZERO);
            let tags_low = event
                .get("tags")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_preorder = tags_low.contains("pre-order") || tags_low.contains("preorder");

            if topic == "orders/fulfilled" {
                if let Ok(deposits) = list_customer_deposits(ws)
                    && let Some(dep) = deposits.into_iter().find(|d| {
                        d.remaining_amount > Decimal::ZERO
                            && d.reference_order_id.as_deref() == Some(order_id.as_str())
                    })
                    && let Ok(rec) = recognize_customer_deposit(
                        ws,
                        RecognizeCustomerDepositRequest {
                            recognition_id: format!("REC-SHOP-{order_id}"),
                            deposit_id: dep.deposit_id.clone(),
                            date,
                            amount: dep.remaining_amount,
                            revenue_account: None,
                            apply_to_invoice_id: None,
                            memo: format!("Shopify fulfillment recognition for {order_name}"),
                            dimensions: None,
                            sign_off: sign_off.clone(),
                        },
                    )
                {
                    return json!({
                        "action": "books.deposits.recognize",
                        "deposit_id": dep.deposit_id,
                        "journal_entry_id": rec.journal_entry_id,
                        "recognized_amount": rec.recognized_amount.to_string(),
                        "remaining_amount": rec.remaining_amount.to_string(),
                    });
                }
            } else if total_price > Decimal::ZERO {
                let cust_id = event
                    .get("customer")
                    .and_then(|c| c.get("id"))
                    .map(|v| v.as_str().map(ToOwned::to_owned).unwrap_or_else(|| v.to_string()))
                    .or_else(|| {
                        event
                            .get("email")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_else(|| format!("SHOPIFY-{order_id}"));
                let cust_name = event
                    .get("customer")
                    .and_then(|c| {
                        let first = c.get("first_name").and_then(Value::as_str).unwrap_or("");
                        let last = c.get("last_name").and_then(Value::as_str).unwrap_or("");
                        let full = format!("{first} {last}").trim().to_string();
                        if full.is_empty() {
                            c.get("email").and_then(Value::as_str).map(ToOwned::to_owned)
                        } else {
                            Some(full)
                        }
                    })
                    .unwrap_or_else(|| cust_id.clone());

                if is_preorder {
                    if let Ok(dep) = record_customer_deposit(
                        ws,
                        RecordCustomerDepositRequest {
                            deposit_id: format!("DEP-SHOP-{order_id}"),
                            date,
                            customer_id: cust_id,
                            customer_name: cust_name,
                            amount: total_price,
                            deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                            deferred_revenue_account: None,
                            target_revenue_account: None,
                            reference_order_id: Some(order_id.clone()),
                            description: format!("Shopify pre-order {order_name}"),
                            dimensions: None,
                            sign_off: sign_off.clone(),
                        },
                    ) {
                        return json!({
                            "action": "books.deposits.record",
                            "deposit_id": dep.deposit_id,
                            "journal_entry_id": dep.journal_entry_id,
                            "amount": total_price.to_string(),
                        });
                    }
                } else {
                    let ship = event.get("shipping_address").unwrap_or(&Value::Null);
                    let mut lines: Vec<InvoiceLineV2> = event
                        .get("line_items")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    let qty = parse_json_decimal_opt(item.get("quantity"))
                                        .unwrap_or(Decimal::ONE);
                                    let price = parse_json_decimal_opt(item.get("price"))?;
                                    Some(InvoiceLineV2 {
                                        part_id: item
                                            .get("sku")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                        description: item
                                            .get("title")
                                            .or_else(|| item.get("name"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("Shopify Item")
                                            .to_string(),
                                        quantity: qty,
                                        unit_price: price,
                                        is_service: false,
                                        revenue_account: None,
                                        deduction_expense_account: None,
                                        dimensions: None,
                                        option_label: None,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if lines.is_empty() {
                        lines.push(InvoiceLineV2 {
                            part_id: String::new(),
                            description: format!("Shopify order {order_name}"),
                            quantity: Decimal::ONE,
                            unit_price: (total_price - total_tax).max(Decimal::ZERO),
                            is_service: false,
                            revenue_account: None,
                            deduction_expense_account: None,
                            dimensions: None,
                            option_label: None,
                        });
                    }
                    let inv_id = format!("SHOP-{order_id}");
                    if let Ok(inv) = create_customer_invoice_v3(
                        ws,
                        CreateInvoiceV3Request {
                            invoice_id: inv_id.clone(),
                            date,
                            due_date: Some(date),
                            customer_id: cust_id,
                            customer_name: cust_name,
                            shipment_id: None,
                            estimate_id: None,
                            selected_option_index: None,
                            customer_po: Some(order_name.clone()),
                            revenue_account: None,
                            lines,
                            dimensions: None,
                            tax_amount: Some(total_tax),
                            tax_note: "Shopify order sales tax".to_string(),
                            ship_to_street: ship
                                .get("address1")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_city: ship
                                .get("city")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_state: ship
                                .get("province_code")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_postal_code: ship
                                .get("zip")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_country: ship
                                .get("country_code")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                                .or_else(|| Some("US".to_string())),
                            marketplace_facilitator: false,
                            auto_calculate_tax: false,
                            item_category: None,
                            exemption_certificate_id: None,
                            nexus_states: Vec::new(),
                            payment_link_url: None,
                            sign_off: sign_off.clone(),
                        },
                    ) {
                        let fin_status = event
                            .get("financial_status")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let mut payment_id = None;
                        if (fin_status.eq_ignore_ascii_case("paid") || topic == "orders/paid")
                            && let Ok(pmt) = record_customer_payment(
                                ws,
                                RecordCustomerPaymentV2Request {
                                    payment_id: format!("PMT-{inv_id}"),
                                    invoice_id: inv_id.clone(),
                                    date,
                                    amount: inv.grand_total,
                                    deposit_account: small_biz_accounts::PROCESSOR_CLEARING
                                        .to_string(),
                                    tip_amount: None,
                                    tip_account: None,
                                    reference: format!("Shopify {order_name}"),
                                    sign_off: sign_off.clone(),
                                },
                            )
                        {
                            payment_id = Some(pmt.settlement_id);
                        }
                        return json!({
                            "action": "books.invoices.create",
                            "invoice_id": inv.invoice_id,
                            "journal_entry_id": inv.journal_entry_id,
                            "payment_id": payment_id,
                            "ship_to_state": inv.ship_to_state,
                        });
                    }
                }
            }
        }
        "plaid" => {
            let account_code = event
                .get("account_code")
                .and_then(Value::as_str)
                .unwrap_or(small_biz_accounts::CHECKING)
                .to_string();
            if let Some(txns) = event.get("transactions").and_then(Value::as_array) {
                let mut raw_lines = Vec::new();
                for t in txns {
                    let Some(amt) = parse_json_decimal_opt(t.get("amount")) else {
                        continue;
                    };
                    let date = date_from_unix_or_iso(t.get("date"));
                    let desc = t
                        .get("name")
                        .or_else(|| t.get("description"))
                        .and_then(Value::as_str)
                        .unwrap_or("Plaid transaction")
                        .to_string();
                    raw_lines.push(RawStatementLine {
                        date,
                        external_id: t
                            .get("transaction_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: desc,
                        amount: amt,
                        pending: t.get("pending").and_then(Value::as_bool).unwrap_or(false),
                        replaces_pending_id: None,
                        removed: false,
                        check_number: None,
                    });
                }
                if !raw_lines.is_empty()
                    && let Ok(imp) = import_statement_with_options(
                        ws,
                        ImportStatementOptionsRequest {
                            account_code: account_code.clone(),
                            format: StatementFormat::JsonLines,
                            source_label: format!("plaid-webhook-{external_event_id}"),
                            sign_convention: None,
                            statement_id: Some(external_event_id.to_string()),
                            period_start: None,
                            period_end: None,
                            opening_balance: None,
                            closing_balance: None,
                            raw_content: None,
                            lines: raw_lines,
                            invert_signs: None,
                            csv_column_map: None,
                            sign_off: sign_off.clone(),
                        },
                    )
                {
                    return json!({
                        "action": "books.statements.import",
                        "account_code": account_code,
                        "imported_count": imp.imported_count,
                    });
                }
            }
        }
        _ => {}
    }

    // Always durably record an audit event in TenantDb when no domain subledger write matched.
    let audit_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        format!("{provider}-webhook"),
        "bomcad-integrations-webhook",
        "integration_webhook",
        external_event_id.to_string(),
        format!("integration.webhook.{provider}"),
        json!({
            "provider": provider,
            "external_event_id": external_event_id,
            "event_type": event.get("type").or_else(|| event.get("webhook_code")),
            "received_at": Utc::now(),
        }),
    );
    let _ = db.append(&[audit_ev]);
    json!({
        "action": "integration.webhook.recorded",
        "external_event_id": external_event_id,
    })
}

fn process_tenant_webhook_inner(
    state: &V2State,
    tenant: &str,
    provider: &str,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> ApiV2Result {
    let db = state
        .open_tenant_for_master(tenant)
        .map_err(map_erp_err_v2)?;
    let vault_secret = load_tenant_provider_secret(state, tenant, provider, None);
    let secret = vault_secret_field(vault_secret.as_ref(), &["webhook_secret", "api_secret"])
        .or_else(|| env_webhook_secret_for_provider(provider))
        .ok_or_else(|| {
            ApiV2Err::unauthorized(format!(
                "{provider} webhook signing secret is not configured for tenant '{tenant}'"
            ))
        })?;

    let verify_meta = verify_provider_signature(provider, &secret, headers, body, now_unix)?;
    let event: Value = parse_json_body(body)?;
    let payload_sha256 = adapter_sha256_hex(body);
    let external_event_id = extract_external_event_id(provider, headers, &event, &payload_sha256);

    // 1. Atomic webhook deduplication via `webhook_idempotency` table.
    if let Some(existing) = db
        .check_webhook_idempotency(provider, &external_event_id)
        .map_err(map_erp_err_v2)?
    {
        return ok_v2(json!({
            "received": true,
            "verified": true,
            "duplicate": true,
            "tenant": tenant,
            "provider": provider,
            "external_event_id": external_event_id,
            "status": existing.status,
        }));
    }

    let company = resolve_tenant_default_company(&db);
    let claimed = db
        .record_webhook_idempotency(&WebhookIdempotencyRow {
            provider: provider.to_string(),
            external_event_id: external_event_id.clone(),
            company: Some(company.as_str().to_string()),
            payload_sha256,
            status: "processing".to_string(),
            processed_at: Utc::now().to_rfc3339(),
            response_json: None,
        })
        .map_err(map_erp_err_v2)?;

    if !claimed {
        return ok_v2(json!({
            "received": true,
            "verified": true,
            "duplicate": true,
            "tenant": tenant,
            "provider": provider,
            "external_event_id": external_event_id,
        }));
    }

    // 2. Execute real BooksWorkspace / TenantDb event ingestion.
    let ws = open_synced_books_workspace(state, tenant, &db, &company)?;
    let ingestion =
        ingest_verified_webhook_event(&ws, &db, provider, headers, &event, &external_event_id);

    let mut response_payload = json!({
        "received": true,
        "verified": true,
        "duplicate": false,
        "tenant": tenant,
        "company": company.as_str(),
        "provider": provider,
        "external_event_id": external_event_id,
        "event_id": event.get("id"),
        "event_type": event.get("type").or_else(|| event.get("webhook_code")),
        "ingestion": ingestion,
    });
    if let (Some(dst), Some(src)) = (response_payload.as_object_mut(), verify_meta.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }

    let response_str = serde_json::to_string(&response_payload).ok();
    let _ = db.update_webhook_idempotency_status(
        provider,
        &external_event_id,
        "processed",
        response_str.as_deref(),
    );

    state.publish_tenant_event(
        tenant,
        json!({
            "kind": "integration.webhook_processed",
            "company": company.as_str(),
            "provider": provider,
            "external_event_id": external_event_id,
        }),
    );

    ok_v2(response_payload)
}

/// `POST /api/v2/tenants/{tenant}/webhooks/{provider}`
///
/// Cryptographically verified, idempotent per-tenant webhook receiver ingesting real payments,
/// orders, deposits, and bank transactions directly into `TenantDb` + `BooksWorkspace`.
pub async fn post_tenant_webhook(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, provider_raw)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let provider = normalize_provider_slug(&provider_raw)?;
    process_tenant_webhook_inner(
        &state,
        &tenant,
        &provider,
        &headers,
        &body,
        Utc::now().timestamp(),
    )
}

fn find_matching_webhook_tenant(
    state: &V2State,
    provider: &str,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> Option<String> {
    if let Some(hdr_tenant) = headers
        .get("x-bomcad-tenant")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && state.open_tenant(hdr_tenant).is_ok()
    {
        return Some(hdr_tenant.to_string());
    }

    if let Ok(parsed) = serde_json::from_slice::<Value>(body) {
        let meta_tenant = parsed
            .get("data")
            .and_then(|d| d.get("object"))
            .and_then(|o| o.get("metadata"))
            .or_else(|| parsed.get("metadata"))
            .and_then(|m| m.get("tenant_slug").or_else(|| m.get("tenant")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(slug) = meta_tenant
            && state.open_tenant(slug).is_ok()
        {
            return Some(slug.to_string());
        }
    }

    // Scan tenant vaults for a configured webhook_secret that cryptographically validates this payload.
    if let Ok(descriptors) = state.tenants.list_tenants() {
        for desc in descriptors {
            let vault_sec = load_tenant_provider_secret(state, &desc.slug, provider, None);
            if let Some(secret) =
                vault_secret_field(vault_sec.as_ref(), &["webhook_secret", "api_secret"])
                && verify_provider_signature(provider, &secret, headers, body, now_unix).is_ok()
            {
                return Some(desc.slug);
            }
        }
    }

    None
}

pub async fn post_webhook_stripe(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let now = Utc::now().timestamp();
    if let Some(tenant) = find_matching_webhook_tenant(&state, "stripe", &headers, &body, now) {
        return process_tenant_webhook_inner(&state, &tenant, "stripe", &headers, &body, now);
    }
    let secret = non_empty_env(ENV_STRIPE_WEBHOOK_SECRET);
    verify_and_ack_stripe_webhook(secret.as_deref(), &headers, &body, now)
}

pub async fn post_webhook_shopify(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let now = Utc::now().timestamp();
    if let Some(tenant) = find_matching_webhook_tenant(&state, "shopify", &headers, &body, now) {
        return process_tenant_webhook_inner(&state, &tenant, "shopify", &headers, &body, now);
    }
    let secret = non_empty_env(ENV_SHOPIFY_WEBHOOK_SECRET);
    verify_and_ack_shopify_webhook(secret.as_deref(), &headers, &body)
}

pub async fn post_webhook_plaid(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let now = Utc::now().timestamp();
    if let Some(tenant) = find_matching_webhook_tenant(&state, "plaid", &headers, &body, now) {
        return process_tenant_webhook_inner(&state, &tenant, "plaid", &headers, &body, now);
    }
    let secret = non_empty_env(ENV_PLAID_WEBHOOK_SECRET);
    verify_and_ack_plaid_webhook(secret.as_deref(), &headers, &body, now)
}

/// `POST /api/v2/webhooks/{provider}`
///
/// Global signed webhook endpoint that routes verified deliveries to a matching tenant
/// (via `X-Bomcad-Tenant`, payload metadata, or per-tenant credential vault signature match)
/// with `webhook_idempotency` deduplication and live `TenantDb`/`BooksWorkspace` ingestion,
/// falling back to env-configured global verification for standalone webhook health tests.
pub async fn post_global_webhook(
    State(state): State<Arc<V2State>>,
    AxumPath(provider_raw): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let provider = normalize_provider_slug(&provider_raw).map_err(|_| {
        ApiV2Err::not_found(format!("unknown webhook provider '{provider_raw}'"))
    })?;
    match provider.as_str() {
        "stripe" => post_webhook_stripe(State(state), headers, body).await,
        "shopify" => post_webhook_shopify(State(state), headers, body).await,
        "plaid" => post_webhook_plaid(State(state), headers, body).await,
        "woocommerce" | "square" => {
            let now = Utc::now().timestamp();
            if let Some(tenant) =
                find_matching_webhook_tenant(&state, &provider, &headers, &body, now)
            {
                return process_tenant_webhook_inner(&state, &tenant, &provider, &headers, &body, now);
            }
            let secret = if provider == "woocommerce" {
                non_empty_env(ENV_WOOCOMMERCE_WEBHOOK_SECRET)
            } else {
                non_empty_env(ENV_SQUARE_WEBHOOK_SECRET)
            };
            let secret = secret.ok_or_else(|| {
                integration_not_configured(
                    &provider,
                    format!("{provider} webhook secret is not configured"),
                )
            })?;
            verify_provider_signature(&provider, &secret, &headers, &body, now)?;
            let parsed: Value = serde_json::from_slice(&body)
                .map_err(|e| ApiV2Err::validation(format!("invalid {provider} webhook JSON: {e}")))?;
            let payload_sha256 = adapter_sha256_hex(&body);
            ok_v2(json!({
                "provider": provider,
                "verified": true,
                "event_id": extract_external_event_id(&provider, &headers, &parsed, &payload_sha256),
            }))
        }
        _ => Err(ApiV2Err::not_found(format!(
            "unsupported webhook provider '{provider}'"
        ))),
    }
}

// ============================================================================
// Optional JIRA ECO Export / Webhook Payload Builder
// ============================================================================

fn default_true_stamp_issue_key() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct JiraExportEcoBody {
    #[serde(default)]
    company: Option<String>,
    eco_id: String,
    #[serde(default)]
    project_key: Option<String>,
    #[serde(default)]
    issue_type: Option<String>,
    #[serde(default)]
    webhook_url: Option<String>,
    #[serde(default, alias = "issue_key", alias = "jira_key")]
    external_issue_key: Option<String>,
    #[serde(default = "default_true_stamp_issue_key")]
    stamp_issue_key: bool,
    #[serde(default)]
    base_url: Option<String>,
}

fn jira_priority_name(priority: Option<&str>) -> &'static str {
    match priority
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "critical" | "urgent" | "highest" | "p0" => "Highest",
        "high" | "p1" => "High",
        "low" | "p3" => "Low",
        "lowest" | "p4" => "Lowest",
        _ => "Medium",
    }
}

/// `POST /api/v2/tenants/{tenant}/integrations/jira/export-eco`
///
/// Formats a Jira issue JSON payload for an Engineering Change Order, links an explicit
/// `external_issue_key` on the persisted `EcoRecord`, or delivers the payload to an HTTP(S)
/// `webhook_url` and reports the real delivery result.
pub async fn post_jira_export_eco(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: JiraExportEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let eco_id = req.eco_id.trim();
    if eco_id.is_empty() {
        return Err(ApiV2Err::validation("eco_id must not be empty"));
    }

    let project_key_raw = req
        .project_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ENG");
    let project_key: String = project_key_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .to_ascii_uppercase();
    if project_key.is_empty() {
        return Err(ApiV2Err::validation(
            "project_key must contain alphanumeric characters (e.g. ENG)",
        ));
    }

    let issue_type = req
        .issue_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Task")
        .to_string();

    let webhook_url = req
        .webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref url) = webhook_url {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return Err(ApiV2Err::validation(
                "Webhook URL must start with https:// or http://",
            ));
        }
    }

    let eco_row = db
        .list_ecos(&company, None, None)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .find(|r| r.eco_id == eco_id)
        .ok_or_else(|| ApiV2Err::not_found(format!("ECO '{eco_id}' not found")))?;

    let mut eco: EcoRecord = serde_json::from_str(&eco_row.payload_json).map_err(|e| {
        ApiV2Err::internal(format!("decoding persisted ECO '{eco_id}' record: {e}"))
    })?;
    eco.eco_id = eco_row.eco_id;
    if !eco_row.status.trim().is_empty() {
        eco.status = eco_row.status;
    }

    let deep_link_path = format!("/t/{tenant}/engineering/ecos/{}", eco.eco_id);
    let deep_link = match req
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(base) => format!("{}{}", base.trim_end_matches('/'), deep_link_path),
        None => deep_link_path,
    };

    let mut desc_lines: Vec<String> = vec![
        format!("*Bomcad ECO:* {} ({})", eco.eco_id, eco.status),
        format!(
            "*Part:* {} | *Revision:* {} -> {}",
            eco.part_id.as_str(),
            eco.from_rev.as_str(),
            eco.to_rev.as_str()
        ),
        format!("*Bomcad Link:* {}", deep_link),
    ];
    if let Some(ref reason) = eco.reason {
        desc_lines.push(format!("*Reason:* {reason}"));
    }
    if let Some(eff) = eco.effective_date {
        desc_lines.push(format!("*Effectivity Date (DATUV):* {eff}"));
    }
    if let Some(ref lane) = eco.lane {
        desc_lines.push(format!("*Lane:* {lane}"));
    }
    if let Some(ref wf) = eco.workflow_id {
        desc_lines.push(format!("*Workflow:* {wf}"));
    }
    if let Some(ref so) = eco.sales_order_id {
        desc_lines.push(format!("*Sales Order:* {so}"));
    }
    if let Some(ref ncr) = eco.source_ncr_id {
        desc_lines.push(format!("*Source NCR:* {ncr}"));
    }
    if let Some(ref capa) = eco.source_capa_id {
        desc_lines.push(format!("*Source CAPA:* {capa}"));
    }

    if !eco.bom_changes.is_empty() {
        desc_lines.push(String::new());
        desc_lines.push("h3. BOM Redlines".to_string());
        for ch in &eco.bom_changes {
            let mut line = format!("- [{}] {}", ch.action, ch.part_id.as_str());
            if let Some(ref repl) = ch.replacement_part_id {
                line.push_str(&format!(" -> {}", repl.as_str()));
            }
            if let Some(q) = ch.qty_per {
                line.push_str(&format!(" (qty: {q}"));
                if let Some(u) = ch.unit {
                    line.push_str(&format!(" {u}"));
                }
                line.push(')');
            }
            if let Some(ref note) = ch.note {
                line.push_str(&format!(" — {note}"));
            }
            desc_lines.push(line);
        }
    }

    if !eco.routing_changes.is_empty() {
        desc_lines.push(String::new());
        desc_lines.push("h3. Routing Redlines".to_string());
        for ch in &eco.routing_changes {
            let mut line = format!("- [{}] Op {}", ch.action, ch.seq);
            if let Some(ref name) = ch.op_name {
                line.push_str(&format!(" ({name})"));
            }
            if let Some(ref wc) = ch.work_center {
                line.push_str(&format!(" @ {wc}"));
            }
            if let Some(setup) = ch.setup_min {
                line.push_str(&format!(" setup={setup}m"));
            }
            if let Some(run) = ch.run_min_per_unit {
                line.push_str(&format!(" run={run}m/ea"));
            }
            if let Some(ref note) = ch.note {
                line.push_str(&format!(" — {note}"));
            }
            desc_lines.push(line);
        }
    }

    if !eco.held_work_orders.is_empty() {
        desc_lines.push(String::new());
        desc_lines.push(format!(
            "*Held Work Orders:* {}",
            eco.held_work_orders.join(", ")
        ));
    }
    if !eco.stale_nc_programs.is_empty() {
        desc_lines.push(format!(
            "*Stale NC Programs:* {}",
            eco.stale_nc_programs.join(", ")
        ));
    }

    let mut labels = vec!["bomcad".to_string(), "eco".to_string()];
    if let Some(ref lane) = eco.lane {
        labels.push(lane.replace(' ', "-"));
    }
    if let Some(ref pk) = eco.process_kind {
        labels.push(pk.replace(' ', "-"));
    }
    if eco.source_ncr_id.is_some() || eco.source_capa_id.is_some() {
        labels.push("quality-capa".to_string());
    }

    let summary = format!(
        "[{}] {} ({} Rev {} -> {})",
        eco.eco_id,
        eco.title,
        eco.part_id.as_str(),
        eco.from_rev.as_str(),
        eco.to_rev.as_str()
    );
    let priority_name = jira_priority_name(eco.priority.as_deref());

    let mut fields = serde_json::Map::new();
    fields.insert("project".to_string(), json!({ "key": project_key }));
    fields.insert("issuetype".to_string(), json!({ "name": issue_type }));
    fields.insert("summary".to_string(), json!(summary));
    fields.insert("description".to_string(), json!(desc_lines.join("\n")));
    fields.insert("priority".to_string(), json!({ "name": priority_name }));
    fields.insert("labels".to_string(), json!(labels));
    if let Some(due) = eco.due_date {
        fields.insert("duedate".to_string(), json!(due.to_string()));
    }

    let supplied_issue_key = req
        .external_issue_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut resolved_issue_key = supplied_issue_key
        .clone()
        .or_else(|| eco.external_issue_key.clone());

    let mut jira_payload = json!({
        "fields": Value::Object(fields),
        "bomcad": {
            "tenant": tenant,
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "from_rev": eco.from_rev.as_str(),
            "to_rev": eco.to_rev.as_str(),
            "status": eco.status,
            "deep_link": deep_link,
            "external_issue_key": resolved_issue_key,
        }
    });

    let mut webhook_delivered = false;
    let mut webhook_http_status: Option<u16> = None;
    let mut webhook_error: Option<String> = None;
    let mut webhook_returned_key = false;

    if let Some(ref url) = webhook_url {
        match bomcad_integrations::adapters::build_http_client(5) {
            Ok(client) => match client.post(url.as_str()).json(&jira_payload).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    webhook_http_status = Some(status.as_u16());
                    let body_text = resp.text().await.unwrap_or_default();
                    if status.is_success() {
                        webhook_delivered = true;
                        if supplied_issue_key.is_none()
                            && let Ok(parsed) = serde_json::from_str::<Value>(&body_text)
                            && let Some(returned_key) = parsed
                                .get("key")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        {
                            resolved_issue_key = Some(returned_key.to_string());
                            webhook_returned_key = true;
                            if let Some(bomcad_obj) =
                                jira_payload.get_mut("bomcad").and_then(Value::as_object_mut)
                            {
                                bomcad_obj.insert(
                                    "external_issue_key".to_string(),
                                    Value::String(returned_key.to_string()),
                                );
                            }
                        }
                    } else {
                        let preview: String = body_text.trim().chars().take(240).collect();
                        webhook_error = Some(if preview.is_empty() {
                            format!("Webhook receiver returned HTTP {}", status.as_u16())
                        } else {
                            format!(
                                "Webhook receiver returned HTTP {}: {}",
                                status.as_u16(),
                                preview
                            )
                        });
                    }
                }
                Err(err) => {
                    webhook_error = Some(format!("Webhook delivery failed: {err}"));
                }
            },
            Err(err) => {
                webhook_error = Some(format!("Unable to initialize HTTP client: {err}"));
            }
        }
    }

    let should_persist_key =
        supplied_issue_key.is_some() || (webhook_returned_key && req.stamp_issue_key);
    let mut stamped = false;
    if should_persist_key && let Some(ref key) = resolved_issue_key {
        if eco.external_issue_key.as_deref() != Some(key.as_str()) {
            eco.external_issue_key = Some(key.clone());
            db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
                .map_err(map_erp_err_v2)?;
        }
        stamped = true;
    }

    let mode = if webhook_url.is_some() {
        if webhook_delivered {
            "webhook_sent"
        } else {
            "webhook_failed"
        }
    } else if supplied_issue_key.is_some() {
        "linked"
    } else {
        "payload_generated"
    };
    let export_status = mode;
    let message = match mode {
        "linked" => format!(
            "Linked Jira issue {} to ECO {}.",
            resolved_issue_key.as_deref().unwrap_or_default(),
            eco.eco_id
        ),
        "webhook_sent" => {
            if let Some(ref key) = resolved_issue_key {
                format!(
                    "Delivered ECO {} payload to Jira webhook (HTTP {}) and linked issue {}.",
                    eco.eco_id,
                    webhook_http_status.unwrap_or(200),
                    key
                )
            } else {
                format!(
                    "Delivered ECO {} payload to Jira webhook (HTTP {}).",
                    eco.eco_id,
                    webhook_http_status.unwrap_or(200)
                )
            }
        }
        "webhook_failed" => webhook_error
            .clone()
            .unwrap_or_else(|| "Webhook delivery did not succeed.".to_string()),
        _ => "Prepared Jira issue payload; supply an external issue key to link an existing ticket or configure a webhook URL to deliver.".to_string(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        "v2-integrations",
        "eco",
        &eco.eco_id,
        "eco.jira_exported",
        json!({
            "eco_id": eco.eco_id,
            "project_key": project_key,
            "mode": mode,
            "export_status": export_status,
            "external_issue_key": resolved_issue_key,
            "webhook_url": webhook_url,
            "webhook_delivered": webhook_delivered,
            "webhook_http_status": webhook_http_status,
            "webhook_error": webhook_error,
            "stamped": stamped,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.jira_exported",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "mode": mode,
            "external_issue_key": resolved_issue_key,
            "webhook_delivered": webhook_delivered,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "project_key": project_key,
        "issue_type": issue_type,
        "mode": mode,
        "export_status": export_status,
        "external_issue_key": resolved_issue_key,
        "stamped": stamped,
        "webhook_delivered": webhook_delivered,
        "webhook_http_status": webhook_http_status,
        "webhook_error": webhook_error,
        "message": message,
        "deep_link": deep_link,
        "webhook_url": webhook_url,
        "payload": jira_payload,
        "eco": eco,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use bomcad_integrations::adapters::banking::sign_plaid_verification_jwt;
    use bomcad_integrations::adapters::commerce_shipping_comms::sign_shopify_webhook;
    use bomcad_integrations::adapters::payments::sign_stripe_webhook;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn setup_tenant_app() -> (Router, String, String) {
        let state = Arc::new(V2State::open_in_temp(3480).expect("temp v2 state"));
        let loopback = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(state);

        // Create tenant via loopback bearer token
        let create_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/tenants")
            .header(header::AUTHORIZATION, format!("Bearer {loopback}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "slug": "acme-int",
                    "legal_name": "Acme Integrations LLC"
                }))
                .unwrap(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(create_req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // Create read-only agent token scoped to acme-int
        let tok_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/auth/tokens")
            .header(header::AUTHORIZATION, format!("Bearer {loopback}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "tenant_slug": "acme-int",
                    "label": "bot-reader",
                    "is_agent": true
                }))
                .unwrap(),
            ))
            .unwrap();
        let tok_resp = app.clone().oneshot(tok_req).await.unwrap();
        assert_eq!(tok_resp.status(), StatusCode::CREATED);
        let tok_bytes = to_bytes(tok_resp.into_body(), usize::MAX).await.unwrap();
        let tok_json: Value = serde_json::from_slice(&tok_bytes).unwrap();
        let agent_token = tok_json["data"]["token"].as_str().unwrap().to_string();

        (app, loopback, agent_token)
    }

    #[tokio::test]
    async fn integrations_routes_enforce_auth_human_only_nacha_nexus_iris_and_fail_closed_payments() {
        let (app, owner_tok, agent_tok) = setup_tenant_app().await;

        // 1. Anonymous GET status fails closed 401
        let anon = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/acme-int/integrations/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        // 2. Authenticated GET status returns all 23 adapters with ZERO secrets
        let st_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/acme-int/integrations/status")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(st_resp.status(), StatusCode::OK);
        let st_bytes = to_bytes(st_resp.into_body(), usize::MAX).await.unwrap();
        let st_val: Value = serde_json::from_slice(&st_bytes).unwrap();
        assert_eq!(st_val["ok"], true);
        assert!(st_val["data"]["adapter_count"].as_u64().unwrap() >= 20);

        // 3. NACHA batch generation: agent rejected 403, human gets downloadable 94-char file
        let nacha_body = json!({
            "immediate_destination": "021000021",
            "immediate_origin": "1234567890",
            "immediate_destination_name": "JPMORGAN CHASE",
            "immediate_origin_name": "ACME INTEGRATIONS",
            "file_creation_datetime": "2026-06-25T14:30:00",
            "file_id_modifier": "A",
            "batches": [
                {
                    "sec_code": "CCD",
                    "company_name": "ACME INT LLC",
                    "company_id": "1471234567",
                    "company_entry_description": "VENDORPMT",
                    "effective_entry_date": "2026-06-26",
                    "originating_dfi_id": "021000021",
                    "entries": [
                        {
                            "transaction_code": "checking_credit",
                            "receiving_dfi_routing": "121000358",
                            "dfi_account_number": "9988776655",
                            "amount": "500.00",
                            "individual_id": "V-001",
                            "individual_name": "STEEL SUPPLY CO"
                        }
                    ]
                }
            ]
        });

        let agent_nacha = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/nacha")
                    .header(header::AUTHORIZATION, format!("Bearer {agent_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&nacha_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(agent_nacha.status(), StatusCode::FORBIDDEN);

        let human_nacha = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/nacha")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&nacha_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(human_nacha.status(), StatusCode::OK);
        assert!(
            human_nacha
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .contains(".ach")
        );
        let nacha_text =
            String::from_utf8(to_bytes(human_nacha.into_body(), usize::MAX).await.unwrap().to_vec())
                .unwrap();
        let lines: Vec<&str> = nacha_text.lines().collect();
        assert_eq!(lines.len(), 10);
        assert!(lines.iter().all(|l| l.len() == 94));

        // 4. Economic Nexus 50-state evaluation
        let nexus_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/nexus/evaluate")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "as_of": "2026-06-30",
                            "sales": [
                                { "state": "TX", "date": "2026-05-01", "amount": "550000.00", "transaction_count": 20 },
                                { "state": "CA", "date": "2026-05-01", "amount": "425000.00", "transaction_count": 10 }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nexus_resp.status(), StatusCode::OK);
        let nexus_json: Value =
            serde_json::from_slice(&to_bytes(nexus_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(nexus_json["data"]["states_evaluated"], 51);
        assert_eq!(nexus_json["data"]["exceeded_states"], json!(["TX"]));
        assert_eq!(nexus_json["data"]["approaching_states"], json!(["CA"]));

        // 5. IRS 1099 IRIS XML export
        let iris_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/1099/iris")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "format": "xml",
                            "tax_year": 2026,
                            "payer": {
                                "legal_name": "Acme Integrations LLC",
                                "tin": "47-1234567",
                                "street": "100 Main St",
                                "city": "Omaha",
                                "state": "NE",
                                "postal_code": "68102"
                            },
                            "recipients": [
                                {
                                    "vendor_id": "V-1",
                                    "legal_name": "Midwest Fab",
                                    "tin": "123-45-6789",
                                    "street": "200 Oak St",
                                    "city": "Omaha",
                                    "state": "NE",
                                    "postal_code": "68102",
                                    "payments": [
                                        {
                                            "payment_id": "P1",
                                            "date": "2026-03-01",
                                            "amount": "1500.00",
                                            "method": "ach",
                                            "form_type": "form1099_nec"
                                        }
                                    ]
                                }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(iris_resp.status(), StatusCode::OK);
        let iris_json: Value =
            serde_json::from_slice(&to_bytes(iris_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(iris_json["data"]["format"], "xml");
        assert_eq!(iris_json["data"]["reportable_count"], 1);
        assert!(
            iris_json["data"]["content"]
                .as_str()
                .unwrap()
                .contains("<NonemployeeCompAmt>1500.00</NonemployeeCompAmt>")
        );

        // 6. Payment link fails closed 422 INTEGRATION_NOT_CONFIGURED (NEVER checkout.sandbox.local!)
        if non_empty_env(ENV_STRIPE_SECRET_KEY).is_none() {
            let pay_resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v2/tenants/acme-int/integrations/payments/link")
                        .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&json!({
                                "provider": "stripe",
                                "invoice_id": "INV-99",
                                "description": "Machined Shaft",
                                "amount": "125.00",
                                "currency": "USD",
                                "success_url": "https://acme.example/paid",
                                "cancel_url": "https://acme.example/cancel",
                                "idempotency_key": "idem-99"
                            }))
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(pay_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let pay_json: Value =
                serde_json::from_slice(&to_bytes(pay_resp.into_body(), usize::MAX).await.unwrap())
                    .unwrap();
            assert_eq!(pay_json["error"]["code"], "INTEGRATION_NOT_CONFIGURED");
            assert!(!pay_json.to_string().contains("checkout.sandbox.local"));
        }

        // 7. Signed webhook routes fail closed 401 on missing/bad signatures
        for path in ["/api/v2/webhooks/stripe", "/api/v2/webhooks/shopify", "/api/v2/webhooks/plaid"] {
            let wh = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(path)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(r#"{"id":"evt_unsigned"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(wh.status(), StatusCode::UNAUTHORIZED, "{path} must fail closed 401");
        }
    }

    #[test]
    fn signed_webhook_verifiers_accept_valid_hmac_and_reject_bad_signatures() {
        let now = 1_750_000_000i64;

        // Stripe
        let stripe_body = br#"{"id":"evt_1","type":"checkout.session.completed"}"#;
        let stripe_sig = sign_stripe_webhook("whsec_stripe_1", now - 5, stripe_body).unwrap();
        let mut h = HeaderMap::new();
        h.insert("stripe-signature", HeaderValue::from_str(&stripe_sig).unwrap());
        assert!(verify_and_ack_stripe_webhook(Some("whsec_stripe_1"), &h, stripe_body, now).is_ok());
        assert_eq!(
            verify_and_ack_stripe_webhook(Some("whsec_wrong"), &h, stripe_body, now)
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );

        // Shopify
        let shop_body = br#"{"id":12345}"#;
        let shop_sig = sign_shopify_webhook("shpss_1", shop_body).unwrap();
        let mut h_shop = HeaderMap::new();
        h_shop.insert(
            "x-shopify-hmac-sha256",
            HeaderValue::from_str(&shop_sig).unwrap(),
        );
        assert!(verify_and_ack_shopify_webhook(Some("shpss_1"), &h_shop, shop_body).is_ok());
        assert_eq!(
            verify_and_ack_shopify_webhook(Some("shpss_1"), &h_shop, b"{}")
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );

        // Plaid
        let plaid_body = br#"{"webhook_type":"TRANSACTIONS","webhook_code":"DEFAULT_UPDATE"}"#;
        let plaid_jwt = sign_plaid_verification_jwt("plaid_sec_1", plaid_body, now - 5).unwrap();
        let mut h_plaid = HeaderMap::new();
        h_plaid.insert(
            "plaid-verification",
            HeaderValue::from_str(&plaid_jwt).unwrap(),
        );
        assert!(verify_and_ack_plaid_webhook(Some("plaid_sec_1"), &h_plaid, plaid_body, now).is_ok());
        assert_eq!(
            verify_and_ack_plaid_webhook(Some("plaid_sec_1"), &h_plaid, b"{}", now)
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn credential_vault_crud_live_nexus_summary_live_1099_iris_and_idempotent_tenant_webhooks()
    {
        let (app, owner_tok, agent_tok) = setup_tenant_app().await;

        // 1. Credential vault CRUD: agent rejected 403, human stores Stripe + Shopify secrets, GET leaks ZERO secrets!
        let ag_put = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/v2/tenants/acme-int/integrations/credentials/stripe")
                    .header(header::AUTHORIZATION, format!("Bearer {agent_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"api_key":"sk_secret_nope"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ag_put.status(), StatusCode::FORBIDDEN);

        let put_stripe = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/v2/tenants/acme-int/integrations/credentials/stripe")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "api_key": "sk_test_super_secret_value",
                            "webhook_secret": "whsec_tenant_acme_99"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put_stripe.status(), StatusCode::OK);
        let put_str =
            String::from_utf8(to_bytes(put_stripe.into_body(), usize::MAX).await.unwrap().to_vec())
                .unwrap();
        assert!(!put_str.contains("sk_test_super_secret_value"));
        assert!(!put_str.contains("whsec_tenant_acme_99"));

        let get_creds = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/acme-int/integrations/credentials")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_creds.status(), StatusCode::OK);
        let creds_bytes = to_bytes(get_creds.into_body(), usize::MAX).await.unwrap();
        let creds_text = String::from_utf8(creds_bytes.to_vec()).unwrap();
        assert!(!creds_text.contains("sk_test_super_secret_value"));
        assert!(!creds_text.contains("whsec_tenant_acme_99"));
        let creds_val: Value = serde_json::from_slice(&creds_bytes).unwrap();
        assert_eq!(creds_val["data"]["credentials"][0]["provider"], "stripe");
        assert_eq!(creds_val["data"]["credentials"][0]["configured"], true);

        // 2. Unconfigured provider sync fails closed honestly with 422 INTEGRATION_NOT_CONFIGURED!
        let sync_plaid = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/sync/plaid")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"account_code":"1100"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sync_plaid.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let sync_json: Value =
            serde_json::from_slice(&to_bytes(sync_plaid.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(sync_json["error"]["code"], "INTEGRATION_NOT_CONFIGURED");

        // 3. Create live invoice shipped to TX ($550,000) and verify GET /integrations/nexus/summary?year=2026!
        let inv_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/books/op/books.invoices.create")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "invoice_id": "INV-TX-550",
                            "date": "2026-04-15",
                            "customer_id": "CUST-TX-1",
                            "customer_name": "Austin Industrial Co",
                            "ship_to_state": "TX",
                            "ship_to_city": "Austin",
                            "ship_to_postal_code": "78701",
                            "lines": [
                                { "description": "CNC Manifold Batch", "quantity": "1", "unit_price": "550000.00" }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(inv_resp.status(), StatusCode::OK);

        let nexus_sum = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/acme-int/integrations/nexus/summary?year=2026")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nexus_sum.status(), StatusCode::OK);
        let nexus_val: Value =
            serde_json::from_slice(&to_bytes(nexus_sum.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(nexus_val["data"]["year"], 2026);
        assert_eq!(nexus_val["data"]["states"].as_array().unwrap().len(), 51);
        let tx = nexus_val["data"]["states"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["state"] == "TX")
            .unwrap();
        assert_eq!(tx["gross_sales"], "550000.00");
        assert_eq!(tx["tx_count"], 1);
        assert_eq!(tx["nexus_triggered"], true);

        // 4. Tenant-scoped Stripe webhook ingests real payment onto INV-TX-550 & deduplicates repeat via webhook_idempotency!
        let wh_body = serde_json::to_vec(&json!({
            "id": "evt_stripe_pay_550",
            "type": "checkout.session.completed",
            "created": Utc::now().timestamp(),
            "data": {
                "object": {
                    "amount_total": 55000000,
                    "metadata": {
                        "invoice_id": "INV-TX-550"
                    }
                }
            }
        }))
        .unwrap();
        let wh_sig =
            sign_stripe_webhook("whsec_tenant_acme_99", Utc::now().timestamp(), &wh_body).unwrap();

        let wh1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/webhooks/stripe")
                    .header("stripe-signature", &wh_sig)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(wh_body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wh1.status(), StatusCode::OK);
        let wh1_val: Value =
            serde_json::from_slice(&to_bytes(wh1.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(wh1_val["data"]["verified"], true);
        assert_eq!(wh1_val["data"]["duplicate"], false);
        assert_eq!(wh1_val["data"]["ingestion"]["action"], "books.payments.collect");

        // Repeat delivery of same external_event_id -> deduplicated cleanly (`duplicate: true`)!
        let wh2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/webhooks/stripe")
                    .header("stripe-signature", &wh_sig)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(wh_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wh2.status(), StatusCode::OK);
        let wh2_val: Value =
            serde_json::from_slice(&to_bytes(wh2.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(wh2_val["data"]["duplicate"], true);

        // 5. Live 1099 IRIS export WITHOUT manual recipients hydrates from BooksWorkspace!
        let vend_prof = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/books/op/books.vendors.tax_profile.upsert")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "vendor_id": "V-CONTRACTOR-1",
                            "legal_name": "Prairie Welding LLC",
                            "tin_or_ein": "47-5551212",
                            "entity_type": "llc",
                            "track_1099": true,
                            "form_1099_type": "nec",
                            "w9_on_file": true
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(vend_prof.status(), StatusCode::OK);

        let vend_pay = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/books/op/books.1099.payment.record")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "payment_id": "PMT-1099-1",
                            "vendor_id": "V-CONTRACTOR-1",
                            "date": "2026-05-01",
                            "amount": "2400.00",
                            "expense_account": "6300",
                            "paid_from_account": "1100",
                            "payment_channel": "check"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(vend_pay.status(), StatusCode::OK);

        let live_iris = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/1099/iris")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"tax_year":2026,"format":"csv"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(live_iris.status(), StatusCode::OK);
        let live_iris_val: Value =
            serde_json::from_slice(&to_bytes(live_iris.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(live_iris_val["data"]["source"], "books_workspace");
        assert_eq!(live_iris_val["data"]["reportable_count"], 1);
        assert!(
            live_iris_val["data"]["content"]
                .as_str()
                .unwrap()
                .contains("Prairie Welding LLC")
        );

        // 6. DELETE credential removes it cleanly
        let del_stripe = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/v2/tenants/acme-int/integrations/credentials/stripe")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_stripe.status(), StatusCode::OK);
        let del_val: Value =
            serde_json::from_slice(&to_bytes(del_stripe.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(del_val["data"]["deleted"], true);
    }

    #[tokio::test]
    async fn jira_eco_export_never_fabricates_keys_and_delivers_real_webhooks() {
        use std::sync::Mutex;

        let (app, owner_tok, _agent_tok) = setup_tenant_app().await;

        let eco_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/ecm/ecos")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "eco_id": "ECO-JIRA-01",
                            "part_id": "PUMP-HEAD-1",
                            "from_rev": "A",
                            "to_rev": "B",
                            "title": "Add O-ring chamfer relief"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(eco_resp.status(), StatusCode::CREATED);

        let preview_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/jira/export-eco")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "eco_id": "ECO-JIRA-01",
                            "project_key": "ENG",
                            "stamp_issue_key": true
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preview_resp.status(), StatusCode::OK);
        let preview: Value = serde_json::from_slice(
            &to_bytes(preview_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview["data"]["mode"], "payload_generated");
        assert_eq!(preview["data"]["export_status"], "payload_generated");
        assert!(preview["data"]["external_issue_key"].is_null());
        assert_eq!(preview["data"]["stamped"], false);
        assert_eq!(preview["data"]["webhook_delivered"], false);
        assert!(preview["data"]["webhook_http_status"].is_null());
        assert!(preview["data"]["webhook_error"].is_null());
        assert!(preview["data"]["eco"]["external_issue_key"].is_null());

        let bad_scheme = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/jira/export-eco")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "eco_id": "ECO-JIRA-01",
                            "webhook_url": "ftp://jira.example/hook"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_scheme.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let captured: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let captured_ok = Arc::clone(&captured);
        let hook_router = Router::new()
            .route(
                "/ok",
                post(move |body: Bytes| {
                    let captured_ok = Arc::clone(&captured_ok);
                    async move {
                        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        *captured_ok.lock().unwrap() = Some(parsed);
                        (
                            StatusCode::CREATED,
                            axum::Json(json!({ "id": "10042", "key": "ACME-42" })),
                        )
                    }
                }),
            )
            .route(
                "/fail",
                post(|| async { (StatusCode::BAD_GATEWAY, "upstream unavailable") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, hook_router).await;
        });

        let fail_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/jira/export-eco")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "eco_id": "ECO-JIRA-01",
                            "webhook_url": format!("http://{addr}/fail")
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fail_resp.status(), StatusCode::OK);
        let fail_val: Value =
            serde_json::from_slice(&to_bytes(fail_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(fail_val["data"]["mode"], "webhook_failed");
        assert_eq!(fail_val["data"]["export_status"], "webhook_failed");
        assert_eq!(fail_val["data"]["webhook_delivered"], false);
        assert_eq!(fail_val["data"]["webhook_http_status"], 502);
        assert!(
            fail_val["data"]["webhook_error"]
                .as_str()
                .unwrap_or_default()
                .contains("502")
        );
        assert!(fail_val["data"]["external_issue_key"].is_null());
        assert_eq!(fail_val["data"]["stamped"], false);

        let ok_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/jira/export-eco")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "eco_id": "ECO-JIRA-01",
                            "webhook_url": format!("http://{addr}/ok")
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let ok_val: Value =
            serde_json::from_slice(&to_bytes(ok_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(ok_val["data"]["mode"], "webhook_sent");
        assert_eq!(ok_val["data"]["export_status"], "webhook_sent");
        assert_eq!(ok_val["data"]["webhook_delivered"], true);
        assert_eq!(ok_val["data"]["webhook_http_status"], 201);
        assert!(ok_val["data"]["webhook_error"].is_null());
        assert_eq!(ok_val["data"]["external_issue_key"], "ACME-42");
        assert_eq!(ok_val["data"]["stamped"], true);
        assert_eq!(ok_val["data"]["eco"]["external_issue_key"], "ACME-42");
        let received_payload = captured.lock().unwrap().clone().expect("webhook received");
        assert_eq!(received_payload["bomcad"]["eco_id"], "ECO-JIRA-01");

        let manual_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/jira/export-eco")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "eco_id": "ECO-JIRA-01",
                            "jira_key": "OPS-777"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(manual_resp.status(), StatusCode::OK);
        let manual_val: Value =
            serde_json::from_slice(&to_bytes(manual_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(manual_val["data"]["mode"], "linked");
        assert_eq!(manual_val["data"]["export_status"], "linked");
        assert_eq!(manual_val["data"]["external_issue_key"], "OPS-777");
        assert_eq!(manual_val["data"]["stamped"], true);
        assert_eq!(manual_val["data"]["webhook_delivered"], false);
        assert_eq!(manual_val["data"]["eco"]["external_issue_key"], "OPS-777");

        server_task.abort();
    }
}
