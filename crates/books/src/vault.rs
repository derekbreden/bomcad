use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, NaiveDate, Utc};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use bomcad_erp_core::{
    Checkpoint, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter, EventId,
    EventStore, SqliteWalServerStore,
};
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore};
use bomcad_platform_db::TenantDb;

use crate::types::ProviderBoundaryStatus;

/// Concrete `Sized` event-store backend backing a [`BooksWorkspace`].
///
/// - `Standalone`: isolated per-customer `<vault>/server.sqlite` WAL store (Mac FFI & standalone tests).
/// - `Tenant`: single canonical per-tenant [`TenantDb`] (`workspace.sqlite`, zero shadow DB).
pub enum BooksEventBackend {
    Standalone(SqliteWalServerStore),
    Tenant(Arc<TenantDb>),
}

impl BooksEventBackend {
    /// Returns the underlying [`TenantDb`] when mounted directly on a v2 tenant database.
    pub fn as_tenant_db(&self) -> Option<&Arc<TenantDb>> {
        match self {
            Self::Standalone(_) => None,
            Self::Tenant(db) => Some(db),
        }
    }

    /// Returns `true` when backed directly by a single-DB v2 [`TenantDb`].
    pub fn is_tenant_backed(&self) -> bool {
        matches!(self, Self::Tenant(_))
    }
}

impl EventStore for BooksEventBackend {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        match self {
            Self::Standalone(s) => s.append(events),
            Self::Tenant(db) => db.append(events),
        }
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        match self {
            Self::Standalone(s) => {
                s.append_expected(aggregate_type, aggregate_id, expected_version, events)
            }
            Self::Tenant(db) => {
                db.append_expected(aggregate_type, aggregate_id, expected_version, events)
            }
        }
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        match self {
            Self::Standalone(s) => s.append_expected_all(expected, events),
            Self::Tenant(db) => db.append_expected_all(expected, events),
        }
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        match self {
            Self::Standalone(s) => s.query(filter),
            Self::Tenant(db) => db.query(filter),
        }
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        match self {
            Self::Standalone(s) => s.get(id),
            Self::Tenant(db) => db.get(id),
        }
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        match self {
            Self::Standalone(s) => s.latest_seq(),
            Self::Tenant(db) => db.latest_seq(),
        }
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        match self {
            Self::Standalone(s) => s.save_checkpoint(cp),
            Self::Tenant(db) => db.save_checkpoint(cp),
        }
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        match self {
            Self::Standalone(s) => s.latest_checkpoint(company),
            Self::Tenant(db) => db.latest_checkpoint(company),
        }
    }
}

/// Current portable vault archive format version.
pub const VAULT_FORMAT_VERSION: u32 = 1;

/// Metadata persisted in `<vault>/vault.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyVaultMeta {
    pub vault_version: u32,
    pub vault_id: String,
    pub company_code: CompanyCode,
    pub legal_name: String,
    pub currency: Currency,
    pub fiscal_year_start_month: u8,
    pub is_private: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_cad_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
    #[serde(default = "default_us_country")]
    pub country_iso2: String,
}

fn default_us_country() -> String {
    "US".to_string()
}

/// Request to create a new blank private SQLite company vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCompanyRequest {
    pub company_code: String,
    pub legal_name: String,
    #[serde(default = "default_usd")]
    pub currency: Currency,
    #[serde(default = "default_fiscal_start")]
    pub fiscal_year_start_month: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_cad_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
    #[serde(default = "default_us_country")]
    pub country_iso2: String,
}

fn default_usd() -> Currency {
    Currency::USD
}

fn default_fiscal_start() -> u8 {
    1
}

/// Live summary of an opened portable company vault (shown in Mac and Web UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSummary {
    pub vault_path: String,
    pub sqlite_path: String,
    pub attachments_dir: String,
    pub meta: CompanyVaultMeta,
    pub durable: bool,
    pub isolated_per_customer_sqlite: bool,
    pub event_count: usize,
    pub attachment_count: usize,
    pub latest_seq: u64,
    pub provider_boundaries: ProviderBoundaryStatus,
}

/// Stored private attachment descriptor inside `<vault>/attachments/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentMeta {
    pub attachment_id: String,
    pub sha256: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub relative_path: String,
    pub stored_at: DateTime<Utc>,
}

/// Manifest written inside portable `.tar.gz` vault backups for end-to-end integrity verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultBackupManifest {
    pub format_version: u32,
    pub exported_at: DateTime<Utc>,
    pub vault_id: String,
    pub company_code: CompanyCode,
    pub legal_name: String,
    pub event_count: usize,
    pub files_sha256: BTreeMap<String, String>,
}

/// Result of exporting a portable private vault backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportVaultReport {
    pub archive_path: String,
    pub archive_sha256: String,
    pub archive_bytes: u64,
    pub manifest: VaultBackupManifest,
}

/// Result of restoring and verifying a portable private vault backup into a fresh directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreVaultReport {
    pub restored_vault_path: String,
    pub manifest: VaultBackupManifest,
    pub verified_file_count: usize,
    pub verified_event_count: usize,
    pub trial_balance_balanced: bool,
    pub trial_balance_debits: String,
    pub trial_balance_credits: String,
}

/// Portable per-customer private SQLite workspace (`vault.json` + `server.sqlite` + `attachments/`)
/// OR single-DB v2 tenant workspace mounted directly onto [`TenantDb`].
pub struct BooksWorkspace {
    root: PathBuf,
    attachments_dir: PathBuf,
    legacy_attachments_dirs: Vec<PathBuf>,
    meta: CompanyVaultMeta,
    business_profile: Option<BusinessProfile>,
    store: BooksEventBackend,
}

impl BooksWorkspace {
    /// Mounts a [`BooksWorkspace`] directly onto a canonical per-tenant [`TenantDb`] with
    /// zero shadow `server.sqlite`, seeding/syncing the tenant's COA from [`MasterStore`].
    pub fn open_on_tenant_db(
        tenant_db: Arc<TenantDb>,
        company: CompanyCode,
        attachments_dir: PathBuf,
        profile: Option<BusinessProfile>,
    ) -> ErpResult<Self> {
        let company_str = company.as_str().trim();
        if company_str.is_empty() {
            return Err(ErpError::Validation(
                "company code must not be empty when opening tenant BooksWorkspace".into(),
            ));
        }

        tenant_db.with_writer_tx(|tx| MasterStore::init_schema(tx))?;

        let company_rec: Option<CompanyRecord> = tenant_db
            .with_reader(|conn| MasterStore::get::<CompanyRecord>(conn, company_str))?
            .map(|se| se.data);

        let resolved_profile = profile.or_else(|| company_rec.as_ref().map(|c| c.business_profile));

        // Seed the profile's curated COA into `master_accounts` when empty so Books & MasterStore
        // share one canonical non-colliding Chart of Accounts from request #1.
        if let Some(bp) = resolved_profile {
            let has_accounts = tenant_db.with_reader(|conn| {
                Ok(!MasterStore::list_accounts(conn, company_str, true)?.is_empty())
            })?;
            if !has_accounts {
                tenant_db.with_writer_tx(|tx| {
                    MasterStore::seed_coa_for_profile(tx, company_str, bp)?;
                    Ok(())
                })?;
            }
        }

        if !attachments_dir.exists() {
            fs::create_dir_all(&attachments_dir)?;
            set_private_dir_perms(&attachments_dir)?;
        }

        let root = attachments_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| attachments_dir.clone());

        let mut legacy_attachments_dirs = Vec::new();
        let slug_lower = company_str.to_ascii_lowercase();
        let legacy_lower = root
            .join("books_vaults")
            .join(&slug_lower)
            .join("attachments");
        legacy_attachments_dirs.push(legacy_lower);
        if slug_lower != company_str {
            legacy_attachments_dirs.push(
                root.join("books_vaults")
                    .join(company_str)
                    .join("attachments"),
            );
        }

        let opt_non_empty = |s: &str| {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        };

        let meta = match company_rec {
            Some(c) => CompanyVaultMeta {
                vault_version: VAULT_FORMAT_VERSION,
                vault_id: format!("tenant-{}", company_str),
                company_code: c.company_code,
                legal_name: c.legal_name,
                currency: c.base_currency,
                fiscal_year_start_month: c.fiscal_year_start_month.clamp(1, 12),
                is_private: true,
                created_at: Utc::now(),
                linked_cad_project: None,
                tax_id: opt_non_empty(&c.tax_id),
                street: opt_non_empty(&c.street),
                city: opt_non_empty(&c.city),
                state: opt_non_empty(&c.state),
                postal_code: opt_non_empty(&c.postal_code),
                country_iso2: if c.country_iso2.trim().is_empty() {
                    "US".to_string()
                } else {
                    c.country_iso2.trim().to_ascii_uppercase()
                },
            },
            None => CompanyVaultMeta {
                vault_version: VAULT_FORMAT_VERSION,
                vault_id: format!("tenant-{}", company_str),
                company_code: CompanyCode::new(company_str),
                legal_name: company_str.to_string(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                is_private: true,
                created_at: Utc::now(),
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: "US".to_string(),
            },
        };

        Ok(Self {
            root,
            attachments_dir,
            legacy_attachments_dirs,
            meta,
            business_profile: resolved_profile,
            store: BooksEventBackend::Tenant(tenant_db),
        })
    }

    /// Creates a brand-new blank private company vault at `vault_dir`.
    /// Fails if `vault.json` or `server.sqlite` already exists so existing books are never overwritten.
    pub fn create_blank(
        vault_dir: impl AsRef<Path>,
        req: CreateCompanyRequest,
    ) -> ErpResult<Self> {
        let root = vault_dir.as_ref().to_path_buf();
        let code = req.company_code.trim();
        if code.is_empty() {
            return Err(ErpError::Validation("company_code must not be empty".into()));
        }
        if req.legal_name.trim().is_empty() {
            return Err(ErpError::Validation("legal_name must not be empty".into()));
        }
        if !(1..=12).contains(&req.fiscal_year_start_month) {
            return Err(ErpError::Validation(format!(
                "fiscal_year_start_month must be 1..=12, got {}",
                req.fiscal_year_start_month
            )));
        }

        let meta_path = root.join("vault.json");
        let sqlite_path = root.join("server.sqlite");
        if meta_path.exists() || sqlite_path.exists() {
            return Err(ErpError::Validation(format!(
                "private company vault already exists at '{}'; open it instead of overwriting",
                root.display()
            )));
        }
        reject_populated_directory(&root, "create")?;

        fs::create_dir_all(&root)?;
        set_private_dir_perms(&root)?;
        write_private_gitignore(&root)?;
        let att_dir = root.join("attachments");
        fs::create_dir_all(&att_dir)?;
        set_private_dir_perms(&att_dir)?;

        let meta = CompanyVaultMeta {
            vault_version: VAULT_FORMAT_VERSION,
            vault_id: format!("vault-{}", uuid::Uuid::now_v7()),
            company_code: CompanyCode::new(code),
            legal_name: req.legal_name.trim().to_string(),
            currency: req.currency,
            fiscal_year_start_month: req.fiscal_year_start_month,
            is_private: true,
            created_at: Utc::now(),
            linked_cad_project: req.linked_cad_project,
            tax_id: req.tax_id,
            street: req.street,
            city: req.city,
            state: req.state,
            postal_code: req.postal_code,
            country_iso2: if req.country_iso2.trim().is_empty() {
                "US".to_string()
            } else {
                req.country_iso2.trim().to_ascii_uppercase()
            },
        };

        let store = SqliteWalServerStore::open(&sqlite_path)?;
        set_private_file_perms(&sqlite_path)?;

        let meta_bytes = serde_json::to_vec_pretty(&meta)?;
        fs::write(&meta_path, &meta_bytes)?;
        set_private_file_perms(&meta_path)?;

        let canonical_root = root.canonicalize().unwrap_or(root);
        let attachments_dir = canonical_root.join("attachments");
        Ok(Self {
            root: canonical_root,
            attachments_dir,
            legacy_attachments_dirs: Vec::new(),
            meta,
            business_profile: None,
            store: BooksEventBackend::Standalone(store),
        })
    }

    /// Opens an existing private company vault strictly. Never falls back to an in-memory store.
    pub fn open(vault_dir: impl AsRef<Path>) -> ErpResult<Self> {
        let root = vault_dir.as_ref();
        let meta_path = root.join("vault.json");
        let sqlite_path = root.join("server.sqlite");
        if !meta_path.is_file() {
            return Err(ErpError::NotFound(format!(
                "private Books vault metadata not found at '{}'",
                meta_path.display()
            )));
        }
        if !sqlite_path.is_file() {
            return Err(ErpError::NotFound(format!(
                "private Books SQLite ledger not found at '{}'",
                sqlite_path.display()
            )));
        }
        let raw_meta = fs::read_to_string(&meta_path)?;
        let meta: CompanyVaultMeta = serde_json::from_str(&raw_meta).map_err(|e| {
            ErpError::Validation(format!(
                "corrupt vault.json at '{}': {e}",
                meta_path.display()
            ))
        })?;
        let att_dir = root.join("attachments");
        if !att_dir.exists() {
            fs::create_dir_all(&att_dir)?;
            set_private_dir_perms(&att_dir)?;
        }
        let store = SqliteWalServerStore::open(&sqlite_path)?;
        let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let attachments_dir = canonical_root.join("attachments");
        Ok(Self {
            root: canonical_root,
            attachments_dir,
            legacy_attachments_dirs: Vec::new(),
            meta,
            business_profile: None,
            store: BooksEventBackend::Standalone(store),
        })
    }

    /// Run one owner action.
    ///
    /// - On `Standalone`, wraps `action(&self)` in `begin_write()` / `commit_write()` so an error
    ///   or unwind rolls back uncommitted writes on the dedicated connection.
    /// - On `Tenant`, executes `action(&self)` directly WITHOUT pre-locking `TenantDb.writer`
    ///   (avoiding self-deadlock on non-reentrant `Mutex<Connection>` / `InMemoryShared` readers);
    ///   multi-event Books writes commit atomically inside `ws.store().append*(&batch)`.
    pub fn transact<T>(mut self, action: impl FnOnce(&Self) -> ErpResult<T>) -> ErpResult<T> {
        match &mut self.store {
            BooksEventBackend::Standalone(s) => s.begin_write()?,
            BooksEventBackend::Tenant(_) => return action(&self),
        }
        let result = action(&self)?;
        if let BooksEventBackend::Standalone(s) = self.store {
            s.commit_write()?;
        }
        Ok(result)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn sqlite_path(&self) -> PathBuf {
        match &self.store {
            BooksEventBackend::Standalone(_) => self.root.join("server.sqlite"),
            BooksEventBackend::Tenant(db) => db
                .path()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.root.join("workspace.sqlite")),
        }
    }

    pub fn attachments_dir(&self) -> PathBuf {
        self.attachments_dir.clone()
    }

    pub fn meta(&self) -> &CompanyVaultMeta {
        &self.meta
    }

    pub fn business_profile(&self) -> Option<BusinessProfile> {
        self.business_profile
    }

    pub fn tenant_db(&self) -> Option<&Arc<TenantDb>> {
        self.store.as_tenant_db()
    }

    pub fn company(&self) -> &CompanyCode {
        &self.meta.company_code
    }

    pub fn currency(&self) -> Currency {
        self.meta.currency
    }

    pub fn store(&self) -> &BooksEventBackend {
        &self.store
    }

    pub fn summary(&self) -> ErpResult<VaultSummary> {
        let events = self.store.query(&EventFilter {
            company: Some(self.meta.company_code.clone()),
            ..Default::default()
        })?;
        let attachment_count = count_attachments(&self.attachments_dir())?;
        Ok(VaultSummary {
            vault_path: self.root.display().to_string(),
            sqlite_path: self.sqlite_path().display().to_string(),
            attachments_dir: self.attachments_dir().display().to_string(),
            meta: self.meta.clone(),
            durable: true,
            isolated_per_customer_sqlite: true,
            event_count: events.len(),
            attachment_count,
            latest_seq: self.store.latest_seq()?,
            provider_boundaries: ProviderBoundaryStatus::default(),
        })
    }

    /// Stores raw attachment bytes content-addressed under `<attachments_dir>/<sha256>.bin`.
    /// Identical file bytes deduplicate cleanly to the same attachment file.
    pub fn store_attachment(
        &self,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> ErpResult<AttachmentMeta> {
        let clean_name = sanitize_filename(filename);
        let sha256 = sha256_hex(bytes);
        let rel = format!("attachments/{sha256}.bin");
        let att_dir = self.attachments_dir();
        let full = att_dir.join(format!("{sha256}.bin"));
        let meta_sidecar = att_dir.join(format!("{sha256}.meta.json"));

        fs::create_dir_all(&att_dir)?;
        set_private_dir_perms(&att_dir)?;

        match fs::read(&full) {
            Ok(existing) if existing == bytes => {}
            Ok(_) => write_attachment_file(&full, bytes)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                write_attachment_file(&full, bytes)?;
            }
            Err(err) => return Err(err.into()),
        }

        let meta = AttachmentMeta {
            attachment_id: attachment_id_from_sha256(&sha256),
            sha256: sha256.clone(),
            filename: clean_name,
            mime_type: if mime_type.trim().is_empty() {
                "application/octet-stream".to_string()
            } else {
                mime_type.trim().to_string()
            },
            size_bytes: bytes.len() as u64,
            relative_path: rel,
            stored_at: Utc::now(),
        };
        match fs::read(&meta_sidecar) {
            Ok(existing) => {
                if let Ok(stored) = serde_json::from_slice::<AttachmentMeta>(&existing)
                    && stored.attachment_id == meta.attachment_id
                    && stored.sha256 == meta.sha256
                    && stored.size_bytes == meta.size_bytes
                {
                    return Ok(meta);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        write_attachment_file(&meta_sidecar, &serde_json::to_vec_pretty(&meta)?)?;
        Ok(meta)
    }

    /// Reads a stored attachment by `attachment_id` (`att-<16hex>`) or full `sha256`.
    /// Checks the primary attachments directory first and falls back to legacy per-company vault
    /// attachment directories when mounted on a v2 [`TenantDb`].
    pub fn read_attachment(&self, id_or_sha: &str) -> ErpResult<(AttachmentMeta, Vec<u8>)> {
        let needle = id_or_sha.trim();
        if needle.is_empty() || needle.contains('/') || needle.contains('\\') || needle.contains("..") {
            return Err(ErpError::Validation("invalid attachment identifier".into()));
        }
        let mut search_dirs = Vec::with_capacity(1 + self.legacy_attachments_dirs.len());
        search_dirs.push(self.attachments_dir());
        search_dirs.extend(self.legacy_attachments_dirs.iter().cloned());

        for att_dir in search_dirs {
            if !att_dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(&att_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !fname.ends_with(".meta.json") {
                    continue;
                }
                let raw = fs::read_to_string(&path)?;
                let Ok(meta) = serde_json::from_str::<AttachmentMeta>(&raw) else {
                    continue;
                };
                if meta.attachment_id == needle || meta.sha256 == needle {
                    let direct_bin = att_dir.join(format!("{}.bin", meta.sha256));
                    let bytes = if direct_bin.is_file() {
                        fs::read(&direct_bin)?
                    } else {
                        fs::read(self.root.join(&meta.relative_path))?
                    };
                    return Ok((meta, bytes));
                }
            }
        }
        Err(ErpError::NotFound(format!("attachment '{needle}' not found")))
    }

    /// Exports a consistent, portable `.tar.gz` archive containing a `VACUUM INTO` SQLite snapshot,
    /// `vault.json`, all private `attachments/`, and a SHA-256 `manifest.json`.
    pub fn export_vault_backup(&self, dest_archive: impl AsRef<Path>) -> ErpResult<ExportVaultReport> {
        let dest = dest_archive.as_ref();
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        // Create an atomic, WAL-consolidated SQLite snapshot via `VACUUM INTO`.
        let temp_snap = self
            .root
            .join(format!(".backup-snap-{}.sqlite", uuid::Uuid::now_v7()));
        if temp_snap.exists() {
            let _ = fs::remove_file(&temp_snap);
        }
        match &self.store {
            BooksEventBackend::Standalone(_) => {
                let conn = Connection::open(self.sqlite_path())?;
                conn.busy_timeout(std::time::Duration::from_secs(5))?;
                conn.execute(
                    "VACUUM INTO ?1",
                    rusqlite::params![temp_snap.to_string_lossy().as_ref()],
                )?;
            }
            BooksEventBackend::Tenant(db) => {
                db.vacuum_into(&temp_snap)?;
            }
        }
        let sqlite_bytes = fs::read(&temp_snap)?;
        let _ = fs::remove_file(&temp_snap);

        let vault_json_path = self.root.join("vault.json");
        let meta_bytes = if vault_json_path.is_file() {
            fs::read(&vault_json_path)?
        } else {
            serde_json::to_vec_pretty(&self.meta)?
        };

        let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        entries.insert("vault.json".to_string(), meta_bytes);
        entries.insert("server.sqlite".to_string(), sqlite_bytes);

        let att_dir = self.attachments_dir();
        if att_dir.is_dir() {
            let mut att_names = Vec::new();
            for e in fs::read_dir(&att_dir)? {
                let e = e?;
                if e.path().is_file()
                    && let Some(name) = e.file_name().to_str()
                {
                    att_names.push(name.to_string());
                }
            }
            att_names.sort();
            for name in att_names {
                let rel = format!("attachments/{name}");
                let data = fs::read(att_dir.join(&name))?;
                entries.insert(rel, data);
            }
        }

        let mut files_sha256 = BTreeMap::new();
        for (rel, data) in &entries {
            files_sha256.insert(rel.clone(), sha256_hex(data));
        }

        let events = self.store.query(&EventFilter {
            company: Some(self.meta.company_code.clone()),
            ..Default::default()
        })?;
        let manifest = VaultBackupManifest {
            format_version: VAULT_FORMAT_VERSION,
            exported_at: Utc::now(),
            vault_id: self.meta.vault_id.clone(),
            company_code: self.meta.company_code.clone(),
            legal_name: self.meta.legal_name.clone(),
            event_count: events.len(),
            files_sha256,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;

        let mut tar_entries: Vec<(&str, &[u8])> = Vec::with_capacity(entries.len() + 1);
        tar_entries.push(("manifest.json", &manifest_bytes));
        for (rel, data) in &entries {
            tar_entries.push((rel.as_str(), data.as_slice()));
        }

        let archive_bytes = write_tar_gz_bytes(&tar_entries)?;
        fs::write(dest, &archive_bytes)?;
        set_private_file_perms(dest)?;

        Ok(ExportVaultReport {
            archive_path: dest.display().to_string(),
            archive_sha256: sha256_hex(&archive_bytes),
            archive_bytes: archive_bytes.len() as u64,
            manifest,
        })
    }

    /// Restores a portable `.tar.gz` vault archive into a fresh directory `dest_dir`,
    /// verifies every SHA-256 checksum, enforces private file permissions, reopens the vault,
    /// and verifies the restored Trial Balance.
    pub fn restore_vault_backup(
        archive_path: impl AsRef<Path>,
        dest_dir: impl AsRef<Path>,
    ) -> ErpResult<(Self, RestoreVaultReport)> {
        let dest = dest_dir.as_ref();
        if dest.join("vault.json").exists() || dest.join("server.sqlite").exists() {
            return Err(ErpError::Validation(format!(
                "restore target '{}' already contains a vault; choose a fresh directory",
                dest.display()
            )));
        }
        reject_populated_directory(dest, "restore")?;

        let raw_archive = fs::read(archive_path.as_ref())?;
        let extracted = read_tar_gz_bytes(&raw_archive)?;

        let manifest_bytes = extracted.get("manifest.json").ok_or_else(|| {
            ErpError::Validation("vault archive is missing manifest.json".into())
        })?;
        let manifest: VaultBackupManifest = serde_json::from_slice(manifest_bytes)
            .map_err(|e| ErpError::Validation(format!("invalid manifest.json: {e}")))?;

        if manifest.format_version != VAULT_FORMAT_VERSION {
            return Err(ErpError::Validation(format!(
                "unsupported vault backup format version {}",
                manifest.format_version
            )));
        }

        for (rel, expected_sha) in &manifest.files_sha256 {
            validate_archive_rel_path(rel)?;
            let data = extracted.get(rel).ok_or_else(|| {
                ErpError::Validation(format!("vault archive missing listed file '{rel}'"))
            })?;
            let actual_sha = sha256_hex(data);
            if &actual_sha != expected_sha {
                return Err(ErpError::Validation(format!(
                    "checksum mismatch for '{rel}': expected {expected_sha}, got {actual_sha}"
                )));
            }
        }

        fs::create_dir_all(dest)?;
        set_private_dir_perms(dest)?;
        write_private_gitignore(dest)?;
        let att_dir = dest.join("attachments");
        fs::create_dir_all(&att_dir)?;
        set_private_dir_perms(&att_dir)?;

        for rel in manifest.files_sha256.keys() {
            let data = &extracted[rel];
            let target = dest.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
                set_private_dir_perms(parent)?;
            }
            fs::write(&target, data)?;
            set_private_file_perms(&target)?;
        }

        let restored = Self::open(dest)?;
        let events = restored.store().query(&EventFilter {
            company: Some(restored.company().clone()),
            ..Default::default()
        })?;
        if events.len() != manifest.event_count {
            return Err(ErpError::Validation(format!(
                "restored event count ({}) does not match manifest ({})",
                events.len(),
                manifest.event_count
            )));
        }

        let engine = crate::accounts::build_finance_engine(&restored)?;
        let tb = engine.trial_balance(restored.store(), restored.company(), NaiveDate::MAX)?;

        let report = RestoreVaultReport {
            restored_vault_path: restored.root().display().to_string(),
            verified_file_count: manifest.files_sha256.len(),
            verified_event_count: events.len(),
            trial_balance_balanced: tb.is_balanced && tb.total_debits == tb.total_credits,
            trial_balance_debits: crate::types::fmt_money_2(tb.total_debits),
            trial_balance_credits: crate::types::fmt_money_2(tb.total_credits),
            manifest,
        };
        Ok((restored, report))
    }
}

fn write_attachment_file(path: &Path, bytes: &[u8]) -> ErpResult<()> {
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        set_private_file_perms(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub(crate) fn attachment_id_from_sha256(sha256: &str) -> String {
    format!("att-{}", &sha256[..16])
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        "attachment.bin".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

fn count_attachments(dir: &Path) -> ErpResult<usize> {
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut count = 0usize;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".bin"))
        {
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(unix)]
pub fn set_private_dir_perms(path: &Path) -> ErpResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
pub fn set_private_dir_perms(_path: &Path) -> ErpResult<()> {
    Ok(())
}

#[cfg(unix)]
pub fn set_private_file_perms(path: &Path) -> ErpResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
pub fn set_private_file_perms(_path: &Path) -> ErpResult<()> {
    Ok(())
}

fn validate_archive_rel_path(rel: &str) -> ErpResult<()> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel.contains('\0')
        || rel.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ErpError::Validation(format!(
            "unsafe archive path '{rel}'"
        )));
    }
    let allowed = rel == "manifest.json"
        || rel == "vault.json"
        || rel == "server.sqlite"
        || rel.starts_with("attachments/");
    if !allowed {
        return Err(ErpError::Validation(format!(
            "unexpected file '{rel}' in vault backup archive"
        )));
    }
    Ok(())
}

/// Pure-Rust POSIX ustar `.tar.gz` writer (standard `tar -tzf` compatible).
fn write_tar_gz_bytes(files: &[(&str, &[u8])]) -> ErpResult<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    for (name, data) in files {
        validate_archive_rel_path(name)?;
        if name.len() > 100 {
            return Err(ErpError::Validation(format!(
                "archive filename exceeds ustar limit: '{name}'"
            )));
        }
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        write_octal(&mut header[100..108], 0o600);
        write_octal(&mut header[108..116], 0);
        write_octal(&mut header[116..124], 0);
        write_octal(&mut header[124..136], data.len() as u64);
        write_octal(&mut header[136..148], now_secs);
        header[148..156].fill(b' ');
        header[156] = b'0'; // regular file
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");

        let chksum: u32 = header.iter().map(|&b| b as u32).sum();
        let chk_str = format!("{chksum:06o}\0 ");
        header[148..156].copy_from_slice(chk_str.as_bytes());

        encoder.write_all(&header)?;
        encoder.write_all(data)?;
        let rem = data.len() % 512;
        if rem != 0 {
            let pad = vec![0u8; 512 - rem];
            encoder.write_all(&pad)?;
        }
    }
    // End-of-archive: two 512-byte zero blocks.
    encoder.write_all(&[0u8; 1024])?;
    let gz = encoder.finish()?;
    Ok(gz)
}

fn write_octal(slot: &mut [u8], value: u64) {
    let width = slot.len() - 1;
    let formatted = format!("{value:0width$o}");
    let bytes = formatted.as_bytes();
    let start = bytes.len().saturating_sub(width);
    slot[..width].copy_from_slice(&bytes[start..]);
    slot[width] = 0;
}

/// Pure-Rust POSIX ustar `.tar.gz` reader with strict header & path validation.
fn read_tar_gz_bytes(gz_bytes: &[u8]) -> ErpResult<BTreeMap<String, Vec<u8>>> {
    let mut decoder = GzDecoder::new(gz_bytes);
    let mut tar = Vec::new();
    decoder.read_to_end(&mut tar)?;

    let mut out = BTreeMap::new();
    let mut pos = 0usize;
    while pos + 512 <= tar.len() {
        let header = &tar[pos..pos + 512];
        pos += 512;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let typeflag = header[156];
        if typeflag != b'0' && typeflag != 0 {
            return Err(ErpError::Validation(format!(
                "unsupported tar entry typeflag '{typeflag}' in vault archive"
            )));
        }
        let name_end = header[..100]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(100);
        let name = std::str::from_utf8(&header[..name_end])
            .map_err(|_| ErpError::Validation("invalid UTF-8 filename in vault archive".into()))?
            .to_string();
        validate_archive_rel_path(&name)?;

        let size_raw = std::str::from_utf8(&header[124..136])
            .map_err(|_| ErpError::Validation("invalid tar size header".into()))?
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let size = u64::from_str_radix(size_raw, 8)
            .map_err(|e| ErpError::Validation(format!("invalid octal tar size '{size_raw}': {e}")))?
            as usize;

        if pos + size > tar.len() {
            return Err(ErpError::Validation(format!(
                "truncated tar entry '{name}' in vault archive"
            )));
        }
        let data = tar[pos..pos + size].to_vec();
        let padded = size.div_ceil(512) * 512;
        pos += padded;
        out.insert(name, data);
    }
    Ok(out)
}

/// Rejects creating or restoring a private vault inside an already-populated unrelated directory
/// (such as a CAD project root or source tree) so permissions and private data stay confined.
fn reject_populated_directory(dir: &Path, action: &str) -> ErpResult<()> {
    if !dir.exists() {
        return Ok(());
    }
    if !dir.is_dir() {
        return Err(ErpError::Validation(format!(
            "cannot {action} private vault at '{}': target exists and is not a directory",
            dir.display()
        )));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy() == ".DS_Store" {
            continue;
        }
        return Err(ErpError::Validation(format!(
            "cannot {action} private vault in populated directory '{}'; choose a new empty folder",
            dir.display()
        )));
    }
    Ok(())
}

/// Writes a self-protecting `.gitignore` (`*`) inside a newly created private vault or export root
/// so customer accounting data is never accidentally committed to Git. Never overwrites an existing file.
pub fn write_private_gitignore(dir: &Path) -> ErpResult<()> {
    let gitignore = dir.join(".gitignore");
    if !gitignore.exists() {
        fs::write(&gitignore, "# Private BOMCAD Books data — do not commit\n*\n")?;
        set_private_file_perms(&gitignore)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{AccountType, CompanyCode};
    use bomcad_master::{BusinessProfile, MasterStore};
    use bomcad_platform_db::TenantDb;
    use chrono::NaiveDate;
    use rust_decimal::Decimal;

    use crate::accounts::{
        AccountRole, CreateAccountV2Request, OpeningBalanceLine, OpeningBalanceRequest,
        build_finance_engine, create_account, load_accounts_catalog, record_opening_balances,
        resolve_account_by_role,
    };
    use crate::dispatch::dispatch_json_with_workspace;
    use crate::types::ActionSignOff;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff {
            confirmed: true,
            actor_id: Some("owner".into()),
            display_name: Some("Callahan Farms".into()),
            role: Some("Owner".into()),
        }
    }

    #[test]
    fn tenant_db_single_db_mount_zero_shadow_zero_deadlock_and_ag_farm_coa() {
        let dir = tempfile::tempdir().unwrap();
        let tenant_sqlite = dir.path().join("workspace.sqlite");
        let tenant_db = Arc::new(TenantDb::open(&tenant_sqlite).unwrap());
        let company = CompanyCode::new("CALLAHAN");

        let attachments_dir = dir.path().join("attachments");
        let ws = BooksWorkspace::open_on_tenant_db(
            tenant_db.clone(),
            company.clone(),
            attachments_dir,
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        // R2/R3: ZERO shadow server.sqlite created!
        assert!(
            !dir.path().join("server.sqlite").exists(),
            "TenantDb-mounted BooksWorkspace MUST NOT create shadow server.sqlite"
        );
        assert!(ws.tenant_db().is_some());
        assert_eq!(ws.business_profile(), Some(BusinessProfile::AgFarm));

        // T6: ProfileOwned AgFarm COA resolves 6140 Depreciation, 6190 Fuel (Sch F Line 19), 6215 Interest, 2310 Operating LOC!
        assert_eq!(
            resolve_account_by_role(&ws, AccountRole::Depreciation, "6520")
                .unwrap()
                .as_str(),
            "6140"
        );
        assert_eq!(
            resolve_account_by_role(&ws, AccountRole::Fuel, "6400")
                .unwrap()
                .as_str(),
            "6190"
        );
        assert_eq!(
            resolve_account_by_role(&ws, AccountRole::LoanInterest, "6550")
                .unwrap()
                .as_str(),
            "6215"
        );
        assert_eq!(
            resolve_account_by_role(&ws, AccountRole::OperatingLoc, "2310")
                .unwrap()
                .as_str(),
            "2510"
        );
        let catalog = load_accounts_catalog(&ws).unwrap();
        assert!(
            catalog
                .get(&bomcad_erp_core::AccountCode::from("2510"))
                .unwrap()
                .role
                .is_reconcilable(),
            "Operating LOC 2510 on AgFarm COA MUST be reconcilable"
        );

        // Bidirectional MasterStore sync when creating a custom account in Books.
        create_account(
            &ws,
            CreateAccountV2Request {
                code: "6199".into(),
                name: "Crop Scouting & Agronomy".into(),
                account_type: AccountType::Expense,
                role: AccountRole::Expense,
                parent_code: None,
                tax_line_hint: Some("Schedule F Line 32 Other".into()),
                sign_off: owner(),
            },
        )
        .unwrap();
        let synced = tenant_db
            .with_reader(|conn| MasterStore::list_accounts(conn, company.as_str(), true))
            .unwrap();
        assert!(
            synced.iter().any(|a| a.code.as_str() == "6199"),
            "new Books account must sync back to MasterStore"
        );

        // R4: dispatch_json_with_workspace runs directly on TenantDb with zero shadow DB!
        let disp_accts = dispatch_json_with_workspace(
            &ws,
            "books.accounts.list",
            serde_json::json!({}),
        )
        .unwrap();
        assert!(disp_accts.as_array().unwrap().iter().any(|a| a["code"] == "6199"));

        // R3: BooksWorkspace::transact MUST NOT deadlock on TenantDb!
        let posted = ws
            .transact(|w| {
                record_opening_balances(
                    w,
                    OpeningBalanceRequest {
                        entry_id: "TENANT-OPEN-1".into(),
                        date: d(2026, 1, 1),
                        memo: "Tenant opening".into(),
                        lines: vec![
                            OpeningBalanceLine {
                                account: "1100".into(),
                                amount: Decimal::new(5000000, 2),
                                side: Some("debit".into()),
                            },
                            OpeningBalanceLine {
                                account: "3000".into(),
                                amount: Decimal::new(5000000, 2),
                                side: Some("credit".into()),
                            },
                        ],
                        sign_off: owner(),
                    },
                )
            })
            .expect("TenantDb transact must not deadlock");
        assert_eq!(posted.entry.id, "OPEN-TENANT-OPEN-1");

        // Verify FinanceEngine ChartOfAccounts reads the posted opening balance cleanly.
        let ws2 = BooksWorkspace::open_on_tenant_db(
            tenant_db,
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let engine = build_finance_engine(&ws2).unwrap();
        let tb = engine
            .trial_balance(ws2.store(), ws2.company(), d(2026, 12, 31))
            .unwrap();
        assert_eq!(tb.account_debit_minus_credit("1100"), Decimal::new(5000000, 2));
    }
}
