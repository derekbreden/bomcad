//! Shared state for `/api/v2/*` platform control plane routes.
//!
//! Guarantees persistent SQLite WAL storage for both authentication (`auth.sqlite`) and
//! per-tenant vaults (`v2/tenants/<slug>/workspace.sqlite`), strict CORS allowlisting, and
//! per-tenant SSE broadcast fan-out.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use bomcad_auth::{AuthMode, AuthService, AuthStore, CorsPolicy, sha256_hex};
use bomcad_erp_core::ErpResult;
use bomcad_integrations::vault::{
    ENV_VAULT_MASTER_KEY, MasterKey, TenantCredentialVault, VaultError,
};
use bomcad_master::MasterStore;
use bomcad_platform_db::{TenantDb, TenantRegistry};
use chrono::Utc;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::v2::middleware::{ApiV2Err, confine_host_path, map_erp_err_v2};

/// Default local loopback port used for strict CORS origin defaults.
pub const DEFAULT_V2_PORT: u16 = 3480;

const DEFAULT_OWNER_USER_ID: &str = "local-owner";
const DEFAULT_OWNER_DISPLAY_NAME: &str = "Local Owner";
const TENANT_SSE_CHANNEL_CAPACITY: usize = 256;
const VAULT_MASTER_KEY_FILENAME: &str = ".vault_master.key";
const DB_WATCHER_POLL_INTERVAL_MS: u64 = 500;

/// Environment variable providing optional comma-separated additional exact CORS origins.
pub const ENV_CORS_ORIGINS: &str = "BOMCAD_CORS_ORIGINS";

/// Environment variable providing an externally minted desktop/launcher loopback secret
/// (minimum 32 non-whitespace characters, hashed with SHA-256 in memory and never logged).
pub const ENV_LOOPBACK_TOKEN: &str = "BOMCAD_LOOPBACK_TOKEN";

/// Minimum required length for an externally supplied `BOMCAD_LOOPBACK_TOKEN`.
pub const MIN_LOOPBACK_TOKEN_LEN: usize = 32;

/// Read-only SQLite `PRAGMA data_version` watcher detecting out-of-process writes
/// (e.g., external MCP server tools committing directly into `<tenant>/workspace.sqlite`).
struct TenantDbWatcher {
    conn: Connection,
    last_data_version: i64,
    last_seq: u64,
    task_running: bool,
}

impl TenantDbWatcher {
    fn open(db_path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening read-only SQLite watcher for {}", db_path.display()))?;
        let _ = conn.busy_timeout(Duration::from_millis(250));
        let _ = conn.execute_batch("PRAGMA query_only = ON;");
        let last_data_version = Self::query_data_version(&conn).unwrap_or(0);
        let last_seq = Self::query_max_seq(&conn).unwrap_or(0);
        Ok(Self {
            conn,
            last_data_version,
            last_seq,
            task_running: false,
        })
    }

    fn query_data_version(conn: &Connection) -> rusqlite::Result<i64> {
        conn.query_row("PRAGMA data_version", [], |r| r.get(0))
    }

    fn query_max_seq(conn: &Connection) -> rusqlite::Result<u64> {
        let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| {
            r.get(0)
        })?;
        Ok(u64::try_from(seq).unwrap_or(0))
    }

    fn query_event_types_since(conn: &Connection, since_seq: u64) -> Vec<String> {
        let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT event_type FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT 16",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([i64::try_from(since_seq).unwrap_or(i64::MAX)], |r| {
            r.get::<_, String>(0)
        }) else {
            return Vec::new();
        };
        rows.filter_map(std::result::Result::ok).collect()
    }

    /// Refreshes the watcher baseline after an in-process write already broadcast via SSE.
    fn ack_in_process_write(&mut self) {
        if let Ok(dv) = Self::query_data_version(&self.conn) {
            self.last_data_version = dv;
        }
        if let Ok(seq) = Self::query_max_seq(&self.conn) {
            self.last_seq = seq;
        }
    }

    /// Checks whether another database connection (such as an external MCP process) committed
    /// changes to `workspace.sqlite` since the last poll.
    fn poll_change(&mut self) -> Option<(i64, u64, Vec<String>)> {
        let dv = Self::query_data_version(&self.conn).ok()?;
        let new_seq = Self::query_max_seq(&self.conn).unwrap_or(self.last_seq);
        if dv == self.last_data_version && new_seq == self.last_seq {
            return None;
        }
        let prev_seq = self.last_seq;
        let event_types = if new_seq > prev_seq {
            Self::query_event_types_since(&self.conn, prev_seq)
        } else {
            Vec::new()
        };
        self.last_data_version = dv;
        self.last_seq = new_seq;
        Some((dv, new_seq, event_types))
    }
}

fn load_or_create_vault_master_key(root: &Path) -> Result<MasterKey> {
    if std::env::var_os(ENV_VAULT_MASTER_KEY).is_some() {
        return MasterKey::from_env()
            .with_context(|| format!("invalid {ENV_VAULT_MASTER_KEY} credential vault master key"));
    }

    let key_path = root.join(VAULT_MASTER_KEY_FILENAME);
    if key_path.exists() {
        return MasterKey::from_key_file(&key_path).with_context(|| {
            format!(
                "loading persisted credential vault master key from {}",
                key_path.display()
            )
        });
    }

    fs::create_dir_all(root)
        .with_context(|| format!("creating v2 state root {}", root.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
    }

    let mut raw = [0u8; 32];
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    raw[..16].copy_from_slice(u1.as_bytes());
    raw[16..].copy_from_slice(u2.as_bytes());
    let master_key = MasterKey::from_bytes(raw)
        .context("generating 256-bit credential vault master key")?;

    let mut hex_encoded = String::with_capacity(64);
    for b in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut hex_encoded, "{b:02x}");
    }

    let tmp_path = root.join(format!(
        ".{VAULT_MASTER_KEY_FILENAME}.{}.tmp",
        Uuid::now_v7()
    ));
    let write_res: Result<()> = (|| {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(hex_encoded.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).context("persisting local credential vault master key");
    }

    // Handle concurrent first-open gracefully: if another handle created the key file first, load it.
    if key_path.exists() {
        let _ = fs::remove_file(&tmp_path);
        return MasterKey::from_key_file(&key_path).context("loading existing vault master key");
    }
    fs::rename(&tmp_path, &key_path).context("committing local credential vault master key")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
    }
    Ok(master_key)
}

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
    vault_master_key: MasterKey,
    master_initialized: RwLock<BTreeSet<String>>,
    db_watchers: RwLock<BTreeMap<String, Arc<Mutex<TenantDbWatcher>>>>,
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
        let vault_master_key = load_or_create_vault_master_key(root)?;

        Ok(Self {
            auth: Arc::new(auth_service),
            tenants: Arc::new(tenants),
            cors,
            sse_channels: RwLock::new(BTreeMap::new()),
            loopback_token,
            secure_cookies: false,
            workspace_root: None,
            vault_master_key,
            master_initialized: RwLock::new(BTreeSet::new()),
            db_watchers: RwLock::new(BTreeMap::new()),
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
                || lower == "vault_credentials.json"
                || lower == VAULT_MASTER_KEY_FILENAME
            {
                return Err(ApiV2Err::forbidden(
                    "direct host-path access to internal SQLite databases or secret vaults is forbidden",
                ));
            }
        }

        Ok(resolved)
    }

    /// Opens the per-tenant AES-256-GCM + HKDF-SHA256 encrypted credential vault stored at
    /// `<tenant_dir>/vault_credentials.json`.
    pub fn open_tenant_credential_vault(
        &self,
        tenant_slug: &str,
    ) -> Result<TenantCredentialVault, ApiV2Err> {
        let tenant_dir = self.tenants.tenant_dir(tenant_slug).map_err(map_erp_err_v2)?;
        TenantCredentialVault::open(&tenant_dir, tenant_slug, self.vault_master_key.clone())
            .map_err(|e| match e {
                VaultError::Validation(msg) => ApiV2Err::validation(msg),
                other => ApiV2Err::internal(format!("credential vault error: {other}")),
            })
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
        // Account for in-process writes in the SQLite `PRAGMA data_version` watcher so we only
        // broadcast `tenant.updated` for out-of-process (e.g. MCP) or unannounced DB writes.
        if let Ok(watchers) = self.db_watchers.read()
            && let Some(watcher) = watchers.get(tenant_slug)
            && let Ok(mut guard) = watcher.lock()
        {
            guard.ack_in_process_write();
        }
    }

    /// Returns the number of active SSE receivers currently subscribed to `tenant_slug`.
    pub fn active_sse_receiver_count(&self, tenant_slug: &str) -> usize {
        self.sse_channels
            .read()
            .ok()
            .and_then(|channels| channels.get(tenant_slug).map(broadcast::Sender::receiver_count))
            .unwrap_or(0)
    }

    fn get_or_init_watcher(&self, tenant_slug: &str) -> Option<Arc<Mutex<TenantDbWatcher>>> {
        if let Ok(watchers) = self.db_watchers.read()
            && let Some(w) = watchers.get(tenant_slug)
        {
            return Some(Arc::clone(w));
        }

        let db = self.tenants.open_tenant(tenant_slug).ok()?;
        let db_path = db.path()?.to_path_buf();
        let watcher = TenantDbWatcher::open(&db_path).ok()?;
        let arc = Arc::new(Mutex::new(watcher));
        let mut watchers = self
            .db_watchers
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let entry = watchers
            .entry(tenant_slug.to_string())
            .or_insert_with(|| Arc::clone(&arc));
        Some(Arc::clone(entry))
    }

    /// Polls `PRAGMA data_version` on `tenant_slug`'s `workspace.sqlite` and publishes a
    /// `tenant.updated` SSE event (plus any newly appended domain event types) whenever an
    /// out-of-process writer (such as an MCP server) commits changes.
    pub fn poll_tenant_external_changes(&self, tenant_slug: &str) -> bool {
        let Some(watcher) = self.get_or_init_watcher(tenant_slug) else {
            return false;
        };
        let change = {
            let Ok(mut guard) = watcher.lock() else {
                return false;
            };
            guard.poll_change()
        };
        let Some((data_version, last_seq, event_types)) = change else {
            return false;
        };

        if let Ok(channels) = self.sse_channels.read()
            && let Some(tx) = channels.get(tenant_slug)
        {
            let _ = tx.send(json!({
                "kind": "tenant.updated",
                "tenant": tenant_slug,
                "seq": last_seq,
                "last_seq": last_seq,
                "data_version": data_version,
                "event_types": event_types,
                "source": "sqlite_data_version",
                "occurred_at": Utc::now(),
            }));
            for ev_type in &event_types {
                if !ev_type.trim().is_empty() && ev_type != "tenant.updated" {
                    let _ = tx.send(json!({
                        "kind": ev_type,
                        "tenant": tenant_slug,
                        "seq": last_seq,
                        "last_seq": last_seq,
                        "source": "sqlite_data_version",
                        "occurred_at": Utc::now(),
                    }));
                }
            }
        }
        true
    }

    /// Idempotently spawns a lightweight background SQLite `PRAGMA data_version` polling task for
    /// `tenant_slug` that automatically exits once all SSE clients disconnect.
    pub fn ensure_tenant_db_watcher(self: &Arc<Self>, tenant_slug: &str) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Some(watcher) = self.get_or_init_watcher(tenant_slug) else {
            return;
        };
        {
            let Ok(mut guard) = watcher.lock() else {
                return;
            };
            if guard.task_running {
                return;
            }
            guard.task_running = true;
        }

        let state = Arc::clone(self);
        let slug = tenant_slug.to_string();
        let watcher_for_cleanup = Arc::clone(&watcher);
        handle.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(DB_WATCHER_POLL_INTERVAL_MS));
            // Skip immediate tick so the baseline matches the connection moment.
            interval.tick().await;
            loop {
                interval.tick().await;
                if state.active_sse_receiver_count(&slug) == 0 {
                    break;
                }
                let _ = state.poll_tenant_external_changes(&slug);
            }
            if let Ok(mut guard) = watcher_for_cleanup.lock() {
                guard.task_running = false;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{EventEnvelope, EventStore};

    #[tokio::test]
    async fn sqlite_data_version_watcher_detects_out_of_process_writes_and_publishes_tenant_updated()
    {
        let state = Arc::new(V2State::open_in_temp(3480).expect("temp v2 state"));
        let db = state
            .tenants
            .create_tenant("mcp-watch", Some("smb_general"))
            .expect("create tenant");
        let db_path = db.path().expect("file-backed tenant db").to_path_buf();

        let mut rx = state.subscribe_tenant_sse("mcp-watch");
        // Initialize watcher baseline before external write.
        assert!(!state.poll_tenant_external_changes("mcp-watch"));

        // Simulate an out-of-process MCP server writing directly to workspace.sqlite.
        let external_db = TenantDb::open(&db_path).expect("external connection");
        let ev = EventEnvelope::new(
            "US01",
            None,
            "mcp-agent",
            "bomcad-mcp",
            "proposal",
            "PROP-EXT-1",
            "proposal.staged",
            json!({
                "proposal_id": "PROP-EXT-1",
                "area": "books",
                "kind": "journal",
                "status": "pending_approval",
                "proposed_by": "mcp-agent",
                "verification_passed": true
            }),
        );
        external_db.append(&[ev]).expect("external append");

        assert!(state.poll_tenant_external_changes("mcp-watch"));
        let msg1 = rx.try_recv().expect("expected tenant.updated SSE event");
        assert_eq!(msg1["kind"], "tenant.updated");
        assert_eq!(msg1["tenant"], "mcp-watch");
        assert_eq!(msg1["source"], "sqlite_data_version");

        let msg2 = rx.try_recv().expect("expected proposal.staged SSE event");
        assert_eq!(msg2["kind"], "proposal.staged");
    }
}
