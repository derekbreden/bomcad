use std::path::{Path, PathBuf};
use std::sync::Arc;

use bomcad_auth::{AuthService, AuthenticatedPrincipal, CorsPolicy};
use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, PlantId, Role};
use bomcad_platform_db::{TenantDb, TenantDescriptor, TenantRegistry};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// Live event broadcast to SSE subscribers when tenant state changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantNotification {
    pub tenant: String,
    pub area: String,
    pub event_type: String,
    pub entity_id: String,
    pub occurred_at: DateTime<Utc>,
}

/// Shared application state for the HTTP server.
///
/// The underlying [`TenantRegistry`] is kept private so handlers can open a company store
/// only through [`App::open_verified_tenant`] with a caller verified by `caller.rs`.
#[derive(Clone)]
pub struct App {
    inner: Arc<AppInner>,
}

struct AppInner {
    auth: Arc<AuthService>,
    tenants: Arc<TenantRegistry>,
    cors: CorsPolicy,
    workspace_root: PathBuf,
    secure_cookies: bool,
    events: broadcast::Sender<TenantNotification>,
}

impl App {
    pub fn new(
        auth: Arc<AuthService>,
        tenants: Arc<TenantRegistry>,
        cors: CorsPolicy,
        workspace_root: impl AsRef<Path>,
        secure_cookies: bool,
    ) -> Self {
        let (events, _) = broadcast::channel(512);
        Self {
            inner: Arc::new(AppInner {
                auth,
                tenants,
                cors,
                workspace_root: workspace_root.as_ref().to_path_buf(),
                secure_cookies,
                events,
            }),
        }
    }

    pub fn auth(&self) -> &AuthService {
        &self.inner.auth
    }

    pub fn cors(&self) -> &CorsPolicy {
        &self.inner.cors
    }

    pub fn workspace_root(&self) -> &Path {
        &self.inner.workspace_root
    }

    pub fn secure_cookies(&self) -> bool {
        self.inner.secure_cookies
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<TenantNotification> {
        self.inner.events.subscribe()
    }

    pub fn publish_event(&self, tenant: &str, area: &str, event_type: &str, entity_id: &str) {
        let _ = self.inner.events.send(TenantNotification {
            tenant: tenant.to_string(),
            area: area.to_string(),
            event_type: event_type.to_string(),
            entity_id: entity_id.to_string(),
            occurred_at: Utc::now(),
        });
    }

    /// Opens the tenant database identified by a verified caller principal.
    pub(crate) fn open_verified_tenant(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> ErpResult<Arc<TenantDb>> {
        self.inner.tenants.open_tenant(&principal.tenant_slug)
    }

    /// Lists vaults visible to the authenticated user.
    pub(crate) fn list_tenants_for_user(
        &self,
        user_id: &str,
        is_local_owner: bool,
        pinned_tenant: Option<&str>,
    ) -> ErpResult<Vec<TenantDescriptor>> {
        let all = self.inner.tenants.list_tenants()?;
        if let Some(pinned) = pinned_tenant {
            return Ok(all.into_iter().filter(|t| t.slug == pinned).collect());
        }
        if is_local_owner {
            return Ok(all);
        }
        let allowed = self.inner.auth.list_user_tenants(user_id)?;
        Ok(all
            .into_iter()
            .filter(|t| allowed.iter().any(|s| s == &t.slug))
            .collect())
    }

    /// Creates a new tenant vault and grants the creating user `Role::Admin` membership on it.
    pub(crate) fn create_tenant_for_user(
        &self,
        user_id: &str,
        slug: &str,
        business_profile: Option<&str>,
        initial_companies: Vec<CompanyCode>,
        initial_plants: Vec<PlantId>,
    ) -> ErpResult<TenantDescriptor> {
        let db = self.inner.tenants.create_tenant(slug, business_profile)?;
        if let Err(err) = self.inner.auth.grant_membership(
            user_id,
            slug,
            vec![Role::Admin],
            initial_companies,
            initial_plants,
        ) {
            return Err(ErpError::Storage(format!(
                "tenant created but failed to grant admin membership: {err}"
            )));
        }
        let db_path = db
            .path()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.inner.tenants.tenants_dir().join(slug));
        let size_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
        Ok(TenantDescriptor {
            slug: slug.to_string(),
            db_path,
            cached: true,
            size_bytes,
        })
    }
}
