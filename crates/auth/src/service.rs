//! Fail-closed authentication and per-tenant RBAC authorization service.
//!
//! Supports two explicit operational modes:
//! - [`AuthMode::LocalSingleOwner`]: desktop / local `bomcad serve` bound to `127.0.0.1` with a
//!   per-launch 256-bit cryptographic loopback token exchanged via
//!   `POST /api/auth/loopback-exchange` into an `HttpOnly; SameSite=Lax` session cookie.
//!   Unauthenticated requests fail closed with `Unauthorized`.
//! - [`AuthMode::MultiUser`]: email/Argon2id password login, `HttpOnly` session cookies,
//!   explicit per-tenant RBAC memberships, scoped API/agent tokens, and optional HS256 JWT/OIDC
//!   bearer verification.

use std::fmt;

use bomcad_erp_core::{Actor, Authorizer, CompanyCode, ErpError, ErpResult, Permission, PlantId, Role};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::jwt::JwtVerifier;
use crate::store::{
    ApiTokenRecord, AuthStore, MintedApiToken, MintedSession, TOKEN_PREFIX_AGENT,
    TOKEN_PREFIX_API, TOKEN_PREFIX_LOOPBACK, TOKEN_PREFIX_SESSION, TenantMembership, UserRecord,
    constant_time_eq, generate_random_token, normalize_email, sha256_hex, validate_tenant_slug,
    verify_password,
};

/// Name of the `HttpOnly; SameSite=Lax` session cookie.
pub const SESSION_COOKIE_NAME: &str = "bomcad_session";

/// The full name of the computer account this process runs as, when the account has one that
/// says more than its login name (a container's `root` does not).
pub fn computer_account_full_name() -> Option<String> {
    let full = whoami::realname().ok()?;
    let full = full.trim();
    let login = whoami::username().unwrap_or_default();
    (!full.is_empty() && !full.eq_ignore_ascii_case(login.trim())).then(|| full.to_string())
}

/// Default browser session lifetime (12 hours).
pub const DEFAULT_SESSION_TTL_SECS: i64 = 60 * 60 * 12;

/// Operational authentication mode for [`AuthService`].
#[derive(Clone, PartialEq, Eq)]
pub enum AuthMode {
    /// Local desktop / `127.0.0.1` single-owner mode authenticated by a per-launch 256-bit
    /// loopback token (stored strictly as a SHA-256 hex digest) or a session cookie exchanged
    /// from it. Anonymous requests fail closed.
    LocalSingleOwner {
        loopback_token_hash: String,
        owner_user_id: String,
    },
    /// Full multi-user mode with Argon2id passwords, per-tenant memberships, sessions, scoped
    /// API/agent tokens, and optional JWT/OIDC bearer verification.
    MultiUser,
}

impl fmt::Debug for AuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocalSingleOwner { owner_user_id, .. } => f
                .debug_struct("LocalSingleOwner")
                .field("loopback_token_hash", &"[REDACTED]")
                .field("owner_user_id", owner_user_id)
                .finish(),
            Self::MultiUser => f.write_str("MultiUser"),
        }
    }
}

impl AuthMode {
    /// Generates a fresh per-launch 256-bit cryptographic loopback token and returns
    /// `(AuthMode::LocalSingleOwner, raw_loopback_token)`.
    ///
    /// Only the SHA-256 hex hash is stored in the returned [`AuthMode`]; display or hand
    /// `raw_loopback_token` to the local launcher once.
    pub fn generate_local_single_owner(owner_user_id: impl Into<String>) -> (Self, String) {
        let raw_token = generate_random_token(TOKEN_PREFIX_LOOPBACK);
        let loopback_token_hash = sha256_hex(&raw_token);
        let mode = Self::LocalSingleOwner {
            loopback_token_hash,
            owner_user_id: owner_user_id.into(),
        };
        (mode, raw_token)
    }

    /// Returns `true` when operating in [`AuthMode::LocalSingleOwner`].
    pub fn is_local_single_owner(&self) -> bool {
        matches!(self, Self::LocalSingleOwner { .. })
    }

    /// Returns `true` when operating in [`AuthMode::MultiUser`].
    pub fn is_multi_user(&self) -> bool {
        matches!(self, Self::MultiUser)
    }
}

/// Mechanism that authenticated a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    SessionCookie,
    LoopbackToken,
    ApiToken,
    AgentToken,
    JwtBearer,
}

/// Verified caller identity before narrowing to a single tenant vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedSession {
    pub user: UserRecord,
    pub auth_method: AuthMethod,
    pub is_agent: bool,
    pub is_local_owner: bool,
    pub pinned_tenant: Option<String>,
}

/// Verified, tenant-scoped principal attached to an authenticated request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedPrincipal {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub tenant_slug: String,
    pub actor: Actor,
    pub is_agent: bool,
    pub auth_method: AuthMethod,
}

impl AuthenticatedPrincipal {
    /// Checks RBAC permission and company scope via [`bomcad_erp_core::Authorizer`].
    pub fn authorize(&self, company: &CompanyCode, permission: Permission) -> ErpResult<()> {
        self.authorize_plant(company, None, permission)
    }

    /// Checks RBAC permission, company scope, and optional plant scope via
    /// [`bomcad_erp_core::Authorizer`].
    pub fn authorize_plant(
        &self,
        company: &CompanyCode,
        plant: Option<&PlantId>,
        permission: Permission,
    ) -> ErpResult<()> {
        // Defense-in-depth hard invariant: agent principals may never execute commit permissions.
        if self.is_agent && !is_agent_allowed_permission(permission) {
            return Err(ErpError::Unauthorized {
                actor: self.actor.id.clone(),
                permission: permission.to_string(),
                company: company.to_string(),
            });
        }
        Authorizer::check(&self.actor, permission, company, plant)
    }
}

/// Formats an `HttpOnly; SameSite=Lax` `Set-Cookie` header value for a minted session token.
pub fn format_session_set_cookie(raw_token: &str, max_age_secs: i64, secure: bool) -> String {
    let clamped_age = max_age_secs.max(0);
    if secure {
        format!(
            "{SESSION_COOKIE_NAME}={raw_token}; Path=/; HttpOnly; SameSite=Lax; Secure; Max-Age={clamped_age}"
        )
    } else {
        format!(
            "{SESSION_COOKIE_NAME}={raw_token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={clamped_age}"
        )
    }
}

/// Formats a `Set-Cookie` header value that immediately clears the session cookie on logout.
pub fn format_clear_session_cookie(secure: bool) -> String {
    if secure {
        format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Secure; Max-Age=0")
    } else {
        format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
    }
}

/// Extracts the raw session token from an HTTP `Cookie` header value, if present and non-empty.
pub fn extract_session_cookie(cookie_header: &str) -> Option<&str> {
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        if name.trim() == SESSION_COOKIE_NAME {
            let token = value.trim();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    None
}

/// Extracts the raw bearer token from an HTTP `Authorization` header value
/// (`Authorization: Bearer <token>`), matching the scheme case-insensitively.
pub fn extract_bearer_token(authorization_header: &str) -> Option<&str> {
    let trimmed = authorization_header.trim();
    let (scheme, rest) = trimmed.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() || token.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    Some(token)
}

/// Fail-closed authentication and per-tenant authorization service.
#[derive(Debug)]
pub struct AuthService {
    store: AuthStore,
    mode: AuthMode,
    jwt_verifier: Option<JwtVerifier>,
    session_ttl: Duration,
}

impl AuthService {
    /// Constructs a new [`AuthService`] in the given [`AuthMode`].
    ///
    /// In [`AuthMode::LocalSingleOwner`], validates the loopback token hash and ensures the
    /// local owner record exists in `users` with a locked password hash so session and token
    /// foreign keys remain intact. A new owner record has no name until
    /// [`AuthService::name_unnamed_owner`] or [`AuthService::set_display_name`] gives it one.
    pub fn new(store: AuthStore, mode: AuthMode) -> ErpResult<Self> {
        if let AuthMode::LocalSingleOwner {
            loopback_token_hash,
            owner_user_id,
        } = &mode
        {
            if loopback_token_hash.len() != 64
                || !loopback_token_hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(ErpError::Validation(
                    "loopback_token_hash must be a 64-character SHA-256 hex digest".into(),
                ));
            }
            if owner_user_id.trim().is_empty() {
                return Err(ErpError::Validation(
                    "owner_user_id must not be empty".into(),
                ));
            }
            let owner_email = local_owner_email(owner_user_id);
            store.ensure_system_user(owner_user_id, &owner_email)?;
        }

        Ok(Self {
            store,
            mode,
            jwt_verifier: None,
            session_ttl: Duration::seconds(DEFAULT_SESSION_TTL_SECS),
        })
    }

    /// Convenience constructor for [`AuthMode::LocalSingleOwner`] returning
    /// `(AuthService, raw_loopback_token)`.
    pub fn local_single_owner(
        store: AuthStore,
        owner_user_id: impl Into<String>,
    ) -> ErpResult<(Self, String)> {
        let (mode, raw_token) = AuthMode::generate_local_single_owner(owner_user_id);
        let service = Self::new(store, mode)?;
        Ok((service, raw_token))
    }

    /// Gives the single-owner owner `name` when the owner record has no name yet. A name the
    /// person set stays.
    pub fn name_unnamed_owner(&self, name: &str) -> ErpResult<()> {
        let AuthMode::LocalSingleOwner { owner_user_id, .. } = &self.mode else {
            return Ok(());
        };
        let Some(owner) = self.store.get_user_by_id(owner_user_id)? else {
            return Ok(());
        };
        if owner.display_name.trim().is_empty() {
            self.store.set_display_name(owner_user_id, name)?;
        }
        Ok(())
    }

    /// Sets the name `user_id` goes by everywhere a person reads it.
    pub fn set_display_name(&self, user_id: &str, display_name: &str) -> ErpResult<UserRecord> {
        self.store.set_display_name(user_id, display_name)
    }

    /// Convenience constructor for [`AuthMode::MultiUser`].
    pub fn multi_user(store: AuthStore) -> Self {
        Self {
            store,
            mode: AuthMode::MultiUser,
            jwt_verifier: None,
            session_ttl: Duration::seconds(DEFAULT_SESSION_TTL_SECS),
        }
    }

    /// Enables HS256 JWT/OIDC bearer token verification as a fallback after loopback and API/agent
    /// token lookup.
    pub fn with_jwt_verifier(mut self, verifier: JwtVerifier) -> Self {
        self.jwt_verifier = Some(verifier);
        self
    }

    /// Overrides the lifetime (in seconds) of newly minted browser sessions.
    pub fn with_session_ttl_secs(mut self, ttl_secs: i64) -> ErpResult<Self> {
        if ttl_secs <= 0 {
            return Err(ErpError::Validation(
                "session TTL must be positive".into(),
            ));
        }
        let duration = Duration::try_seconds(ttl_secs)
            .ok_or_else(|| ErpError::Validation("session TTL out of range".into()))?;
        self.session_ttl = duration;
        Ok(self)
    }

    /// Returns the configured [`AuthMode`].
    pub fn mode(&self) -> &AuthMode {
        &self.mode
    }

    /// Returns a reference to the underlying [`AuthStore`].
    pub fn store(&self) -> &AuthStore {
        &self.store
    }

    /// Returns the configured [`JwtVerifier`], if any.
    pub fn jwt_verifier(&self) -> Option<&JwtVerifier> {
        self.jwt_verifier.as_ref()
    }

    /// Returns the configured session lifetime in seconds.
    pub fn session_ttl_secs(&self) -> i64 {
        self.session_ttl.num_seconds()
    }

    /// Registers a new user with an Argon2id password hash.
    pub fn register_user(
        &self,
        email: &str,
        display_name: &str,
        password: &str,
    ) -> ErpResult<UserRecord> {
        self.store.create_user(email, display_name, password)
    }

    /// Authenticates an email + password against Argon2id and mints a 256-bit random session
    /// token (storing ONLY its SHA-256 hash in SQLite).
    pub fn authenticate_password(&self, email: &str, password: &str) -> ErpResult<MintedSession> {
        let Some(user) = self.store.get_user_by_email(email)? else {
            return Err(auth_denied("anonymous", "authenticate", "auth"));
        };
        if !user.is_active {
            return Err(auth_denied(&user.user_id, "authenticate", "auth"));
        }
        if !verify_password(password, &user.password_hash) {
            return Err(auth_denied(&user.user_id, "authenticate", "auth"));
        }
        self.mint_session_for_user(&user.user_id)
    }

    /// Exchanges the per-launch loopback token (`POST /api/auth/loopback-exchange`) for a
    /// real persisted session token intended for an `HttpOnly; SameSite=Lax` cookie.
    ///
    /// Fails closed in [`AuthMode::MultiUser`] or on any invalid/empty loopback token.
    pub fn exchange_loopback_token(&self, raw_loopback_token: &str) -> ErpResult<MintedSession> {
        let AuthMode::LocalSingleOwner {
            loopback_token_hash,
            owner_user_id,
            ..
        } = &self.mode
        else {
            return Err(auth_denied("anonymous", "loopback_exchange", "auth"));
        };

        if raw_loopback_token.trim().is_empty() {
            return Err(auth_denied("anonymous", "loopback_exchange", "auth"));
        }
        let candidate_hash = sha256_hex(raw_loopback_token);
        if !constant_time_eq(candidate_hash.as_bytes(), loopback_token_hash.as_bytes()) {
            return Err(auth_denied("anonymous", "loopback_exchange", "auth"));
        }

        if let Some(user) = self.store.get_user_by_id(owner_user_id)?
            && !user.is_active
        {
            return Err(auth_denied(owner_user_id, "loopback_exchange", "auth"));
        }

        self.mint_session_for_user(owner_user_id)
    }

    /// Revokes a session token immediately.
    pub fn logout_session(&self, raw_session_token: &str) -> ErpResult<bool> {
        if raw_session_token.trim().is_empty() {
            return Ok(false);
        }
        self.store.revoke_session_by_token(raw_session_token)
    }

    /// Grants or updates explicit per-tenant RBAC membership for `user_id`.
    pub fn grant_membership(
        &self,
        user_id: &str,
        tenant_slug: &str,
        roles: Vec<Role>,
        allowed_companies: Vec<CompanyCode>,
        allowed_plants: Vec<PlantId>,
    ) -> ErpResult<TenantMembership> {
        let tenant = validate_tenant_slug(tenant_slug)?;
        let dedup_roles = dedup_roles(roles);
        if dedup_roles.is_empty() {
            return Err(ErpError::Validation(
                "membership must specify at least one role".into(),
            ));
        }
        if self.store.get_user_by_id(user_id)?.is_none() {
            return Err(ErpError::NotFound(format!("user '{user_id}' not found")));
        }

        let membership = TenantMembership {
            user_id: user_id.to_string(),
            tenant_slug: tenant,
            roles: dedup_roles,
            allowed_companies: dedup_vec(allowed_companies),
            allowed_plants: dedup_vec(allowed_plants),
        };
        self.store.upsert_membership(&membership)?;
        Ok(membership)
    }

    /// Revokes `user_id`'s membership from `tenant_slug`.
    pub fn revoke_membership(&self, user_id: &str, tenant_slug: &str) -> ErpResult<bool> {
        self.store.revoke_membership(user_id, tenant_slug)
    }

    /// Returns ONLY the tenants `user_id` is explicitly authorized for (preventing cross-tenant
    /// vault enumeration).
    pub fn list_user_tenants(&self, user_id: &str) -> ErpResult<Vec<String>> {
        self.store.list_user_tenants(user_id)
    }

    /// Mints a scoped API token (`bct_...`) pinned to `tenant_slug` for `user_id`.
    ///
    /// Enforces least privilege: requested roles and company/plant scopes cannot escalate beyond
    /// the user's own membership on `tenant_slug`.
    #[allow(clippy::too_many_arguments)]
    pub fn mint_api_token(
        &self,
        user_id: &str,
        tenant_slug: &str,
        label: &str,
        roles: Vec<Role>,
        allowed_companies: Vec<CompanyCode>,
        allowed_plants: Vec<PlantId>,
        expires_at: Option<DateTime<Utc>>,
    ) -> ErpResult<MintedApiToken> {
        let tenant = validate_tenant_slug(tenant_slug)?;
        let label = validate_label(label)?;
        let now = Utc::now();
        validate_optional_expiry(expires_at, now)?;

        let roles = dedup_roles(roles);
        if roles.is_empty() {
            return Err(ErpError::Validation(
                "API token must specify at least one role".into(),
            ));
        }

        let (membership, companies, plants) = self.resolve_token_scope(
            user_id,
            &tenant,
            allowed_companies,
            allowed_plants,
        )?;

        if let Some(m) = &membership {
            for role in &roles {
                if !membership_allows_role(m, *role) {
                    return Err(auth_denied(user_id, "mint_api_token_role", &tenant));
                }
            }
        }

        let raw_token = generate_random_token(TOKEN_PREFIX_API);
        let record = ApiTokenRecord {
            token_id: Uuid::now_v7().to_string(),
            token_hash: sha256_hex(&raw_token),
            user_id: user_id.to_string(),
            tenant_slug: tenant,
            label,
            roles,
            allowed_companies: companies,
            allowed_plants: plants,
            is_agent: false,
            expires_at,
            revoked: false,
            created_at: now,
        };
        self.store.insert_api_token(&record)?;
        Ok(MintedApiToken { raw_token, record })
    }

    /// Mints a strictly non-posting agent token (`bca_...`) pinned to `tenant_slug`.
    ///
    /// **Hard invariant**: agent tokens ALWAYS force `roles = vec![Role::Agent]` and
    /// `is_agent = true`, and can NEVER hold `Admin`, `Accountant`, `Buyer`, `SalesRep`, or any
    /// other commit role.
    pub fn mint_agent_token(
        &self,
        user_id: &str,
        tenant_slug: &str,
        label: &str,
        allowed_companies: Vec<CompanyCode>,
        allowed_plants: Vec<PlantId>,
        expires_at: Option<DateTime<Utc>>,
    ) -> ErpResult<MintedApiToken> {
        let tenant = validate_tenant_slug(tenant_slug)?;
        let label = validate_label(label)?;
        let now = Utc::now();
        validate_optional_expiry(expires_at, now)?;

        let (_membership, companies, plants) = self.resolve_token_scope(
            user_id,
            &tenant,
            allowed_companies,
            allowed_plants,
        )?;

        let raw_token = generate_random_token(TOKEN_PREFIX_AGENT);
        let record = ApiTokenRecord {
            token_id: Uuid::now_v7().to_string(),
            token_hash: sha256_hex(&raw_token),
            user_id: user_id.to_string(),
            tenant_slug: tenant,
            label,
            roles: vec![Role::Agent],
            allowed_companies: companies,
            allowed_plants: plants,
            is_agent: true,
            expires_at,
            revoked: false,
            created_at: now,
        };
        self.store.insert_api_token(&record)?;
        Ok(MintedApiToken { raw_token, record })
    }

    /// Immediately revokes an API or agent token by `token_id`.
    pub fn revoke_api_token(&self, token_id: &str) -> ErpResult<bool> {
        self.store.revoke_api_token(token_id)
    }

    /// Immediately revokes an API or agent token belonging to `tenant_slug`.
    pub fn revoke_api_token_for_tenant(
        &self,
        token_id: &str,
        tenant_slug: &str,
    ) -> ErpResult<bool> {
        let tenant = validate_tenant_slug(tenant_slug)?;
        self.store.revoke_api_token_for_tenant(token_id, &tenant)
    }

    /// Lists API/agent token metadata owned by `user_id`, optionally filtered to one tenant.
    pub fn list_api_tokens(
        &self,
        user_id: &str,
        tenant_slug: Option<&str>,
    ) -> ErpResult<Vec<ApiTokenRecord>> {
        self.store.list_api_tokens(user_id, tenant_slug)
    }

    /// Verifies a session cookie token against `tenant_slug`. Fails closed on missing,
    /// invalid, expired, revoked, inactive-user, or unauthorized-tenant sessions.
    pub fn verify_session_token(
        &self,
        raw_token: &str,
        tenant_slug: &str,
    ) -> ErpResult<AuthenticatedPrincipal> {
        let tenant = validate_tenant_slug(tenant_slug)
            .map_err(|_| auth_denied("anonymous", "session", tenant_slug))?;
        let user = self.resolve_session_cookie(raw_token, &tenant)?;
        let actor = self.resolve_actor_for_tenant(&user, &tenant)?;
        Ok(AuthenticatedPrincipal {
            user_id: user.user_id,
            email: user.email,
            display_name: user.display_name,
            tenant_slug: tenant,
            actor,
            is_agent: false,
            auth_method: AuthMethod::SessionCookie,
        })
    }

    /// Verifies an `Authorization: Bearer` token against `tenant_slug`.
    ///
    /// Verification order (fail-closed at every step):
    /// 1. Per-launch loopback token when in [`AuthMode::LocalSingleOwner`].
    /// 2. Scoped API or agent token in `api_tokens` (strictly tenant-pinned, revocation/expiry
    ///    checked, and `Role::Agent` invariant enforced on agent tokens).
    /// 3. Optional HS256 JWT/OIDC bearer token via [`JwtVerifier`].
    pub fn verify_bearer_token(
        &self,
        raw_token: &str,
        tenant_slug: &str,
    ) -> ErpResult<AuthenticatedPrincipal> {
        let tenant = validate_tenant_slug(tenant_slug)
            .map_err(|_| auth_denied("anonymous", "bearer", tenant_slug))?;
        if raw_token.trim().is_empty() {
            return Err(auth_denied("anonymous", "bearer", &tenant));
        }

        // 1. Local single-owner loopback token check (constant time on SHA-256 hex digest).
        if let Some(user) = self.resolve_loopback_owner(raw_token, &tenant)? {
            let actor = self.resolve_actor_for_tenant(&user, &tenant)?;
            return Ok(AuthenticatedPrincipal {
                user_id: user.user_id,
                email: user.email,
                display_name: user.display_name,
                tenant_slug: tenant,
                actor,
                is_agent: false,
                auth_method: AuthMethod::LoopbackToken,
            });
        }

        // 2. Scoped API / agent token lookup.
        if let Some((tok, user)) = self.resolve_active_api_token(raw_token, &tenant)? {
            if !constant_time_eq(tok.tenant_slug.as_bytes(), tenant.as_bytes()) {
                return Err(auth_denied(&tok.user_id, "tenant_access", &tenant));
            }

            let membership = self.store.get_membership(&user.user_id, &tenant)?;
            if membership.is_none() && !self.is_local_owner(&user.user_id) {
                return Err(auth_denied(&user.user_id, "tenant_access", &tenant));
            }

            let effective_roles = if tok.is_agent {
                if tok.roles.len() != 1 || tok.roles[0] != Role::Agent {
                    return Err(auth_denied(&user.user_id, "agent_token", &tenant));
                }
                vec![Role::Agent]
            } else {
                if tok.roles.is_empty() {
                    return Err(auth_denied(&user.user_id, "api_token", &tenant));
                }
                if let Some(m) = &membership {
                    for role in &tok.roles {
                        if !membership_allows_role(m, *role) {
                            return Err(auth_denied(&user.user_id, "api_token", &tenant));
                        }
                    }
                }
                tok.roles
            };

            let (allowed_companies, allowed_plants) = match &membership {
                Some(m) => (
                    constrain_scope(&m.allowed_companies, &tok.allowed_companies)
                        .ok_or_else(|| auth_denied(&user.user_id, "company_scope", &tenant))?,
                    constrain_scope(&m.allowed_plants, &tok.allowed_plants)
                        .ok_or_else(|| auth_denied(&user.user_id, "plant_scope", &tenant))?,
                ),
                None => (tok.allowed_companies, tok.allowed_plants),
            };

            let mut actor = Actor {
                id: user.user_id.clone(),
                display_name: user.display_name.clone(),
                roles: effective_roles,
                allowed_companies,
                allowed_plants,
            };
            if tok.is_agent {
                actor = acting_as_agent(actor);
            }
            return Ok(AuthenticatedPrincipal {
                user_id: user.user_id,
                email: user.email,
                display_name: user.display_name,
                tenant_slug: tenant,
                actor,
                is_agent: tok.is_agent,
                auth_method: if tok.is_agent {
                    AuthMethod::AgentToken
                } else {
                    AuthMethod::ApiToken
                },
            });
        }

        // 3. Optional HS256 JWT / OIDC gateway bearer token verification.
        if let Some(verifier) = &self.jwt_verifier {
            let claims = verifier.verify_now(raw_token, &tenant)?;
            let is_agent = claims.is_agent.unwrap_or(false)
                || claims.roles.iter().all(|r| *r == Role::Agent);
            if is_agent && claims.roles.iter().any(|r| *r != Role::Agent) {
                return Err(auth_denied(&claims.sub, "agent_jwt", &tenant));
            }
            let email = claims.email.unwrap_or_default();
            let display_name = claims
                .name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if !email.is_empty() {
                        email.clone()
                    } else {
                        claims.sub.clone()
                    }
                });
            let mut actor = Actor {
                id: claims.sub.clone(),
                display_name: display_name.clone(),
                roles: claims.roles,
                allowed_companies: claims.companies,
                allowed_plants: claims.plants,
            };
            if is_agent {
                actor = acting_as_agent(actor);
            }
            return Ok(AuthenticatedPrincipal {
                user_id: claims.sub,
                email,
                display_name,
                tenant_slug: claims.tenant,
                actor,
                is_agent,
                auth_method: AuthMethod::JwtBearer,
            });
        }

        Err(auth_denied("anonymous", "authenticate", &tenant))
    }

    /// Verifies a session cookie or bearer token for routes that are not scoped to one tenant
    /// path parameter (such as `/api/auth/me` and `/api/tenants`).
    pub fn verify_user_credentials(
        &self,
        session_cookie_token: Option<&str>,
        bearer_token: Option<&str>,
    ) -> ErpResult<AuthenticatedSession> {
        if let Some(raw_bearer) = bearer_token {
            if raw_bearer.trim().is_empty() {
                return Err(auth_denied("anonymous", "bearer", "auth"));
            }
            if let Some(user) = self.resolve_loopback_owner(raw_bearer, "auth")? {
                return Ok(AuthenticatedSession {
                    user,
                    auth_method: AuthMethod::LoopbackToken,
                    is_agent: false,
                    is_local_owner: true,
                    pinned_tenant: None,
                });
            }
            if let Some((tok, user)) = self.resolve_active_api_token(raw_bearer, "auth")? {
                let is_local_owner = !tok.is_agent && self.is_local_owner(&user.user_id);
                return Ok(AuthenticatedSession {
                    user,
                    auth_method: if tok.is_agent {
                        AuthMethod::AgentToken
                    } else {
                        AuthMethod::ApiToken
                    },
                    is_agent: tok.is_agent,
                    is_local_owner,
                    pinned_tenant: Some(tok.tenant_slug),
                });
            }
            return Err(auth_denied("anonymous", "authenticate", "auth"));
        }

        if let Some(raw_cookie) = session_cookie_token {
            let user = self.resolve_session_cookie(raw_cookie, "auth")?;
            let is_local_owner = self.is_local_owner(&user.user_id);
            return Ok(AuthenticatedSession {
                user,
                auth_method: AuthMethod::SessionCookie,
                is_agent: false,
                is_local_owner,
                pinned_tenant: None,
            });
        }

        Err(auth_denied("anonymous", "authenticate", "auth"))
    }

    /// Convenience entrypoint for HTTP middleware: checks `Authorization: Bearer` first (failing
    /// closed if explicitly presented and invalid), otherwise checks the `HttpOnly` session
    /// cookie; fails closed when neither is provided.
    pub fn verify_credentials(
        &self,
        session_cookie_token: Option<&str>,
        bearer_token: Option<&str>,
        tenant_slug: &str,
    ) -> ErpResult<AuthenticatedPrincipal> {
        if let Some(bearer) = bearer_token {
            return self.verify_bearer_token(bearer, tenant_slug);
        }
        if let Some(cookie) = session_cookie_token {
            return self.verify_session_token(cookie, tenant_slug);
        }
        Err(auth_denied("anonymous", "authenticate", tenant_slug))
    }

    fn resolve_session_cookie(&self, raw_token: &str, scope: &str) -> ErpResult<UserRecord> {
        if raw_token.trim().is_empty() {
            return Err(auth_denied("anonymous", "session", scope));
        }
        let Some(session) = self.store.find_session_by_token(raw_token)? else {
            return Err(auth_denied("anonymous", "session", scope));
        };
        if session.revoked || session.expires_at <= Utc::now() {
            return Err(auth_denied(&session.user_id, "session", scope));
        }
        let Some(user) = self.store.get_user_by_id(&session.user_id)? else {
            return Err(auth_denied(&session.user_id, "session", scope));
        };
        if !user.is_active {
            return Err(auth_denied(&user.user_id, "session", scope));
        }
        Ok(user)
    }

    fn resolve_loopback_owner(
        &self,
        raw_token: &str,
        scope: &str,
    ) -> ErpResult<Option<UserRecord>> {
        let AuthMode::LocalSingleOwner {
            loopback_token_hash,
            owner_user_id,
            ..
        } = &self.mode
        else {
            return Ok(None);
        };
        let candidate_hash = sha256_hex(raw_token);
        if !constant_time_eq(candidate_hash.as_bytes(), loopback_token_hash.as_bytes()) {
            return Ok(None);
        }
        let Some(user) = self.store.get_user_by_id(owner_user_id)? else {
            return Err(auth_denied(owner_user_id, "loopback_token", scope));
        };
        if !user.is_active {
            return Err(auth_denied(owner_user_id, "loopback_token", scope));
        }
        Ok(Some(user))
    }

    fn resolve_active_api_token(
        &self,
        raw_token: &str,
        scope: &str,
    ) -> ErpResult<Option<(ApiTokenRecord, UserRecord)>> {
        let Some(tok) = self.store.find_api_token_by_raw(raw_token)? else {
            return Ok(None);
        };
        let now = Utc::now();
        if tok.revoked || tok.expires_at.is_some_and(|exp| exp <= now) {
            return Err(auth_denied(&tok.user_id, "api_token", scope));
        }
        let Some(user) = self.store.get_user_by_id(&tok.user_id)? else {
            return Err(auth_denied(&tok.user_id, "api_token", scope));
        };
        if !user.is_active {
            return Err(auth_denied(&user.user_id, "api_token", scope));
        }
        Ok(Some((tok, user)))
    }

    fn mint_session_for_user(&self, user_id: &str) -> ErpResult<MintedSession> {
        let raw_token = generate_random_token(TOKEN_PREFIX_SESSION);
        let expires_at = Utc::now() + self.session_ttl;
        self.store.insert_session(user_id, &raw_token, expires_at)?;
        Ok(MintedSession {
            raw_token,
            user_id: user_id.to_string(),
            expires_at,
        })
    }

    fn is_local_owner(&self, user_id: &str) -> bool {
        matches!(
            &self.mode,
            AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == user_id
        )
    }

    fn resolve_actor_for_tenant(&self, user: &UserRecord, tenant_slug: &str) -> ErpResult<Actor> {
        if let Some(membership) = self.store.get_membership(&user.user_id, tenant_slug)? {
            if membership.roles.is_empty() {
                return Err(auth_denied(&user.user_id, "tenant_access", tenant_slug));
            }
            return Ok(Actor {
                id: user.user_id.clone(),
                display_name: user.display_name.clone(),
                roles: membership.roles,
                allowed_companies: membership.allowed_companies,
                allowed_plants: membership.allowed_plants,
            });
        }

        if self.is_local_owner(&user.user_id) {
            return Ok(Actor {
                id: user.user_id.clone(),
                display_name: user.display_name.clone(),
                roles: vec![Role::Admin],
                allowed_companies: vec![],
                allowed_plants: vec![],
            });
        }

        Err(auth_denied(&user.user_id, "tenant_access", tenant_slug))
    }

    fn resolve_token_scope(
        &self,
        user_id: &str,
        tenant: &str,
        requested_companies: Vec<CompanyCode>,
        requested_plants: Vec<PlantId>,
    ) -> ErpResult<(Option<TenantMembership>, Vec<CompanyCode>, Vec<PlantId>)> {
        let Some(user) = self.store.get_user_by_id(user_id)? else {
            return Err(auth_denied(user_id, "mint_token", tenant));
        };
        if !user.is_active {
            return Err(auth_denied(user_id, "mint_token", tenant));
        }

        let requested_companies = dedup_vec(requested_companies);
        let requested_plants = dedup_vec(requested_plants);

        let membership = self.store.get_membership(user_id, tenant)?;
        match membership {
            Some(m) => {
                let companies = narrow_requested_scope(&m.allowed_companies, requested_companies)
                    .ok_or_else(|| auth_denied(user_id, "mint_token_company_scope", tenant))?;
                let plants = narrow_requested_scope(&m.allowed_plants, requested_plants)
                    .ok_or_else(|| auth_denied(user_id, "mint_token_plant_scope", tenant))?;
                Ok((Some(m), companies, plants))
            }
            None if self.is_local_owner(user_id) => {
                Ok((None, requested_companies, requested_plants))
            }
            None => Err(auth_denied(user_id, "mint_token", tenant)),
        }
    }
}

fn is_agent_allowed_permission(permission: Permission) -> bool {
    Role::Agent.permissions().contains(&permission)
}

fn membership_allows_role(membership: &TenantMembership, requested: Role) -> bool {
    membership.roles.contains(&Role::Admin) || membership.roles.contains(&requested)
}

fn narrow_requested_scope<T: PartialEq + Clone>(
    parent_scope: &[T],
    requested: Vec<T>,
) -> Option<Vec<T>> {
    if parent_scope.is_empty() {
        return Some(requested);
    }
    if requested.is_empty() {
        return Some(parent_scope.to_vec());
    }
    if requested.iter().all(|item| parent_scope.contains(item)) {
        Some(requested)
    } else {
        None
    }
}

fn constrain_scope<T: PartialEq + Clone>(parent_scope: &[T], token_scope: &[T]) -> Option<Vec<T>> {
    if parent_scope.is_empty() {
        return Some(token_scope.to_vec());
    }
    if token_scope.is_empty() {
        return Some(parent_scope.to_vec());
    }
    let intersected: Vec<T> = token_scope
        .iter()
        .filter(|item| parent_scope.contains(item))
        .cloned()
        .collect();
    if intersected.is_empty() {
        None
    } else {
        Some(intersected)
    }
}

fn dedup_roles(roles: Vec<Role>) -> Vec<Role> {
    dedup_vec(roles)
}

fn dedup_vec<T: PartialEq>(items: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// The id a record carries when a person's agent acted for them.
pub fn agent_actor_id(person_id: &str) -> String {
    format!("agent:{person_id}")
}

/// The person an agent acted for, when `actor_id` is an agent's.
pub fn agent_person_id(actor_id: &str) -> Option<&str> {
    actor_id.strip_prefix("agent:")
}

/// How a person's name reads on what their agent did.
pub fn agent_display_name(person: &str) -> String {
    format!("{person} (Agent)")
}

/// A person's actor as their agent: the same grant, under an id and a name that say an agent
/// acted, so every record it leaves says so.
fn acting_as_agent(person: Actor) -> Actor {
    Actor {
        id: agent_actor_id(&person.id),
        display_name: agent_display_name(&person.display_name),
        ..person
    }
}

fn validate_label(label: &str) -> ErpResult<String> {
    let trimmed = label.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(ErpError::Validation(
            "token label must be between 1 and 128 characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_optional_expiry(expires_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> ErpResult<()> {
    if let Some(exp) = expires_at
        && exp <= now
    {
        return Err(ErpError::Validation(
            "token expiration must be in the future".into(),
        ));
    }
    Ok(())
}

fn local_owner_email(owner_user_id: &str) -> String {
    let trimmed = owner_user_id.trim();
    if trimmed.contains('@') && normalize_email(trimmed).is_ok() {
        return trimmed.to_ascii_lowercase();
    }
    let mut local: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if local.is_empty() {
        local.push_str("local-owner");
    }
    format!("{local}@localhost.local")
}

fn auth_denied(actor: &str, permission: &str, scope: &str) -> ErpError {
    ErpError::Unauthorized {
        actor: actor.to_string(),
        permission: permission.to_string(),
        company: scope.to_string(),
    }
}
