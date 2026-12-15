//! SQLite-backed credential, membership, session, and scoped API/agent token store.
//!
//! Security guarantees:
//! - Passwords are hashed with Argon2id (PHC string format) using 128-bit `OsRng` salts and
//!   verified in constant time.
//! - Session, loopback, API, and agent tokens contain 256 bits of `OsRng` entropy; ONLY their
//!   SHA-256 hex digests are stored in SQLite (raw tokens are returned once at mint time).
//! - On-disk stores refuse symlinks on the directory, database file, and SQLite WAL/SHM/journal
//!   sidecars, and enforce `0o700` directory / `0o600` file permissions on Unix.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{ARGON2ID_IDENT, Algorithm, Argon2, Params, Version};
use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, PlantId, Role};
use chrono::{DateTime, Utc};
use rand::RngCore;
use rand::rngs::OsRng;
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

mod hosting;

/// Default filename used by [`AuthStore::open_in_dir`].
pub const AUTH_DB_FILENAME: &str = "auth.sqlite";

/// Token prefix for `HttpOnly` browser session tokens.
pub const TOKEN_PREFIX_SESSION: &str = "bcs_";
/// Token prefix for scoped human/service API tokens.
pub const TOKEN_PREFIX_API: &str = "bct_";
/// Token prefix for strictly non-posting AI/MCP agent tokens.
pub const TOKEN_PREFIX_AGENT: &str = "bca_";
/// Token prefix for per-launch local loopback single-owner tokens.
pub const TOKEN_PREFIX_LOOPBACK: &str = "bcl_";

/// Non-verifiable password hash stored for local single-owner synthetic accounts.
const LOCKED_PASSWORD_HASH: &str = "!";

/// Maximum accepted password length in bytes to prevent Argon2 hashing DoS.
const MAX_PASSWORD_BYTES: usize = 4096;

/// Longest name a user may go by.
const MAX_DISPLAY_NAME_CHARS: usize = 120;

/// Stored user identity record.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRecord {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    #[serde(default, skip_serializing)]
    pub password_hash: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for UserRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserRecord")
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("display_name", &self.display_name)
            .field("password_hash", &"[REDACTED]")
            .field("is_active", &self.is_active)
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// Explicit authorization membership tying a user to a single tenant and RBAC scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantMembership {
    pub user_id: String,
    pub tenant_slug: String,
    pub roles: Vec<Role>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
}

/// Combined user profile and RBAC membership for one member of a tenant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantMemberRecord {
    pub user: UserRecord,
    pub membership: TenantMembership,
}

/// Persisted session row (keyed solely by SHA-256 hex digest of the raw session token).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    #[serde(default, skip_serializing)]
    pub token_hash: String,
    pub user_id: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub revoked: bool,
}

impl fmt::Debug for SessionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionRecord")
            .field("token_hash", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .field("expires_at", &self.expires_at)
            .field("created_at", &self.created_at)
            .field("revoked", &self.revoked)
            .finish()
    }
}

/// Persisted scoped API or agent token metadata (never holds raw token material).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiTokenRecord {
    pub token_id: String,
    #[serde(default, skip_serializing)]
    pub token_hash: String,
    pub user_id: String,
    pub tenant_slug: String,
    pub label: String,
    pub roles: Vec<Role>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
    pub is_agent: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked: bool,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for ApiTokenRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiTokenRecord")
            .field("token_id", &self.token_id)
            .field("token_hash", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .field("tenant_slug", &self.tenant_slug)
            .field("label", &self.label)
            .field("roles", &self.roles)
            .field("allowed_companies", &self.allowed_companies)
            .field("allowed_plants", &self.allowed_plants)
            .field("is_agent", &self.is_agent)
            .field("expires_at", &self.expires_at)
            .field("revoked", &self.revoked)
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// One-time return payload when a session is minted (raw token is never persisted).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintedSession {
    pub raw_token: String,
    pub user_id: String,
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for MintedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedSession")
            .field("raw_token", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// One-time return payload when an API or agent token is minted (raw token is never persisted).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintedApiToken {
    pub raw_token: String,
    pub record: ApiTokenRecord,
}

impl fmt::Debug for MintedApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedApiToken")
            .field("raw_token", &"[REDACTED]")
            .field("record", &self.record)
            .finish()
    }
}

/// Hashes `password` using Argon2id v19 with a 128-bit cryptographic salt from [`OsRng`].
pub fn hash_password(password: &str) -> ErpResult<String> {
    if password.is_empty() {
        return Err(ErpError::Validation("password must not be empty".into()));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(ErpError::Validation(format!(
            "password exceeds maximum length of {MAX_PASSWORD_BYTES} bytes"
        )));
    }
    let mut salt_bytes = [0u8; 16];
    OsRng.fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| ErpError::Storage(format!("failed to encode argon2 salt: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::default());
    let phc = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| ErpError::Storage(format!("argon2id password hashing failed: {e}")))?;
    Ok(phc.to_string())
}

/// Verifies `password` against an Argon2id PHC string in constant time.
///
/// Fails closed on empty passwords, locked accounts (`"!"`), malformed hashes, or non-Argon2id
/// algorithm identifiers.
pub fn verify_password(password: &str, password_hash: &str) -> bool {
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(password_hash) else {
        return false;
    };
    if parsed.algorithm != ARGON2ID_IDENT {
        return false;
    }
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Generates a prefixed token carrying 256 bits of [`OsRng`] entropy encoded as lowercase hex.
pub fn generate_random_token(prefix: &str) -> String {
    let mut entropy = [0u8; 32];
    OsRng.fill_bytes(&mut entropy);
    format!("{prefix}{}", hex::encode(entropy))
}

/// Computes the lowercase SHA-256 hex digest of `input`.
pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

/// Constant-time byte-slice comparison (resistant to content-timing side channels).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Normalizes and validates an email address.
pub fn normalize_email(email: &str) -> ErpResult<String> {
    let normalized = email.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized.len() > 254 {
        return Err(ErpError::Validation("invalid email address length".into()));
    }
    if normalized
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(ErpError::Validation(
            "email address must not contain whitespace or control characters".into(),
        ));
    }
    let Some((local, domain)) = normalized.split_once('@') else {
        return Err(ErpError::Validation(
            "email address must contain '@'".into(),
        ));
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err(ErpError::Validation("malformed email address".into()));
    }
    Ok(normalized)
}

/// Validates a tenant slug against path traversal, empty values, and unsafe characters.
pub fn validate_tenant_slug(slug: &str) -> ErpResult<String> {
    let trimmed = slug.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(ErpError::Validation(
            "tenant slug must be between 1 and 128 characters".into(),
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(ErpError::Validation(format!(
            "invalid tenant slug '{trimmed}'"
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ErpError::Validation(format!(
            "tenant slug '{trimmed}' contains invalid characters"
        )));
    }
    Ok(trimmed.to_string())
}

/// SQLite-backed persistence layer for users, per-tenant memberships, sessions, and API tokens.
pub struct AuthStore {
    hosted_owner: Option<String>,
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
}

impl fmt::Debug for AuthStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthStore")
            .field("path", &self.path)
            .finish()
    }
}

impl AuthStore {
    /// Opens or initializes `<dir>/auth.sqlite`, enforcing `0o700` dir / `0o600` file permissions
    /// and refusing symlinks.
    pub fn open_in_dir(dir: impl AsRef<Path>) -> ErpResult<Self> {
        Self::open(dir.as_ref().join(AUTH_DB_FILENAME))
    }

    /// Opens or initializes an auth SQLite database at `db_path`, enforcing `0o700` parent dir /
    /// `0o600` file permissions on Unix and rejecting symlinks on the directory, DB file, and
    /// SQLite sidecar files.
    pub fn open(db_path: impl AsRef<Path>) -> ErpResult<Self> {
        let canon_db = prepare_secure_db_path(db_path.as_ref())?;
        let conn = Connection::open(&canon_db)?;
        init_schema(&conn)?;
        harden_sidecar_permissions(&canon_db)?;
        Ok(Self {
            hosted_owner: None,
            conn: Mutex::new(conn),
            path: Some(canon_db),
        })
    }

    /// Opens an ephemeral in-memory SQLite auth store (ideal for unit tests and simulations).
    pub fn open_in_memory() -> ErpResult<Self> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Self {
            hosted_owner: None,
            conn: Mutex::new(conn),
            path: None,
        })
    }

    /// Returns the canonical path of the underlying `auth.sqlite` file, or `None` when in-memory.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Creates a new active user with an Argon2id password hash.
    pub fn create_user(
        &self,
        email: &str,
        display_name: &str,
        password: &str,
    ) -> ErpResult<UserRecord> {
        let normalized_email = normalize_email(email)?;
        let display_name = display_name.trim();
        if display_name.is_empty() {
            return Err(ErpError::Validation(
                "display_name must not be empty".into(),
            ));
        }
        let password_hash = hash_password(password)?;
        let user_id = Uuid::now_v7().to_string();
        let created_at = Utc::now();

        let conn = self.lock_conn()?;
        let res = conn.execute(
            "INSERT INTO users (user_id, email, display_name, password_hash, is_active, created_at) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            params![
                user_id,
                normalized_email,
                display_name,
                password_hash,
                created_at.to_rfc3339(),
            ],
        );
        match res {
            Ok(_) => Ok(UserRecord {
                user_id,
                email: normalized_email,
                display_name: display_name.to_string(),
                password_hash,
                is_active: true,
                created_at,
            }),
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.code == ErrorCode::ConstraintViolation =>
            {
                Err(ErpError::Validation(format!(
                    "user with email '{normalized_email}' already exists"
                )))
            }
            Err(e) => Err(ErpError::Sqlite(e)),
        }
    }

    /// Ensures a synthetic local-owner account exists with a non-loginable locked password hash
    /// (`"!"`) so foreign keys for sessions and tokens remain enforced. A new record has no name.
    pub fn ensure_system_user(&self, user_id: &str, email: &str) -> ErpResult<UserRecord> {
        let uid = user_id.trim();
        if uid.is_empty() {
            return Err(ErpError::Validation("user_id must not be empty".into()));
        }
        let normalized_email = normalize_email(email)?;
        let created_at = Utc::now();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR IGNORE INTO users \
             (user_id, email, display_name, password_hash, is_active, created_at) \
             VALUES (?1, ?2, '', ?3, 1, ?4)",
            params![
                uid,
                normalized_email,
                LOCKED_PASSWORD_HASH,
                created_at.to_rfc3339(),
            ],
        )?;
        let raw = conn
            .query_row(
                "SELECT user_id, email, display_name, password_hash, is_active, created_at \
                 FROM users WHERE user_id = ?1",
                params![uid],
                row_to_raw_user,
            )
            .optional()?;
        match raw {
            Some(r) => parse_raw_user(r),
            None => Err(ErpError::Storage(format!(
                "failed to load ensured system user '{uid}'"
            ))),
        }
    }

    /// Sets the name a user goes by: trimmed, 1 to 120 characters, no control characters.
    pub fn set_display_name(&self, user_id: &str, display_name: &str) -> ErpResult<UserRecord> {
        let name = display_name.trim();
        if name.is_empty() {
            return Err(ErpError::Validation("display_name must not be empty".into()));
        }
        if name.chars().count() > MAX_DISPLAY_NAME_CHARS {
            return Err(ErpError::Validation(format!(
                "display_name must be at most {MAX_DISPLAY_NAME_CHARS} characters"
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(ErpError::Validation(
                "display_name must not contain control characters".into(),
            ));
        }
        {
            let conn = self.lock_conn()?;
            let changed = conn.execute(
                "UPDATE users SET display_name = ?2 WHERE user_id = ?1",
                params![user_id, name],
            )?;
            if changed == 0 {
                return Err(ErpError::Validation(format!("unknown user '{user_id}'")));
            }
        }
        self.get_user_by_id(user_id)?.ok_or_else(|| {
            ErpError::Storage(format!("failed to load renamed user '{user_id}'"))
        })
    }

    /// Looks up a user by `user_id`.
    pub fn get_user_by_id(&self, user_id: &str) -> ErpResult<Option<UserRecord>> {
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT user_id, email, display_name, password_hash, is_active, created_at \
                 FROM users WHERE user_id = ?1",
                params![user_id],
                row_to_raw_user,
            )
            .optional()?;
        raw.map(parse_raw_user).transpose()
    }

    /// Looks up a user by email address (case-insensitive, trimmed).
    pub fn get_user_by_email(&self, email: &str) -> ErpResult<Option<UserRecord>> {
        let Ok(normalized) = normalize_email(email) else {
            return Ok(None);
        };
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT user_id, email, display_name, password_hash, is_active, created_at \
                 FROM users WHERE email = ?1",
                params![normalized],
                row_to_raw_user,
            )
            .optional()?;
        raw.map(parse_raw_user).transpose()
    }

    /// Enables or disables a user account. Disabled accounts fail closed across all auth methods.
    pub fn set_user_active(&self, user_id: &str, is_active: bool) -> ErpResult<bool> {
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE users SET is_active = ?1 WHERE user_id = ?2",
            params![i64::from(is_active), user_id],
        )?;
        Ok(updated > 0)
    }

    /// Inserts or updates a user's explicit tenant membership and RBAC scope.
    pub fn upsert_membership(&self, membership: &TenantMembership) -> ErpResult<()> {
        let tenant = validate_tenant_slug(&membership.tenant_slug)?;
        if membership.roles.is_empty() {
            return Err(ErpError::Validation(
                "membership must grant at least one role".into(),
            ));
        }
        let roles_json = serde_json::to_string(&membership.roles)?;
        let companies_json = serde_json::to_string(&membership.allowed_companies)?;
        let plants_json = serde_json::to_string(&membership.allowed_plants)?;

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO memberships \
             (user_id, tenant_slug, roles_json, allowed_companies_json, allowed_plants_json) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(user_id, tenant_slug) DO UPDATE SET \
                roles_json = excluded.roles_json, \
                allowed_companies_json = excluded.allowed_companies_json, \
                allowed_plants_json = excluded.allowed_plants_json",
            params![
                membership.user_id,
                tenant,
                roles_json,
                companies_json,
                plants_json,
            ],
        )?;
        Ok(())
    }

    /// Fetches a user's explicit membership for `tenant_slug`, if one exists.
    pub fn get_membership(
        &self,
        user_id: &str,
        tenant_slug: &str,
    ) -> ErpResult<Option<TenantMembership>> {
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT user_id, tenant_slug, roles_json, allowed_companies_json, allowed_plants_json \
                 FROM memberships WHERE user_id = ?1 AND tenant_slug = ?2",
                params![user_id, tenant_slug],
                row_to_raw_membership,
            )
            .optional()?;
        raw.map(parse_raw_membership).transpose()
    }

    /// Removes a user's membership from `tenant_slug`.
    pub fn revoke_membership(&self, user_id: &str, tenant_slug: &str) -> ErpResult<bool> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute(
            "DELETE FROM memberships WHERE user_id = ?1 AND tenant_slug = ?2",
            params![user_id, tenant_slug],
        )?;
        Ok(deleted > 0)
    }

    /// Lists ONLY the tenant slugs that `user_id` is explicitly authorized for (sorted).
    pub fn list_user_tenants(&self, user_id: &str) -> ErpResult<Vec<String>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT m.tenant_slug \
             FROM memberships m \
             INNER JOIN users u ON u.user_id = m.user_id \
             WHERE m.user_id = ?1 AND u.is_active = 1 \
             ORDER BY m.tenant_slug ASC",
        )?;
        let rows = stmt.query_map(params![user_id], |row| row.get::<_, String>(0))?;
        let mut tenants = Vec::new();
        for row in rows {
            tenants.push(row?);
        }
        Ok(tenants)
    }

    /// Lists all explicit memberships held by `user_id` (sorted by tenant slug).
    pub fn list_user_memberships(&self, user_id: &str) -> ErpResult<Vec<TenantMembership>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT user_id, tenant_slug, roles_json, allowed_companies_json, allowed_plants_json \
             FROM memberships WHERE user_id = ?1 ORDER BY tenant_slug ASC",
        )?;
        let rows = stmt.query_map(params![user_id], row_to_raw_membership)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(parse_raw_membership(row?)?);
        }
        Ok(out)
    }

    /// Lists every user assigned to `tenant_slug` alongside their RBAC membership.
    pub fn list_tenant_members(&self, tenant_slug: &str) -> ErpResult<Vec<TenantMemberRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT u.user_id, u.email, u.display_name, u.password_hash, u.is_active, u.created_at, \
                    m.user_id, m.tenant_slug, m.roles_json, m.allowed_companies_json, m.allowed_plants_json \
             FROM memberships m \
             INNER JOIN users u ON u.user_id = m.user_id \
             WHERE m.tenant_slug = ?1 \
             ORDER BY u.display_name ASC, u.email ASC",
        )?;
        let rows = stmt.query_map(params![tenant_slug], |row| {
            Ok((
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ),
                (
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                ),
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (raw_user, raw_mem) = row?;
            out.push(TenantMemberRecord {
                user: parse_raw_user(raw_user)?,
                membership: parse_raw_membership(raw_mem)?,
            });
        }
        Ok(out)
    }

    /// Persists a newly minted session by storing ONLY the SHA-256 hex digest of `raw_token`.
    pub fn insert_session(
        &self,
        user_id: &str,
        raw_token: &str,
        expires_at: DateTime<Utc>,
    ) -> ErpResult<SessionRecord> {
        let token_hash = sha256_hex(raw_token);
        let created_at = Utc::now();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, expires_at, created_at, revoked) \
             VALUES (?1, ?2, ?3, ?4, 0)",
            params![
                token_hash,
                user_id,
                expires_at.to_rfc3339(),
                created_at.to_rfc3339(),
            ],
        )?;
        Ok(SessionRecord {
            token_hash,
            user_id: user_id.to_string(),
            expires_at,
            created_at,
            revoked: false,
        })
    }

    /// Looks up a session record by hashing `raw_token` with SHA-256.
    pub fn find_session_by_token(&self, raw_token: &str) -> ErpResult<Option<SessionRecord>> {
        let token_hash = sha256_hex(raw_token);
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT token_hash, user_id, expires_at, created_at, revoked \
                 FROM sessions WHERE token_hash = ?1",
                params![token_hash],
                row_to_raw_session,
            )
            .optional()?;
        raw.map(parse_raw_session).transpose()
    }

    /// Marks the session matching `raw_token` as revoked.
    pub fn revoke_session_by_token(&self, raw_token: &str) -> ErpResult<bool> {
        let token_hash = sha256_hex(raw_token);
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE sessions SET revoked = 1 WHERE token_hash = ?1 AND revoked = 0",
            params![token_hash],
        )?;
        Ok(updated > 0)
    }

    /// Marks every active session for `user_id` as revoked.
    pub fn revoke_all_user_sessions(&self, user_id: &str) -> ErpResult<usize> {
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE sessions SET revoked = 1 WHERE user_id = ?1 AND revoked = 0",
            params![user_id],
        )?;
        Ok(updated)
    }

    /// Deletes expired or revoked sessions older than `now`.
    pub fn purge_expired_sessions(&self, now: DateTime<Utc>) -> ErpResult<usize> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute(
            "DELETE FROM sessions WHERE revoked = 1 OR expires_at <= ?1",
            params![now.to_rfc3339()],
        )?;
        Ok(deleted)
    }

    /// Persists a newly minted scoped API or agent token record (storing only `record.token_hash`).
    pub fn insert_api_token(&self, record: &ApiTokenRecord) -> ErpResult<()> {
        let roles_json = serde_json::to_string(&record.roles)?;
        let companies_json = serde_json::to_string(&record.allowed_companies)?;
        let plants_json = serde_json::to_string(&record.allowed_plants)?;
        let expires_str = record.expires_at.map(|dt| dt.to_rfc3339());

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO api_tokens \
             (token_id, token_hash, user_id, tenant_slug, label, roles_json, \
              allowed_companies_json, allowed_plants_json, is_agent, expires_at, revoked, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                record.token_id,
                record.token_hash,
                record.user_id,
                record.tenant_slug,
                record.label,
                roles_json,
                companies_json,
                plants_json,
                i64::from(record.is_agent),
                expires_str,
                i64::from(record.revoked),
                record.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Looks up a scoped API or agent token by hashing `raw_token` with SHA-256.
    pub fn find_api_token_by_raw(&self, raw_token: &str) -> ErpResult<Option<ApiTokenRecord>> {
        let token_hash = sha256_hex(raw_token);
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT token_id, token_hash, user_id, tenant_slug, label, roles_json, \
                        allowed_companies_json, allowed_plants_json, is_agent, expires_at, \
                        revoked, created_at \
                 FROM api_tokens WHERE token_hash = ?1",
                params![token_hash],
                row_to_raw_api_token,
            )
            .optional()?;
        raw.map(parse_raw_api_token).transpose()
    }

    /// Revokes an API or agent token by its `token_id`.
    pub fn revoke_api_token(&self, token_id: &str) -> ErpResult<bool> {
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE api_tokens SET revoked = 1 WHERE token_id = ?1 AND revoked = 0",
            params![token_id],
        )?;
        Ok(updated > 0)
    }

    /// Revokes an API or agent token only when it belongs to `tenant_slug`.
    pub fn revoke_api_token_for_tenant(&self, token_id: &str, tenant_slug: &str) -> ErpResult<bool> {
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE api_tokens SET revoked = 1 \
             WHERE token_id = ?1 AND tenant_slug = ?2 AND revoked = 0",
            params![token_id, tenant_slug],
        )?;
        Ok(updated > 0)
    }

    /// Lists API/agent token metadata owned by `user_id`, optionally filtered to one `tenant_slug`.
    pub fn list_api_tokens(
        &self,
        user_id: &str,
        tenant_slug: Option<&str>,
    ) -> ErpResult<Vec<ApiTokenRecord>> {
        let conn = self.lock_conn()?;
        let mut out = Vec::new();
        match tenant_slug {
            Some(slug) => {
                let mut stmt = conn.prepare(
                    "SELECT token_id, token_hash, user_id, tenant_slug, label, roles_json, \
                            allowed_companies_json, allowed_plants_json, is_agent, expires_at, \
                            revoked, created_at \
                     FROM api_tokens \
                     WHERE user_id = ?1 AND tenant_slug = ?2 \
                     ORDER BY created_at DESC",
                )?;
                let rows = stmt.query_map(params![user_id, slug], row_to_raw_api_token)?;
                for row in rows {
                    out.push(parse_raw_api_token(row?)?);
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT token_id, token_hash, user_id, tenant_slug, label, roles_json, \
                            allowed_companies_json, allowed_plants_json, is_agent, expires_at, \
                            revoked, created_at \
                     FROM api_tokens \
                     WHERE user_id = ?1 \
                     ORDER BY created_at DESC",
                )?;
                let rows = stmt.query_map(params![user_id], row_to_raw_api_token)?;
                for row in rows {
                    out.push(parse_raw_api_token(row?)?);
                }
            }
        }
        Ok(out)
    }

    fn lock_conn(&self) -> ErpResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|e| ErpError::Storage(format!("auth store mutex poisoned: {e}")))
    }
}

fn init_schema(conn: &Connection) -> ErpResult<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;

         CREATE TABLE IF NOT EXISTS users (
             user_id TEXT PRIMARY KEY,
             email TEXT UNIQUE NOT NULL,
             display_name TEXT NOT NULL,
             password_hash TEXT NOT NULL,
             is_active INTEGER NOT NULL DEFAULT 1,
             created_at TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS memberships (
             user_id TEXT NOT NULL,
             tenant_slug TEXT NOT NULL,
             roles_json TEXT NOT NULL,
             allowed_companies_json TEXT NOT NULL,
             allowed_plants_json TEXT NOT NULL,
             PRIMARY KEY (user_id, tenant_slug),
             FOREIGN KEY (user_id) REFERENCES users(user_id) ON DELETE CASCADE
         );

         CREATE TABLE IF NOT EXISTS sessions (
             token_hash TEXT PRIMARY KEY,
             user_id TEXT NOT NULL,
             expires_at TEXT NOT NULL,
             created_at TEXT NOT NULL,
             revoked INTEGER NOT NULL DEFAULT 0,
             FOREIGN KEY (user_id) REFERENCES users(user_id) ON DELETE CASCADE
         );

         CREATE TABLE IF NOT EXISTS api_tokens (
             token_id TEXT PRIMARY KEY,
             token_hash TEXT UNIQUE NOT NULL,
             user_id TEXT NOT NULL,
             tenant_slug TEXT NOT NULL,
             label TEXT NOT NULL,
             roles_json TEXT NOT NULL,
             allowed_companies_json TEXT NOT NULL,
             allowed_plants_json TEXT NOT NULL,
             is_agent INTEGER NOT NULL DEFAULT 0,
             expires_at TEXT,
             revoked INTEGER NOT NULL DEFAULT 0,
             created_at TEXT NOT NULL,
             FOREIGN KEY (user_id) REFERENCES users(user_id) ON DELETE CASCADE
         );

         CREATE INDEX IF NOT EXISTS idx_memberships_user ON memberships(user_id);
         CREATE INDEX IF NOT EXISTS idx_memberships_tenant ON memberships(tenant_slug);
         CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(user_id);
         CREATE INDEX IF NOT EXISTS idx_api_tokens_user_tenant ON api_tokens(user_id, tenant_slug);",
    )?;
    Ok(())
}

fn sqlite_sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn reject_if_symlink_or_non_file(path: &Path) -> ErpResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(ErpError::Validation(format!(
                    "symlink or non-regular file rejected for auth store: '{}'",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ErpError::Io(e)),
    }
}

fn prepare_secure_db_path(db_path: &Path) -> ErpResult<PathBuf> {
    if db_path.file_name().is_none() {
        return Err(ErpError::Validation(format!(
            "auth store path must specify a filename: '{}'",
            db_path.display()
        )));
    }
    let parent = match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };

    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ErpError::Validation(format!(
                    "symlink or non-directory rejected for auth store directory: '{}'",
                    parent.display()
                )));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(parent)?;
            let meta = fs::symlink_metadata(parent)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ErpError::Validation(format!(
                    "symlink or non-directory rejected for auth store directory: '{}'",
                    parent.display()
                )));
            }
        }
        Err(e) => return Err(ErpError::Io(e)),
    }

    #[cfg(unix)]
    {
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }

    let canon_parent = fs::canonicalize(parent)?;

    reject_if_symlink_or_non_file(db_path)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        reject_if_symlink_or_non_file(&sqlite_sidecar_path(db_path, suffix))?;
    }

    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        opts.mode(0o600);
    }
    let _handle = opts.open(db_path)?;

    // Re-verify immediately after opening to narrow TOCTOU windows and tighten existing files.
    let db_meta = fs::symlink_metadata(db_path)?;
    if db_meta.file_type().is_symlink() || !db_meta.is_file() {
        return Err(ErpError::Validation(format!(
            "symlink or non-regular file rejected for auth store: '{}'",
            db_path.display()
        )));
    }

    #[cfg(unix)]
    {
        fs::set_permissions(db_path, fs::Permissions::from_mode(0o600))?;
    }

    let canon_db = fs::canonicalize(db_path)?;
    if !canon_db.starts_with(&canon_parent) {
        return Err(ErpError::Validation(format!(
            "auth store path escapes its directory: '{}'",
            db_path.display()
        )));
    }
    Ok(canon_db)
}

fn harden_sidecar_permissions(db_path: &Path) -> ErpResult<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sqlite_sidecar_path(db_path, suffix);
        match fs::symlink_metadata(&sidecar) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(ErpError::Validation(format!(
                        "symlink or non-regular file rejected for SQLite sidecar: '{}'",
                        sidecar.display()
                    )));
                }
                #[cfg(unix)]
                {
                    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600))?;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(ErpError::Io(e)),
        }
    }
    Ok(())
}

fn parse_rfc3339_utc(raw: &str, field: &str) -> ErpResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| ErpError::Storage(format!("corrupt RFC3339 timestamp in {field}: {e}")))
}

type RawUserRow = (String, String, String, String, i64, String);

fn row_to_raw_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawUserRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn parse_raw_user(raw: RawUserRow) -> ErpResult<UserRecord> {
    let (user_id, email, display_name, password_hash, is_active, created_at) = raw;
    Ok(UserRecord {
        user_id,
        email,
        display_name,
        password_hash,
        is_active: is_active != 0,
        created_at: parse_rfc3339_utc(&created_at, "users.created_at")?,
    })
}

type RawMembershipRow = (String, String, String, String, String);

fn row_to_raw_membership(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawMembershipRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn parse_raw_membership(raw: RawMembershipRow) -> ErpResult<TenantMembership> {
    let (user_id, tenant_slug, roles_json, companies_json, plants_json) = raw;
    Ok(TenantMembership {
        user_id,
        tenant_slug,
        roles: serde_json::from_str(&roles_json)?,
        allowed_companies: serde_json::from_str(&companies_json)?,
        allowed_plants: serde_json::from_str(&plants_json)?,
    })
}

type RawSessionRow = (String, String, String, String, i64);

fn row_to_raw_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSessionRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn parse_raw_session(raw: RawSessionRow) -> ErpResult<SessionRecord> {
    let (token_hash, user_id, expires_at, created_at, revoked) = raw;
    Ok(SessionRecord {
        token_hash,
        user_id,
        expires_at: parse_rfc3339_utc(&expires_at, "sessions.expires_at")?,
        created_at: parse_rfc3339_utc(&created_at, "sessions.created_at")?,
        revoked: revoked != 0,
    })
}

type RawApiTokenRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    i64,
    String,
);

fn row_to_raw_api_token(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawApiTokenRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
    ))
}

fn parse_raw_api_token(raw: RawApiTokenRow) -> ErpResult<ApiTokenRecord> {
    let (
        token_id,
        token_hash,
        user_id,
        tenant_slug,
        label,
        roles_json,
        companies_json,
        plants_json,
        is_agent,
        expires_at,
        revoked,
        created_at,
    ) = raw;
    let expires_at = expires_at
        .as_deref()
        .map(|s| parse_rfc3339_utc(s, "api_tokens.expires_at"))
        .transpose()?;
    Ok(ApiTokenRecord {
        token_id,
        token_hash,
        user_id,
        tenant_slug,
        label,
        roles: serde_json::from_str(&roles_json)?,
        allowed_companies: serde_json::from_str(&companies_json)?,
        allowed_plants: serde_json::from_str(&plants_json)?,
        is_agent: is_agent != 0,
        expires_at,
        revoked: revoked != 0,
        created_at: parse_rfc3339_utc(&created_at, "api_tokens.created_at")?,
    })
}
