//! Domain service for external integration status, encrypted credential vault CRUD,
//! live provider sync, NACHA/tax/1099 exports, signed webhooks, and Jira ECO export.

pub mod jira;
pub mod sync;
pub mod tax_iris;
pub mod webhooks;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use bomcad_books::BooksWorkspace;
use bomcad_erp_core::{Actor, CompanyCode, ErpError};
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::adapters::{AdapterError, AdapterStatusEntry, build_adapter_status_catalog};
use crate::vault::{CredentialSecret, TenantCredentialVault, VaultError};

pub use jira::{JiraExportEcoInput, export_eco_to_jira};
pub use sync::{
    CreatePaymentLinkInput, IntegrationSyncInput, create_payment_link, sync_provider,
};
pub use tax_iris::{
    Iris1099ExportInput, Iris1099ExportOutput, NachaBatchOutput, NexusEvaluateInput,
    compute_nexus_summary, evaluate_nexus, export_1099_iris, generate_nacha_batch,
};
pub use webhooks::{
    WebhookHeaders, WebhookOutcome, WebhookTenantLookup, process_global_webhook,
    process_tenant_webhook,
};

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

pub(crate) const DEFAULT_VAULT_ACCOUNT_LABEL: &str = "default";

/// Domain errors returned by integration service operations.
#[derive(Debug, Error)]
pub enum IntegrationError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{message}")]
    NotConfigured { provider: String, message: String },
    #[error("upstream provider '{provider}' returned HTTP {status}")]
    UpstreamStatus { provider: String, status: u16 },
    #[error("upstream provider '{provider}' returned invalid response: {message}")]
    UpstreamInvalidResponse { provider: String, message: String },
    #[error("upstream integration transport request failed")]
    UpstreamTransport,
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type IntegrationResult<T> = Result<T, IntegrationError>;

impl From<VaultError> for IntegrationError {
    fn from(err: VaultError) -> Self {
        match err {
            VaultError::Validation(msg) => Self::Validation(msg),
            other => Self::Internal(format!("credential vault error: {other}")),
        }
    }
}

impl From<AdapterError> for IntegrationError {
    fn from(err: AdapterError) -> Self {
        match err {
            AdapterError::NotConfigured { adapter, reason } => Self::NotConfigured {
                message: format!("integration '{adapter}' is not configured: {reason}"),
                provider: adapter,
            },
            AdapterError::InvalidInput(msg) | AdapterError::ChecksumValidation(msg) => {
                Self::Validation(msg)
            }
            AdapterError::SignatureVerification(msg) => Self::Unauthorized(msg),
            AdapterError::UpstreamStatus {
                provider, status, ..
            } => Self::UpstreamStatus { provider, status },
            AdapterError::InvalidResponse { provider, message } => {
                Self::UpstreamInvalidResponse { provider, message }
            }
            AdapterError::HttpTransport(_) => Self::UpstreamTransport,
            AdapterError::Serialization(msg) => Self::Internal(msg),
            AdapterError::Domain(e) => Self::Erp(e),
        }
    }
}

pub(crate) fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn env_var_present(name: &str) -> bool {
    non_empty_env(name).is_some()
}

/// Validates and normalizes an integration provider slug.
pub fn normalize_provider_slug(raw: &str) -> IntegrationResult<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(IntegrationError::Validation(format!(
            "invalid integration provider '{raw}'"
        )));
    }
    Ok(trimmed)
}

pub(crate) fn vault_secret_field(
    secret: Option<&CredentialSecret>,
    keys: &[&str],
) -> Option<String> {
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

pub(crate) fn ensure_master_schema(db: &TenantDb) -> IntegrationResult<()> {
    db.with_writer_tx(|tx| MasterStore::init_schema(tx))?;
    Ok(())
}

/// Resolves the active company code for a tenant request.
pub fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> IntegrationResult<CompanyCode> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(raw));
    }

    ensure_master_schema(db)?;

    if let Ok(companies) = db.with_reader(|conn| {
        let page = MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(50),
                ..Default::default()
            },
        )?;
        Ok(page
            .items
            .into_iter()
            .map(|item| item.data.company_code)
            .collect::<Vec<_>>())
    }) && let Some(co) = companies
        .into_iter()
        .find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Ok(known) = db.known_companies()
        && let Some(co) = known.into_iter().find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }

    Ok(CompanyCode::new("US01"))
}

/// Opens a `BooksWorkspace` directly over the tenant SQLite database.
pub fn open_tenant_books_workspace(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    company: &CompanyCode,
) -> IntegrationResult<BooksWorkspace> {
    ensure_master_schema(db)?;
    let attachments_dir = tenant_dir.join("attachments");
    let company_profile: Option<BusinessProfile> = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
            .map(|s| s.data.business_profile))
    })?;
    let tenant_profile = company_profile.or_else(|| {
        db.health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    });

    Ok(BooksWorkspace::open_on_tenant_db(
        Arc::clone(db),
        company.clone(),
        attachments_dir,
        tenant_profile,
    )?)
}

/// Redacted summary of a stored encrypted tenant credential.
#[derive(Debug, Clone, Serialize)]
pub struct CredentialSummary {
    pub provider: String,
    pub account_label: String,
    pub configured: bool,
    pub fingerprint_sha256_prefix: String,
    pub key_version: u32,
    pub updated_at: String,
}

/// Request payload for upserting an encrypted provider credential.
#[derive(Debug, Default, Deserialize)]
pub struct UpsertCredentialInput {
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

/// Returns adapter readiness merged with configured per-tenant vault providers.
pub fn status_catalog(
    tenant: &str,
    company: &CompanyCode,
    vault: Option<&TenantCredentialVault>,
) -> Value {
    let mut adapters: Vec<AdapterStatusEntry> = build_adapter_status_catalog(env_var_present);
    if let Some(v) = vault
        && let Ok(configured_creds) = v.list_configured()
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
    json!({
        "tenant": tenant,
        "company": company.as_str(),
        "adapter_count": adapters.len(),
        "configured_count": configured_count,
        "adapters": adapters,
    })
}

/// Lists redacted credential metadata stored in the tenant vault.
pub fn list_credentials(vault: &TenantCredentialVault) -> IntegrationResult<Vec<CredentialSummary>> {
    let configured = vault.list_configured()?;
    Ok(configured
        .into_iter()
        .map(|meta| CredentialSummary {
            provider: meta.provider,
            account_label: meta.account_label,
            configured: meta.configured,
            fingerprint_sha256_prefix: meta.fingerprint_sha256_prefix,
            key_version: meta.key_version,
            updated_at: meta.updated_at.to_rfc3339(),
        })
        .collect())
}

/// Encrypts and atomically persists provider credentials into the tenant vault.
pub fn upsert_credential(
    vault: &TenantCredentialVault,
    provider_raw: &str,
    req: UpsertCredentialInput,
) -> IntegrationResult<CredentialSummary> {
    let provider = normalize_provider_slug(provider_raw)?;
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
        return Err(IntegrationError::Validation(
            "credential update requires at least one non-empty secret field (e.g. api_key, api_secret, webhook_secret, or extra)".into(),
        ));
    }

    let label = req
        .account_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VAULT_ACCOUNT_LABEL);

    let secret = CredentialSecret::from_map(fields);
    let meta = vault.put_credential(&provider, label, &secret)?;

    Ok(CredentialSummary {
        provider: meta.provider,
        account_label: meta.account_label,
        configured: meta.configured,
        fingerprint_sha256_prefix: meta.fingerprint_sha256_prefix,
        key_version: meta.key_version,
        updated_at: meta.updated_at.to_rfc3339(),
    })
}

/// Deletes a stored credential entry from the tenant vault.
pub fn delete_credential(
    vault: &TenantCredentialVault,
    provider_raw: &str,
    account_label: Option<&str>,
) -> IntegrationResult<(String, bool)> {
    let provider = normalize_provider_slug(provider_raw)?;
    let label = account_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VAULT_ACCOUNT_LABEL);
    let deleted = vault.delete_credential(&provider, label)?;
    Ok((provider, deleted))
}
