//! Database-per-tenant vault registry (`TenantRegistry`).
//!
//! Manages isolated SQLite WAL vaults under `<root>/tenants/<slug>/workspace.sqlite`, enforces
//! strict slug validation (`[a-z0-9_-]{1,64}`), caches open `Arc<TenantDb>` handles, produces
//! SHA-256 verified `.tar.gz` backups, and provides read-only multi-tenant `ATTACH DATABASE`
//! consolidation queries.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use bomcad_erp_core::{CompanyCode, ErpError, ErpResult};

use crate::projections::{TenantHealthStats, sha256_hex};
use crate::sqlite_pool::{
    DEFAULT_READER_POOL_SIZE, MAX_READER_POOL_SIZE, MIN_READER_POOL_SIZE, TenantDb,
    reject_symlink_path, set_private_dir_perms, set_private_file_perms,
    validate_db_and_sidecars_no_symlink,
};

/// Current portable tenant `.tar.gz` backup archive format version.
pub const TENANT_BACKUP_FORMAT_VERSION: u32 = 1;

/// Maximum number of tenant databases attached simultaneously in [`TenantRegistry::read_only_attached_query`].
pub const MAX_ATTACHED_TENANTS: usize = 10;

/// Canonical SQLite filename inside each tenant directory `<root>/tenants/<slug>/`.
pub const TENANT_DB_FILENAME: &str = "workspace.sqlite";

/// Validates that a tenant slug strictly matches `[a-z0-9_-]{1,64}`.
pub fn validate_tenant_slug(slug: &str) -> ErpResult<()> {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(ErpError::Validation(format!(
            "tenant slug must be 1..=64 characters matching [a-z0-9_-], got length {}",
            bytes.len()
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    {
        return Err(ErpError::Validation(format!(
            "invalid tenant slug '{slug}': only lowercase ASCII [a-z0-9_-] allowed"
        )));
    }
    Ok(())
}

/// Summary descriptor for a tenant vault on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantDescriptor {
    pub slug: String,
    pub db_path: PathBuf,
    pub cached: bool,
    pub size_bytes: u64,
}

/// Integrity manifest embedded as `manifest.json` inside every tenant `.tar.gz` backup archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantBackupManifest {
    pub format_version: u32,
    pub tenant_slug: String,
    pub business_profile: Option<String>,
    pub exported_at: DateTime<Utc>,
    pub schema_version: u32,
    pub last_seq: u64,
    pub event_count: u64,
    pub companies: Vec<CompanyCode>,
    pub files_sha256: BTreeMap<String, String>,
}

/// Report returned by [`TenantRegistry::backup_tenant`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantBackupReport {
    pub archive_path: PathBuf,
    pub archive_sha256: String,
    pub archive_bytes: u64,
    pub manifest: TenantBackupManifest,
}

/// Metadata for the safety snapshot captured prior to an in-place tenant backup restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreRestoreSnapshotInfo {
    pub filename: String,
    pub sha256: String,
    pub bytes: u64,
}

/// Report returned by [`TenantRegistry::restore_tenant_in_place`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InPlaceRestoreReport {
    pub tenant: String,
    pub restored: bool,
    pub integrity_check: String,
    pub event_count: u64,
    pub last_seq: u64,
    pub companies: Vec<CompanyCode>,
    pub business_profile: Option<String>,
    pub restored_attachments: usize,
    pub pre_restore_snapshot: PreRestoreSnapshotInfo,
}

/// Manages database-per-tenant SQLite WAL vaults under `<root>/tenants/<slug>/workspace.sqlite`.
pub struct TenantRegistry {
    root: PathBuf,
    canon_tenants_dir: PathBuf,
    reader_pool_size: usize,
    cache: RwLock<BTreeMap<String, Arc<TenantDb>>>,
}

impl TenantRegistry {
    /// Opens or initializes a tenant registry rooted at `root` using the default reader pool size (6).
    pub fn open(root: impl AsRef<Path>) -> ErpResult<Self> {
        Self::open_with_pool_size(root, DEFAULT_READER_POOL_SIZE)
    }

    /// Opens or initializes a tenant registry rooted at `root` with a custom reader pool size per tenant.
    pub fn open_with_pool_size(root: impl AsRef<Path>, reader_pool_size: usize) -> ErpResult<Self> {
        let root_path = root.as_ref().to_path_buf();
        reject_symlink_path(&root_path, "tenant registry root")?;
        if !root_path.exists() {
            fs::create_dir_all(&root_path)?;
        }
        set_private_dir_perms(&root_path)?;

        let canon_root = fs::canonicalize(&root_path)?;
        let tenants_dir = canon_root.join("tenants");
        match fs::symlink_metadata(&tenants_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(ErpError::Validation(format!(
                        "symlink or non-directory rejected for tenants directory: '{}'",
                        tenants_dir.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&tenants_dir)?;
            }
            Err(e) => return Err(ErpError::Io(e)),
        }
        set_private_dir_perms(&tenants_dir)?;

        let canon_tenants_dir = fs::canonicalize(&tenants_dir)?;
        if !canon_tenants_dir.starts_with(&canon_root) {
            return Err(ErpError::Validation(format!(
                "tenants directory escapes registry root: '{}'",
                tenants_dir.display()
            )));
        }

        let pool_size = reader_pool_size.clamp(MIN_READER_POOL_SIZE, MAX_READER_POOL_SIZE);
        Ok(Self {
            root: canon_root,
            canon_tenants_dir,
            reader_pool_size: pool_size,
            cache: RwLock::new(BTreeMap::new()),
        })
    }

    /// Canonical registry root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Canonical `<root>/tenants` directory.
    pub fn tenants_dir(&self) -> &Path {
        &self.canon_tenants_dir
    }

    /// Returns `<root>/tenants/<slug>` after validating `slug`.
    pub fn tenant_dir(&self, slug: &str) -> ErpResult<PathBuf> {
        validate_tenant_slug(slug)?;
        Ok(self.canon_tenants_dir.join(slug))
    }

    /// Returns `<root>/tenants/<slug>/workspace.sqlite` after validating `slug`.
    pub fn tenant_db_path(&self, slug: &str) -> ErpResult<PathBuf> {
        Ok(self.tenant_dir(slug)?.join(TENANT_DB_FILENAME))
    }

    /// Creates a brand-new tenant vault under `<root>/tenants/<slug>/workspace.sqlite`.
    /// Fails if the tenant vault already exists so live data is never overwritten.
    pub fn create_tenant(
        &self,
        slug: &str,
        business_profile: Option<&str>,
    ) -> ErpResult<Arc<TenantDb>> {
        validate_tenant_slug(slug)?;
        let dir = self.canon_tenants_dir.join(slug);
        let db_path = dir.join(TENANT_DB_FILENAME);

        let mut cache = self
            .cache
            .write()
            .map_err(|e| ErpError::Storage(format!("tenant cache write lock poisoned: {e}")))?;

        if cache.contains_key(slug) || db_path.exists() {
            return Err(ErpError::Validation(format!(
                "tenant '{slug}' already exists at '{}'",
                db_path.display()
            )));
        }

        reject_symlink_path(&dir, "tenant directory")?;
        if !dir.exists() {
            fs::create_dir(&dir)?;
        }
        set_private_dir_perms(&dir)?;

        let canon_dir = fs::canonicalize(&dir)?;
        if !canon_dir.starts_with(&self.canon_tenants_dir) {
            return Err(ErpError::Validation(format!(
                "tenant directory escapes registry boundary: '{}'",
                dir.display()
            )));
        }

        let gitignore = canon_dir.join(".gitignore");
        if !gitignore.exists() {
            fs::write(&gitignore, "# Private BOMCAD tenant vault — do not commit\n*\n")?;
            set_private_file_perms(&gitignore)?;
        }

        let db = TenantDb::open_with_pool_size(&db_path, self.reader_pool_size)?;
        db.set_tenant_metadata(Some(slug), business_profile)?;
        let arc = Arc::new(db);
        cache.insert(slug.to_string(), Arc::clone(&arc));
        Ok(arc)
    }

    /// Opens an existing tenant vault (returning a cached `Arc<TenantDb>` if already open).
    /// Returns [`ErpError::NotFound`] if the tenant does not exist on disk.
    pub fn open_tenant(&self, slug: &str) -> ErpResult<Arc<TenantDb>> {
        validate_tenant_slug(slug)?;

        {
            let cache = self
                .cache
                .read()
                .map_err(|e| ErpError::Storage(format!("tenant cache read lock poisoned: {e}")))?;
            if let Some(existing) = cache.get(slug) {
                return Ok(Arc::clone(existing));
            }
        }

        let mut cache = self
            .cache
            .write()
            .map_err(|e| ErpError::Storage(format!("tenant cache write lock poisoned: {e}")))?;
        if let Some(existing) = cache.get(slug) {
            return Ok(Arc::clone(existing));
        }

        let db_path = self.verified_existing_db_path(slug)?;
        let db = TenantDb::open_with_pool_size(&db_path, self.reader_pool_size)?;
        let arc = Arc::new(db);
        cache.insert(slug.to_string(), Arc::clone(&arc));
        Ok(arc)
    }

    /// Opens an existing tenant vault or creates a fresh one if it does not yet exist.
    pub fn open_or_create_tenant(
        &self,
        slug: &str,
        business_profile: Option<&str>,
    ) -> ErpResult<Arc<TenantDb>> {
        validate_tenant_slug(slug)?;
        {
            let cache = self
                .cache
                .read()
                .map_err(|e| ErpError::Storage(format!("tenant cache read lock poisoned: {e}")))?;
            if let Some(existing) = cache.get(slug) {
                return Ok(Arc::clone(existing));
            }
        }
        let mut cache = self
            .cache
            .write()
            .map_err(|e| ErpError::Storage(format!("tenant cache write lock poisoned: {e}")))?;
        if let Some(existing) = cache.get(slug) {
            return Ok(Arc::clone(existing));
        }

        let dir = self.canon_tenants_dir.join(slug);
        let db_path = dir.join(TENANT_DB_FILENAME);
        if db_path.exists() {
            let verified = self.verified_existing_db_path(slug)?;
            let db = TenantDb::open_with_pool_size(&verified, self.reader_pool_size)?;
            let arc = Arc::new(db);
            cache.insert(slug.to_string(), Arc::clone(&arc));
            return Ok(arc);
        }

        reject_symlink_path(&dir, "tenant directory")?;
        if !dir.exists() {
            fs::create_dir(&dir)?;
        }
        set_private_dir_perms(&dir)?;
        let canon_dir = fs::canonicalize(&dir)?;
        if !canon_dir.starts_with(&self.canon_tenants_dir) {
            return Err(ErpError::Validation(format!(
                "tenant directory escapes registry boundary: '{}'",
                dir.display()
            )));
        }
        let gitignore = canon_dir.join(".gitignore");
        if !gitignore.exists() {
            fs::write(&gitignore, "# Private BOMCAD tenant vault — do not commit\n*\n")?;
            set_private_file_perms(&gitignore)?;
        }
        let db = TenantDb::open_with_pool_size(&db_path, self.reader_pool_size)?;
        db.set_tenant_metadata(Some(slug), business_profile)?;
        let arc = Arc::new(db);
        cache.insert(slug.to_string(), Arc::clone(&arc));
        Ok(arc)
    }

    /// Removes a tenant handle from the in-memory cache (does not delete files on disk).
    pub fn evict_cached(&self, slug: &str) -> ErpResult<bool> {
        validate_tenant_slug(slug)?;
        let mut cache = self
            .cache
            .write()
            .map_err(|e| ErpError::Storage(format!("tenant cache write lock poisoned: {e}")))?;
        Ok(cache.remove(slug).is_some())
    }

    /// Lists all valid tenant vaults found under `<root>/tenants/` sorted by slug.
    pub fn list_tenants(&self) -> ErpResult<Vec<TenantDescriptor>> {
        let cached_keys: BTreeSet<String> = {
            let cache = self
                .cache
                .read()
                .map_err(|e| ErpError::Storage(format!("tenant cache read lock poisoned: {e}")))?;
            cache.keys().cloned().collect()
        };

        let mut out = Vec::new();
        for entry in fs::read_dir(&self.canon_tenants_dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                return Err(ErpError::Validation(format!(
                    "symlink rejected inside tenants directory: '{}'",
                    path.display()
                )));
            }
            if !meta.is_dir() {
                continue;
            }
            let Some(slug) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            if validate_tenant_slug(&slug).is_err() {
                continue;
            }
            let db_path = path.join(TENANT_DB_FILENAME);
            let db_meta = match fs::symlink_metadata(&db_path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(ErpError::Io(e)),
            };
            if db_meta.file_type().is_symlink() || !db_meta.is_file() {
                return Err(ErpError::Validation(format!(
                    "symlink or non-regular file rejected for tenant db: '{}'",
                    db_path.display()
                )));
            }
            out.push(TenantDescriptor {
                cached: cached_keys.contains(&slug),
                slug,
                db_path,
                size_bytes: db_meta.len(),
            });
        }
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        Ok(out)
    }

    /// Creates a consistent, portable `.tar.gz` backup of tenant `slug` containing:
    /// - `manifest.json` (metadata + SHA-256 checksums of all entries)
    /// - `workspace.sqlite` (atomic WAL-consolidated `VACUUM INTO` snapshot)
    /// - `events.jsonl` (Git-traceable canonical rebuild log)
    /// - `attachments/**`, `files/**`, and `vault_credentials.json` (when present)
    pub fn backup_tenant(
        &self,
        slug: &str,
        dest_archive: impl AsRef<Path>,
    ) -> ErpResult<TenantBackupReport> {
        validate_tenant_slug(slug)?;
        let dest = dest_archive.as_ref();
        reject_symlink_path(dest, "tenant backup archive")?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            reject_symlink_path(parent, "tenant backup archive parent")?;
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
            set_private_dir_perms(parent)?;
        }

        let db = self.open_tenant(slug)?;
        let tenant_dir = self.canon_tenants_dir.join(slug);
        let nonce = uuid::Uuid::now_v7();
        let snap_path = tenant_dir.join(format!(".backup-snap-{nonce}.sqlite"));
        let jsonl_path = tenant_dir.join(format!(".backup-events-{nonce}.jsonl"));

        let snap_res: ErpResult<(TenantHealthStats, Vec<u8>, Vec<u8>)> = (|| {
            db.vacuum_into(&snap_path)?;
            let snap_db = TenantDb::open_read_only(&snap_path)?;
            let stats = snap_db.health_stats()?;
            snap_db.export_jsonl_audit_log(&jsonl_path)?;
            drop(snap_db);
            let sqlite_bytes = fs::read(&snap_path)?;
            let jsonl_bytes = fs::read(&jsonl_path)?;
            Ok((stats, sqlite_bytes, jsonl_bytes))
        })();

        let _ = fs::remove_file(&snap_path);
        let _ = fs::remove_file(&jsonl_path);
        let (stats, sqlite_bytes, jsonl_bytes) = snap_res?;

        let mut extra_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for dir_name in ["attachments", "files"] {
            let sub_root = tenant_dir.join(dir_name);
            if sub_root.exists() {
                collect_backup_tree(&tenant_dir, &sub_root, dir_name, &mut extra_files)?;
            }
        }
        let creds_path = tenant_dir.join("vault_credentials.json");
        match fs::symlink_metadata(&creds_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(ErpError::Validation(format!(
                        "symlink or non-regular file rejected during backup: '{}'",
                        creds_path.display()
                    )));
                }
                extra_files.insert("vault_credentials.json".to_string(), fs::read(&creds_path)?);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ErpError::Io(e)),
        }

        let mut files_sha256 = BTreeMap::new();
        files_sha256.insert(TENANT_DB_FILENAME.to_string(), sha256_hex(&sqlite_bytes));
        files_sha256.insert("events.jsonl".to_string(), sha256_hex(&jsonl_bytes));
        for (rel, bytes) in &extra_files {
            validate_backup_entry_name(rel)?;
            files_sha256.insert(rel.clone(), sha256_hex(bytes));
        }

        let manifest = TenantBackupManifest {
            format_version: TENANT_BACKUP_FORMAT_VERSION,
            tenant_slug: slug.to_string(),
            business_profile: stats.business_profile,
            exported_at: Utc::now(),
            schema_version: stats.schema_version,
            last_seq: stats.last_seq,
            event_count: stats.event_count,
            companies: stats.companies,
            files_sha256,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;

        let mut entries: Vec<(&str, &[u8])> = Vec::with_capacity(3 + extra_files.len());
        entries.push(("manifest.json", &manifest_bytes));
        entries.push((TENANT_DB_FILENAME, &sqlite_bytes));
        entries.push(("events.jsonl", &jsonl_bytes));
        for (rel, bytes) in &extra_files {
            entries.push((rel.as_str(), bytes.as_slice()));
        }
        let archive_bytes = encode_tar_gz(&entries)?;
        let archive_sha256 = sha256_hex(&archive_bytes);

        let parent_dir = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let tmp_archive = parent_dir.join(format!(".tenant-backup-{nonce}.tar.gz.tmp"));
        fs::write(&tmp_archive, &archive_bytes)?;
        set_private_file_perms(&tmp_archive)?;
        fs::rename(&tmp_archive, dest)?;
        set_private_file_perms(dest)?;

        Ok(TenantBackupReport {
            archive_path: dest.to_path_buf(),
            archive_sha256,
            archive_bytes: archive_bytes.len() as u64,
            manifest,
        })
    }

    /// Restores and SHA-256 verifies a `.tar.gz` backup archive into a fresh tenant `target_slug`.
    pub fn restore_tenant_backup(
        &self,
        target_slug: &str,
        archive_path: impl AsRef<Path>,
    ) -> ErpResult<(Arc<TenantDb>, TenantBackupManifest)> {
        validate_tenant_slug(target_slug)?;
        let archive = archive_path.as_ref();
        let meta = fs::symlink_metadata(archive)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(ErpError::Validation(format!(
                "backup archive must be a regular non-symlink file: '{}'",
                archive.display()
            )));
        }

        let raw = fs::read(archive)?;
        let extracted = decode_and_verify_backup_entries(&raw)?;
        let manifest: TenantBackupManifest = serde_json::from_slice(
            extracted
                .get("manifest.json")
                .ok_or_else(|| ErpError::Validation("tenant backup archive is missing manifest.json".into()))?,
        )
        .map_err(|e| ErpError::Validation(format!("corrupt manifest.json: {e}")))?;
        let sqlite_bytes = extracted.get(TENANT_DB_FILENAME).ok_or_else(|| {
            ErpError::Validation(format!(
                "backup archive missing '{TENANT_DB_FILENAME}'"
            ))
        })?;

        let dir = self.canon_tenants_dir.join(target_slug);
        let db_path = dir.join(TENANT_DB_FILENAME);

        let mut cache = self
            .cache
            .write()
            .map_err(|e| ErpError::Storage(format!("tenant cache write lock poisoned: {e}")))?;
        if cache.contains_key(target_slug) || db_path.exists() {
            return Err(ErpError::Validation(format!(
                "restore target tenant '{target_slug}' already exists"
            )));
        }

        reject_symlink_path(&dir, "restore target directory")?;
        if !dir.exists() {
            fs::create_dir(&dir)?;
        }
        set_private_dir_perms(&dir)?;
        let canon_dir = fs::canonicalize(&dir)?;
        if !canon_dir.starts_with(&self.canon_tenants_dir) {
            return Err(ErpError::Validation(format!(
                "restore target directory escapes registry boundary: '{}'",
                dir.display()
            )));
        }

        fs::write(&db_path, sqlite_bytes)?;
        set_private_file_perms(&db_path)?;

        // Restore verified extra tenant assets (attachments/**, files/**, vault_credentials.json).
        for rel in manifest.files_sha256.keys() {
            if rel == TENANT_DB_FILENAME || rel == "events.jsonl" {
                continue;
            }
            if !is_allowed_restore_asset_path(rel) {
                let _ = fs::remove_dir_all(&dir);
                return Err(ErpError::Validation(format!(
                    "disallowed restore asset path '{rel}' in backup manifest"
                )));
            }
            let Some(data) = extracted.get(rel) else {
                continue;
            };
            let target_path = canon_dir.join(rel);
            if let Some(parent) = target_path.parent() {
                if !parent.exists() {
                    fs::create_dir_all(parent)?;
                }
                let canon_parent = fs::canonicalize(parent)?;
                if !canon_parent.starts_with(&canon_dir) {
                    let _ = fs::remove_dir_all(&dir);
                    return Err(ErpError::Validation(format!(
                        "restore path escapes tenant directory: '{rel}'"
                    )));
                }
                // Harden all created subdirectories inside tenant dir.
                let mut cur = canon_parent.as_path();
                while cur != canon_dir && cur.starts_with(&canon_dir) {
                    set_private_dir_perms(cur)?;
                    match cur.parent() {
                        Some(p) => cur = p,
                        None => break,
                    }
                }
            }
            reject_symlink_path(&target_path, "restore asset file")?;
            fs::write(&target_path, data)?;
            set_private_file_perms(&target_path)?;
        }

        let db = TenantDb::open_with_pool_size(&db_path, self.reader_pool_size)?;
        let chain = db.verify_event_hash_chain()?;
        if !chain.issues.is_empty() {
            drop(db);
            let _ = fs::remove_dir_all(&dir);
            return Err(ErpError::Validation(format!(
                "backup archive failed event hash chain verification: {}",
                chain.issues.join("; ")
            )));
        }
        db.set_tenant_metadata(Some(target_slug), manifest.business_profile.as_deref())?;
        let stats = db.health_stats()?;
        if stats.event_count != manifest.event_count
            || stats.last_seq != manifest.last_seq
            || stats.schema_version != manifest.schema_version
        {
            drop(db);
            let _ = fs::remove_dir_all(&dir);
            return Err(ErpError::Validation(format!(
                "restored snapshot stats (events={}, last_seq={}, schema={}) do not match manifest (events={}, last_seq={}, schema={})",
                stats.event_count,
                stats.last_seq,
                stats.schema_version,
                manifest.event_count,
                manifest.last_seq,
                manifest.schema_version
            )));
        }

        let arc = Arc::new(db);
        cache.insert(target_slug.to_string(), Arc::clone(&arc));
        Ok((arc, manifest))
    }

    /// Validates, stages, snapshots the existing vault, and atomically restores a `.tar.gz`
    /// backup archive in place onto an existing tenant `slug`.
    pub fn restore_tenant_in_place(
        &self,
        slug: &str,
        archive_bytes: &[u8],
    ) -> ErpResult<InPlaceRestoreReport> {
        self.restore_tenant_in_place_verified(slug, archive_bytes, |_| Ok(()))
    }

    /// Validates archive checksums, SQLite integrity, the event hash chain, and `verify_staged`
    /// against the staged database before snapshotting and swapping it over live books.
    pub fn restore_tenant_in_place_verified<F>(
        &self,
        slug: &str,
        archive_bytes: &[u8],
        verify_staged: F,
    ) -> ErpResult<InPlaceRestoreReport>
    where
        F: FnOnce(&Path) -> ErpResult<()>,
    {
        validate_tenant_slug(slug)?;
        if archive_bytes.is_empty() {
            return Err(ErpError::Validation(
                "backup restore archive payload is empty".into(),
            ));
        }

        let extracted = decode_and_verify_backup_entries(archive_bytes)?;
        let sqlite_bytes = extracted.get(TENANT_DB_FILENAME).ok_or_else(|| {
            ErpError::Validation(format!(
                "backup archive missing required '{TENANT_DB_FILENAME}'"
            ))
        })?;
        if sqlite_bytes.len() < 16 || &sqlite_bytes[..16] != b"SQLite format 3\0" {
            return Err(ErpError::Validation(
                "backup workspace.sqlite does not have a valid SQLite 3 header".into(),
            ));
        }

        let _existing = self.open_tenant(slug)?;
        drop(_existing);

        let dir = self.tenant_dir(slug)?;
        let canon_dir = fs::canonicalize(&dir)?;
        if !canon_dir.starts_with(&self.canon_tenants_dir) {
            return Err(ErpError::Validation(
                "tenant directory escapes registry boundary".into(),
            ));
        }
        let db_path = self.tenant_db_path(slug)?;

        let nonce = Uuid::now_v7();
        let stage_bundle_dir = canon_dir.join(format!(".restore-stage-{nonce}"));
        let staging_path = stage_bundle_dir.join(TENANT_DB_FILENAME);
        let asset_roots = ["attachments", "files"];
        let mut staged_trees: Vec<(&'static str, PathBuf)> = Vec::new();
        let mut restored_attachments = 0usize;

        let stage_and_verify_result: ErpResult<()> = (|| {
            fs::create_dir_all(&stage_bundle_dir)?;
            set_private_dir_perms(&stage_bundle_dir)?;
            fs::write(&staging_path, sqlite_bytes)?;
            set_private_file_perms(&staging_path)?;

            let mut created_roots: BTreeMap<&'static str, PathBuf> = BTreeMap::new();
            for (rel, data) in &extracted {
                let Some(root_name) = asset_roots
                    .iter()
                    .copied()
                    .find(|root| rel.starts_with(&format!("{root}/")))
                else {
                    continue;
                };
                validate_backup_entry_name(rel)?;
                let sub_rel = rel
                    .strip_prefix(&format!("{root_name}/"))
                    .ok_or_else(|| ErpError::Validation(format!("invalid asset path '{rel}'")))?;
                let stage_root = match created_roots.get(root_name) {
                    Some(p) => p.clone(),
                    None => {
                        let dir = stage_bundle_dir.join(root_name);
                        fs::create_dir_all(&dir)?;
                        set_private_dir_perms(&dir)?;
                        created_roots.insert(root_name, dir.clone());
                        dir
                    }
                };
                let target_path = stage_root.join(sub_rel);
                let parent = target_path.parent().ok_or_else(|| {
                    ErpError::Validation(format!("restore asset '{rel}' has no parent directory"))
                })?;
                fs::create_dir_all(parent).map_err(|e| {
                    ErpError::Storage(format!(
                        "cannot create restore staging directory for '{rel}': {e}"
                    ))
                })?;
                let canon_stage = fs::canonicalize(&stage_root)?;
                let canon_parent = fs::canonicalize(parent)?;
                if !canon_parent.starts_with(&canon_stage) {
                    return Err(ErpError::Validation(format!(
                        "restore asset path escapes staging directory: '{rel}'"
                    )));
                }
                reject_symlink_path(&target_path, "restore asset file")?;
                fs::write(&target_path, data).map_err(|e| {
                    ErpError::Storage(format!(
                        "failed staging restore attachment '{rel}': {e}"
                    ))
                })?;
                set_private_file_perms(&target_path)?;
                restored_attachments += 1;
            }
            for (root_name, stage_root) in created_roots {
                staged_trees.push((root_name, stage_root));
            }

            {
                let conn =
                    Connection::open_with_flags(&staging_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                        .map_err(|e| {
                            ErpError::Validation(format!(
                                "backup workspace.sqlite could not be opened by SQLite: {e}"
                            ))
                        })?;
                let mut stmt = conn.prepare("PRAGMA integrity_check")?;
                let rows: Vec<String> = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                if rows.len() != 1 || !rows[0].eq_ignore_ascii_case("ok") {
                    return Err(ErpError::Validation(format!(
                        "backup workspace.sqlite failed PRAGMA integrity_check: {}",
                        rows.join("; ")
                    )));
                }
                let has_events: i64 = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'events')",
                    [],
                    |r| r.get(0),
                )?;
                if has_events == 0 {
                    return Err(ErpError::Validation(
                        "backup workspace.sqlite is missing the events table".into(),
                    ));
                }
                crate::event_chain::require_valid_event_hash_chain(&conn)?;
            }
            verify_staged(&staging_path)?;
            Ok(())
        })();
        if let Err(err) = stage_and_verify_result {
            let _ = fs::remove_dir_all(&stage_bundle_dir);
            return Err(err);
        }

        let pre_restore_dir = canon_dir.join(".pre-restore-backups");
        if let Err(err) = fs::create_dir_all(&pre_restore_dir) {
            let _ = fs::remove_dir_all(&stage_bundle_dir);
            return Err(err.into());
        }
        set_private_dir_perms(&pre_restore_dir)?;
        let snapshot_filename = format!(
            "pre-restore-{}-{}.tar.gz",
            Utc::now().format("%Y%m%dT%H%M%SZ"),
            &nonce.to_string()[..8]
        );
        let snapshot_path = pre_restore_dir.join(&snapshot_filename);
        let snapshot_report = match self.backup_tenant(slug, &snapshot_path) {
            Ok(report) => report,
            Err(err) => {
                let _ = fs::remove_dir_all(&stage_bundle_dir);
                return Err(err);
            }
        };

        if let Err(err) = self.evict_cached(slug) {
            let _ = fs::remove_dir_all(&stage_bundle_dir);
            return Err(err);
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", db_path.display()));
            if sidecar.exists() {
                let _ = fs::remove_file(&sidecar);
            }
        }

        // Atomically move live SQLite + supporting directories aside before swapping staged copies in,
        // so any failure restores the exact pre-restore set and surfaces any rollback failure explicitly.
        let prev_db_path = canon_dir.join(format!(".restore-prev-db-{nonce}.sqlite"));
        let mut moved_prev_db = false;
        let mut moved_prev_dirs: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut swapped_new_dirs: Vec<PathBuf> = Vec::new();

        let swap_result: ErpResult<()> = (|| {
            if db_path.exists() {
                fs::rename(&db_path, &prev_db_path)?;
                moved_prev_db = true;
            }
            for &root_name in &asset_roots {
                let live_dir = canon_dir.join(root_name);
                if live_dir.exists() {
                    reject_symlink_path(&live_dir, "live restore asset directory")?;
                    if fs::metadata(&live_dir)?.permissions().readonly() {
                        return Err(ErpError::Storage(format!(
                            "cannot replace read-only restore directory '{}'",
                            live_dir.display()
                        )));
                    }
                }
            }
            for &root_name in &asset_roots {
                let live_dir = canon_dir.join(root_name);
                if live_dir.exists() {
                    let prev_dir = canon_dir.join(format!(".restore-prev-{root_name}-{nonce}"));
                    fs::rename(&live_dir, &prev_dir)?;
                    moved_prev_dirs.push((live_dir, prev_dir));
                }
            }

            fs::rename(&staging_path, &db_path)?;
            set_private_file_perms(&db_path)?;

            for (root_name, stage_root) in &staged_trees {
                let live_dir = canon_dir.join(root_name);
                fs::rename(stage_root, &live_dir)?;
                set_private_dir_perms(&live_dir)?;
                swapped_new_dirs.push(live_dir);
            }
            Ok(())
        })();

        if let Err(swap_err) = swap_result {
            let mut rollback_errors: Vec<String> = Vec::new();
            for new_dir in swapped_new_dirs.iter().rev() {
                if new_dir.exists()
                    && let Err(e) = fs::remove_dir_all(new_dir)
                {
                    rollback_errors.push(format!("remove partial '{}': {e}", new_dir.display()));
                }
            }
            for (live_dir, prev_dir) in moved_prev_dirs.iter().rev() {
                if prev_dir.exists()
                    && let Err(e) = fs::rename(prev_dir, live_dir)
                {
                    rollback_errors.push(format!(
                        "restore '{}' from '{}': {e}",
                        live_dir.display(),
                        prev_dir.display()
                    ));
                }
            }
            if moved_prev_db && prev_db_path.exists() {
                if db_path.exists()
                    && let Err(e) = fs::remove_file(&db_path)
                {
                    rollback_errors.push(format!("remove partial db: {e}"));
                }
                if let Err(e) = fs::rename(&prev_db_path, &db_path) {
                    rollback_errors.push(format!("restore previous db: {e}"));
                } else if let Err(e) = set_private_file_perms(&db_path) {
                    rollback_errors.push(format!("chmod restored db: {e}"));
                }
            }
            let _ = fs::remove_dir_all(&stage_bundle_dir);

            let detail = if rollback_errors.is_empty() {
                format!("restore swap failed and rolled back cleanly: {swap_err}")
            } else {
                format!(
                    "restore swap failed ({swap_err}); rollback errors (use pre-restore snapshot '{}'): {}",
                    snapshot_path.display(),
                    rollback_errors.join("; ")
                )
            };
            return Err(ErpError::Storage(detail));
        }

        if moved_prev_db && prev_db_path.exists() {
            let _ = fs::remove_file(&prev_db_path);
        }
        for (_, prev_dir) in &moved_prev_dirs {
            if prev_dir.exists() {
                let _ = fs::remove_dir_all(prev_dir);
            }
        }
        let _ = fs::remove_dir_all(&stage_bundle_dir);

        let restored_db = self.open_tenant(slug)?;
        let stats = restored_db.health_stats()?;
        Ok(InPlaceRestoreReport {
            tenant: slug.to_string(),
            restored: true,
            integrity_check: "ok".to_string(),
            event_count: stats.event_count,
            last_seq: stats.last_seq,
            companies: stats.companies,
            business_profile: stats.business_profile,
            restored_attachments,
            pre_restore_snapshot: PreRestoreSnapshotInfo {
                filename: snapshot_filename,
                sha256: snapshot_report.archive_sha256,
                bytes: snapshot_report.archive_bytes,
            },
        })
    }

    /// Opens an ephemeral in-memory SQLite coordinator connection, attaches up to 10 tenant
    /// databases strictly read-only (`file:...?mode=ro` + `PRAGMA query_only = ON`), and runs
    /// `f(conn, &attached)` where each tuple in `attached` is `(tenant_slug, schema_alias)`
    /// (e.g. `("us_entity", "t_0")`, `("de_entity", "t_1")`) for cross-entity consolidation queries.
    pub fn read_only_attached_query<T>(
        &self,
        slugs: &[&str],
        f: impl FnOnce(&Connection, &[(String, String)]) -> ErpResult<T>,
    ) -> ErpResult<T> {
        if slugs.is_empty() {
            return Err(ErpError::Validation(
                "at least one tenant slug is required for read_only_attached_query".into(),
            ));
        }
        if slugs.len() > MAX_ATTACHED_TENANTS {
            return Err(ErpError::Validation(format!(
                "cannot attach {} tenants in one query (SQLite limit: {MAX_ATTACHED_TENANTS})",
                slugs.len()
            )));
        }

        let mut seen = BTreeSet::new();
        let mut resolved_paths = Vec::with_capacity(slugs.len());
        for &slug in slugs {
            if !seen.insert(slug) {
                return Err(ErpError::Validation(format!(
                    "duplicate tenant slug '{slug}' in read_only_attached_query"
                )));
            }
            let db_path = self.verified_existing_db_path(slug)?;
            resolved_paths.push((slug.to_string(), db_path));
        }

        let conn = Connection::open_with_flags(
            "file::memory:",
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(Duration::from_millis(5_000))?;

        let mut attached = Vec::with_capacity(resolved_paths.len());
        for (idx, (slug, db_path)) in resolved_paths.into_iter().enumerate() {
            let alias = format!("t_{idx}");
            let uri = sqlite_readonly_file_uri(&db_path);
            conn.execute(&format!("ATTACH DATABASE ?1 AS {alias}"), params![uri])?;
            attached.push((slug, alias));
        }

        conn.execute_batch("PRAGMA query_only = ON;")?;
        f(&conn, &attached)
    }

    fn verified_existing_db_path(&self, slug: &str) -> ErpResult<PathBuf> {
        validate_tenant_slug(slug)?;
        let dir = self.canon_tenants_dir.join(slug);
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(ErpError::Validation(format!(
                        "symlink or non-directory rejected for tenant '{slug}': '{}'",
                        dir.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ErpError::NotFound(format!("tenant '{slug}' not found")));
            }
            Err(e) => return Err(ErpError::Io(e)),
        }

        let canon_dir = fs::canonicalize(&dir)?;
        if !canon_dir.starts_with(&self.canon_tenants_dir) {
            return Err(ErpError::Validation(format!(
                "tenant directory escapes registry boundary: '{}'",
                dir.display()
            )));
        }

        let db_path = canon_dir.join(TENANT_DB_FILENAME);
        validate_db_and_sidecars_no_symlink(&db_path)?;
        if !db_path.exists() {
            return Err(ErpError::NotFound(format!(
                "tenant database not found for '{slug}' at '{}'",
                db_path.display()
            )));
        }

        let canon_db = fs::canonicalize(&db_path)?;
        if !canon_db.starts_with(&canon_dir) {
            return Err(ErpError::Validation(format!(
                "tenant database path escapes tenant directory: '{}'",
                db_path.display()
            )));
        }
        Ok(canon_db)
    }
}

fn sqlite_readonly_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 16);
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            _ => encoded.push(ch),
        }
    }
    if encoded.starts_with('/') {
        format!("file:{encoded}?mode=ro")
    } else {
        format!("file:/{encoded}?mode=ro")
    }
}

fn is_allowed_restore_asset_path(rel: &str) -> bool {
    rel == "vault_credentials.json"
        || rel.starts_with("attachments/")
        || rel.starts_with("files/")
}

fn collect_backup_tree(
    tenant_root: &Path,
    cur_dir: &Path,
    rel_prefix: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> ErpResult<()> {
    let meta = fs::symlink_metadata(cur_dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(ErpError::Validation(format!(
            "symlink or non-directory rejected during tenant backup: '{}'",
            cur_dir.display()
        )));
    }
    let canon_root = fs::canonicalize(tenant_root)?;
    let canon_cur = fs::canonicalize(cur_dir)?;
    if !canon_cur.starts_with(&canon_root) {
        return Err(ErpError::Validation(format!(
            "backup subtree escapes tenant directory: '{}'",
            cur_dir.display()
        )));
    }
    for entry in fs::read_dir(cur_dir)? {
        let entry = entry?;
        let path = entry.path();
        let entry_meta = fs::symlink_metadata(&path)?;
        if entry_meta.file_type().is_symlink() {
            return Err(ErpError::Validation(format!(
                "symlink rejected during tenant backup: '{}'",
                path.display()
            )));
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if name.starts_with(".backup-")
            || name.ends_with(".tmp")
            || name.ends_with("-wal")
            || name.ends_with("-shm")
            || name.ends_with("-journal")
        {
            continue;
        }
        let rel = format!("{rel_prefix}/{name}");
        if entry_meta.is_dir() {
            collect_backup_tree(tenant_root, &path, &rel, out)?;
        } else if entry_meta.is_file() {
            validate_backup_entry_name(&rel)?;
            out.insert(rel, fs::read(&path)?);
        }
    }
    Ok(())
}

// ============================================================================
// Pure-Rust POSIX ustar TAR + RFC 1952/1951 GZIP Codec (Zero External Crates)
// ============================================================================

fn split_ustar_name(name: &str) -> ErpResult<(&str, &str)> {
    if name.len() <= 100 {
        return Ok(("", name));
    }
    // POSIX ustar splits long paths at '/' into prefix (<= 155 bytes) and name (<= 100 bytes).
    for (idx, ch) in name.char_indices().rev() {
        if ch == '/' {
            let prefix = &name[..idx];
            let suffix = &name[idx + 1..];
            if !prefix.is_empty() && !suffix.is_empty() && prefix.len() <= 155 && suffix.len() <= 100
            {
                return Ok((prefix, suffix));
            }
        }
    }
    Err(ErpError::Validation(format!(
        "archive entry path exceeds POSIX ustar limits: '{name}'"
    )))
}

fn validate_backup_entry_name(name: &str) -> ErpResult<()> {
    if name.is_empty()
        || name.len() > 255
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ErpError::Validation(format!(
            "unsafe archive entry path '{name}'"
        )));
    }
    let _ = split_ustar_name(name)?;
    Ok(())
}

fn write_octal(slot: &mut [u8], value: u64) {
    let width = slot.len() - 1;
    let formatted = format!("{value:0width$o}");
    let bytes = formatted.as_bytes();
    let start = bytes.len().saturating_sub(width);
    slot[..width].copy_from_slice(&bytes[start..]);
    slot[width] = 0;
}

fn encode_ustar(files: &[(&str, &[u8])]) -> ErpResult<Vec<u8>> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut tar = Vec::new();

    for (name, data) in files {
        validate_backup_entry_name(name)?;
        let (prefix, short_name) = split_ustar_name(name)?;
        let mut header = [0u8; 512];
        header[..short_name.len()].copy_from_slice(short_name.as_bytes());
        write_octal(&mut header[100..108], 0o600);
        write_octal(&mut header[108..116], 0);
        write_octal(&mut header[116..124], 0);
        write_octal(&mut header[124..136], data.len() as u64);
        write_octal(&mut header[136..148], now_secs);
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        if !prefix.is_empty() {
            header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        }

        let chksum: u32 = header.iter().map(|&b| b as u32).sum();
        let chk_str = format!("{chksum:06o}\0 ");
        header[148..156].copy_from_slice(chk_str.as_bytes());

        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar.resize(tar.len() + (512 - rem), 0);
        }
    }

    // POSIX ustar end-of-archive marker: two 512-byte zero blocks.
    tar.resize(tar.len() + 1024, 0);
    Ok(tar)
}

fn decode_ustar(tar: &[u8]) -> ErpResult<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut pos = 0usize;

    while pos + 512 <= tar.len() {
        let header = &tar[pos..pos + 512];
        pos += 512;
        if header.iter().all(|&b| b == 0) {
            break;
        }

        // Verify POSIX tar header checksum.
        let stored_chk_str = std::str::from_utf8(&header[148..156])
            .map_err(|_| ErpError::Validation("invalid tar header checksum UTF-8".into()))?
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let stored_chk = u32::from_str_radix(stored_chk_str, 8).map_err(|e| {
            ErpError::Validation(format!("invalid tar checksum '{stored_chk_str}': {e}"))
        })?;
        let computed_chk: u32 = header
            .iter()
            .enumerate()
            .map(|(i, &b)| if (148..156).contains(&i) { b' ' as u32 } else { b as u32 })
            .sum();
        if stored_chk != computed_chk {
            return Err(ErpError::Validation(format!(
                "corrupt tar header checksum: stored {stored_chk:o}, computed {computed_chk:o}"
            )));
        }

        let typeflag = header[156];
        if typeflag != b'0' && typeflag != 0 {
            return Err(ErpError::Validation(format!(
                "unsupported tar entry typeflag '{typeflag}'"
            )));
        }

        let name_end = header[..100]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(100);
        let short_name = std::str::from_utf8(&header[..name_end])
            .map_err(|_| ErpError::Validation("invalid UTF-8 tar entry filename".into()))?;
        let prefix_end = header[345..500]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(155);
        let prefix = std::str::from_utf8(&header[345..345 + prefix_end])
            .map_err(|_| ErpError::Validation("invalid UTF-8 tar entry prefix".into()))?;
        let name = if prefix.is_empty() {
            short_name.to_string()
        } else {
            format!("{prefix}/{short_name}")
        };
        validate_backup_entry_name(&name)?;

        let size_raw = std::str::from_utf8(&header[124..136])
            .map_err(|_| ErpError::Validation("invalid tar size header".into()))?
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let size = u64::from_str_radix(size_raw, 8)
            .map_err(|e| ErpError::Validation(format!("invalid octal tar size '{size_raw}': {e}")))?
            as usize;

        if pos + size > tar.len() {
            return Err(ErpError::Validation(format!(
                "truncated tar entry '{name}'"
            )));
        }

        if out.contains_key(&name) {
            return Err(ErpError::Validation(format!(
                "duplicate tar entry '{name}'"
            )));
        }

        let data = tar[pos..pos + size].to_vec();
        let padded = size.div_ceil(512) * 512;
        pos = pos.saturating_add(padded);
        out.insert(name, data);
    }

    Ok(out)
}

/// IEEE 802.3 CRC-32 used in RFC 1952 GZIP trailers.
pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

/// Encodes `raw` into a standard RFC 1952 GZIP stream using RFC 1951 stored DEFLATE blocks.
/// Readable by standard `gunzip`, `tar -xzf`, `flate2`, and [`gzip_decompress`].
fn gzip_compress_stored(raw: &[u8]) -> Vec<u8> {
    let block_count = if raw.is_empty() {
        1
    } else {
        raw.len().div_ceil(u16::MAX as usize)
    };
    let mut out = Vec::with_capacity(10 + raw.len() + block_count * 5 + 8);

    // RFC 1952 10-byte header: ID1, ID2, CM=deflate, FLG=0, MTIME=0, XFL=0, OS=unknown.
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);

    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let end = (offset + u16::MAX as usize).min(raw.len());
            let is_final = end == raw.len();
            let len = (end - offset) as u16;
            let nlen = !len;
            out.push(if is_final { 0x01 } else { 0x00 });
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(&raw[offset..end]);
            offset = end;
        }
    }

    let crc = crc32_ieee(raw);
    let isize_val = raw.len() as u32;
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&isize_val.to_le_bytes());
    out
}

/// Decodes any standard RFC 1952 GZIP stream (stored or compressed DEFLATE blocks) and verifies
/// header magic, CRC-32, and ISIZE via `flate2`.
fn gzip_decompress(gz: &[u8]) -> ErpResult<Vec<u8>> {
    use std::io::Read;
    if gz.len() < 18 {
        return Err(ErpError::Validation("gzip archive too short".into()));
    }
    if gz[0] != 0x1f || gz[1] != 0x8b || gz[2] != 0x08 {
        return Err(ErpError::Validation(
            "invalid gzip magic header or compression method".into(),
        ));
    }
    let mut decoder = flate2::read::GzDecoder::new(gz);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| ErpError::Validation(format!("corrupt gzip stream: {e}")))?;
    Ok(out)
}

pub(crate) fn encode_tar_gz(files: &[(&str, &[u8])]) -> ErpResult<Vec<u8>> {
    let tar = encode_ustar(files)?;
    Ok(gzip_compress_stored(&tar))
}

fn decode_and_verify_backup_entries(
    archive_bytes: &[u8],
) -> ErpResult<BTreeMap<String, Vec<u8>>> {
    let extracted = decode_tar_gz(archive_bytes)?;
    let manifest_bytes = extracted.get("manifest.json").ok_or_else(|| {
        ErpError::Validation("backup archive missing required 'manifest.json'".into())
    })?;
    let manifest: TenantBackupManifest = serde_json::from_slice(manifest_bytes)
        .map_err(|e| ErpError::Validation(format!("corrupt manifest.json: {e}")))?;
    if manifest.format_version != TENANT_BACKUP_FORMAT_VERSION {
        return Err(ErpError::Validation(format!(
            "unsupported tenant backup format version {}",
            manifest.format_version
        )));
    }
    if !manifest.files_sha256.contains_key(TENANT_DB_FILENAME) {
        return Err(ErpError::Validation(format!(
            "backup manifest missing required SHA-256 checksum for '{TENANT_DB_FILENAME}'"
        )));
    }
    for rel in extracted.keys() {
        if rel == "manifest.json" {
            continue;
        }
        validate_backup_entry_name(rel)?;
        if !manifest.files_sha256.contains_key(rel) {
            return Err(ErpError::Validation(format!(
                "backup archive file '{rel}' is not covered by manifest.json files_sha256"
            )));
        }
    }
    for (rel, expected_sha) in &manifest.files_sha256 {
        validate_backup_entry_name(rel)?;
        let data = extracted.get(rel).ok_or_else(|| {
            ErpError::Validation(format!("backup archive missing manifest entry '{rel}'"))
        })?;
        let actual_sha = sha256_hex(data);
        if &actual_sha != expected_sha {
            return Err(ErpError::Validation(format!(
                "SHA-256 mismatch for '{rel}': expected {expected_sha}, got {actual_sha}"
            )));
        }
    }
    Ok(extracted)
}

/// Verifies backup archive manifest checksums and stages `workspace.sqlite` together with all
/// archived `attachments/` and `files/` assets into `dest_dir`, returning the staged SQLite path.
pub fn stage_verified_backup_bundle(archive_bytes: &[u8], dest_dir: &Path) -> ErpResult<PathBuf> {
    if archive_bytes.is_empty() {
        return Err(ErpError::Validation("backup archive is empty".into()));
    }
    let extracted = decode_and_verify_backup_entries(archive_bytes)?;
    let manifest_bytes = extracted.get("manifest.json").ok_or_else(|| {
        ErpError::Validation("backup archive missing required 'manifest.json'".into())
    })?;
    let manifest: TenantBackupManifest = serde_json::from_slice(manifest_bytes).map_err(|e| {
        ErpError::Validation(format!("backup manifest.json could not be parsed: {e}"))
    })?;
    let sqlite_bytes = extracted.get(TENANT_DB_FILENAME).ok_or_else(|| {
        ErpError::Validation(format!(
            "backup archive missing required '{TENANT_DB_FILENAME}'"
        ))
    })?;
    if sqlite_bytes.len() < 16 || &sqlite_bytes[..16] != b"SQLite format 3\0" {
        return Err(ErpError::Validation(
            "backup workspace.sqlite does not have a valid SQLite 3 header".into(),
        ));
    }
    fs::create_dir_all(dest_dir)?;
    let canon_dest = fs::canonicalize(dest_dir)?;
    let sqlite_path = canon_dest.join(TENANT_DB_FILENAME);
    fs::write(&sqlite_path, sqlite_bytes)?;
    set_private_file_perms(&sqlite_path)?;
    let staged_db = TenantDb::open_read_only(&sqlite_path)?;
    let chain = staged_db.verify_event_hash_chain()?;
    if !chain.issues.is_empty() {
        return Err(ErpError::Validation(format!(
            "backup archive failed event hash chain verification: {}",
            chain.issues.join("; ")
        )));
    }
    let stats = staged_db.health_stats()?;
    if stats.event_count != manifest.event_count
        || stats.last_seq != manifest.last_seq
        || stats.schema_version != manifest.schema_version
    {
        return Err(ErpError::Validation(format!(
            "backup snapshot stats (events={}, last_seq={}, schema={}) do not match manifest (events={}, last_seq={}, schema={})",
            stats.event_count,
            stats.last_seq,
            stats.schema_version,
            manifest.event_count,
            manifest.last_seq,
            manifest.schema_version
        )));
    }
    drop(staged_db);
    for (rel, data) in &extracted {
        if !rel.starts_with("attachments/") && !rel.starts_with("files/") {
            continue;
        }
        validate_backup_entry_name(rel)?;
        let target = canon_dest.join(rel);
        let parent = target.parent().ok_or_else(|| {
            ErpError::Validation(format!("backup asset '{rel}' has no parent directory"))
        })?;
        fs::create_dir_all(parent)?;
        if !fs::canonicalize(parent)?.starts_with(&canon_dest) {
            return Err(ErpError::Validation(format!(
                "backup asset path escapes staging directory: '{rel}'"
            )));
        }
        reject_symlink_path(&target, "staged backup asset")?;
        fs::write(&target, data)?;
        set_private_file_perms(&target)?;
    }
    Ok(sqlite_path)
}

/// Verifies backup archive manifest checksums and extracts `workspace.sqlite` bytes.
pub fn extract_verified_backup_sqlite(archive_bytes: &[u8]) -> ErpResult<Vec<u8>> {
    if archive_bytes.is_empty() {
        return Err(ErpError::Validation("backup archive is empty".into()));
    }
    let mut extracted = decode_and_verify_backup_entries(archive_bytes)?;
    let sqlite_bytes = extracted.remove(TENANT_DB_FILENAME).ok_or_else(|| {
        ErpError::Validation(format!(
            "backup archive missing required '{TENANT_DB_FILENAME}'"
        ))
    })?;
    if sqlite_bytes.len() < 16 || &sqlite_bytes[..16] != b"SQLite format 3\0" {
        return Err(ErpError::Validation(
            "backup workspace.sqlite does not have a valid SQLite 3 header".into(),
        ));
    }
    Ok(sqlite_bytes)
}

pub(crate) fn decode_tar_gz(gz_bytes: &[u8]) -> ErpResult<BTreeMap<String, Vec<u8>>> {
    let tar = gzip_decompress(gz_bytes)?;
    decode_ustar(&tar)
}
