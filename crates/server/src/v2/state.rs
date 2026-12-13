//! Shared state for `/api/v2/*` platform control plane routes.
//!
//! Guarantees persistent SQLite WAL storage for both authentication (`auth.sqlite`) and
//! per-tenant vaults (`v2/tenants/<slug>/workspace.sqlite`), strict CORS allowlisting, and
//! per-tenant SSE broadcast fan-out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use bomcad_auth::{AuthMode, AuthService, AuthStore, CorsPolicy, sha256_hex};
use bomcad_erp_core::ErpResult;
use bomcad_master::MasterStore;
use bomcad_platform_db::{TenantDb, TenantRegistry};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::v2::middleware::{ApiV2Err, confine_host_path, map_erp_err_v2};

/// Default local loopback port used for strict CORS origin defaults.
pub const DEFAULT_V2_PORT: u16 = 3480;

const DEFAULT_OWNER_USER_ID: &str = "local-owner";
const DEFAULT_OWNER_DISPLAY_NAME: &str = "Local Owner";
const TENANT_SSE_CHANNEL_CAPACITY: usize = 256;

/// Environment variable providing optional comma-separated additional exact CORS origins.
pub const ENV_CORS_ORIGINS: &str = "BOMCAD_CORS_ORIGINS";

/// Environment variable providing an externally minted desktop/launcher loopback secret
/// (minimum 32 non-whitespace characters, hashed with SHA-256 in memory and never logged).
pub const ENV_LOOPBACK_TOKEN: &str = "BOMCAD_LOOPBACK_TOKEN";

/// Minimum required length for an externally supplied `BOMCAD_LOOPBACK_TOKEN`.
pub const MIN_LOOPBACK_TOKEN_LEN: usize = 32;

/// Shared application state powering `/api/v2/*` routes.
pub struct V2State {
    pub auth: Arc<AuthService>,
    pub tenants: Arc<TenantRegistry>,
    pub cors: CorsPolicy,
    pub sse_channels: RwLock<BTreeMap<String, broadcast::Sender<Value>>>,
    /// One-time loopback token minted when initialized in default `LocalSingleOwner` mode.
    pub loopback_token: Option<String>,
    /// Whether `Set-Cookie` headers emit the `Secure` attribute (false on HTTP loopback by default).
    pub secure_cookies: bool,
    /// Optional canonical workspace root allowed for confined host-path lookups alongside
    /// each tenant's own isolated vault directory.
    pub workspace_root: Option<PathBuf>,
    master_initialized: RwLock<BTreeSet<String>>,
    _temp_dir: Option<tempfile::TempDir>,
}

impl V2State {
    /// Initializes persistent v2 auth (`<root>/auth.sqlite`) and per-tenant vault storage
    /// (`<root>/v2/tenants/<slug>/workspace.sqlite`).
    ///
    /// When `auth_mode` is `None`, launches in fail-closed [`AuthMode::LocalSingleOwner`] mode
    /// with a fresh per-launch 256-bit loopback token stored in [`Self::loopback_token`].
    /// Reads optional extra exact origins from `BOMCAD_CORS_ORIGINS` (strictly rejecting `*`).
    pub fn open(root: &Path, auth_mode: Option<AuthMode>, port: u16) -> Result<Self> {
        let extra_origins = std::env::var(ENV_CORS_ORIGINS).ok();
        let cors = CorsPolicy::from_env_csv(port, extra_origins.as_deref())
            .with_context(|| format!("invalid {ENV_CORS_ORIGINS} CORS configuration"))?;
        Self::open_with_cors(root, auth_mode, cors)
    }

    /// Same as [`Self::open`] with an explicit pre-validated [`CorsPolicy`].
    pub fn open_with_cors(
        root: &Path,
        auth_mode: Option<AuthMode>,
        cors: CorsPolicy,
    ) -> Result<Self> {
        cors.validate()
            .context("invalid CORS policy for v2 router")?;

        let auth_store = AuthStore::open_in_dir(root)
            .with_context(|| format!("opening v2 auth store under {}", root.display()))?;

        let (auth_service, loopback_token) = match auth_mode {
            None => {
                let env_token = std::env::var(ENV_LOOPBACK_TOKEN)
                    .ok()
                    .map(|raw| raw.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(raw_token) = env_token {
                    if raw_token.len() < MIN_LOOPBACK_TOKEN_LEN
                        || raw_token
                            .bytes()
                            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
                    {
                        anyhow::bail!(
                            "{ENV_LOOPBACK_TOKEN} must be at least {MIN_LOOPBACK_TOKEN_LEN} non-whitespace characters"
                        );
                    }
                    let loopback_token_hash = sha256_hex(&raw_token);
                    let mode = AuthMode::LocalSingleOwner {
                        loopback_token_hash,
                        owner_user_id: DEFAULT_OWNER_USER_ID.to_string(),
                        owner_display_name: DEFAULT_OWNER_DISPLAY_NAME.to_string(),
                    };
                    let svc = AuthService::new(auth_store, mode).context(
                        "initializing LocalSingleOwner auth service from BOMCAD_LOOPBACK_TOKEN",
                    )?;
                    (svc, Some(raw_token))
                } else {
                    let (svc, raw_token) = AuthService::local_single_owner(
                        auth_store,
                        DEFAULT_OWNER_USER_ID,
                        DEFAULT_OWNER_DISPLAY_NAME,
                    )
                    .context("initializing LocalSingleOwner auth service")?;
                    (svc, Some(raw_token))
                }
            }
            Some(mode) => {
                let svc = AuthService::new(auth_store, mode)
                    .context("initializing v2 auth service")?;
                (svc, None)
            }
        };

        let tenants_root = root.join("v2");
        let tenants = TenantRegistry::open(&tenants_root)
            .with_context(|| format!("opening v2 tenant registry under {}", tenants_root.display()))?;

        Ok(Self {
            auth: Arc::new(auth_service),
            tenants: Arc::new(tenants),
            cors,
            sse_channels: RwLock::new(BTreeMap::new()),
            loopback_token,
            secure_cookies: false,
            workspace_root: None,
            master_initialized: RwLock::new(BTreeSet::new()),
            _temp_dir: None,
        })
    }

    /// Initializes persistent file-backed SQLite WAL auth + tenant storage inside a private
    /// temporary directory so `ServerState::open` never fails on bare/read-only project folders.
    pub fn open_in_temp(port: u16) -> Result<Self> {
        Self::open_in_temp_with_mode(None, port)
    }

    /// Same as [`Self::open_in_temp`] with an explicit [`AuthMode`].
    pub fn open_in_temp_with_mode(auth_mode: Option<AuthMode>, port: u16) -> Result<Self> {
        let td = tempfile::tempdir().context("creating temporary v2 state directory")?;
        let mut state = Self::open(td.path(), auth_mode, port)?;
        state._temp_dir = Some(td);
        Ok(state)
    }

    /// Same as [`Self::open_in_temp_with_mode`] with an explicit [`CorsPolicy`].
    pub fn open_in_temp_with_cors(auth_mode: Option<AuthMode>, cors: CorsPolicy) -> Result<Self> {
        let td = tempfile::tempdir().context("creating temporary v2 state directory")?;
        let mut state = Self::open_with_cors(td.path(), auth_mode, cors)?;
        state._temp_dir = Some(td);
        Ok(state)
    }

    /// Enables or disables the `Secure` attribute on `Set-Cookie` responses.
    pub fn with_secure_cookies(mut self, secure: bool) -> Self {
        self.secure_cookies = secure;
        self
    }

    /// Attaches the canonical workspace root directory allowed for confined host-path lookups.
    pub fn with_workspace_root(mut self, workspace_root: impl Into<PathBuf>) -> Self {
        let raw = workspace_root.into();
        let canon = std::fs::canonicalize(&raw).unwrap_or(raw);
        self.workspace_root = Some(canon);
        self
    }

    /// Returns the allowed host-path roots for `tenant_slug` (the tenant's own isolated vault
    /// directory plus the optional workspace root).
    pub fn allowed_host_roots(&self, tenant_slug: &str) -> Result<Vec<PathBuf>, ApiV2Err> {
        let mut roots = Vec::with_capacity(2);
        let tenant_dir = self.tenants.tenant_dir(tenant_slug).map_err(map_erp_err_v2)?;
        roots.push(tenant_dir);
        if let Some(ref ws) = self.workspace_root {
            roots.push(ws.clone());
        }
        Ok(roots)
    }

    /// Confines a caller-supplied host path strictly inside `tenant_slug`'s directory or the
    /// workspace root while forbidding access to internal SQLite databases or sibling tenants.
    pub fn confine_tenant_host_path(
        &self,
        tenant_slug: &str,
        raw: &str,
    ) -> Result<PathBuf, ApiV2Err> {
        let roots = self.allowed_host_roots(tenant_slug)?;
        let resolved = confine_host_path(&roots, raw)?;

        let canon_tenant_dir = self
            .tenants
            .tenant_dir(tenant_slug)
            .ok()
            .and_then(|p| std::fs::canonicalize(p).ok());
        if let Ok(canon_tenants_dir) = std::fs::canonicalize(self.tenants.tenants_dir())
            && resolved.starts_with(&canon_tenants_dir)
        {
            let within_own_tenant = canon_tenant_dir
                .as_ref()
                .is_some_and(|td| resolved.starts_with(td));
            if !within_own_tenant {
                return Err(ApiV2Err::forbidden(
                    "host path cannot access another tenant's isolated vault",
                ));
            }
        }

        if let Some(fname) = resolved.file_name().and_then(|n| n.to_str()) {
            let lower = fname.to_ascii_lowercase();
            if lower == "auth.sqlite"
                || lower.starts_with("auth.sqlite-")
                || lower == "server.sqlite"
                || lower.starts_with("server.sqlite-")
                || lower == "workspace.sqlite"
                || lower.starts_with("workspace.sqlite-")
            {
                return Err(ApiV2Err::forbidden(
                    "direct host-path access to internal SQLite databases is forbidden",
                ));
            }
        }

        Ok(resolved)
    }

    /// Returns the one-time loopback token when launched in default `LocalSingleOwner` mode.
    pub fn loopback_token(&self) -> Option<&str> {
        self.loopback_token.as_deref()
    }

    /// Stable wire label for the active authentication mode.
    pub fn auth_mode_label(&self) -> &'static str {
        match self.auth.mode() {
            AuthMode::LocalSingleOwner { .. } => "local_single_owner",
            AuthMode::MultiUser => "multi_user",
        }
    }

    /// Records that `tenant_slug` has already had `MasterStore::init_schema` applied.
    pub fn mark_master_initialized(&self, tenant_slug: &str) {
        if let Ok(mut guard) = self.master_initialized.write() {
            guard.insert(tenant_slug.to_string());
        }
    }

    /// Opens an existing tenant database without mutating its schema.
    pub fn open_tenant(&self, tenant_slug: &str) -> ErpResult<Arc<TenantDb>> {
        self.tenants.open_tenant(tenant_slug)
    }

    /// Opens an existing tenant database and idempotently ensures `master_*` tables exist once.
    pub fn open_tenant_for_master(&self, tenant_slug: &str) -> ErpResult<Arc<TenantDb>> {
        let db = self.tenants.open_tenant(tenant_slug)?;
        let already_init = self
            .master_initialized
            .read()
            .map(|set| set.contains(tenant_slug))
            .unwrap_or(false);
        if !already_init {
            db.with_writer_tx(|tx| MasterStore::init_schema(tx))?;
            self.mark_master_initialized(tenant_slug);
        }
        Ok(db)
    }

    /// Subscribes to live SSE events scoped exclusively to `tenant_slug`.
    pub fn subscribe_tenant_sse(&self, tenant_slug: &str) -> broadcast::Receiver<Value> {
        if let Ok(channels) = self.sse_channels.read()
            && let Some(tx) = channels.get(tenant_slug)
        {
            return tx.subscribe();
        }
        let mut channels = self
            .sse_channels
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let tx = channels
            .entry(tenant_slug.to_string())
            .or_insert_with(|| broadcast::channel(TENANT_SSE_CHANNEL_CAPACITY).0);
        tx.subscribe()
    }

    /// Publishes an event payload to all active SSE subscribers of `tenant_slug`.
    pub fn publish_tenant_event(&self, tenant_slug: &str, event: Value) {
        if let Ok(channels) = self.sse_channels.read()
            && let Some(tx) = channels.get(tenant_slug)
        {
            let _ = tx.send(event);
        }
    }
}
