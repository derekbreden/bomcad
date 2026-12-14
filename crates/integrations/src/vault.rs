#![forbid(unsafe_code)]
//! Encrypted per-tenant credential vault (`AES-256-GCM` + `HKDF-SHA256`).
//!
//! Security guarantees:
//! - `#![forbid(unsafe_code)]` across the entire module.
//! - Each tenant derives an isolated 256-bit Data Encryption Key (DEK) via `HKDF-SHA256` from
//!   the operator's 32-byte [`MasterKey`], a random per-tenant 32-byte salt, and domain-separated
//!   info binding the validated tenant slug (`bomcad.vault.v1.tenant-dek:<tenant_slug>`).
//! - Every credential write generates a fresh random 96-bit nonce via `OsRng` and binds
//!   `(format_version, tenant_slug, provider, account_label, key_version)` as AES-256-GCM
//!   Associated Authenticated Data (AAD), preventing ciphertext swapping across tenants,
//!   providers, accounts, or key versions.
//! - Ciphertext envelopes are persisted atomically to `<tenant_dir>/vault_credentials.json`
//!   with `0o600` file permissions (and `0o700` directory permissions) on Unix, rejecting
//!   symlinks at both the directory and file level.
//! - Plaintext secrets are NEVER written to disk, SQLite, JSON, `Debug` output, or HTTP
//!   responses; public APIs return redacted [`CredentialMetadata`] summaries only.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{Ordering, compiler_fence};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_platform_db::validate_tenant_slug;
use chrono::{DateTime, Utc};
use hkdf::Hkdf;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

/// Canonical filename for per-tenant encrypted credentials inside `<tenant_dir>/`.
pub const VAULT_FILENAME: &str = "vault_credentials.json";

/// Environment variable supplying 32-byte master key material (64 hex chars or 32-byte base64).
pub const ENV_VAULT_MASTER_KEY: &str = "BOMCAD_VAULT_MASTER_KEY";

const VAULT_FORMAT_VERSION: u32 = 1;
const KDF_NAME: &str = "hkdf-sha256";
const CIPHER_NAME: &str = "aes-256-gcm";
const NONCE_LEN: usize = 12;
const SALT_LEN: usize = 32;
const KEY_LEN: usize = 32;

/// Errors returned by [`TenantCredentialVault`] operations.
#[derive(Debug, Error)]
pub enum VaultError {
    #[error("invalid vault input: {0}")]
    Validation(String),
    #[error("vault master key missing or invalid: {0}")]
    InvalidMasterKey(String),
    #[error("vault encryption failed")]
    EncryptionFailed,
    #[error("vault decryption or authentication failed (wrong key or tampered ciphertext/AAD)")]
    DecryptionFailed,
    #[error("vault file integrity error: {0}")]
    Integrity(String),
    #[error("vault I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("vault serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

pub type VaultResult<T> = Result<T, VaultError>;

/// 256-bit operator master key used to derive isolated per-tenant AES-256-GCM subkeys via HKDF-SHA256.
///
/// Custom [`fmt::Debug`] always redacts key bytes; [`Drop`] overwrites key memory with zeros.
#[derive(Clone, PartialEq, Eq)]
pub struct MasterKey {
    bytes: [u8; KEY_LEN],
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        for b in &mut self.bytes {
            *b = 0;
        }
        compiler_fence(Ordering::SeqCst);
    }
}

impl MasterKey {
    /// Wraps 32 bytes of high-entropy key material, rejecting the all-zero key.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> VaultResult<Self> {
        if bytes.iter().all(|&b| b == 0) {
            return Err(VaultError::InvalidMasterKey(
                "all-zero master key is rejected".into(),
            ));
        }
        Ok(Self { bytes })
    }

    /// Generates a fresh cryptographically random 256-bit master key from `OsRng`.
    pub fn generate() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        loop {
            OsRng.fill_bytes(&mut bytes);
            if bytes.iter().any(|&b| b != 0) {
                return Self { bytes };
            }
        }
    }

    /// Decodes a 64-character hexadecimal master key.
    pub fn from_hex(raw: &str) -> VaultResult<Self> {
        let trimmed = raw.trim();
        let decoded = hex::decode(trimmed)
            .map_err(|_| VaultError::InvalidMasterKey("malformed hex master key".into()))?;
        let arr: [u8; KEY_LEN] = decoded.try_into().map_err(|_| {
            VaultError::InvalidMasterKey(format!(
                "hex master key must decode to exactly {KEY_LEN} bytes"
            ))
        })?;
        Self::from_bytes(arr)
    }

    /// Decodes a standard base64-encoded 32-byte master key.
    pub fn from_base64(raw: &str) -> VaultResult<Self> {
        let trimmed = raw.trim();
        let decoded = BASE64
            .decode(trimmed)
            .map_err(|_| VaultError::InvalidMasterKey("malformed base64 master key".into()))?;
        let arr: [u8; KEY_LEN] = decoded.try_into().map_err(|_| {
            VaultError::InvalidMasterKey(format!(
                "base64 master key must decode to exactly {KEY_LEN} bytes"
            ))
        })?;
        Self::from_bytes(arr)
    }

    /// Derives a 256-bit master key from a high-entropy operator secret + domain salt via HKDF-SHA256.
    pub fn from_passphrase(passphrase: &str, domain_salt: &[u8]) -> VaultResult<Self> {
        if passphrase.trim().len() < 16 {
            return Err(VaultError::InvalidMasterKey(
                "master key passphrase must be at least 16 characters".into(),
            ));
        }
        let hk = Hkdf::<Sha256>::new(Some(domain_salt), passphrase.as_bytes());
        let mut okm = [0u8; KEY_LEN];
        hk.expand(b"bomcad.vault.v1.master-key", &mut okm)
            .map_err(|_| VaultError::InvalidMasterKey("HKDF expansion failed".into()))?;
        Self::from_bytes(okm)
    }

    /// Parses a master key string from `hex:<64hex>`, `base64:<b64>`, bare 64-char hex, or 32-byte base64.
    pub fn parse_encoded(raw: &str) -> VaultResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(VaultError::InvalidMasterKey("master key is empty".into()));
        }
        if let Some(rest) = trimmed.strip_prefix("hex:") {
            return Self::from_hex(rest);
        }
        if let Some(rest) = trimmed.strip_prefix("base64:") {
            return Self::from_base64(rest);
        }
        if trimmed.len() == KEY_LEN * 2 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Self::from_hex(trimmed);
        }
        Self::from_base64(trimmed)
    }

    /// Loads the master key from [`ENV_VAULT_MASTER_KEY`], failing closed if unset or malformed.
    pub fn from_env() -> VaultResult<Self> {
        let raw = std::env::var(ENV_VAULT_MASTER_KEY).map_err(|_| {
            VaultError::InvalidMasterKey(format!(
                "environment variable {ENV_VAULT_MASTER_KEY} is not set"
            ))
        })?;
        Self::parse_encoded(&raw)
    }

    /// Loads an encoded master key from a private key file (refusing symlinks).
    pub fn from_key_file(path: impl AsRef<Path>) -> VaultResult<Self> {
        let path = path.as_ref();
        reject_symlink(path, "master key file")?;
        let raw = fs::read_to_string(path)?;
        Self::parse_encoded(&raw)
    }

    /// Loads the vault master key from `BOMCAD_VAULT_MASTER_KEY`, or loads/creates
    /// `<root>/.vault_master.key` with `0o600` permissions on Unix.
    pub fn load_or_create_in_dir(root: &Path) -> VaultResult<Self> {
        if std::env::var_os(ENV_VAULT_MASTER_KEY).is_some() {
            return Self::from_env();
        }
        let key_path = root.join(".vault_master.key");
        if key_path.exists() {
            return Self::from_key_file(&key_path);
        }

        fs::create_dir_all(root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
        }

        let master_key = Self::generate();
        let hex_encoded = hex::encode(master_key.as_bytes());
        let tmp_path = root.join(format!(".vault_master.key.{}.tmp", Uuid::now_v7()));
        let write_res: std::io::Result<()> = (|| {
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
            return Err(VaultError::Io(err));
        }

        if key_path.exists() {
            let _ = fs::remove_file(&tmp_path);
            return Self::from_key_file(&key_path);
        }
        fs::rename(&tmp_path, &key_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
        }
        Ok(master_key)
    }

    pub(crate) fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

/// Derived 256-bit per-tenant AES-256-GCM subkey (wiped on drop, redacted in `Debug`).
struct TenantSubkey {
    bytes: [u8; KEY_LEN],
}

impl fmt::Debug for TenantSubkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TenantSubkey([REDACTED])")
    }
}

impl Drop for TenantSubkey {
    fn drop(&mut self) {
        for b in &mut self.bytes {
            *b = 0;
        }
        compiler_fence(Ordering::SeqCst);
    }
}

/// Derives an isolated 256-bit AES-256-GCM subkey for `tenant_slug` using `HKDF-SHA256`.
fn derive_tenant_subkey(
    master_key: &MasterKey,
    tenant_slug: &str,
    tenant_salt: &[u8; SALT_LEN],
) -> VaultResult<TenantSubkey> {
    validate_tenant_slug(tenant_slug).map_err(|e| VaultError::Validation(e.to_string()))?;
    let hk = Hkdf::<Sha256>::new(Some(tenant_salt), master_key.as_bytes());
    let info = format!("bomcad.vault.v1.tenant-dek:{tenant_slug}");
    let mut okm = [0u8; KEY_LEN];
    hk.expand(info.as_bytes(), &mut okm)
        .map_err(|_| VaultError::EncryptionFailed)?;
    Ok(TenantSubkey { bytes: okm })
}

/// Plaintext structured credential payload held transiently in memory.
///
/// Custom [`fmt::Debug`] NEVER prints field values or raw tokens.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialSecret {
    pub fields: BTreeMap<String, String>,
}

impl fmt::Debug for CredentialSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "CredentialSecret([REDACTED; {} fields])",
            self.fields.len()
        )
    }
}

impl CredentialSecret {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_map(fields: BTreeMap<String, String>) -> Self {
        Self { fields }
    }

    pub fn from_api_key(api_key: impl Into<String>) -> Self {
        Self::new().with_field("api_key", api_key)
    }

    pub fn from_token(access_token: impl Into<String>) -> Self {
        Self::new().with_field("access_token", access_token)
    }

    pub fn with_field(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }
}

/// Redacted public summary of a stored credential — safe for HTTP API responses and `Debug` logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialMetadata {
    pub provider: String,
    pub account_label: String,
    pub fingerprint_sha256_prefix: String,
    pub key_version: u32,
    pub updated_at: DateTime<Utc>,
    pub configured: bool,
}

/// Summary returned by [`TenantCredentialVault::rotate_master_key`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotationReport {
    pub tenant_slug: String,
    pub old_key_version: u32,
    pub new_key_version: u32,
    pub rotated_credentials: usize,
    pub rotated_at: DateTime<Utc>,
}

/// Standalone encrypted blob envelope suitable for storing inside a `TenantDb` SQLite column
/// without ever writing plaintext secrets to SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedBlob {
    pub format_version: u32,
    pub tenant_slug: String,
    pub context: String,
    pub kdf: String,
    pub cipher: String,
    pub salt_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

/// Encrypts an arbitrary secret payload into a self-contained [`EncryptedBlob`] bound to
/// `(tenant_slug, context)` via HKDF-SHA256 + AES-256-GCM.
pub fn seal_blob(
    master_key: &MasterKey,
    tenant_slug: &str,
    context: &str,
    secret: &CredentialSecret,
) -> VaultResult<EncryptedBlob> {
    let context = validate_label(context, "context")?;
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let subkey = derive_tenant_subkey(master_key, tenant_slug, &salt)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);

    let aad = format!("v{VAULT_FORMAT_VERSION}|blob|tenant={tenant_slug}|context={context}");
    let mut plaintext = serde_json::to_vec(secret)?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&subkey.bytes));
    let ct_res = cipher.encrypt(
        Nonce::from_slice(&nonce_bytes),
        Payload {
            msg: &plaintext,
            aad: aad.as_bytes(),
        },
    );
    wipe_bytes(&mut plaintext);
    let ciphertext = ct_res.map_err(|_| VaultError::EncryptionFailed)?;

    Ok(EncryptedBlob {
        format_version: VAULT_FORMAT_VERSION,
        tenant_slug: tenant_slug.to_string(),
        context,
        kdf: KDF_NAME.to_string(),
        cipher: CIPHER_NAME.to_string(),
        salt_b64: BASE64.encode(salt),
        nonce_b64: BASE64.encode(nonce_bytes),
        ciphertext_b64: BASE64.encode(ciphertext),
    })
}

/// Decrypts and authenticates an [`EncryptedBlob`], verifying `tenant_slug`, `context`, and GCM tag.
pub fn open_blob(
    master_key: &MasterKey,
    expected_tenant_slug: &str,
    expected_context: &str,
    blob: &EncryptedBlob,
) -> VaultResult<CredentialSecret> {
    if blob.format_version != VAULT_FORMAT_VERSION
        || blob.kdf != KDF_NAME
        || blob.cipher != CIPHER_NAME
    {
        return Err(VaultError::Integrity(
            "unsupported encrypted blob format or cipher".into(),
        ));
    }
    if blob.tenant_slug != expected_tenant_slug || blob.context != expected_context {
        return Err(VaultError::DecryptionFailed);
    }
    let salt: [u8; SALT_LEN] = BASE64
        .decode(&blob.salt_b64)
        .map_err(|_| VaultError::DecryptionFailed)?
        .try_into()
        .map_err(|_| VaultError::DecryptionFailed)?;
    let nonce_bytes: [u8; NONCE_LEN] = BASE64
        .decode(&blob.nonce_b64)
        .map_err(|_| VaultError::DecryptionFailed)?
        .try_into()
        .map_err(|_| VaultError::DecryptionFailed)?;
    let ciphertext = BASE64
        .decode(&blob.ciphertext_b64)
        .map_err(|_| VaultError::DecryptionFailed)?;

    let subkey = derive_tenant_subkey(master_key, expected_tenant_slug, &salt)?;
    let aad = format!(
        "v{VAULT_FORMAT_VERSION}|blob|tenant={expected_tenant_slug}|context={expected_context}"
    );
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&subkey.bytes));
    let mut plaintext = cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| VaultError::DecryptionFailed)?;
    let parsed = serde_json::from_slice::<CredentialSecret>(&plaintext);
    wipe_bytes(&mut plaintext);
    parsed.map_err(|_| VaultError::DecryptionFailed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredVaultEntry {
    provider: String,
    account_label: String,
    nonce_b64: String,
    ciphertext_b64: String,
    fingerprint_sha256_prefix: String,
    key_version: u32,
    updated_at: DateTime<Utc>,
}

impl StoredVaultEntry {
    fn to_metadata(&self) -> CredentialMetadata {
        CredentialMetadata {
            provider: self.provider.clone(),
            account_label: self.account_label.clone(),
            fingerprint_sha256_prefix: self.fingerprint_sha256_prefix.clone(),
            key_version: self.key_version,
            updated_at: self.updated_at,
            configured: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultFileEnvelope {
    format_version: u32,
    tenant_slug: String,
    kdf: String,
    cipher: String,
    key_version: u32,
    tenant_salt_b64: String,
    entries: BTreeMap<String, StoredVaultEntry>,
}

/// Encrypted per-tenant credential vault stored at `<tenant_dir>/vault_credentials.json`.
pub struct TenantCredentialVault {
    tenant_dir: PathBuf,
    vault_path: PathBuf,
    tenant_slug: String,
    master_key: MasterKey,
    io_lock: RwLock<()>,
}

impl fmt::Debug for TenantCredentialVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantCredentialVault")
            .field("tenant_slug", &self.tenant_slug)
            .field("master_key", &"[REDACTED]")
            .finish()
    }
}

impl TenantCredentialVault {
    /// Opens (or prepares to create on first write) the isolated credential vault for `tenant_slug`
    /// under `tenant_dir`.
    pub fn open(
        tenant_dir: impl AsRef<Path>,
        tenant_slug: impl Into<String>,
        master_key: MasterKey,
    ) -> VaultResult<Self> {
        let tenant_slug = tenant_slug.into();
        validate_tenant_slug(&tenant_slug).map_err(|e| VaultError::Validation(e.to_string()))?;

        let tenant_dir = tenant_dir.as_ref().to_path_buf();
        reject_symlink(&tenant_dir, "tenant vault directory")?;
        if !tenant_dir.exists() {
            fs::create_dir_all(&tenant_dir)?;
        }
        set_private_dir_perms(&tenant_dir)?;

        let vault_path = tenant_dir.join(VAULT_FILENAME);
        reject_symlink(&vault_path, "vault credentials file")?;

        Ok(Self {
            tenant_dir,
            vault_path,
            tenant_slug,
            master_key,
            io_lock: RwLock::new(()),
        })
    }

    pub fn tenant_slug(&self) -> &str {
        &self.tenant_slug
    }

    pub fn vault_path(&self) -> &Path {
        &self.vault_path
    }

    /// Encrypts and atomically persists a credential under `(provider, account_label)`.
    ///
    /// Returns redacted [`CredentialMetadata`] — NEVER plaintext secret material.
    pub fn put_credential(
        &self,
        provider: &str,
        account_label: &str,
        secret: &CredentialSecret,
    ) -> VaultResult<CredentialMetadata> {
        let provider = validate_label(provider, "provider")?;
        let account_label = validate_label(account_label, "account_label")?;
        if secret.is_empty() {
            return Err(VaultError::Validation(
                "credential secret must contain at least one field".into(),
            ));
        }

        let _guard = self
            .io_lock
            .write()
            .map_err(|_| VaultError::Integrity("vault lock poisoned".into()))?;

        let mut env = self.load_or_init_envelope()?;
        let salt = decode_salt(&env.tenant_salt_b64)?;
        let subkey = derive_tenant_subkey(&self.master_key, &self.tenant_slug, &salt)?;
        let entry = encrypt_entry(
            &subkey,
            &self.tenant_slug,
            &provider,
            &account_label,
            env.key_version,
            secret,
        )?;
        let meta = entry.to_metadata();
        env.entries.insert(entry_key(&provider, &account_label), entry);
        self.write_envelope_atomic(&env)?;
        Ok(meta)
    }

    /// Decrypts and authenticates the stored credential for `(provider, account_label)`.
    ///
    /// Returns `Ok(None)` if not configured, or `Err(VaultError::DecryptionFailed)` on wrong key
    /// or any ciphertext/nonce/AAD tampering.
    pub fn get_credential(
        &self,
        provider: &str,
        account_label: &str,
    ) -> VaultResult<Option<CredentialSecret>> {
        let provider = validate_label(provider, "provider")?;
        let account_label = validate_label(account_label, "account_label")?;

        let _guard = self
            .io_lock
            .read()
            .map_err(|_| VaultError::Integrity("vault lock poisoned".into()))?;

        let Some(env) = self.load_existing_envelope()? else {
            return Ok(None);
        };
        let key = entry_key(&provider, &account_label);
        let Some(entry) = env.entries.get(&key) else {
            return Ok(None);
        };
        if entry.provider != provider || entry.account_label != account_label {
            return Err(VaultError::DecryptionFailed);
        }
        let salt = decode_salt(&env.tenant_salt_b64)?;
        let subkey = derive_tenant_subkey(&self.master_key, &self.tenant_slug, &salt)?;
        let secret = decrypt_entry(&subkey, &self.tenant_slug, &provider, &account_label, entry)?;
        Ok(Some(secret))
    }

    /// Removes a stored credential. Returns `true` if an entry existed and was deleted.
    pub fn delete_credential(&self, provider: &str, account_label: &str) -> VaultResult<bool> {
        let provider = validate_label(provider, "provider")?;
        let account_label = validate_label(account_label, "account_label")?;

        let _guard = self
            .io_lock
            .write()
            .map_err(|_| VaultError::Integrity("vault lock poisoned".into()))?;

        let Some(mut env) = self.load_existing_envelope()? else {
            return Ok(false);
        };
        let removed = env
            .entries
            .remove(&entry_key(&provider, &account_label))
            .is_some();
        if removed {
            self.write_envelope_atomic(&env)?;
        }
        Ok(removed)
    }

    /// Lists redacted metadata for every configured credential in this tenant vault.
    pub fn list_configured(&self) -> VaultResult<Vec<CredentialMetadata>> {
        let _guard = self
            .io_lock
            .read()
            .map_err(|_| VaultError::Integrity("vault lock poisoned".into()))?;

        let Some(env) = self.load_existing_envelope()? else {
            return Ok(Vec::new());
        };
        Ok(env.entries.values().map(StoredVaultEntry::to_metadata).collect())
    }

    /// Re-encrypts every stored credential in this tenant vault under `new_master_key`,
    /// generating a fresh random 32-byte tenant salt, fresh 96-bit nonces, and incrementing
    /// `key_version`. Atomic: if any existing entry fails verification/decryption, the on-disk
    /// vault and current master key remain completely untouched.
    pub fn rotate_master_key(&mut self, new_master_key: MasterKey) -> VaultResult<RotationReport> {
        let _guard = self
            .io_lock
            .write()
            .map_err(|_| VaultError::Integrity("vault lock poisoned".into()))?;

        let existing = self.load_existing_envelope()?;
        let (old_key_version, decrypted_entries) = match existing {
            Some(env) => {
                let old_salt = decode_salt(&env.tenant_salt_b64)?;
                let old_subkey =
                    derive_tenant_subkey(&self.master_key, &self.tenant_slug, &old_salt)?;
                let mut pairs = Vec::with_capacity(env.entries.len());
                for (slot_key, entry) in &env.entries {
                    let expected_slot = entry_key(&entry.provider, &entry.account_label);
                    if *slot_key != expected_slot {
                        return Err(VaultError::DecryptionFailed);
                    }
                    let secret = decrypt_entry(
                        &old_subkey,
                        &self.tenant_slug,
                        &entry.provider,
                        &entry.account_label,
                        entry,
                    )?;
                    pairs.push((
                        entry.provider.clone(),
                        entry.account_label.clone(),
                        secret,
                    ));
                }
                (env.key_version, pairs)
            }
            None => (0, Vec::new()),
        };

        let new_key_version = old_key_version.saturating_add(1).max(1);
        let mut new_salt = [0u8; SALT_LEN];
        OsRng.fill_bytes(&mut new_salt);
        let new_subkey = derive_tenant_subkey(&new_master_key, &self.tenant_slug, &new_salt)?;

        let mut new_entries = BTreeMap::new();
        for (provider, account_label, secret) in &decrypted_entries {
            let re_encrypted = encrypt_entry(
                &new_subkey,
                &self.tenant_slug,
                provider,
                account_label,
                new_key_version,
                secret,
            )?;
            new_entries.insert(entry_key(provider, account_label), re_encrypted);
        }

        let new_env = VaultFileEnvelope {
            format_version: VAULT_FORMAT_VERSION,
            tenant_slug: self.tenant_slug.clone(),
            kdf: KDF_NAME.to_string(),
            cipher: CIPHER_NAME.to_string(),
            key_version: new_key_version,
            tenant_salt_b64: BASE64.encode(new_salt),
            entries: new_entries,
        };
        self.write_envelope_atomic(&new_env)?;
        self.master_key = new_master_key;

        Ok(RotationReport {
            tenant_slug: self.tenant_slug.clone(),
            old_key_version,
            new_key_version,
            rotated_credentials: decrypted_entries.len(),
            rotated_at: Utc::now(),
        })
    }

    fn load_existing_envelope(&self) -> VaultResult<Option<VaultFileEnvelope>> {
        reject_symlink(&self.vault_path, "vault credentials file")?;
        if !self.vault_path.exists() {
            return Ok(None);
        }
        let raw = fs::read(&self.vault_path)?;
        let env: VaultFileEnvelope = serde_json::from_slice(&raw)?;
        if env.format_version != VAULT_FORMAT_VERSION {
            return Err(VaultError::Integrity(format!(
                "unsupported vault format_version {}",
                env.format_version
            )));
        }
        if env.kdf != KDF_NAME || env.cipher != CIPHER_NAME {
            return Err(VaultError::Integrity(format!(
                "unsupported vault crypto suite {}/{}",
                env.kdf, env.cipher
            )));
        }
        if env.tenant_slug != self.tenant_slug {
            return Err(VaultError::DecryptionFailed);
        }
        Ok(Some(env))
    }

    fn load_or_init_envelope(&self) -> VaultResult<VaultFileEnvelope> {
        if let Some(env) = self.load_existing_envelope()? {
            return Ok(env);
        }
        let mut salt = [0u8; SALT_LEN];
        OsRng.fill_bytes(&mut salt);
        Ok(VaultFileEnvelope {
            format_version: VAULT_FORMAT_VERSION,
            tenant_slug: self.tenant_slug.clone(),
            kdf: KDF_NAME.to_string(),
            cipher: CIPHER_NAME.to_string(),
            key_version: 1,
            tenant_salt_b64: BASE64.encode(salt),
            entries: BTreeMap::new(),
        })
    }

    fn write_envelope_atomic(&self, env: &VaultFileEnvelope) -> VaultResult<()> {
        reject_symlink(&self.tenant_dir, "tenant vault directory")?;
        reject_symlink(&self.vault_path, "vault credentials file")?;
        set_private_dir_perms(&self.tenant_dir)?;

        let bytes = serde_json::to_vec_pretty(env)?;
        let tmp_path = self
            .tenant_dir
            .join(format!(".{VAULT_FILENAME}.{}.tmp", Uuid::now_v7()));
        reject_symlink(&tmp_path, "vault temporary file")?;

        let write_res = (|| -> VaultResult<()> {
            let mut file = create_private_file(&tmp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        fs::rename(&tmp_path, &self.vault_path)?;
        set_private_file_perms(&self.vault_path)?;
        Ok(())
    }
}

fn validate_label(raw: &str, field_name: &str) -> VaultResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(VaultError::Validation(format!(
            "{field_name} must be 1..=64 characters"
        )));
    }
    if !trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.'
    }) {
        return Err(VaultError::Validation(format!(
            "{field_name} contains invalid characters; allowed [A-Za-z0-9._-]"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn entry_key(provider: &str, account_label: &str) -> String {
    format!("{provider}::{account_label}")
}

fn build_entry_aad(
    tenant_slug: &str,
    provider: &str,
    account_label: &str,
    key_version: u32,
) -> String {
    format!(
        "v{VAULT_FORMAT_VERSION}|tenant={tenant_slug}|provider={provider}|account={account_label}|kv={key_version}"
    )
}

fn compute_fingerprint_prefix(subkey: &TenantSubkey, canonical_plaintext: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"bomcad.vault.v1.fp:");
    hasher.update(subkey.bytes);
    hasher.update(b":");
    hasher.update(canonical_plaintext);
    let digest = hasher.finalize();
    hex::encode(&digest[..8])
}

fn encrypt_entry(
    subkey: &TenantSubkey,
    tenant_slug: &str,
    provider: &str,
    account_label: &str,
    key_version: u32,
    secret: &CredentialSecret,
) -> VaultResult<StoredVaultEntry> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);

    let mut plaintext = serde_json::to_vec(secret)?;
    let fingerprint = compute_fingerprint_prefix(subkey, &plaintext);
    let aad = build_entry_aad(tenant_slug, provider, account_label, key_version);

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&subkey.bytes));
    let ct_res = cipher.encrypt(
        Nonce::from_slice(&nonce_bytes),
        Payload {
            msg: &plaintext,
            aad: aad.as_bytes(),
        },
    );
    wipe_bytes(&mut plaintext);
    let ciphertext = ct_res.map_err(|_| VaultError::EncryptionFailed)?;

    Ok(StoredVaultEntry {
        provider: provider.to_string(),
        account_label: account_label.to_string(),
        nonce_b64: BASE64.encode(nonce_bytes),
        ciphertext_b64: BASE64.encode(ciphertext),
        fingerprint_sha256_prefix: fingerprint,
        key_version,
        updated_at: Utc::now(),
    })
}

fn decrypt_entry(
    subkey: &TenantSubkey,
    tenant_slug: &str,
    provider: &str,
    account_label: &str,
    entry: &StoredVaultEntry,
) -> VaultResult<CredentialSecret> {
    let nonce_bytes: [u8; NONCE_LEN] = BASE64
        .decode(&entry.nonce_b64)
        .map_err(|_| VaultError::DecryptionFailed)?
        .try_into()
        .map_err(|_| VaultError::DecryptionFailed)?;
    let ciphertext = BASE64
        .decode(&entry.ciphertext_b64)
        .map_err(|_| VaultError::DecryptionFailed)?;

    let aad = build_entry_aad(tenant_slug, provider, account_label, entry.key_version);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&subkey.bytes));
    let mut plaintext = cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| VaultError::DecryptionFailed)?;

    let parsed = serde_json::from_slice::<CredentialSecret>(&plaintext);
    wipe_bytes(&mut plaintext);
    parsed.map_err(|_| VaultError::DecryptionFailed)
}

fn decode_salt(salt_b64: &str) -> VaultResult<[u8; SALT_LEN]> {
    BASE64
        .decode(salt_b64)
        .map_err(|_| VaultError::DecryptionFailed)?
        .try_into()
        .map_err(|_| VaultError::DecryptionFailed)
}

fn wipe_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        *b = 0;
    }
    compiler_fence(Ordering::SeqCst);
}

fn reject_symlink(path: &Path, label: &str) -> VaultResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(VaultError::Validation(format!(
            "symlink rejected for {label}"
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(VaultError::Io(e)),
    }
}

fn create_private_file(path: &Path) -> VaultResult<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        Ok(file)
    }
}

fn set_private_file_perms(path: &Path) -> VaultResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn set_private_dir_perms(path: &Path) -> VaultResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_master_key() -> MasterKey {
        MasterKey::from_hex("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
            .expect("valid test master key")
    }

    fn alt_master_key() -> MasterKey {
        MasterKey::from_hex("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
            .expect("valid alt master key")
    }

    #[test]
    fn round_trip_zero_plaintext_on_disk_and_redacted_debug() {
        let dir = tempfile::tempdir().expect("tempdir");
        let master = sample_master_key();
        let vault = TenantCredentialVault::open(dir.path(), "voss-farms", master.clone())
            .expect("open vault");

        let raw_token = "sk_live_SUPER_SECRET_STRIPE_TOKEN_9876543210";
        let raw_webhook = "whsec_ULTRA_SECRET_SIGNING_KEY_ABCDEF";
        let secret = CredentialSecret::new()
            .with_field("api_key", raw_token)
            .with_field("webhook_secret", raw_webhook);

        // Verify Debug NEVER leaks plaintext secrets or master key hex.
        assert!(!format!("{master:?}").contains("01234567"));
        assert!(!format!("{secret:?}").contains(raw_token));
        assert!(!format!("{secret:?}").contains(raw_webhook));
        assert!(!format!("{vault:?}").contains("01234567"));

        let meta = vault
            .put_credential("stripe", "farm-pos", &secret)
            .expect("put_credential");
        assert_eq!(meta.provider, "stripe");
        assert_eq!(meta.account_label, "farm-pos");
        assert!(meta.configured);
        assert_eq!(meta.key_version, 1);
        assert_eq!(meta.fingerprint_sha256_prefix.len(), 16);
        assert!(!format!("{meta:?}").contains(raw_token));

        // Verify ZERO plaintext secret bytes appear anywhere on disk.
        let disk_contents =
            fs::read_to_string(vault.vault_path()).expect("read vault_credentials.json");
        assert!(!disk_contents.contains(raw_token));
        assert!(!disk_contents.contains(raw_webhook));
        assert!(!disk_contents.contains("api_key"));
        assert!(!disk_contents.contains("webhook_secret"));

        // Verify strict 0o600 permissions on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(vault.vault_path())
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "vault file must be 0o600");
        }

        // Verify decryption round-trip.
        let fetched = vault
            .get_credential("stripe", "farm-pos")
            .expect("get_credential")
            .expect("credential present");
        assert_eq!(fetched, secret);
        assert_eq!(fetched.get("api_key"), Some(raw_token));

        let listed = vault.list_configured().expect("list_configured");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].provider, "stripe");
        assert_eq!(listed[0].account_label, "farm-pos");
        assert!(listed[0].configured);

        assert!(vault.delete_credential("stripe", "farm-pos").expect("delete"));
        assert!(!vault.delete_credential("stripe", "farm-pos").expect("delete again"));
        assert_eq!(
            vault.get_credential("stripe", "farm-pos").expect("after delete"),
            None
        );
        assert!(vault.list_configured().expect("list empty").is_empty());
    }

    #[test]
    fn tamper_detection_rejects_1_byte_flip_in_ciphertext_nonce_salt_and_aad() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vault = TenantCredentialVault::open(dir.path(), "voss-farms", sample_master_key())
            .expect("open vault");
        let secret = CredentialSecret::from_api_key("plaid_secret_live_xyz123");
        vault
            .put_credential("plaid", "operating", &secret)
            .expect("put");

        let original_raw = fs::read_to_string(vault.vault_path()).expect("read original");

        // 1. Flip 1 byte in ciphertext (covers both payload and GCM auth tag).
        {
            let mut env: VaultFileEnvelope = serde_json::from_str(&original_raw).unwrap();
            let entry = env.entries.get_mut("plaid::operating").unwrap();
            let mut ct = BASE64.decode(&entry.ciphertext_b64).unwrap();
            ct[0] ^= 0x01;
            entry.ciphertext_b64 = BASE64.encode(ct);
            fs::write(vault.vault_path(), serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(matches!(
                vault.get_credential("plaid", "operating"),
                Err(VaultError::DecryptionFailed)
            ));
        }

        // 2. Flip 1 byte at the very end (GCM 16-byte authentication tag).
        {
            let mut env: VaultFileEnvelope = serde_json::from_str(&original_raw).unwrap();
            let entry = env.entries.get_mut("plaid::operating").unwrap();
            let mut ct = BASE64.decode(&entry.ciphertext_b64).unwrap();
            let last = ct.len() - 1;
            ct[last] ^= 0x80;
            entry.ciphertext_b64 = BASE64.encode(ct);
            fs::write(vault.vault_path(), serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(matches!(
                vault.get_credential("plaid", "operating"),
                Err(VaultError::DecryptionFailed)
            ));
        }

        // 3. Flip 1 byte in 96-bit nonce.
        {
            let mut env: VaultFileEnvelope = serde_json::from_str(&original_raw).unwrap();
            let entry = env.entries.get_mut("plaid::operating").unwrap();
            let mut nonce = BASE64.decode(&entry.nonce_b64).unwrap();
            nonce[5] ^= 0x04;
            entry.nonce_b64 = BASE64.encode(nonce);
            fs::write(vault.vault_path(), serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(matches!(
                vault.get_credential("plaid", "operating"),
                Err(VaultError::DecryptionFailed)
            ));
        }

        // 4. Tamper with AAD by mutating key_version.
        {
            let mut env: VaultFileEnvelope = serde_json::from_str(&original_raw).unwrap();
            let entry = env.entries.get_mut("plaid::operating").unwrap();
            entry.key_version = 2;
            fs::write(vault.vault_path(), serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(matches!(
                vault.get_credential("plaid", "operating"),
                Err(VaultError::DecryptionFailed)
            ));
        }

        // 5. Tamper with AAD by moving entry to another provider slot.
        {
            let mut env: VaultFileEnvelope = serde_json::from_str(&original_raw).unwrap();
            let mut entry = env.entries.remove("plaid::operating").unwrap();
            entry.provider = "stripe".to_string();
            env.entries.insert("stripe::operating".to_string(), entry);
            fs::write(vault.vault_path(), serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(matches!(
                vault.get_credential("stripe", "operating"),
                Err(VaultError::DecryptionFailed)
            ));
        }

        // 6. Tamper with HKDF per-tenant salt.
        {
            let mut env: VaultFileEnvelope = serde_json::from_str(&original_raw).unwrap();
            let mut salt = BASE64.decode(&env.tenant_salt_b64).unwrap();
            salt[10] ^= 0x10;
            env.tenant_salt_b64 = BASE64.encode(salt);
            fs::write(vault.vault_path(), serde_json::to_vec(&env).unwrap()).unwrap();
            assert!(matches!(
                vault.get_credential("plaid", "operating"),
                Err(VaultError::DecryptionFailed)
            ));
        }
    }

    #[test]
    fn cross_tenant_isolation_and_master_key_rotation() {
        let dir_a = tempfile::tempdir().expect("dir_a");
        let dir_b = tempfile::tempdir().expect("dir_b");
        let master_v1 = sample_master_key();
        let master_v2 = alt_master_key();

        let mut vault_a =
            TenantCredentialVault::open(dir_a.path(), "tenant-alpha", master_v1.clone())
                .expect("open alpha");
        let vault_b =
            TenantCredentialVault::open(dir_b.path(), "tenant-beta", master_v1.clone())
                .expect("open beta");

        let sec_a = CredentialSecret::from_api_key("alpha_secret_token");
        let sec_b = CredentialSecret::from_api_key("beta_secret_token");
        vault_a.put_credential("avalara", "prod", &sec_a).unwrap();
        vault_b.put_credential("avalara", "prod", &sec_b).unwrap();

        // Derived subkeys for identical salt but different slugs MUST differ.
        let fixed_salt = [0x42u8; SALT_LEN];
        let dk_a = derive_tenant_subkey(&master_v1, "tenant-alpha", &fixed_salt).unwrap();
        let dk_b = derive_tenant_subkey(&master_v1, "tenant-beta", &fixed_salt).unwrap();
        assert_ne!(dk_a.bytes, dk_b.bytes);

        // Copying alpha's encrypted entry into beta's vault file MUST fail decryption!
        let env_a: VaultFileEnvelope =
            serde_json::from_str(&fs::read_to_string(vault_a.vault_path()).unwrap()).unwrap();
        let mut env_b: VaultFileEnvelope =
            serde_json::from_str(&fs::read_to_string(vault_b.vault_path()).unwrap()).unwrap();
        env_b.entries.insert(
            "avalara::prod".to_string(),
            env_a.entries.get("avalara::prod").unwrap().clone(),
        );
        fs::write(vault_b.vault_path(), serde_json::to_vec(&env_b).unwrap()).unwrap();
        assert!(matches!(
            vault_b.get_credential("avalara", "prod"),
            Err(VaultError::DecryptionFailed)
        ));

        // Rotate alpha's master key from v1 -> v2.
        let old_salt_b64 = env_a.tenant_salt_b64.clone();
        let old_nonce_b64 = env_a.entries["avalara::prod"].nonce_b64.clone();

        let report = vault_a
            .rotate_master_key(master_v2.clone())
            .expect("rotate_master_key");
        assert_eq!(report.old_key_version, 1);
        assert_eq!(report.new_key_version, 2);
        assert_eq!(report.rotated_credentials, 1);

        // Fresh salt & nonce must have been generated.
        let rotated_env: VaultFileEnvelope =
            serde_json::from_str(&fs::read_to_string(vault_a.vault_path()).unwrap()).unwrap();
        assert_ne!(rotated_env.tenant_salt_b64, old_salt_b64);
        assert_ne!(rotated_env.entries["avalara::prod"].nonce_b64, old_nonce_b64);
        assert_eq!(rotated_env.key_version, 2);

        // New key decrypts cleanly; old key MUST now fail.
        assert_eq!(
            vault_a.get_credential("avalara", "prod").unwrap(),
            Some(sec_a)
        );
        let stale_reader =
            TenantCredentialVault::open(dir_a.path(), "tenant-alpha", master_v1).unwrap();
        assert!(matches!(
            stale_reader.get_credential("avalara", "prod"),
            Err(VaultError::DecryptionFailed)
        ));
    }

    #[test]
    fn encrypted_blob_round_trip_and_tamper_resistance() {
        let master = sample_master_key();
        let secret = CredentialSecret::from_token("oauth2_refresh_999");
        let mut blob = seal_blob(&master, "voss-farms", "qbo-oauth", &secret).expect("seal");
        assert!(!serde_json::to_string(&blob).unwrap().contains("oauth2_refresh_999"));

        let opened = open_blob(&master, "voss-farms", "qbo-oauth", &blob).expect("open");
        assert_eq!(opened, secret);

        // Wrong tenant or context fails.
        assert!(matches!(
            open_blob(&master, "other-tenant", "qbo-oauth", &blob),
            Err(VaultError::DecryptionFailed)
        ));
        assert!(matches!(
            open_blob(&master, "voss-farms", "plaid-oauth", &blob),
            Err(VaultError::DecryptionFailed)
        ));

        // Flip 1 byte in blob ciphertext fails.
        let mut ct = BASE64.decode(&blob.ciphertext_b64).unwrap();
        ct[2] ^= 0xFF;
        blob.ciphertext_b64 = BASE64.encode(ct);
        assert!(matches!(
            open_blob(&master, "voss-farms", "qbo-oauth", &blob),
            Err(VaultError::DecryptionFailed)
        ));
    }

    #[test]
    fn rejects_all_zero_key_and_invalid_slug() {
        assert!(MasterKey::from_bytes([0u8; 32]).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(TenantCredentialVault::open(dir.path(), "../escape", sample_master_key()).is_err());
    }

    #[test]
    fn master_key_encodings_and_symlink_rejection() {
        let k1 = MasterKey::from_passphrase("correct-horse-battery-staple-99!", b"bomcad-test")
            .expect("passphrase key");
        let k2 = MasterKey::from_passphrase("correct-horse-battery-staple-99!", b"bomcad-test")
            .expect("deterministic passphrase key");
        assert_eq!(k1, k2);
        assert!(MasterKey::from_passphrase("short", b"salt").is_err());

        let b64 = BASE64.encode(sample_master_key().as_bytes());
        assert_eq!(
            MasterKey::parse_encoded(&format!("base64:{b64}")).unwrap(),
            sample_master_key()
        );
        assert_eq!(
            MasterKey::parse_encoded(
                "hex:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            )
            .unwrap(),
            sample_master_key()
        );

        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("outside.json");
            fs::write(&target, "{}").unwrap();
            std::os::unix::fs::symlink(&target, dir.path().join(VAULT_FILENAME)).unwrap();
            assert!(matches!(
                TenantCredentialVault::open(dir.path(), "voss-farms", sample_master_key()),
                Err(VaultError::Validation(_))
            ));
        }
    }
}
