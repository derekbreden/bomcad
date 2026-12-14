use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use bomcad_auth::{
    AuthMethod, AuthMode, AuthenticatedPrincipal, UserRecord, constant_time_eq,
    extract_bearer_token, extract_session_cookie, sha256_hex,
};
use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, Permission, PlantId, Role};
use bomcad_platform_db::{TenantDb, TenantDescriptor};
use chrono::Utc;

use crate::envelope::ApiError;
use crate::state::App;

/// Declarative access rule attached to every route in the route table.
///
/// The same value enforces request authorization at runtime, documents security in the
/// generated OpenAPI specification, and drives the exhaustive role-matrix tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Route answers without credentials (health check, OpenAPI spec, sign-in endpoints).
    Public,
    /// Route requires a verified user session or bearer token (no tenant path parameter).
    SignedIn,
    /// Route requires verified membership in `{tenant}` holding at least one listed permission.
    TenantAny {
        permissions: &'static [Permission],
        allow_agent: bool,
    },
}

impl Access {
    /// Returns true if a tenant member holding `role` (and `is_agent`) satisfies this rule.
    pub fn allows_role(self, role: Role, is_agent: bool) -> bool {
        match self {
            Self::Public | Self::SignedIn => true,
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
        }
    }

    pub fn is_public(self) -> bool {
        matches!(self, Self::Public)
    }

    pub fn is_tenant_scoped(self) -> bool {
        matches!(self, Self::TenantAny { .. })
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

    pub fn create_tenant(
        &self,
        slug: &str,
        business_profile: Option<&str>,
        companies: Vec<CompanyCode>,
        plants: Vec<PlantId>,
    ) -> ErpResult<TenantDescriptor> {
        if self.is_agent || self.pinned_tenant.is_some() {
            return Err(ErpError::Unauthorized {
                actor: self.user.user_id.clone(),
                permission: "create_tenant".into(),
                company: slug.to_string(),
            });
        }
        self.app.create_tenant_for_user(
            &self.user.user_id,
            slug,
            business_profile,
            companies,
            plants,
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

    pub fn publish(&self, area: &str, event_type: &str, entity_id: &str) {
        self.app
            .publish_event(&self.principal.tenant_slug, area, event_type, entity_id);
    }
}

pub type GateFuture<'a, Ctx> = Pin<Box<dyn Future<Output = Result<Ctx, ApiError>> + Send + 'a>>;

/// Type-level link between a route's access policy and the context type its handler receives.
pub trait RouteGate: Clone + Send + Sync + 'static {
    type Context: Send + 'static;

    fn access(&self) -> Access;
    fn authorize<'a>(&'a self, app: &'a App, parts: &'a mut Parts) -> GateFuture<'a, Self::Context>;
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

/// Gate for routes requiring a signed-in user session or bearer token.
#[derive(Clone, Copy)]
pub struct SessionGate {
    verifier: fn(&App, &Parts) -> Result<Session, ApiError>,
}

impl RouteGate for SessionGate {
    type Context = Session;

    fn access(&self) -> Access {
        Access::SignedIn
    }

    fn authorize<'a>(&'a self, app: &'a App, parts: &'a mut Parts) -> GateFuture<'a, Session> {
        let verifier = self.verifier;
        Box::pin(async move { verifier(app, parts) })
    }
}

/// Gate for routes requiring verified tenant membership and at least one listed permission.
#[derive(Clone, Copy)]
pub struct TenantGate {
    permissions: &'static [Permission],
    allow_agent: bool,
    verifier: fn(&App, &mut Parts, &'static [Permission], bool) -> Result<TenantContext, ApiError>,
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
        let perms = self.permissions;
        let allow_agent = self.allow_agent;
        let verifier = self.verifier;
        Box::pin(async move { verifier(app, parts, perms, allow_agent) })
    }
}

/// Constructors for route gates used in the single route table (`routes.rs`).
pub struct Gate;

const READ_ALL: &[Permission] = &[Permission::ReadAll];
const WRITE_DRAFT: &[Permission] = &[Permission::WriteDraft];
const ADMIN_ONLY: &[Permission] = &[Permission::Admin];

impl Gate {
    pub fn public() -> PublicGate {
        PublicGate
    }

    pub fn signed_in() -> SessionGate {
        SessionGate {
            verifier: |app, parts| verify_session_request(app, parts),
        }
    }

    /// Tenant read access for all tenant members including auditors and agents.
    pub fn tenant_read() -> TenantGate {
        TenantGate {
            permissions: READ_ALL,
            allow_agent: true,
            verifier: |app, parts, perms, allow| verify_tenant_request(app, parts, perms, allow),
        }
    }

    /// Tenant draft/work-item write access for working roles and agents; auditors are denied.
    pub fn tenant_write() -> TenantGate {
        TenantGate {
            permissions: WRITE_DRAFT,
            allow_agent: true,
            verifier: |app, parts, perms, allow| verify_tenant_request(app, parts, perms, allow),
        }
    }

    /// Human-only tenant write access; auditors and agent tokens are denied.
    pub fn tenant_human_write() -> TenantGate {
        TenantGate {
            permissions: WRITE_DRAFT,
            allow_agent: false,
            verifier: |app, parts, perms, allow| verify_tenant_request(app, parts, perms, allow),
        }
    }

    /// Tenant administrator access; non-admin roles and agent tokens are denied.
    pub fn tenant_admin() -> TenantGate {
        TenantGate {
            permissions: ADMIN_ONLY,
            allow_agent: false,
            verifier: |app, parts, perms, allow| verify_tenant_request(app, parts, perms, allow),
        }
    }

    /// Custom tenant permission set with explicit agent allowance flag.
    pub fn tenant_any(permissions: &'static [Permission], allow_agent: bool) -> TenantGate {
        TenantGate {
            permissions,
            allow_agent,
            verifier: |app, parts, perms, allow| verify_tenant_request(app, parts, perms, allow),
        }
    }
}

/// Extracts `Authorization: Bearer` and `Cookie: bomcad_session` from HTTP headers.
pub(crate) fn extract_credentials(parts: &Parts) -> (Option<&str>, Option<&str>) {
    let bearer = parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_bearer_token);
    let cookie = parts
        .headers
        .get(COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_session_cookie);
    (cookie, bearer)
}

/// Verifies a session cookie or bearer token without requiring a tenant path parameter.
pub(crate) fn verify_session_request(app: &App, parts: &Parts) -> Result<Session, ApiError> {
    let (cookie, bearer) = extract_credentials(parts);
    let auth = app.auth();

    if let Some(raw_bearer) = bearer {
        if let AuthMode::LocalSingleOwner {
            loopback_token_hash,
            owner_user_id,
            owner_display_name,
        } = auth.mode()
        {
            let hash = sha256_hex(raw_bearer);
            if constant_time_eq(hash.as_bytes(), loopback_token_hash.as_bytes()) {
                let user = match auth.store().get_user_by_id(owner_user_id)? {
                    Some(u) if u.is_active => u,
                    Some(_) => return Err(ApiError::unauthenticated("owner account is inactive")),
                    None => UserRecord {
                        user_id: owner_user_id.clone(),
                        email: format!("{owner_user_id}@localhost.local"),
                        display_name: owner_display_name.clone(),
                        password_hash: String::new(),
                        is_active: true,
                        created_at: Utc::now(),
                    },
                };
                return Ok(Session {
                    app: app.clone(),
                    user,
                    auth_method: AuthMethod::LoopbackToken,
                    is_agent: false,
                    is_local_owner: true,
                    pinned_tenant: None,
                    _sealed: Sealed,
                });
            }
        }

        if let Some(tok) = auth.store().find_api_token_by_raw(raw_bearer)? {
            let now = Utc::now();
            if tok.revoked || tok.expires_at.is_some_and(|exp| exp <= now) {
                return Err(ApiError::unauthenticated("token is expired or revoked"));
            }
            let Some(user) = auth.store().get_user_by_id(&tok.user_id)? else {
                return Err(ApiError::unauthenticated("unknown token owner"));
            };
            if !user.is_active {
                return Err(ApiError::unauthenticated("user account is inactive"));
            }
            return Ok(Session {
                app: app.clone(),
                user,
                auth_method: if tok.is_agent {
                    AuthMethod::AgentToken
                } else {
                    AuthMethod::ApiToken
                },
                is_agent: tok.is_agent,
                is_local_owner: false,
                pinned_tenant: Some(tok.tenant_slug),
                _sealed: Sealed,
            });
        }

        return Err(ApiError::unauthenticated("invalid bearer token"));
    }

    if let Some(raw_cookie) = cookie {
        let Some(sess) = auth.store().find_session_by_token(raw_cookie)? else {
            return Err(ApiError::unauthenticated("invalid session cookie"));
        };
        if sess.revoked || sess.expires_at <= Utc::now() {
            return Err(ApiError::unauthenticated("session expired or revoked"));
        }
        let Some(user) = auth.store().get_user_by_id(&sess.user_id)? else {
            return Err(ApiError::unauthenticated("unknown session user"));
        };
        if !user.is_active {
            return Err(ApiError::unauthenticated("user account is inactive"));
        }
        let is_local_owner = matches!(
            auth.mode(),
            AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user.user_id
        );
        return Ok(Session {
            app: app.clone(),
            user,
            auth_method: AuthMethod::SessionCookie,
            is_agent: false,
            is_local_owner,
            pinned_tenant: None,
            _sealed: Sealed,
        });
    }

    Err(ApiError::unauthenticated("authentication required"))
}

/// Verifies credentials, tenant membership, RBAC permissions, and opens the tenant database.
pub(crate) fn verify_tenant_request(
    app: &App,
    parts: &mut Parts,
    required_permissions: &'static [Permission],
    allow_agent: bool,
) -> Result<TenantContext, ApiError> {
    let raw_params = futures_extract_path_params(parts, app)?;
    let tenant = raw_params
        .iter()
        .find(|(k, _)| *k == "tenant")
        .map(|(_, v)| v.to_string())
        .ok_or_else(|| ApiError::validation("missing required 'tenant' path parameter"))?;

    let (cookie, bearer) = extract_credentials(parts);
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

    let has_perm = required_permissions
        .iter()
        .any(|p| principal.actor.has_permission(*p));
    if !has_perm {
        return Err(ApiError::forbidden(
            "INSUFFICIENT_PERMISSION",
            format!(
                "actor '{}' lacks required permission on tenant '{tenant}'",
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

fn futures_extract_path_params(parts: &mut Parts, app: &App) -> Result<RawPathParams, ApiError> {
    // RawPathParams::from_request_parts is an immediate synchronous extension lookup in Axum.
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut fut = std::pin::pin!(RawPathParams::from_request_parts(parts, app));
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(Ok(p)) => Ok(p),
        std::task::Poll::Ready(Err(e)) => Err(ApiError::validation(e.to_string())),
        std::task::Poll::Pending => Err(ApiError::internal("unexpected pending path extraction")),
    }
}
