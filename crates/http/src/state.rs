use std::path::{Path, PathBuf};
use std::sync::Arc;

use bomcad_auth::{AuthService, AuthenticatedPrincipal, CorsPolicy};
use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, PlantId, Role};
use bomcad_platform_db::{
    InPlaceRestoreReport, TenantBackupReport, TenantDb, TenantDescriptor, TenantRegistry,
};

/// Shared application state for the HTTP server.
///
/// The underlying [`TenantRegistry`] stays private so handlers open a company store only through
/// [`App::open_verified_tenant`] after `caller.rs` has verified the caller.
#[derive(Clone)]
pub struct App {
    inner: Arc<AppInner>,
}

struct AppInner {
    auth: Arc<AuthService>,
    tenants: Arc<TenantRegistry>,
    cors: CorsPolicy,
    secure_cookies: bool,
}

impl App {
    pub fn new(
        auth: Arc<AuthService>,
        tenants: Arc<TenantRegistry>,
        cors: CorsPolicy,
        secure_cookies: bool,
    ) -> Self {
        Self {
            inner: Arc::new(AppInner {
                auth,
                tenants,
                cors,
                secure_cookies,
            }),
        }
    }

    pub fn auth(&self) -> &AuthService {
        &self.inner.auth
    }

    pub fn cors(&self) -> &CorsPolicy {
        &self.inner.cors
    }

    pub fn secure_cookies(&self) -> bool {
        self.inner.secure_cookies
    }

    /// Opens the tenant database identified by a verified caller principal.
    pub(crate) fn open_verified_tenant(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> ErpResult<Arc<TenantDb>> {
        self.inner.tenants.open_tenant(&principal.tenant_slug)
    }

    /// Returns the filesystem directory for a verified caller principal's tenant vault.
    pub(crate) fn verified_tenant_dir(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> ErpResult<PathBuf> {
        self.inner.tenants.tenant_dir(&principal.tenant_slug)
    }

    /// Creates a portable `.tar.gz` backup of a verified caller principal's tenant vault.
    pub(crate) fn backup_verified_tenant(
        &self,
        principal: &AuthenticatedPrincipal,
        dest_archive: &Path,
    ) -> ErpResult<TenantBackupReport> {
        self.inner
            .tenants
            .backup_tenant(&principal.tenant_slug, dest_archive)
    }

    /// Restores a verified caller principal's tenant vault in place from a `.tar.gz` archive.
    pub(crate) fn restore_verified_tenant_in_place(
        &self,
        principal: &AuthenticatedPrincipal,
        archive_bytes: &[u8],
    ) -> ErpResult<InPlaceRestoreReport> {
        self.inner
            .tenants
            .restore_tenant_in_place(&principal.tenant_slug, archive_bytes)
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
