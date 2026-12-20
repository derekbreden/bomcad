use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use bomcad_auth::{
    AuthMethod, AuthMode, AuthenticatedPrincipal, TenantMemberRecord, TenantMembership, UserRecord,
    agent_actor_id, agent_display_name, agent_person_id, extract_bearer_token,
    extract_session_cookie,
};
use bomcad_cad_bridge::service::CadHostRoots;
use bomcad_erp_core::{
    Actor, CapabilityMap, CompanyCode, Currency, ErpError, ErpResult, FxTable, Permission, PlantId,
    Role, capabilities_for_actor,
};
use bomcad_integrations::service::{
    IntegrationResult, WebhookHeaders, WebhookOutcome, process_global_webhook,
    process_tenant_webhook,
};
use bomcad_integrations::vault::{TenantCredentialVault, VaultError};
use bomcad_master::BusinessProfile;
use bomcad_platform_db::{
    InPlaceRestoreReport, TenantBackupReport, TenantDb, TenantDescriptor, TenantHealthStats,
};
use bomcad_samples::{SampleResult, SeedSampleRequest};
use bomcad_sap_bridge::hana::service::HanaHostRoots;
use serde_json::Value as JsonValue;
use tokio::sync::broadcast;

use crate::envelope::ApiError;
use crate::handlers::auth::MembershipView;
use crate::state::App;

/// Declarative access rule attached to every route in the route table.
///
/// The same value enforces request authorization at runtime, documents security in the
/// generated OpenAPI specification, and drives the exhaustive role-matrix tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Route answers without credentials (status check, OpenAPI spec, sign-in endpoints).
    Public,
    /// Route verifies a cryptographic provider HMAC or JWT webhook signature.
    SignedWebhook,
    /// Route requires a verified user session or bearer token (no tenant path parameter).
    SignedIn {
        allow_agent: bool,
        allow_pinned: bool,
    },
    /// Route requires verified membership in `{tenant}` holding at least one listed permission.
    TenantAny {
        permissions: &'static [Permission],
        allow_agent: bool,
    },
    /// Route requires verified membership in `{tenant}` holding at least one listed role.
    TenantRoles {
        roles: &'static [Role],
        allow_agent: bool,
    },
}

impl Access {
    /// Returns true if a tenant member holding `role` (and `is_agent`) satisfies this rule.
    pub fn allows_role(self, role: Role, is_agent: bool) -> bool {
        match self {
            Self::Public | Self::SignedWebhook => true,
            Self::SignedIn { allow_agent, .. } => !is_agent || allow_agent,
            Self::TenantAny {
                permissions,
                allow_agent,
            } => {
                if is_agent && !allow_agent {
                    return false;
                }
                let role_perms = role.permissions();
                permissions.iter().any(|req| role_perms.contains(req))
            }
            Self::TenantRoles { roles, allow_agent } => {
                if is_agent && !allow_agent {
                    return false;
                }
                roles.contains(&role)
            }
        }
    }

    pub fn is_public(self) -> bool {
        matches!(self, Self::Public)
    }

    pub fn is_signed_webhook(self) -> bool {
        matches!(self, Self::SignedWebhook)
    }

    pub fn is_tenant_scoped(self) -> bool {
        matches!(self, Self::TenantAny { .. } | Self::TenantRoles { .. })
    }
}

#[derive(Clone, Copy)]
struct Sealed;

/// Context passed to `Public` handlers. Carries no authenticated identity and no tenant store.
#[derive(Clone)]
pub struct PublicContext {
    pub app: App,
    _sealed: Sealed,
}

/// Context passed to cryptographically signed webhook receivers.
#[derive(Clone)]
pub struct SignedWebhookContext {
    app: App,
    _sealed: Sealed,
}

impl SignedWebhookContext {
    /// Verifies and ingests a cryptographically signed tenant webhook.
    pub fn process_tenant_webhook(
        &self,
        tenant: &str,
        provider: &str,
        headers: &WebhookHeaders,
        body: &[u8],
        now_unix: i64,
    ) -> IntegrationResult<WebhookOutcome> {
        let outcome = process_tenant_webhook(&self.app, tenant, provider, headers, body, now_unix)?;
        if let Some((ref slug, ref event)) = outcome.notify_tenant {
            self.app.publish_tenant_event(slug, event.clone());
        }
        Ok(outcome)
    }

    /// Verifies and routes a cryptographically signed global webhook.
    pub fn process_global_webhook(
        &self,
        provider: &str,
        headers: &WebhookHeaders,
        body: &[u8],
        now_unix: i64,
    ) -> IntegrationResult<WebhookOutcome> {
        let outcome = process_global_webhook(&self.app, provider, headers, body, now_unix)?;
        if let Some((ref slug, ref event)) = outcome.notify_tenant {
            self.app.publish_tenant_event(slug, event.clone());
        }
        Ok(outcome)
    }
}

/// Context passed to `SignedIn` handlers after credentials have been verified.
#[derive(Clone)]
pub struct Session {
    pub app: App,
    pub user: UserRecord,
    pub auth_method: AuthMethod,
    pub is_agent: bool,
    pub is_local_owner: bool,
    pub pinned_tenant: Option<String>,
    _sealed: Sealed,
}

impl Session {
    pub fn list_tenants(&self) -> ErpResult<Vec<TenantDescriptor>> {
        self.app.list_tenants_for_user(
            &self.user.user_id,
            self.is_local_owner,
            self.pinned_tenant.as_deref(),
        )
    }

    pub fn inspect_authorized_tenant(
        &self,
        slug: &str,
    ) -> Option<(TenantHealthStats, Option<String>, Option<String>, bool)> {
        self.app.inspect_authorized_tenant(slug)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_tenant(
        &self,
        slug: &str,
        profile: BusinessProfile,
        accounting_basis: &str,
        default_area: &str,
        legal_name: Option<&str>,
        company_code: Option<&str>,
        currency: Currency,
        fiscal_year_start_month: u8,
        country_iso2: &str,
        companies: Vec<CompanyCode>,
        plants: Vec<PlantId>,
    ) -> ErpResult<(Option<JsonValue>, usize, TenantHealthStats)> {
        self.app.create_tenant_for_user(
            &self.user.user_id,
            slug,
            profile,
            accounting_basis,
            default_area,
            legal_name,
            company_code,
            currency,
            fiscal_year_start_month,
            country_iso2,
            companies,
            plants,
        )
    }

    /// Projects the caller's effective memberships and UI capability flags across visible tenants.
    pub fn memberships(&self) -> ErpResult<Vec<MembershipView>> {
        let mut by_tenant: BTreeMap<String, TenantMembership> = self
            .app
            .auth()
            .store()
            .list_user_memberships(&self.user.user_id)?
            .into_iter()
            .filter(|m| {
                self.pinned_tenant
                    .as_deref()
                    .is_none_or(|pinned| pinned == m.tenant_slug)
            })
            .map(|m| (m.tenant_slug.clone(), m))
            .collect();

        if self.is_local_owner {
            for tenant in self.list_tenants()? {
                by_tenant
                    .entry(tenant.slug.clone())
                    .or_insert_with(|| TenantMembership {
                        user_id: self.user.user_id.clone(),
                        tenant_slug: tenant.slug,
                        roles: vec![Role::Admin],
                        allowed_companies: Vec::new(),
                        allowed_plants: Vec::new(),
                    });
            }
        }

        let views = by_tenant
            .into_values()
            .map(|m| {
                let actor = Actor {
                    id: self.user.user_id.clone(),
                    display_name: self.user.display_name.clone(),
                    roles: if self.is_agent {
                        vec![Role::Agent]
                    } else {
                        m.roles
                    },
                    allowed_companies: m.allowed_companies.clone(),
                    allowed_plants: m.allowed_plants.clone(),
                };
                let mut effective_permissions: Vec<String> = actor
                    .effective_permissions()
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                effective_permissions.sort();
                let capabilities = capabilities_for_actor(&actor, self.is_agent);
                MembershipView {
                    user_id: self.user.user_id.clone(),
                    tenant_slug: m.tenant_slug,
                    roles: actor.roles,
                    allowed_companies: m.allowed_companies,
                    allowed_plants: m.allowed_plants,
                    effective_permissions,
                    capabilities,
                }
            })
            .collect();

        Ok(views)
    }

    pub fn default_capabilities(&self, memberships: &[MembershipView]) -> CapabilityMap {
        if self.app.auth().mode().is_local_single_owner() && self.is_local_owner && !self.is_agent {
            let mut admin_actor = Actor::system_admin(&self.user.user_id);
            admin_actor.display_name = self.user.display_name.clone();
            return capabilities_for_actor(&admin_actor, false);
        }
        if self.is_agent {
            let agent_actor = Actor {
                id: self.user.user_id.clone(),
                display_name: self.user.display_name.clone(),
                roles: vec![Role::Agent],
                allowed_companies: Vec::new(),
                allowed_plants: Vec::new(),
            };
            return capabilities_for_actor(&agent_actor, true);
        }
        if let Some(first) = memberships.first() {
            return first.capabilities.clone();
        }
        let empty_actor = Actor {
            id: self.user.user_id.clone(),
            display_name: self.user.display_name.clone(),
            roles: Vec::new(),
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };
        capabilities_for_actor(&empty_actor, false)
    }

    pub fn seed_sample(&self, req: &SeedSampleRequest) -> SampleResult<(bool, JsonValue)> {
        self.app.seed_sample_for_user(
            &self.user.user_id,
            &self.user.display_name,
            self.is_local_owner,
            req,
        )
    }
}

/// Context passed to tenant-scoped handlers after authentication, tenant membership,
/// RBAC permission checks, and tenant vault lookup have all succeeded.
#[derive(Clone)]
pub struct TenantContext {
    pub app: App,
    pub principal: AuthenticatedPrincipal,
    pub db: Arc<TenantDb>,
    _sealed: Sealed,
}

impl TenantContext {
    pub fn tenant(&self) -> &str {
        &self.principal.tenant_slug
    }

    pub fn actor(&self) -> &Actor {
        &self.principal.actor
    }

    /// The name records carry for whoever is acting: the person, or "Name (Agent)" when their
    /// agent is.
    pub fn display_name(&self) -> &str {
        &self.principal.actor.display_name
    }

    pub fn email(&self) -> &str {
        &self.principal.email
    }

    /// The name and email for a person's id, or "Name (Agent)" for their agent's.
    pub fn resolve_user_display_name(&self, user_id: &str) -> Option<(String, String)> {
        let person = agent_person_id(user_id);
        self.app
            .auth()
            .store()
            .get_user_by_id(person.unwrap_or(user_id))
            .ok()
            .flatten()
            .map(|u| match person {
                Some(_) => (agent_display_name(&u.display_name), u.email),
                None => (u.display_name, u.email),
            })
    }

    pub fn is_agent(&self) -> bool {
        self.principal.is_agent
    }

    pub fn is_local_owner(&self) -> bool {
        matches!(
            self.app.auth().mode(),
            AuthMode::LocalSingleOwner { owner_user_id, .. }
                if owner_user_id == &self.principal.user_id
        )
    }

    pub fn active_member_count(&self) -> usize {
        let members = self.tenant_members().unwrap_or_default();
        let mut count = members.iter().filter(|m| m.user.is_active).count();
        if let AuthMode::LocalSingleOwner { owner_user_id, .. } = self.app.auth().mode() {
            let owner_seen = members.iter().any(|m| &m.user.user_id == owner_user_id);
            if !owner_seen {
                let owner_active = self
                    .app
                    .auth()
                    .store()
                    .get_user_by_id(owner_user_id)
                    .ok()
                    .flatten()
                    .is_none_or(|u| u.is_active);
                if owner_active {
                    count += 1;
                }
            }
        }
        count
    }

    pub fn workspace_root(&self) -> Option<&Path> {
        self.app.workspace_root()
    }

    pub fn tenant_dir(&self) -> ErpResult<PathBuf> {
        self.app.verified_tenant_dir(&self.principal)
    }

    pub fn hana_host_roots(&self) -> ErpResult<HanaHostRoots> {
        self.app.verified_hana_host_roots(&self.principal)
    }

    pub fn cad_host_roots(&self) -> ErpResult<CadHostRoots> {
        self.app.verified_cad_host_roots(&self.principal)
    }

    pub fn member_display_names(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        if let Ok(members) = self.tenant_members() {
            for m in members {
                if let Some(label) = pick_human_label(&m.user.display_name, &m.user.email) {
                    map.insert(m.user.user_id, label);
                }
            }
        }
        if !map.contains_key(&self.principal.user_id)
            && let Some(label) = pick_human_label(&self.principal.display_name, &self.principal.email)
        {
            map.insert(self.principal.user_id.clone(), label);
        }
        if let AuthMode::LocalSingleOwner { owner_user_id, .. } = self.app.auth().mode()
            && !map.contains_key(owner_user_id)
            && let Ok(Some(owner)) = self.app.auth().store().get_user_by_id(owner_user_id)
            && let Some(label) = pick_human_label(&owner.display_name, "")
        {
            map.insert(owner_user_id.clone(), label);
        }
        let agents: Vec<(String, String)> = map
            .iter()
            .map(|(id, name)| (agent_actor_id(id), agent_display_name(name)))
            .collect();
        map.extend(agents);
        map
    }

    pub fn credential_vault(&self) -> Result<TenantCredentialVault, VaultError> {
        self.app.open_verified_vault(&self.principal)
    }

    pub fn tenant_members(&self) -> ErpResult<Vec<TenantMemberRecord>> {
        self.app.auth().store().list_tenant_members(self.tenant())
    }

    pub fn backup_tenant(&self, dest_archive: &Path) -> ErpResult<TenantBackupReport> {
        self.app
            .backup_verified_tenant(&self.principal, dest_archive)
    }

    pub fn restore_tenant_in_place(&self, archive_bytes: &[u8]) -> ErpResult<InPlaceRestoreReport> {
        self.app
            .restore_verified_tenant_in_place(&self.principal, archive_bytes)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<JsonValue> {
        self.app.subscribe_verified_tenant_events(&self.principal)
    }

    pub fn publish_event(&self, payload: JsonValue) {
        self.app.publish_tenant_event(self.tenant(), payload);
    }

    pub fn emit_events(
        &self,
        data: JsonValue,
        events: impl IntoIterator<Item = JsonValue>,
    ) -> JsonValue {
        for ev in events {
            self.publish_event(ev);
        }
        data
    }

    /// Verifies that the current caller also holds `Permission::ReadAll` on `slug` and opens
    /// that tenant's vault. Tenant-scoped tokens cannot access other tenant slugs.
    pub fn authorize_additional_tenant_read(
        &self,
        slug: &str,
    ) -> Result<(AuthenticatedPrincipal, Arc<TenantDb>), ApiError> {
        if slug == self.tenant() {
            return Ok((self.principal.clone(), Arc::clone(&self.db)));
        }
        let other_principal = match self.principal.auth_method {
            AuthMethod::LoopbackToken => AuthenticatedPrincipal {
                tenant_slug: slug.to_string(),
                ..self.principal.clone()
            },
            AuthMethod::SessionCookie => {
                let is_local_owner = matches!(
                    self.app.auth().mode(),
                    AuthMode::LocalSingleOwner { owner_user_id, .. }
                        if owner_user_id == &self.principal.user_id
                );
                if let Some(m) = self
                    .app
                    .auth()
                    .store()
                    .get_membership(&self.principal.user_id, slug)?
                {
                    if m.roles.is_empty() {
                        return Err(ApiError::forbidden(
                            "TENANT_ACCESS_DENIED",
                            format!("caller does not have access to tenant '{slug}'"),
                        ));
                    }
                    let actor = Actor {
                        id: self.principal.user_id.clone(),
                        display_name: self.principal.display_name.clone(),
                        roles: m.roles,
                        allowed_companies: m.allowed_companies,
                        allowed_plants: m.allowed_plants,
                    };
                    AuthenticatedPrincipal {
                        tenant_slug: slug.to_string(),
                        actor,
                        ..self.principal.clone()
                    }
                } else if is_local_owner {
                    AuthenticatedPrincipal {
                        tenant_slug: slug.to_string(),
                        ..self.principal.clone()
                    }
                } else {
                    return Err(ApiError::forbidden(
                        "TENANT_ACCESS_DENIED",
                        format!("caller does not have access to tenant '{slug}'"),
                    ));
                }
            }
            AuthMethod::ApiToken | AuthMethod::AgentToken | AuthMethod::JwtBearer => {
                return Err(ApiError::forbidden(
                    "TENANT_ACCESS_DENIED",
                    format!("tenant-scoped token cannot access tenant '{slug}'"),
                ));
            }
        };

        if !other_principal.actor.has_permission(Permission::ReadAll) {
            return Err(ApiError::forbidden(
                "INSUFFICIENT_PERMISSION",
                format!(
                    "actor '{}' lacks ReadAll permission on tenant '{slug}'",
                    other_principal.actor.id
                ),
            ));
        }

        let db = match self.app.open_verified_tenant(&other_principal) {
            Ok(db) => db,
            Err(ErpError::NotFound(msg)) => {
                return Err(ApiError::not_found("TENANT_NOT_FOUND", msg));
            }
            Err(other) => return Err(other.into()),
        };

        Ok((other_principal, db))
    }

    /// Runs a multi-entity balance sheet consolidation across pre-authorized tenant principals.
    pub fn run_verified_consolidation(
        &self,
        authorized_principals: &[AuthenticatedPrincipal],
        targets: &[(String, CompanyCode)],
        as_of: chrono::NaiveDate,
        reporting_currency: Currency,
        fx: &FxTable,
    ) -> ErpResult<JsonValue> {
        self.app.run_verified_consolidation(
            authorized_principals,
            targets,
            as_of,
            reporting_currency,
            fx,
        )
    }
}

pub type GateFuture<'a, Ctx> = Pin<Box<dyn Future<Output = Result<Ctx, ApiError>> + Send + 'a>>;

/// Type-level link between a route's access policy and the context type its handler receives.
pub trait RouteGate: Clone + Send + Sync + 'static {
    type Context: Send + 'static;

    fn access(&self) -> Access;
    fn authorize<'a>(&'a self, app: &'a App, parts: &'a mut Parts) -> GateFuture<'a, Self::Context>;

    fn idempotency_scope(_ctx: &Self::Context) -> Option<(Arc<TenantDb>, String)> {
        None
    }
}

/// Gate for explicitly unauthenticated routes.
#[derive(Clone, Copy)]
pub struct PublicGate;

impl RouteGate for PublicGate {
    type Context = PublicContext;

    fn access(&self) -> Access {
        Access::Public
    }

    fn authorize<'a>(&'a self, app: &'a App, _parts: &'a mut Parts) -> GateFuture<'a, PublicContext> {
        Box::pin(async move {
            Ok(PublicContext {
                app: app.clone(),
                _sealed: Sealed,
            })
        })
    }
}

/// Gate for cryptographically signed external webhook routes.
#[derive(Clone, Copy)]
pub struct SignedWebhookGate;

impl RouteGate for SignedWebhookGate {
    type Context = SignedWebhookContext;

    fn access(&self) -> Access {
        Access::SignedWebhook
    }

    fn authorize<'a>(
        &'a self,
        app: &'a App,
        _parts: &'a mut Parts,
    ) -> GateFuture<'a, SignedWebhookContext> {
        Box::pin(async move {
            Ok(SignedWebhookContext {
                app: app.clone(),
                _sealed: Sealed,
            })
        })
    }
}

/// Function reading `(session_cookie, bearer_token)` from HTTP request headers.
pub(crate) type CredentialsExtractor = fn(&HeaderMap) -> (Option<&str>, Option<&str>);

/// Returns the single session/bearer credential extractor bound by every authenticated gate.
pub(crate) fn session_credentials_extractor() -> CredentialsExtractor {
    |headers| extract_credentials_from_headers(headers)
}

/// Gate for routes requiring a signed-in user session or bearer token.
#[derive(Clone, Copy)]
pub struct SessionGate {
    pub(crate) allow_agent: bool,
    pub(crate) allow_pinned: bool,
    pub(crate) extract: CredentialsExtractor,
}

impl RouteGate for SessionGate {
    type Context = Session;

    fn access(&self) -> Access {
        Access::SignedIn {
            allow_agent: self.allow_agent,
            allow_pinned: self.allow_pinned,
        }
    }

    fn authorize<'a>(&'a self, app: &'a App, parts: &'a mut Parts) -> GateFuture<'a, Session> {
        let allow_agent = self.allow_agent;
        let allow_pinned = self.allow_pinned;
        let extract = self.extract;
        Box::pin(async move {
            verify_session_request(app, parts, allow_agent, allow_pinned, extract)
        })
    }
}

/// Gate for routes requiring verified tenant membership and at least one listed permission.
#[derive(Clone, Copy)]
pub struct TenantGate {
    pub(crate) permissions: &'static [Permission],
    pub(crate) allow_agent: bool,
    pub(crate) extract: CredentialsExtractor,
}

impl RouteGate for TenantGate {
    type Context = TenantContext;

    fn access(&self) -> Access {
        Access::TenantAny {
            permissions: self.permissions,
            allow_agent: self.allow_agent,
        }
    }

    fn authorize<'a>(&'a self, app: &'a App, parts: &'a mut Parts) -> GateFuture<'a, TenantContext> {
        let req = TenantRequirement::Permissions(self.permissions);
        let allow_agent = self.allow_agent;
        let extract = self.extract;
        Box::pin(verify_tenant_request(app, parts, req, allow_agent, extract))
    }

    fn idempotency_scope(ctx: &TenantContext) -> Option<(Arc<TenantDb>, String)> {
        Some((Arc::clone(&ctx.db), ctx.principal.actor.id.clone()))
    }
}

/// Gate for routes requiring verified tenant membership and at least one explicit role.
#[derive(Clone, Copy)]
pub struct TenantRolesGate {
    pub(crate) roles: &'static [Role],
    pub(crate) allow_agent: bool,
    pub(crate) extract: CredentialsExtractor,
}

impl RouteGate for TenantRolesGate {
    type Context = TenantContext;

    fn access(&self) -> Access {
        Access::TenantRoles {
            roles: self.roles,
            allow_agent: self.allow_agent,
        }
    }

    fn authorize<'a>(&'a self, app: &'a App, parts: &'a mut Parts) -> GateFuture<'a, TenantContext> {
        let req = TenantRequirement::Roles(self.roles);
        let allow_agent = self.allow_agent;
        let extract = self.extract;
        Box::pin(verify_tenant_request(app, parts, req, allow_agent, extract))
    }

    fn idempotency_scope(ctx: &TenantContext) -> Option<(Arc<TenantDb>, String)> {
        Some((Arc::clone(&ctx.db), ctx.principal.actor.id.clone()))
    }
}

pub(crate) const READ_ALL: &[Permission] = &[Permission::ReadAll];
pub(crate) const WRITE_DRAFT: &[Permission] = &[Permission::WriteDraft];
pub(crate) const ADMIN_ONLY: &[Permission] = &[Permission::Admin];

/// Extractor for an optional session cookie used by public logout without duplicating header
/// parsing outside `caller.rs`.
pub struct SessionCookie(pub Option<String>);

impl FromRequestParts<App> for SessionCookie {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &App) -> Result<Self, Self::Rejection> {
        let (cookie, _) = extract_credentials_from_headers(&parts.headers);
        Ok(Self(cookie.map(ToString::to_string)))
    }
}

/// Extracts `(session_cookie, bearer_token)` from HTTP request headers.
fn extract_credentials_from_headers(headers: &HeaderMap) -> (Option<&str>, Option<&str>) {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_bearer_token);
    let cookie = headers
        .get(COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_session_cookie);
    (cookie, bearer)
}

fn verify_session_request(
    app: &App,
    parts: &Parts,
    allow_agent: bool,
    allow_pinned: bool,
    extract: CredentialsExtractor,
) -> Result<Session, ApiError> {
    let (cookie, bearer) = extract(&parts.headers);
    if cookie.is_none() && bearer.is_none() {
        return Err(ApiError::unauthenticated("authentication required"));
    }

    let verified = match app.auth().verify_user_credentials(cookie, bearer) {
        Ok(session) => session,
        Err(ErpError::Unauthorized { .. }) => {
            return Err(ApiError::unauthenticated("invalid or expired credentials"));
        }
        Err(other) => return Err(other.into()),
    };

    if !allow_agent && verified.is_agent {
        return Err(ApiError::forbidden(
            "INSUFFICIENT_PERMISSION",
            "agent tokens are not permitted on this human-only endpoint",
        ));
    }
    if !allow_pinned && verified.pinned_tenant.is_some() {
        return Err(ApiError::forbidden(
            "INSUFFICIENT_PERMISSION",
            "tenant-pinned tokens cannot perform workspace-level actions",
        ));
    }

    Ok(Session {
        app: app.clone(),
        user: verified.user,
        auth_method: verified.auth_method,
        is_agent: verified.is_agent,
        is_local_owner: verified.is_local_owner,
        pinned_tenant: verified.pinned_tenant,
        _sealed: Sealed,
    })
}

#[derive(Clone, Copy)]
enum TenantRequirement {
    Permissions(&'static [Permission]),
    Roles(&'static [Role]),
}

async fn verify_tenant_request(
    app: &App,
    parts: &mut Parts,
    requirement: TenantRequirement,
    allow_agent: bool,
    extract: CredentialsExtractor,
) -> Result<TenantContext, ApiError> {
    let raw_params = RawPathParams::from_request_parts(parts, app)
        .await
        .map_err(|e| ApiError::validation(e.to_string()))?;
    let tenant = raw_params
        .iter()
        .find(|(k, _)| *k == "tenant")
        .map(|(_, v)| v.to_string())
        .ok_or_else(|| ApiError::validation("missing required 'tenant' path parameter"))?;

    let (cookie, bearer) = extract(&parts.headers);
    if cookie.is_none() && bearer.is_none() {
        return Err(ApiError::unauthenticated("authentication required"));
    }

    let principal = match app.auth().verify_credentials(cookie, bearer, &tenant) {
        Ok(p) => p,
        Err(ErpError::Unauthorized { permission, .. })
            if matches!(
                permission.as_str(),
                "tenant_access" | "company_scope" | "plant_scope"
            ) =>
        {
            return Err(ApiError::forbidden(
                "TENANT_ACCESS_DENIED",
                format!("caller does not have access to tenant '{tenant}'"),
            ));
        }
        Err(ErpError::Unauthorized { .. }) => {
            return Err(ApiError::unauthenticated("invalid or expired credentials"));
        }
        Err(other) => return Err(other.into()),
    };

    if principal.is_agent && !allow_agent {
        return Err(ApiError::forbidden(
            "INSUFFICIENT_PERMISSION",
            "agent tokens are not permitted on this human-only endpoint",
        ));
    }

    let authorized = match requirement {
        TenantRequirement::Permissions(perms) => {
            perms.iter().any(|p| principal.actor.has_permission(*p))
        }
        TenantRequirement::Roles(roles) => {
            principal.actor.roles.iter().any(|r| roles.contains(r))
        }
    };
    if !authorized {
        let kind = match requirement {
            TenantRequirement::Permissions(_) => "permission",
            TenantRequirement::Roles(_) => "role",
        };
        return Err(ApiError::forbidden(
            "INSUFFICIENT_PERMISSION",
            format!(
                "actor '{}' lacks required {kind} on tenant '{tenant}'",
                principal.actor.id
            ),
        ));
    }

    let db = match app.open_verified_tenant(&principal) {
        Ok(db) => db,
        Err(ErpError::NotFound(msg)) => return Err(ApiError::not_found("TENANT_NOT_FOUND", msg)),
        Err(other) => return Err(other.into()),
    };

    Ok(TenantContext {
        app: app.clone(),
        principal,
        db,
        _sealed: Sealed,
    })
}

fn is_uuid_like(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn pick_human_label(display_name: &str, email: &str) -> Option<String> {
    let dn = display_name.trim();
    if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like(dn) {
        return Some(dn.to_string());
    }
    let em = email.trim();
    if !em.is_empty() && !em.eq_ignore_ascii_case("local-owner") {
        return Some(em.to_string());
    }
    None
}
