use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use bomcad_auth::{AuthService, AuthenticatedPrincipal, CorsPolicy};
use bomcad_cad_bridge::service::CadHostRoots;
use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventStore, FxTable, PlantId, Role,
};
use bomcad_integrations::service::{IntegrationError, IntegrationResult, WebhookTenantLookup};
use bomcad_integrations::vault::{MasterKey, TenantCredentialVault, VaultError};
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore, has_master_schema};
use bomcad_platform_db::{
    InPlaceRestoreReport, TenantBackupReport, TenantDb, TenantDescriptor, TenantHealthStats,
    TenantRegistry, validate_tenant_slug,
};
use bomcad_samples::{
    SampleError, SampleResult, SeedSampleRequest, list_seeded_files_meta, resolve_sample_spec,
    seed_sample_workspace_db,
};
use bomcad_sap_bridge::hana::service::HanaHostRoots;
use rusqlite::OptionalExtension;
use serde_json::{Value as JsonValue, json};
use tokio::sync::broadcast;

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
    workspace_root: Option<PathBuf>,
    web_dir: Option<PathBuf>,
    viewer_dir: Option<PathBuf>,
    serve_assets: bool,
    vault_master_key: MasterKey,
    sse_channels: RwLock<BTreeMap<String, broadcast::Sender<JsonValue>>>,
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
                workspace_root: None,
                web_dir: None,
                viewer_dir: None,
                serve_assets: false,
                vault_master_key: MasterKey::generate(),
                sse_channels: RwLock::new(BTreeMap::new()),
            }),
        }
    }

    pub fn with_workspace_root(self, root: PathBuf) -> Self {
        Self {
            inner: Arc::new(AppInner {
                auth: Arc::clone(&self.inner.auth),
                tenants: Arc::clone(&self.inner.tenants),
                cors: self.inner.cors.clone(),
                secure_cookies: self.inner.secure_cookies,
                workspace_root: Some(root),
                web_dir: self.inner.web_dir.clone(),
                viewer_dir: self.inner.viewer_dir.clone(),
                serve_assets: self.inner.serve_assets,
                vault_master_key: self.inner.vault_master_key.clone(),
                sse_channels: RwLock::new(BTreeMap::new()),
            }),
        }
    }

    pub fn with_assets(
        self,
        web_dir: Option<PathBuf>,
        viewer_dir: Option<PathBuf>,
        serve_assets: bool,
    ) -> Self {
        Self {
            inner: Arc::new(AppInner {
                auth: Arc::clone(&self.inner.auth),
                tenants: Arc::clone(&self.inner.tenants),
                cors: self.inner.cors.clone(),
                secure_cookies: self.inner.secure_cookies,
                workspace_root: self.inner.workspace_root.clone(),
                web_dir,
                viewer_dir,
                serve_assets,
                vault_master_key: self.inner.vault_master_key.clone(),
                sse_channels: RwLock::new(BTreeMap::new()),
            }),
        }
    }

    pub fn with_vault_master_key(self, key: MasterKey) -> Self {
        Self {
            inner: Arc::new(AppInner {
                auth: Arc::clone(&self.inner.auth),
                tenants: Arc::clone(&self.inner.tenants),
                cors: self.inner.cors.clone(),
                secure_cookies: self.inner.secure_cookies,
                workspace_root: self.inner.workspace_root.clone(),
                web_dir: self.inner.web_dir.clone(),
                viewer_dir: self.inner.viewer_dir.clone(),
                serve_assets: self.inner.serve_assets,
                vault_master_key: key,
                sse_channels: RwLock::new(BTreeMap::new()),
            }),
        }
    }

    pub fn auth(&self) -> &AuthService {
        &self.inner.auth
    }

    pub fn auth_mode_label(&self) -> &'static str {
        if self.inner.auth.mode().is_local_single_owner() {
            "local_single_owner"
        } else {
            "multi_user"
        }
    }

    pub fn cors(&self) -> &CorsPolicy {
        &self.inner.cors
    }

    pub fn secure_cookies(&self) -> bool {
        self.inner.secure_cookies
    }

    pub fn workspace_root(&self) -> Option<&Path> {
        self.inner.workspace_root.as_deref()
    }

    pub fn web_dir(&self) -> Option<&Path> {
        self.inner.web_dir.as_deref()
    }

    pub fn viewer_dir(&self) -> Option<&Path> {
        self.inner.viewer_dir.as_deref()
    }

    pub fn serve_assets(&self) -> bool {
        self.inner.serve_assets
    }

    pub fn verify_companies(&self) -> ErpResult<usize> {
        let all = self.inner.tenants.list_tenants()?;
        for company in &all {
            self.inner
                .tenants
                .open_tenant(&company.slug)?
                .health_stats()?;
        }
        Ok(all.len())
    }

    pub fn tenant_count(&self) -> usize {
        self.list_tenant_slugs().len()
    }

    pub fn list_tenant_slugs(&self) -> Vec<String> {
        self.inner
            .tenants
            .list_tenants()
            .map(|list| list.into_iter().map(|t| t.slug).collect())
            .unwrap_or_default()
    }

    /// Publishes a live event notification to subscribers connected to `tenant`'s SSE stream.
    pub fn publish_tenant_event(&self, tenant: &str, payload: JsonValue) {
        if let Ok(guard) = self.inner.sse_channels.read()
            && let Some(tx) = guard.get(tenant)
        {
            let _ = tx.send(payload);
        }
    }

    /// Subscribes to live event notifications for a verified caller's tenant.
    pub(crate) fn subscribe_verified_tenant_events(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> broadcast::Receiver<JsonValue> {
        let slug = &principal.tenant_slug;
        if let Ok(guard) = self.inner.sse_channels.read()
            && let Some(tx) = guard.get(slug)
        {
            return tx.subscribe();
        }
        let mut guard = self
            .inner
            .sse_channels
            .write()
            .expect("sse_channels write lock");
        let tx = guard
            .entry(slug.clone())
            .or_insert_with(|| broadcast::channel(128).0);
        tx.subscribe()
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

    /// Returns the confined filesystem roots for HANA mirror or CSV export access on a verified
    /// caller principal's tenant.
    pub(crate) fn verified_hana_host_roots(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> ErpResult<HanaHostRoots> {
        Ok(HanaHostRoots {
            tenant_dir: self.inner.tenants.tenant_dir(&principal.tenant_slug)?,
            tenants_dir: self.inner.tenants.tenants_dir().to_path_buf(),
            workspace_root: self.inner.workspace_root.clone(),
        })
    }

    /// Returns the confined filesystem roots for CAD vault, sync, and analysis access on a
    /// verified caller principal's tenant.
    pub(crate) fn verified_cad_host_roots(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> ErpResult<CadHostRoots> {
        Ok(CadHostRoots {
            tenant_dir: self.inner.tenants.tenant_dir(&principal.tenant_slug)?,
            tenants_dir: self.inner.tenants.tenants_dir().to_path_buf(),
            workspace_root: self.inner.workspace_root.clone(),
        })
    }

    /// Opens the encrypted per-tenant credential vault for a verified caller principal.
    pub(crate) fn open_verified_vault(
        &self,
        principal: &AuthenticatedPrincipal,
    ) -> Result<TenantCredentialVault, VaultError> {
        let dir = self
            .inner
            .tenants
            .tenant_dir(&principal.tenant_slug)
            .map_err(|e| VaultError::Validation(e.to_string()))?;
        TenantCredentialVault::open(
            &dir,
            &principal.tenant_slug,
            self.inner.vault_master_key.clone(),
        )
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
        self.inner.tenants.restore_tenant_in_place_verified(
            &principal.tenant_slug,
            archive_bytes,
            |staged_sqlite| {
                let staged_db = Arc::new(TenantDb::open(staged_sqlite)?);
                let reports = bomcad_books::verify_all_companies_in_db(&staged_db)?;
                let mut failures = Vec::new();
                for report in reports {
                    if !report.passed {
                        for check in report.checks.into_iter().filter(|c| !c.passed) {
                            failures.push(format!(
                                "{}/{}: {}",
                                report.company_code, check.id, check.summary
                            ));
                        }
                    }
                }
                if !failures.is_empty() {
                    return Err(ErpError::Validation(format!(
                        "backup failed ledger verification before restore: {}",
                        failures.join("; ")
                    )));
                }
                Ok(())
            },
        )
    }

    /// Computes a combined balance sheet across pre-authorized tenant vaults using read-only
    /// SQLite attachments (`mode=ro`, `PRAGMA query_only = ON`).
    pub(crate) fn run_verified_consolidation(
        &self,
        authorized_principals: &[AuthenticatedPrincipal],
        targets: &[(String, CompanyCode)],
        as_of: chrono::NaiveDate,
        reporting_currency: Currency,
        fx: &FxTable,
    ) -> ErpResult<JsonValue> {
        let slugs: Vec<&str> = authorized_principals
            .iter()
            .map(|p| p.tenant_slug.as_str())
            .collect();
        let entity_sheets = self
            .inner
            .tenants
            .read_only_attached_query(&slugs, |conn, attached| {
                bomcad_books::finance_service::read_attached_entity_balance_sheets(
                    conn, attached, targets, as_of,
                )
            })?;
        bomcad_books::finance_service::combine_entity_balance_sheets(
            &slugs,
            targets,
            &entity_sheets,
            as_of,
            reporting_currency,
            fx,
        )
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

    /// Reads health statistics and metadata for a single already-authorized tenant slug.
    pub(crate) fn inspect_authorized_tenant(
        &self,
        slug: &str,
    ) -> Option<(TenantHealthStats, Option<String>, Option<String>, bool)> {
        let db = self.inner.tenants.open_tenant(slug).ok()?;
        let stats = db.health_stats().ok()?;
        let (legal_name, company_profile, has_hana_sandbox) = db
            .with_reader(|conn| {
                let has_hana_tbl: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'hana_sandbox_runs')",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|v| v != 0)
                    .unwrap_or(false);
                let has_hana = if has_hana_tbl {
                    conn.query_row("SELECT EXISTS(SELECT 1 FROM hana_sandbox_runs)", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map(|v| v != 0)
                    .unwrap_or(false)
                } else {
                    false
                };
                if has_master_schema(conn)?
                    && let Ok(page) = MasterStore::list::<CompanyRecord>(
                        conn,
                        &ListQuery {
                            include_archived: false,
                            limit: Some(1),
                            ..Default::default()
                        },
                    )
                    && let Some(first) = page.items.into_iter().next()
                {
                    let name = first.data.legal_name.trim().to_string();
                    return Ok((
                        (!name.is_empty()).then_some(name),
                        Some(first.data.business_profile.as_str().to_string()),
                        has_hana,
                    ));
                }
                let row: Option<(String, String)> = conn
                    .query_row(
                        "SELECT legal_name, profile FROM proj_companies ORDER BY company_code ASC LIMIT 1",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Ok(match row {
                    Some((ln, prof)) => (
                        (!ln.trim().is_empty()).then(|| ln.trim().to_string()),
                        (!prof.trim().is_empty()).then(|| prof.trim().to_string()),
                        has_hana,
                    ),
                    None => (None, None, has_hana),
                })
            })
            .unwrap_or((None, None, false));
        Some((stats, legal_name, company_profile, has_hana_sandbox))
    }

    /// Creates a new tenant vault, optionally provisions its initial company and Chart of Accounts,
    /// and grants the creating user `Role::Admin` membership on it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_tenant_for_user(
        &self,
        user_id: &str,
        slug: &str,
        profile: BusinessProfile,
        accounting_basis: &str,
        default_area: &str,
        legal_name: Option<&str>,
        company_code: Option<&str>,
        currency: Currency,
        fiscal_year_start_month: u8,
        country_iso2: &str,
        initial_companies: Vec<CompanyCode>,
        initial_plants: Vec<PlantId>,
    ) -> ErpResult<(Option<JsonValue>, usize, TenantHealthStats)> {
        let db = self.inner.tenants.create_tenant(slug, Some(profile.as_str()))?;
        let (stored_company_val, seeded_count) = if let Some(raw_name) =
            legal_name.map(str::trim).filter(|s| !s.is_empty())
        {
            let co_code = company_code
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("CO01");
            let company_record = CompanyRecord {
                company_code: CompanyCode::new(co_code),
                legal_name: raw_name.to_string(),
                business_profile: profile,
                base_currency: currency,
                fiscal_year_start_month,
                tax_id: String::new(),
                street: String::new(),
                city: String::new(),
                state: String::new(),
                postal_code: String::new(),
                country_iso2: country_iso2.trim().to_string(),
                phone: None,
                email: None,
                website: None,
                remit_to_note: None,
                logo_base64: None,
                show_barcode: false,
                multi_entity_group_id: None,
            };
            let (stored_company, seeded_accounts) = db.with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                let accounts = MasterStore::seed_coa_for_profile(tx, co_code, profile)?;
                let company = MasterStore::create(tx, &company_record)?;
                Ok((company, accounts))
            })?;
            let ev = EventEnvelope::new(
                co_code.to_string(),
                None,
                user_id.to_string(),
                "bomcad-server",
                "company",
                co_code.to_string(),
                "company.created",
                json!({
                    "tenant_slug": slug,
                    "company_code": co_code,
                    "legal_name": raw_name,
                    "functional_currency": currency.as_str(),
                    "business_profile": profile.as_str(),
                    "accounting_basis": accounting_basis,
                    "default_area": default_area,
                }),
            );
            let _ = db.append(&[ev])?;
            (
                serde_json::to_value(stored_company).ok(),
                seeded_accounts.len(),
            )
        } else {
            (None, 0)
        };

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
        let mut health = db.health_stats()?;
        health.db_path = None;
        Ok((stored_company_val, seeded_count, health))
    }

    /// Provisions (or reuses when authorized) a seeded sample workspace vault for a human user.
    ///
    /// Returns `(reused, payload)` so the HTTP handler can respond `200 OK` on reuse or
    /// `201 Created` on fresh creation.
    pub(crate) fn seed_sample_for_user(
        &self,
        user_id: &str,
        display_name: &str,
        is_local_owner: bool,
        req: &SeedSampleRequest,
    ) -> SampleResult<(bool, JsonValue)> {
        let spec = resolve_sample_spec(&req.sample)?;
        let base_slug = req
            .slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(spec.default_slug)
            .to_string();
        validate_tenant_slug(&base_slug)?;

        let legal_name = req
            .legal_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(spec.default_legal_name)
            .to_string();

        if req.reuse_existing && self.inner.tenants.tenant_db_path(&base_slug)?.exists() {
            let authorized = is_local_owner
                || self
                    .inner
                    .auth
                    .store()
                    .get_membership(user_id, &base_slug)?
                    .is_some();
            if authorized {
                let db = self.inner.tenants.open_tenant(&base_slug)?;
                let stored_company = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    let page = MasterStore::list::<CompanyRecord>(
                        conn,
                        &ListQuery {
                            include_archived: false,
                            limit: Some(1),
                            ..Default::default()
                        },
                    )?;
                    Ok(page.items.into_iter().next())
                })?;
                let company_code = stored_company
                    .as_ref()
                    .map(|c| c.data.company_code.as_str().to_string())
                    .unwrap_or_else(|| spec.company_code.to_string());
                let files = list_seeded_files_meta(&db, &base_slug, &CompanyCode::new(&company_code));
                let mut health = db.health_stats()?;
                health.db_path = None;
                return Ok((
                    true,
                    json!({
                        "slug": base_slug,
                        "sample": spec.sample_key,
                        "business_profile": spec.profile.as_str(),
                        "company_code": company_code,
                        "company": stored_company,
                        "reused": true,
                        "files": files,
                        "health": health,
                    }),
                ));
            }
        }

        let (slug, db) = self.allocate_unique_sample_slug(&base_slug, spec.profile.as_str())?;
        self.inner
            .auth
            .grant_membership(user_id, &slug, vec![Role::Admin], vec![], vec![])?;
        let tenant_dir = self.inner.tenants.tenant_dir(&slug)?;
        let payload = seed_sample_workspace_db(
            spec,
            &slug,
            &tenant_dir,
            &db,
            &legal_name,
            user_id,
            display_name,
            Some(bomcad_erp_core::calendar::business_date(
                chrono::Utc::now(),
                req.utc_offset_minutes,
            )),
        )?;
        Ok((false, payload))
    }

    fn allocate_unique_sample_slug(
        &self,
        base_slug: &str,
        profile: &str,
    ) -> SampleResult<(String, Arc<TenantDb>)> {
        for idx in 1u32..=999 {
            let candidate = if idx == 1 {
                base_slug.to_string()
            } else {
                let suffix = format!("-{idx}");
                let max_prefix = 64usize.saturating_sub(suffix.len()).max(1);
                let trimmed = base_slug
                    .get(..base_slug.len().min(max_prefix))
                    .unwrap_or(base_slug)
                    .trim_end_matches(['-', '_']);
                let prefix = if trimmed.is_empty() { "sample" } else { trimmed };
                format!("{prefix}{suffix}")
            };
            validate_tenant_slug(&candidate)?;
            if self.inner.tenants.tenant_db_path(&candidate)?.exists() {
                continue;
            }
            match self.inner.tenants.create_tenant(&candidate, Some(profile)) {
                Ok(db) => return Ok((candidate, db)),
                Err(err) if err.to_string().contains("already exists") => continue,
                Err(err) => return Err(SampleError::from(err)),
            }
        }
        Err(SampleError::Conflict(format!(
            "unable to allocate an unused workspace slug derived from '{base_slug}'"
        )))
    }
}

impl WebhookTenantLookup for App {
    fn open_tenant(&self, slug: &str) -> IntegrationResult<(Arc<TenantDb>, PathBuf)> {
        let db = self.inner.tenants.open_tenant(slug).map_err(|err| match err {
            ErpError::NotFound(msg) => IntegrationError::NotFound(msg),
            other => IntegrationError::Erp(other),
        })?;
        let dir = self.inner.tenants.tenant_dir(slug)?;
        Ok((db, dir))
    }

    fn open_vault(&self, slug: &str) -> Option<TenantCredentialVault> {
        let dir = self.inner.tenants.tenant_dir(slug).ok()?;
        TenantCredentialVault::open(&dir, slug, self.inner.vault_master_key.clone()).ok()
    }

    fn list_tenant_slugs(&self) -> Vec<String> {
        self.inner
            .tenants
            .list_tenants()
            .map(|list| list.into_iter().map(|d| d.slug).collect())
            .unwrap_or_default()
    }
}
