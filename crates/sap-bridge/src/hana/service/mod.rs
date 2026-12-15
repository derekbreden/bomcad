//! Production SAP HANA full-copy sandbox service operations.
//!
//! Provides host-path confinement, snapshot ingestion, coverage reporting, column lineage,
//! custom extension search, source parity comparison, snapshot reset, and domain views across
//! sales, supply chain, finance, operations, and engineering PLM.

pub mod finance;
pub mod ops_plm;
pub mod sales;
pub mod supply_chain;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use bomcad_erp_core::{Actor, Authorizer, CompanyCode, Currency, ErpError, FxTable, Permission};
use bomcad_finance::{
    AccountDef, ChartOfAccounts, FinanceEngine, FiscalYearVariant, SapSka1Account,
    sap_hana::ReconAccountFilter,
};
use bomcad_master::{CompanyRecord, ListQuery, MasterStore, has_master_schema};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::SapBridgeError;
#[cfg(feature = "postgres")]
use crate::hana::PostgresHanaMirrorSource;
use crate::hana::{
    ColumnLineageRecord, CustomTablePage, DEFAULT_CUSTOM_TABLE_INLINE_CAP, DEFAULT_HANA_CHUNK_SIZE,
    HanaBasisOrgProjection, HanaCsvExportDirSource, HanaFinanceProjection, HanaHttpSqlSource,
    HanaImportConfig, HanaImportOptions, HanaImportReport, HanaRunMetadata, HanaSandboxStore,
    ResetSnapshotReport, SourceCompareReport, SqliteHanaMirrorSource, TableMappingStatus,
    build_bkq_sqlite_source, domain_keys, ingest_hana_sandbox_with_config,
    is_preferred_sap_language, normalize_sap_table_name, parse_sap_opt_date, strip_alpha_zeros,
    validate_sql_identifier,
};

pub use finance::{
    ChangeAuditQuery, FinanceControllingQuery, FinanceGrIrQuery, FinanceLedgersQuery,
    TreasuryQuery, get_finance_change_audit, get_finance_controlling, get_finance_gr_ir,
    get_finance_ledgers, get_finance_treasury,
};
pub use ops_plm::{
    OpsWmPmQmQuery, ValidatePlantOrderRequest, get_engineering_plm, get_ops_wm_pm_qm,
    validate_engineering_order,
};
pub use sales::{
    SimulateReleaseOutcome, SimulateReleaseRequest, list_sales_orders, simulate_sales_release,
};
pub use supply_chain::{
    MrpPlanQuery, SpecialStockQuery, get_mrp_plan, get_mrp_special_stock, get_procure_orders,
};

/// Optional comma-separated read-only host directory allowlist for mounted SAP HANA SQLite mirrors
/// and `EXPORT ... AS CSV` SAN or NFS directories.
const ENV_HANA_EXTERNAL_PATHS: &str = "BOMCAD_HANA_EXTERNAL_PATHS";

/// Error returned by HANA sandbox service operations.
#[derive(Debug, Error)]
pub enum HanaServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{message}")]
    PlantMaterialBlocked { message: String, details: Value },
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Sap(#[from] SapBridgeError),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type HanaServiceResult<T> = Result<T, HanaServiceError>;

/// Filesystem roots used to confine caller-supplied HANA mirror or CSV export paths.
#[derive(Debug, Clone)]
pub struct HanaHostRoots {
    pub tenant_dir: PathBuf,
    pub tenants_dir: PathBuf,
    pub workspace_root: Option<PathBuf>,
}

fn default_source_kind() -> String {
    "bkq_fixture".to_string()
}

fn default_mandt() -> String {
    "100".to_string()
}

fn default_true() -> bool {
    true
}

fn default_kurst() -> String {
    "M".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct HanaImportRequest {
    #[serde(default = "default_source_kind")]
    pub source_kind: String,
    #[serde(default = "default_mandt")]
    pub mandt: String,
    #[serde(default = "default_true")]
    pub mask_pii: bool,
    #[serde(default)]
    pub pii_secret_key: Option<String>,
    #[serde(default)]
    pub as_of_date: Option<String>,
    #[serde(default = "default_true")]
    pub commit: bool,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default, alias = "http_url")]
    pub url: Option<String>,
    #[serde(default, alias = "postgres_url", alias = "dsn")]
    pub connection_url: Option<String>,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub bearer_token: Option<String>,
    #[serde(default, alias = "basic_auth_user")]
    pub basic_user: Option<String>,
    #[serde(default, alias = "basic_auth_pass")]
    pub basic_pass: Option<String>,
    #[serde(default)]
    pub fiscal_year_from: Option<i32>,
    #[serde(default)]
    pub posting_date_from: Option<String>,
    #[serde(default)]
    pub table_allowlist: Vec<String>,
    #[serde(default)]
    pub table_denylist: Vec<String>,
    #[serde(default)]
    pub exclude_tables: Vec<String>,
    #[serde(default)]
    pub allow_gdpr_sensitive_tables: bool,
    #[serde(default)]
    pub chunk_size: Option<usize>,
    #[serde(default)]
    pub tables: BTreeMap<String, String>,
    #[serde(default)]
    pub sandbox_id: Option<String>,
    #[serde(default = "default_kurst")]
    pub target_kurst: String,
}

impl Default for HanaImportRequest {
    fn default() -> Self {
        Self {
            source_kind: default_source_kind(),
            mandt: default_mandt(),
            mask_pii: true,
            pii_secret_key: None,
            as_of_date: None,
            commit: true,
            source_path: None,
            url: None,
            connection_url: None,
            schema: None,
            bearer_token: None,
            basic_user: None,
            basic_pass: None,
            fiscal_year_from: None,
            posting_date_from: None,
            table_allowlist: Vec::new(),
            table_denylist: Vec::new(),
            exclude_tables: Vec::new(),
            allow_gdpr_sensitive_tables: false,
            chunk_size: None,
            tables: BTreeMap::new(),
            sandbox_id: None,
            target_kurst: default_kurst(),
        }
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct CustomTablePageQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct SearchExtensionsQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct HanaCompareSourceRequest {
    #[serde(default)]
    pub source_kind: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default, alias = "http_url")]
    pub url: Option<String>,
    #[serde(default, alias = "postgres_url", alias = "dsn")]
    pub connection_url: Option<String>,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub mandt: Option<String>,
    #[serde(default)]
    pub bearer_token: Option<String>,
    #[serde(default, alias = "basic_auth_user")]
    pub basic_user: Option<String>,
    #[serde(default, alias = "basic_auth_pass")]
    pub basic_pass: Option<String>,
}

pub(crate) fn resolve_default_company(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> HanaServiceResult<CompanyCode> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(raw));
    }
    if actor.allowed_companies.len() == 1 {
        return Ok(actor.allowed_companies[0].clone());
    }
    let stored = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(Vec::new());
            }
            let page = MasterStore::list::<CompanyRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(16),
                    ..Default::default()
                },
            )?;
            Ok(page.items)
        })
        .unwrap_or_default();
    if let Some(rec) = stored.into_iter().find(|c| {
        actor.allowed_companies.is_empty()
            || actor
                .allowed_companies
                .iter()
                .any(|allowed| allowed == &c.data.company_code)
    }) {
        return Ok(rec.data.company_code);
    }
    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }
    Ok(CompanyCode::new("US01"))
}

pub(crate) fn enforce_company_read(actor: &Actor, company: &CompanyCode) -> HanaServiceResult<()> {
    Authorizer::check(actor, Permission::ReadAll, company, None).map_err(|err| match err {
        ErpError::Unauthorized { .. } => HanaServiceError::Forbidden(err.to_string()),
        other => HanaServiceError::Erp(other),
    })
}

pub(crate) fn parse_optional_date(
    raw: Option<&str>,
    fallback: NaiveDate,
) -> HanaServiceResult<NaiveDate> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => parse_sap_opt_date(s)?
            .ok_or_else(|| HanaServiceError::Validation(format!("invalid date '{s}'"))),
        None => Ok(fallback),
    }
}

pub(crate) fn default_as_of_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, 15).expect("valid default date")
}

pub(crate) fn load_latest_run_meta(db: &TenantDb) -> HanaServiceResult<HanaRunMetadata> {
    HanaSandboxStore::latest_run_meta(db)?.ok_or_else(|| {
        HanaServiceError::NotFound(
            "no SAP HANA sandbox snapshot imported for this tenant yet; run POST /hana/import first"
                .to_string(),
        )
    })
}

pub(crate) fn load_latest_run(db: &TenantDb) -> HanaServiceResult<HanaImportReport> {
    Ok(load_latest_run_meta(db)?.report)
}

pub(crate) fn load_projection<T: serde::de::DeserializeOwned>(
    db: &TenantDb,
    domain_key: &str,
) -> HanaServiceResult<T> {
    HanaSandboxStore::load_domain_projection::<T>(db, domain_key)?.ok_or_else(|| {
        HanaServiceError::NotFound(format!(
            "HANA sandbox domain projection '{domain_key}' not found; run POST /hana/import first"
        ))
    })
}

/// Confines a caller-supplied HANA mirror or CSV export path inside the tenant vault directory,
/// the optional configured workspace root, or explicit read-only mount directories listed in
/// `BOMCAD_HANA_EXTERNAL_PATHS`.
pub fn confine_hana_host_path(roots: &HanaHostRoots, raw: &str) -> HanaServiceResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(HanaServiceError::Validation(
            "invalid host path: path must be non-empty and contain no NUL bytes".to_string(),
        ));
    }

    let raw_path = Path::new(trimmed);
    for comp in raw_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(HanaServiceError::Validation(
                "invalid host path: parent directory traversal ('..') is forbidden".to_string(),
            ));
        }
    }

    let mut allowed_roots = vec![roots.tenant_dir.clone()];
    if let Some(ref ws) = roots.workspace_root {
        allowed_roots.push(ws.clone());
    }
    if let Ok(env_paths) = std::env::var(ENV_HANA_EXTERNAL_PATHS) {
        for part in env_paths.split(',') {
            let entry = part.trim();
            if entry.is_empty() || entry.contains('\0') {
                continue;
            }
            let p = Path::new(entry);
            if p.components().any(|c| matches!(c, Component::ParentDir)) {
                continue;
            }
            if let Ok(canon) = std::fs::canonicalize(p)
                && canon.is_dir()
            {
                allowed_roots.push(canon);
            }
        }
    }

    let canon_roots: Vec<PathBuf> = allowed_roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Err(HanaServiceError::Forbidden(
            "host path access denied: no confined workspace root is available".to_string(),
        ));
    }

    let resolved = if raw_path.is_absolute() {
        match std::fs::canonicalize(raw_path) {
            Ok(canon_target) => {
                if canon_roots.iter().any(|root| canon_target.starts_with(root)) {
                    canon_target
                } else {
                    return Err(HanaServiceError::Forbidden(
                        "host path is outside the allowed tenant/workspace boundary".to_string(),
                    ));
                }
            }
            Err(_) => {
                if std::fs::symlink_metadata(raw_path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    return Err(HanaServiceError::Forbidden(
                        "symlink path escaping or invalid within workspace boundary is forbidden"
                            .to_string(),
                    ));
                }
                let lexically_within = allowed_roots
                    .iter()
                    .chain(canon_roots.iter())
                    .any(|root| raw_path.starts_with(root));
                if !lexically_within {
                    return Err(HanaServiceError::Forbidden(
                        "host path is outside the allowed tenant/workspace boundary".to_string(),
                    ));
                }
                return Err(HanaServiceError::NotFound(
                    "referenced host path not found".to_string(),
                ));
            }
        }
    } else {
        let mut matched = None;
        for root in &canon_roots {
            let candidate = root.join(raw_path);
            match std::fs::symlink_metadata(&candidate) {
                Ok(meta) => {
                    let canon_target = std::fs::canonicalize(&candidate).map_err(|_| {
                        if meta.file_type().is_symlink() {
                            HanaServiceError::Forbidden(
                                "symlink path escaping or invalid within workspace boundary is forbidden"
                                    .to_string(),
                            )
                        } else {
                            HanaServiceError::NotFound("referenced host path not found".to_string())
                        }
                    })?;
                    if !canon_target.starts_with(root) {
                        return Err(HanaServiceError::Forbidden(
                            "symlink target escapes allowed tenant/workspace boundary".to_string(),
                        ));
                    }
                    matched = Some(canon_target);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    return Err(HanaServiceError::Forbidden(
                        "host path is inaccessible within workspace boundary".to_string(),
                    ));
                }
            }
        }
        matched.ok_or_else(|| {
            HanaServiceError::NotFound(
                "referenced host path not found inside tenant/workspace directory".to_string(),
            )
        })?
    };

    // Prevent cross-tenant vault access even when an external mount overlaps the parent folder.
    let canon_tenant_dir = std::fs::canonicalize(&roots.tenant_dir).ok();
    if let Ok(canon_tenants_dir) = std::fs::canonicalize(&roots.tenants_dir)
        && resolved.starts_with(&canon_tenants_dir)
    {
        let within_own_tenant = canon_tenant_dir
            .as_ref()
            .is_some_and(|td| resolved.starts_with(td));
        if !within_own_tenant {
            return Err(HanaServiceError::Forbidden(
                "host path cannot access another tenant's isolated vault".to_string(),
            ));
        }
    }

    if let Some(fname) = resolved.file_name().and_then(|n| n.to_str()) {
        let lower = fname.to_ascii_lowercase();
        if lower == "auth.sqlite"
            || lower.starts_with("auth.sqlite-")
            || lower == "server.sqlite"
            || lower.starts_with("server.sqlite-")
            || lower == "workspace.sqlite"
            || lower.starts_with("workspace.sqlite-")
        {
            return Err(HanaServiceError::Forbidden(
                "direct host-path access to internal SQLite databases is forbidden".to_string(),
            ));
        }
    }

    Ok(resolved)
}

/// Strips embedded `user:pass@` userinfo from an HTTP or HTTPS URL before persisting it in
/// `hana_sandbox_runs.source_locator`.
fn sanitize_http_url_for_locator(raw_url: &str) -> String {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let Some(scheme_pos) = trimmed.find("://") else {
        return trimmed.to_string();
    };
    let after_scheme = &trimmed[scheme_pos + 3..];
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some(at_pos) = authority.rfind('@') {
        let scheme = &trimmed[..scheme_pos + 3];
        let host = &authority[at_pos + 1..];
        let rest = &after_scheme[authority_end..];
        format!("{scheme}{host}{rest}")
    } else {
        trimmed.to_string()
    }
}

fn build_inline_csv_dir_source(
    tables: &BTreeMap<String, String>,
) -> HanaServiceResult<(tempfile::TempDir, HanaCsvExportDirSource)> {
    let dir = tempfile::tempdir()
        .map_err(|_| HanaServiceError::Internal("failed to create temp CSV dir".to_string()))?;
    for (raw_name, csv_text) in tables {
        let trimmed = raw_name
            .trim()
            .trim_end_matches(".csv")
            .trim_end_matches(".CSV");
        let safe = validate_sql_identifier(trimmed)?;
        if safe.contains('/') || safe.contains('\\') || safe.contains("..") {
            return Err(HanaServiceError::Validation(format!(
                "invalid SAP table name in csv_tables: '{raw_name}'"
            )));
        }
        let file_path = dir.path().join(format!("{}.csv", safe.to_ascii_uppercase()));
        std::fs::write(&file_path, csv_text)
            .map_err(|_| HanaServiceError::Internal("failed to stage inline CSV table".to_string()))?;
    }
    let source = HanaCsvExportDirSource::open(dir.path())?;
    Ok((dir, source))
}

pub(crate) fn build_fx_table_from_basis(basis: &HanaBasisOrgProjection) -> FxTable {
    let mut fx = FxTable::new();
    for rate in &basis.fx_rates {
        let src = format!("SAP TCURR {}", rate.kurst);
        let _ = fx.add_rate(
            rate.fcurr,
            rate.tcurr,
            rate.rate_from_to,
            rate.valid_from,
            &src,
        );
        let _ = fx.add_rate(
            rate.tcurr,
            rate.fcurr,
            rate.inverse_rate_to_from,
            rate.valid_from,
            &src,
        );
    }
    fx
}

/// Resolves the [`FiscalYearVariant`] for `company` from SAP `T001.PERIV` and `T009`/`T009B`.
pub(crate) fn resolve_fyv_for_company(
    basis: &HanaBasisOrgProjection,
    company: &CompanyCode,
) -> FiscalYearVariant {
    let periv = basis
        .topology
        .companies
        .get(company)
        .map(|c| c.fiscal_year_variant.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "K4".to_string());

    if let Some(def) = basis.topology.fyv_definitions.get(&periv) {
        if def.is_calendar_year || periv == "K4" {
            return FiscalYearVariant::SapK4;
        }
        let start_month = def
            .period_rules
            .iter()
            .find(|r| r.fiscal_period == 1)
            .map(|r| r.calendar_month as i32)
            .unwrap_or_else(|| {
                i32::from(basis.topology.fiscal_year_start_month(company.as_str()))
            });
        let month_shift = if start_month <= 1 {
            0
        } else if start_month <= 6 {
            1 - start_month
        } else {
            13 - start_month
        };
        return FiscalYearVariant::from_t009_code(&periv, month_shift, def.special_periods.min(4));
    }

    match periv.as_str() {
        "K4" => FiscalYearVariant::SapK4,
        "V3" => FiscalYearVariant::sap_v3(),
        "V6" => FiscalYearVariant::from_t009_code("V6", -6, 4),
        "V9" => FiscalYearVariant::from_t009_code("V9", 3, 4),
        _ => FiscalYearVariant::SapK4,
    }
}

/// Computes the fiscal-year start date covering `as_of` for `company` under its `T009`/`T009B` FYV.
pub(crate) fn fiscal_year_start_date(
    basis: &HanaBasisOrgProjection,
    company: &CompanyCode,
    as_of: NaiveDate,
) -> NaiveDate {
    let start_month =
        u32::from(basis.topology.fiscal_year_start_month(company.as_str()).clamp(1, 12));
    let fy_start_year = if as_of.month() >= start_month {
        as_of.year()
    } else {
        as_of.year() - 1
    };
    NaiveDate::from_ymd_opt(fy_start_year, start_month, 1).unwrap_or(as_of)
}

pub(crate) fn build_hana_finance_engine(
    db: &TenantDb,
    basis: &HanaBasisOrgProjection,
    active_company: &CompanyCode,
) -> HanaServiceResult<FinanceEngine> {
    let mut coa = ChartOfAccounts::standard();
    let target_ktopl = basis
        .topology
        .companies
        .get(active_company)
        .map(|c| c.chart_of_accounts.trim().to_ascii_uppercase())
        .unwrap_or_default();

    // Register MasterStore COA accounts for every HANA company; register active_company last so
    // its chart wins on code overlap while all entities stay mapped for group consolidation.
    for co_code in basis
        .topology
        .companies
        .keys()
        .filter(|c| *c != active_company)
        .chain(std::iter::once(active_company))
    {
        let master_accounts = db
            .with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(Vec::new());
                }
                MasterStore::list_accounts(conn, co_code.as_str(), true)
            })
            .unwrap_or_default();
        for acct in &master_accounts {
            let def = AccountDef::new(acct.code.clone(), acct.name.clone(), acct.account_type);
            coa.register(def);
        }
    }

    // Register SAP SKA1 and SKAT lineage records scoped by (KTOPL, SAKNR) and SPRAS preference
    // so 10-digit ALPHA codes and multi-CoA charts inherit SAP KTOKS/XBILK classification.
    let skat_recs = HanaSandboxStore::list_lineage_for_table(db, "SKAT").unwrap_or_default();
    let mut skat_by_ktopl: BTreeMap<(String, String), (bool, String)> = BTreeMap::new();
    let mut skat_fallback: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for rec in &skat_recs {
        let saknr = rec
            .raw_columns
            .get("SAKNR")
            .cloned()
            .unwrap_or_else(|| rec.entity_id.clone());
        let txt = rec
            .raw_columns
            .get("TXT50")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| rec.raw_columns.get("TXT20"))
            .cloned()
            .unwrap_or_default();
        if saknr.trim().is_empty() || txt.trim().is_empty() {
            continue;
        }
        let ktopl = rec
            .raw_columns
            .get("KTOPL")
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let spras = rec
            .raw_columns
            .get("SPRAS")
            .or_else(|| rec.raw_columns.get("LANGU"))
            .map(String::as_str)
            .unwrap_or("");
        let pref = is_preferred_sap_language(spras);
        let txt_clean = txt.trim().to_string();
        for key in [saknr.trim().to_string(), strip_alpha_zeros(&saknr)] {
            skat_by_ktopl
                .entry((ktopl.clone(), key.clone()))
                .and_modify(|(was_pref, val)| {
                    if pref || !*was_pref {
                        *was_pref = pref;
                        *val = txt_clean.clone();
                    }
                })
                .or_insert((pref, txt_clean.clone()));
            skat_fallback
                .entry(key)
                .and_modify(|(was_pref, val)| {
                    if pref || !*was_pref {
                        *was_pref = pref;
                        *val = txt_clean.clone();
                    }
                })
                .or_insert((pref, txt_clean.clone()));
        }
    }

    // Index SKB1.MITKZ for active_company so AR/AP reconciliation accounts receive FSV tags.
    let skb1_recs = HanaSandboxStore::list_lineage_for_table(db, "SKB1").unwrap_or_default();
    let mut active_mitkz: BTreeMap<String, String> = BTreeMap::new();
    for rec in &skb1_recs {
        let bukrs = rec.raw_columns.get("BUKRS").map(|s| s.trim()).unwrap_or("");
        if bukrs != active_company.as_str() {
            continue;
        }
        let saknr = rec.raw_columns.get("SAKNR").map(|s| s.trim()).unwrap_or("");
        let mitkz = rec
            .raw_columns
            .get("MITKZ")
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_default();
        if !saknr.is_empty() && !mitkz.is_empty() {
            active_mitkz.insert(saknr.to_string(), mitkz.clone());
            active_mitkz.insert(strip_alpha_zeros(saknr), mitkz);
        }
    }

    let ska1_recs = HanaSandboxStore::list_lineage_for_table(db, "SKA1").unwrap_or_default();
    let mut other_rows: Vec<SapSka1Account> = Vec::new();
    let mut active_rows: Vec<SapSka1Account> = Vec::new();
    for rec in &ska1_recs {
        let saknr = rec
            .raw_columns
            .get("SAKNR")
            .cloned()
            .unwrap_or_else(|| rec.entity_id.clone());
        if saknr.trim().is_empty() {
            continue;
        }
        let ktopl = rec
            .raw_columns
            .get("KTOPL")
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let ktoks = rec.raw_columns.get("KTOKS").cloned().unwrap_or_default();
        let xbilk = rec.raw_columns.get("XBILK").cloned().unwrap_or_default();
        let gvtyp = rec.raw_columns.get("GVTYP").cloned().unwrap_or_default();
        let stripped = strip_alpha_zeros(&saknr);
        let desc = skat_by_ktopl
            .get(&(ktopl.clone(), saknr.trim().to_string()))
            .or_else(|| skat_by_ktopl.get(&(ktopl.clone(), stripped.clone())))
            .or_else(|| skat_fallback.get(saknr.trim()))
            .or_else(|| skat_fallback.get(&stripped))
            .map(|(_, s)| s.clone())
            .unwrap_or_default();
        let fsv_node = active_mitkz
            .get(saknr.trim())
            .or_else(|| active_mitkz.get(&stripped))
            .and_then(|m| match m.as_str() {
                "D" => Some("ar".to_string()),
                "K" => Some("ap".to_string()),
                _ => None,
            });
        let row = SapSka1Account {
            saknr,
            ktopl: ktopl.clone(),
            description: desc,
            ktoks,
            xbilk,
            gvtyp,
            fsv_node,
            account_type: None,
            is_intercompany: false,
        };
        if !target_ktopl.is_empty() && ktopl == target_ktopl {
            active_rows.push(row);
        } else {
            other_rows.push(row);
        }
    }
    if !other_rows.is_empty() {
        coa.register_sap_ska1(&other_rows);
    }
    if !active_rows.is_empty() {
        coa.register_sap_ska1(&active_rows);
    }

    let fyv = resolve_fyv_for_company(basis, active_company);
    Ok(FinanceEngine::with_coa("hana-sandbox-fi", coa).with_fiscal_year_variant(fyv))
}

pub(crate) fn resolve_hana_company(
    basis: &HanaBasisOrgProjection,
    requested: Option<&str>,
    fallback: &CompanyCode,
) -> CompanyCode {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return CompanyCode::new(raw);
    }
    if basis.topology.companies.contains_key(fallback) {
        return fallback.clone();
    }
    if let Some((co, _)) = basis
        .topology
        .companies
        .iter()
        .find(|(_, info)| info.currency == basis.group_currency)
    {
        return co.clone();
    }
    basis
        .topology
        .companies
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| fallback.clone())
}

pub(crate) fn derive_source_system_sid(
    run: &HanaImportReport,
    basis: Option<&HanaBasisOrgProjection>,
) -> String {
    let sbx = run.sandbox_id.trim();
    if (2..=6).contains(&sbx.len()) && sbx.chars().all(|c| c.is_ascii_alphanumeric()) {
        return sbx.to_ascii_uppercase();
    }
    if let Some(last) = sbx.rsplit('-').next()
        && (2..=4).contains(&last.len())
        && last.chars().all(|c| c.is_ascii_alphabetic())
    {
        return last.to_ascii_uppercase();
    }
    if let Some(client_name) = basis
        .and_then(|b| b.client_info.as_ref())
        .map(|c| c.client_name.trim())
        .filter(|s| !s.is_empty())
    {
        return client_name.to_string();
    }
    if !sbx.is_empty() {
        return sbx.to_string();
    }
    "HANA".to_string()
}

pub(crate) fn build_recon_filter_for_company(
    db: &TenantDb,
    fin: &HanaFinanceProjection,
    company: &CompanyCode,
) -> ReconAccountFilter {
    let mut filter = ReconAccountFilter::empty();
    if let Some(ar_list) = fin.recon_accounts_ar.get(company.as_str()) {
        filter = filter.with_ar_accounts(ar_list.iter().map(String::as_str));
    }
    if let Some(ap_list) = fin.recon_accounts_ap.get(company.as_str()) {
        filter = filter.with_ap_accounts(ap_list.iter().map(String::as_str));
    }
    if filter.ar_accounts.is_empty() && filter.ap_accounts.is_empty() {
        let skb1_recs = HanaSandboxStore::list_lineage_for_table(db, "SKB1").unwrap_or_default();
        let pairs: Vec<(String, String)> = skb1_recs
            .iter()
            .filter(|r| {
                r.raw_columns
                    .get("BUKRS")
                    .map(|s| s.trim() == company.as_str())
                    .unwrap_or(false)
            })
            .filter_map(|r| {
                let saknr = r.raw_columns.get("SAKNR")?.trim().to_string();
                let mitkz = r.raw_columns.get("MITKZ")?.trim().to_string();
                if saknr.is_empty() || mitkz.is_empty() {
                    None
                } else {
                    Some((saknr, mitkz))
                }
            })
            .collect();
        if !pairs.is_empty() {
            filter = ReconAccountFilter::from_skb1_mitkz(
                pairs.iter().map(|(s, m)| (s.as_str(), m.as_str())),
            );
        }
    }
    filter
}

pub(crate) fn statutory_corporate_tax_rate_for_country(country_iso2: &str) -> Decimal {
    match country_iso2.trim().to_ascii_uppercase().as_str() {
        "DE" | "JP" => Decimal::new(30, 2),
        "NO" | "DK" => Decimal::new(22, 2),
        "US" => Decimal::new(21, 2),
        "GB" | "FR" | "ES" => Decimal::new(25, 2),
        "NL" => Decimal::new(258, 3),
        "SE" => Decimal::new(206, 3),
        "CH" => Decimal::new(15, 2),
        "IE" => Decimal::new(125, 3),
        _ => Decimal::new(25, 2),
    }
}

/// Imports a production SAP HANA snapshot into the tenant sandbox database.
pub async fn import_sandbox(
    db: &TenantDb,
    tenant: &str,
    roots: &HanaHostRoots,
    req: HanaImportRequest,
) -> HanaServiceResult<HanaImportReport> {
    let mandt = req.mandt.trim().to_string();
    if mandt.is_empty() {
        return Err(HanaServiceError::Validation(
            "mandt must not be empty".to_string(),
        ));
    }
    let as_of_date = parse_optional_date(req.as_of_date.as_deref(), default_as_of_date())?;
    let posting_date_from = match req
        .posting_date_from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_sap_opt_date(raw)?.ok_or_else(|| {
            HanaServiceError::Validation(format!("invalid posting_date_from '{raw}'"))
        })?),
        None => None,
    };

    let opts = HanaImportOptions {
        mandt: mandt.clone(),
        as_of_date,
        mask_pii: req.mask_pii,
        pii_secret_key: req
            .pii_secret_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        sandbox_id: req
            .sandbox_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(tenant)
            .to_string(),
        target_kurst: req.target_kurst.trim().to_string(),
        commit: req.commit,
    };

    let mut merged_denylist: Vec<String> = req
        .table_denylist
        .iter()
        .chain(req.exclude_tables.iter())
        .map(|t| normalize_sap_table_name(t))
        .filter(|t| !t.is_empty())
        .collect();
    merged_denylist.sort();
    merged_denylist.dedup();

    let allowlist_norm: Vec<String> = req
        .table_allowlist
        .iter()
        .map(|t| normalize_sap_table_name(t))
        .filter(|t| !t.is_empty())
        .collect();
    let allow_set: Option<BTreeSet<String>> = if allowlist_norm.is_empty() {
        None
    } else {
        Some(allowlist_norm.iter().cloned().collect())
    };
    let deny_set: Option<BTreeSet<String>> = if merged_denylist.is_empty() {
        None
    } else {
        Some(merged_denylist.iter().cloned().collect())
    };

    let schema_opt = req
        .schema
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let chunk_size = req
        .chunk_size
        .unwrap_or(DEFAULT_HANA_CHUNK_SIZE)
        .clamp(1, 100_000);

    let mut config = HanaImportConfig::from(opts)
        .with_chunk_size(chunk_size)
        .with_allow_gdpr_sensitive_tables(req.allow_gdpr_sensitive_tables);
    if let Some(ref sc) = schema_opt {
        config = config.with_schema(sc.clone());
    }
    if let Some(fy) = req.fiscal_year_from {
        config = config.with_fiscal_year_from(fy);
    }
    if let Some(pd) = posting_date_from {
        config = config.with_posting_date_from(pd);
    }
    if !allowlist_norm.is_empty() {
        config = config.with_table_allowlist(allowlist_norm);
    }
    if !merged_denylist.is_empty() {
        config = config.with_table_denylist(merged_denylist);
    }

    let kind_norm = req.source_kind.trim().to_ascii_lowercase();
    let report = match kind_norm.as_str() {
        "bkq_fixture" | "bkq_demo" | "bkq-demo" => {
            config = config.with_source_locator("bkq_fixture");
            let source = build_bkq_sqlite_source()?;
            ingest_hana_sandbox_with_config(&source, db, &config)?
        }
        "sqlite" | "sqlite_mirror" => {
            let raw_path = req
                .source_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    HanaServiceError::Validation(
                        "source_path is required for source_kind='sqlite'".to_string(),
                    )
                })?;
            let confined = confine_hana_host_path(roots, raw_path)?;
            config = config.with_source_locator(format!("sqlite://{}", confined.display()));
            let source = SqliteHanaMirrorSource::open_read_only(&confined)?;
            ingest_hana_sandbox_with_config(&source, db, &config)?
        }
        "csv_dir" | "csv-dir" | "csv_export_dir" => {
            let raw_path = req
                .source_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    HanaServiceError::Validation(
                        "source_path is required for source_kind='csv_dir'".to_string(),
                    )
                })?;
            let confined = confine_hana_host_path(roots, raw_path)?;
            config = config.with_source_locator(format!("csv_dir://{}", confined.display()));
            let source = HanaCsvExportDirSource::open(&confined)?;
            ingest_hana_sandbox_with_config(&source, db, &config)?
        }
        "csv_tables" => {
            if req.tables.is_empty() {
                return Err(HanaServiceError::Validation(
                    "tables map is required and must not be empty for source_kind='csv_tables'"
                        .to_string(),
                ));
            }
            let (_staged_dir, source) = build_inline_csv_dir_source(&req.tables)?;
            ingest_hana_sandbox_with_config(&source, db, &config)?
        }
        "http_sql" | "http" => {
            let url = req
                .url
                .as_deref()
                .or(req.connection_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    HanaServiceError::Validation(
                        "url or connection_url is required for source_kind='http_sql'".to_string(),
                    )
                })?;
            let mut http_src = HanaHttpSqlSource::new(url)?.with_page_size(chunk_size);
            if let Some(ref schema) = schema_opt {
                http_src = http_src.with_schema(schema)?;
            }
            if let Some(tok) = req
                .bearer_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                http_src = http_src.with_bearer_token(tok);
            } else if let (Some(u), Some(p)) = (req.basic_user.as_deref(), req.basic_pass.as_deref())
            {
                http_src = http_src.with_basic_auth(u, p);
            }
            let sanitized = sanitize_http_url_for_locator(url);
            config = config.with_source_locator(format!("http_sql://{sanitized}"));
            let snapshot = http_src
                .snapshot_to_memory_source_with_options(
                    Some(&mandt),
                    req.fiscal_year_from,
                    allow_set.as_ref(),
                    deny_set.as_ref(),
                    req.allow_gdpr_sensitive_tables,
                )
                .await?;
            ingest_hana_sandbox_with_config(&snapshot, db, &config)?
        }
        "postgres" | "postgresql" | "pg" | "postgres_mirror" => {
            #[cfg(feature = "postgres")]
            {
                let conn_str = req
                    .connection_url
                    .as_deref()
                    .or(req.url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        HanaServiceError::Validation(
                            "connection_url is required for source_kind='postgres'".to_string(),
                        )
                    })?;
                let pg_schema = schema_opt.unwrap_or_else(|| "public".to_string());
                config = config
                    .with_schema(pg_schema.clone())
                    .with_source_locator(format!("postgres://schema/{pg_schema}"));
                let mut pg = PostgresHanaMirrorSource::connect(conn_str, &pg_schema).await?;
                let snapshot = pg
                    .snapshot_to_memory_source_with_options(
                        Some(&mandt),
                        req.fiscal_year_from,
                        allow_set.as_ref(),
                        deny_set.as_ref(),
                        req.allow_gdpr_sensitive_tables,
                    )
                    .await?;
                ingest_hana_sandbox_with_config(&snapshot, db, &config)?
            }
            #[cfg(not(feature = "postgres"))]
            {
                return Err(HanaServiceError::Validation(
                    "PostgreSQL mirror support is not enabled in this build".to_string(),
                ));
            }
        }
        other => {
            return Err(HanaServiceError::Validation(format!(
                "unsupported HANA source_kind '{other}'; expected postgres, http_sql, sqlite, csv_dir, csv_tables, or bkq_fixture"
            )));
        }
    };

    Ok(report)
}

/// Returns the table coverage scorecard, topology metadata, and bounded previews of preserved
/// custom `Z*` and raw tables.
pub fn get_coverage(db: &TenantDb) -> HanaServiceResult<Value> {
    let meta = load_latest_run_meta(db)?;
    let run = &meta.report;
    let basis: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    let mut custom_tables = Vec::new();
    for entry in &run.scorecard.table_entries {
        if matches!(
            entry.mapping_status,
            TableMappingStatus::PreservedCustomZ | TableMappingStatus::PreservedRaw
        ) {
            let page = HanaSandboxStore::list_custom_table_preview(
                db,
                &entry.sap_table,
                DEFAULT_CUSTOM_TABLE_INLINE_CAP,
            )
            .unwrap_or_else(|_| CustomTablePage {
                sap_table: entry.sap_table.clone(),
                total_rows: entry.rows_imported,
                limit: DEFAULT_CUSTOM_TABLE_INLINE_CAP,
                offset: 0,
                rows_truncated: false,
                rows: Vec::new(),
            });
            custom_tables.push(json!({
                "table_name": entry.sap_table,
                "sap_table": entry.sap_table,
                "domain": entry.domain,
                "mapping_status": entry.mapping_status,
                "is_custom_z": entry.mapping_status == TableMappingStatus::PreservedCustomZ,
                "row_count": page.total_rows,
                "total_rows": page.total_rows,
                "rows_preserved_raw": page.total_rows,
                "inline_limit": page.limit,
                "rows_truncated": page.rows_truncated,
                "columns": entry.column_names,
                "business_need_note": entry.business_need_note,
                "rows": page.rows,
            }));
        }
    }

    let source_system = derive_source_system_sid(run, basis.as_ref());
    let source_schema = meta
        .source_schema
        .clone()
        .unwrap_or_else(|| "SAPHANADB".to_string());
    let companies: Vec<String> = basis
        .as_ref()
        .map(|b| {
            b.topology
                .companies
                .keys()
                .map(|c| c.as_str().to_string())
                .collect()
        })
        .unwrap_or_default();
    let plants: Vec<String> = basis
        .as_ref()
        .map(|b| b.topology.plants.keys().map(|p| p.0.clone()).collect())
        .unwrap_or_default();

    let mut payload = serde_json::to_value(&run.scorecard).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("run_id".into(), json!(run.run_id));
        obj.insert("sandbox_id".into(), json!(run.sandbox_id));
        obj.insert("source_kind".into(), json!(run.source_kind));
        obj.insert("source_label".into(), json!(run.source_label));
        obj.insert("sid".into(), json!(source_system));
        obj.insert("source_system".into(), json!(source_system));
        obj.insert("schema".into(), json!(source_schema));
        obj.insert("source_schema".into(), json!(source_schema));
        obj.insert("companies".into(), json!(companies));
        obj.insert("plants".into(), json!(plants));
        obj.insert(
            "group_currency".into(),
            json!(basis.as_ref().map(|b| b.group_currency).unwrap_or(Currency::USD)),
        );
        obj.insert(
            "excluded_clients".into(),
            json!(run.scorecard.tie_out_checks.excluded_clients),
        );
        obj.insert(
            "other_client_rows_left_out".into(),
            json!(run.scorecard.tie_out_checks.other_client_rows_left_out),
        );
        obj.insert(
            "mbew_mard_tieout".into(),
            json!(run.scorecard.tie_out_checks.mbew_mard_tieout),
        );
        obj.insert("as_of_date".into(), json!(run.as_of_date));
        obj.insert("imported_at".into(), json!(run.imported_at));
        obj.insert("custom_tables".into(), json!(custom_tables));
        obj.insert("checksums".into(), json!(run.checksums));
        obj.insert("dual_write_counts".into(), json!(run.dual_write_counts));
    }

    Ok(payload)
}

/// Returns a paginated slice of rows from a preserved custom `Z*` or raw table.
pub fn get_custom_table_page(
    db: &TenantDb,
    table: &str,
    query: &CustomTablePageQuery,
) -> HanaServiceResult<Value> {
    let _run = load_latest_run(db)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    let offset = query.offset.unwrap_or(0);
    let page = HanaSandboxStore::query_custom_table_page(db, table, limit, offset)?;

    Ok(json!({
        "sap_table": page.sap_table,
        "total_rows": page.total_rows,
        "limit": page.limit,
        "offset": page.offset,
        "rows_truncated": page.rows_truncated,
        "rows": page.rows,
    }))
}

fn canonical_lineage_entity_kind(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "item" | "material" | "part" | "product" => "item",
        "sales_order" | "sales-order" | "so" | "order" => "sales_order",
        "purchase_order" | "purchase-order" | "po" => "purchase_order",
        "work_order" | "work-order" | "wo" | "production_order" => "work_order",
        "business_partner" | "business-partner" | "bp" | "partner" | "customer" | "vendor" => {
            "business_partner"
        }
        "journal_entry" | "journal-entry" | "journal" | "gl" | "acdoca" => "journal_entry",
        "fixed_asset" | "fixed-asset" | "asset" => "fixed_asset",
        "eco" | "change" | "change_master" | "aenr" => "eco",
        "dms_document" | "dms" | "doc" | "document" => "dms_document",
        "*" => "*",
        _ => raw.trim(),
    }
}

fn lineage_table_priority(sap_table: &str) -> u8 {
    match sap_table.to_ascii_uppercase().as_str() {
        "MARA" | "VBAK" | "EKKO" | "AFKO" | "BUT000" | "ACDOCA" | "ANLA" | "AENR" | "DRAW" => 0,
        "MARC" | "VBAP" | "EKPO" | "AUFK" | "KNA1" | "LFA1" | "BKPF" | "ANLC" | "AEOI" | "DRAD" => {
            1
        }
        _ => 2,
    }
}

/// Returns SAP source column lineage and merged `ZZ_*` extensions for an entity or table.
pub fn get_lineage(db: &TenantDb, entity: &str, id: &str) -> HanaServiceResult<Value> {
    let _run = load_latest_run(db)?;

    let mut records: Vec<ColumnLineageRecord> = if entity.eq_ignore_ascii_case("table") {
        HanaSandboxStore::list_lineage_for_table(db, id)?
    } else {
        let mapped = canonical_lineage_entity_kind(entity);
        let mut recs = HanaSandboxStore::get_lineage(db, mapped, id)?;
        if recs.is_empty() && mapped != entity.trim() {
            recs = HanaSandboxStore::get_lineage(db, entity.trim(), id)?;
        }
        if recs.is_empty() {
            let stripped = strip_alpha_zeros(id);
            if stripped != id {
                recs = HanaSandboxStore::get_lineage(db, mapped, &stripped)?;
            }
        }
        if recs.is_empty() {
            recs = HanaSandboxStore::get_lineage(db, "*", id)?;
        }
        recs
    };

    if records.is_empty() {
        return Err(HanaServiceError::NotFound(format!(
            "no SAP HANA column lineage found for entity '{entity}' id '{id}'"
        )));
    }

    records.sort_by(|a, b| {
        lineage_table_priority(&a.sap_table)
            .cmp(&lineage_table_priority(&b.sap_table))
            .then_with(|| a.sap_table.cmp(&b.sap_table))
            .then_with(|| a.sap_key.cmp(&b.sap_key))
    });

    let primary = &records[0];
    let mut merged_zz: BTreeMap<String, String> = BTreeMap::new();
    let mut merged_scaling: Option<String> = primary.scaling_note.clone();
    for rec in &records {
        for (k, v) in &rec.zz_extensions {
            merged_zz.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if merged_scaling.is_none() && rec.scaling_note.is_some() {
            merged_scaling = rec.scaling_note.clone();
        }
    }

    Ok(json!({
        "entity_kind": primary.entity_kind,
        "entity_id": primary.entity_id,
        "sap_table": primary.sap_table,
        "sap_key": primary.sap_key,
        "mandt": primary.mandt,
        "pii_masked": primary.pii_masked,
        "scaling_note": merged_scaling,
        "raw_columns": primary.raw_columns,
        "zz_extensions": merged_zz,
        "record_count": records.len(),
        "records": records,
    }))
}

/// Searches `ZZ_*` extension columns and preserved `Z*` custom tables across the imported snapshot.
pub fn search_extensions(
    db: &TenantDb,
    query: &SearchExtensionsQuery,
) -> HanaServiceResult<Value> {
    let _run = load_latest_run(db)?;
    let q = query.q.trim().to_string();
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let hits = HanaSandboxStore::search_extensions(db, &q, limit)?;

    let matches: Vec<Value> = hits
        .iter()
        .map(|h| {
            json!({
                "source_kind": h.source_kind,
                "sap_table": h.sap_table,
                "entity_kind": h.entity_kind,
                "entity_id": h.entity_id,
                "sap_key": h.sap_key,
                "column": h.matched_field,
                "matched_field": h.matched_field,
                "value": h.matched_value,
                "matched_value": h.matched_value,
                "zz_extensions": h.zz_extensions,
                "row_preview": h.row_preview,
            })
        })
        .collect();

    let mut custom_counts: BTreeMap<String, usize> = BTreeMap::new();
    for h in hits.iter().filter(|h| h.source_kind == "custom_table") {
        *custom_counts.entry(h.sap_table.clone()).or_insert(0) += 1;
    }
    let custom_table_matches: Vec<Value> = hits
        .iter()
        .filter(|h| h.source_kind == "custom_table")
        .map(|h| {
            json!({
                "table_name": h.sap_table,
                "sap_table": h.sap_table,
                "sap_key": h.sap_key,
                "matched_field": h.matched_field,
                "matched_value": h.matched_value,
                "row_count": custom_counts.get(&h.sap_table).copied().unwrap_or(1),
                "summary": format!("{} = {}", h.matched_field, h.matched_value),
                "row_preview": h.row_preview,
            })
        })
        .collect();

    Ok(json!({
        "query": q,
        "total_matches": hits.len(),
        "matches": matches,
        "custom_table_matches": custom_table_matches,
        "hits": hits,
    }))
}

fn parse_parity_metric_metadata(metric: &str) -> (String, &'static str) {
    if let Some(rest) = metric.strip_prefix("ACDOCA ") {
        let token = rest.split_whitespace().next().unwrap_or("");
        let co = token
            .split_once(':')
            .map(|(_, c)| c.trim())
            .filter(|c| !c.is_empty())
            .unwrap_or("GROUP");
        return (co.to_string(), "ACDOCA");
    }
    if metric.starts_with("EKPO") {
        return ("GROUP".to_string(), "EKPO");
    }
    if metric.starts_with("VBAP") {
        return ("GROUP".to_string(), "VBAP");
    }
    if let Some(rest) = metric.strip_prefix("Stock On-Hand Qty Company ") {
        let co = rest
            .split_whitespace()
            .next()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or("GROUP");
        return (co.to_string(), "MMBE");
    }
    ("GROUP".to_string(), "TCURX")
}

fn format_tcurx_scaling_note(
    currency: Option<&str>,
    basis: Option<&HanaBasisOrgProjection>,
) -> Option<String> {
    let ccy_str = currency?.trim();
    if ccy_str.is_empty() {
        return None;
    }
    let currdec = basis
        .and_then(|b| b.tcurx.get(&ccy_str.to_ascii_uppercase()).copied())
        .or_else(|| Currency::new(ccy_str).ok().map(|c| c.minor_units() as u8))?;
    match currdec {
        2 => None,
        0 => Some("TCURX CURRDEC=0 (×100)".to_string()),
        1 => Some("TCURX CURRDEC=1 (×10)".to_string()),
        3 => Some("TCURX CURRDEC=3 (÷10)".to_string()),
        d => Some(format!("TCURX CURRDEC={d}")),
    }
}

/// Compares the live sandbox against its baseline checksums or a live read-only HANA source.
pub async fn compare_source(
    db: &TenantDb,
    roots: &HanaHostRoots,
    override_req: Option<HanaCompareSourceRequest>,
) -> HanaServiceResult<Value> {
    let meta = load_latest_run_meta(db)?;
    let run = &meta.report;
    let basis: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    let (report, live_source_queried, live_source_note): (
        SourceCompareReport,
        bool,
        Option<String>,
    ) = if let Some(req) = override_req
        && let Some(kind_raw) = req
            .source_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        let mandt = req
            .mandt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&run.mandt);
        let schema_opt = req
            .schema
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| meta.source_schema.clone());
        match kind_raw.to_ascii_lowercase().as_str() {
            "bkq_fixture" | "bkq_demo" | "bkq-demo" => {
                let source = build_bkq_sqlite_source()?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &source)?;
                (rep, true, None)
            }
            "sqlite" | "sqlite_mirror" => {
                let raw_path = req
                    .source_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        HanaServiceError::Validation(
                            "source_path is required for source_kind='sqlite'".to_string(),
                        )
                    })?;
                let confined = confine_hana_host_path(roots, raw_path)?;
                let source = SqliteHanaMirrorSource::open_read_only(&confined)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &source)?;
                (rep, true, None)
            }
            "csv_dir" | "csv-dir" | "csv_export_dir" => {
                let raw_path = req
                    .source_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        HanaServiceError::Validation(
                            "source_path is required for source_kind='csv_dir'".to_string(),
                        )
                    })?;
                let confined = confine_hana_host_path(roots, raw_path)?;
                let source = HanaCsvExportDirSource::open(&confined)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &source)?;
                (rep, true, None)
            }
            "http_sql" | "http" => {
                let url = req
                    .url
                    .as_deref()
                    .or(req.connection_url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        HanaServiceError::Validation(
                            "url or connection_url is required for source_kind='http_sql'"
                                .to_string(),
                        )
                    })?;
                let mut http_src = HanaHttpSqlSource::new(url)?;
                if let Some(ref sc) = schema_opt {
                    http_src = http_src.with_schema(sc)?;
                }
                if let Some(tok) = req
                    .bearer_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    http_src = http_src.with_bearer_token(tok);
                } else if let (Some(u), Some(p)) =
                    (req.basic_user.as_deref(), req.basic_pass.as_deref())
                {
                    http_src = http_src.with_basic_auth(u, p);
                }
                let snapshot = http_src.snapshot_to_memory_source(Some(mandt)).await?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &snapshot)?;
                (rep, true, None)
            }
            "postgres" | "postgresql" | "pg" | "postgres_mirror" => {
                #[cfg(feature = "postgres")]
                {
                    let conn_str = req
                        .connection_url
                        .as_deref()
                        .or(req.url.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            HanaServiceError::Validation(
                                "connection_url is required for source_kind='postgres'".to_string(),
                            )
                        })?;
                    let pg_schema = schema_opt.unwrap_or_else(|| "public".to_string());
                    let mut pg = PostgresHanaMirrorSource::connect(conn_str, &pg_schema).await?;
                    let snapshot = pg.snapshot_to_memory_source(Some(mandt)).await?;
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &snapshot)?;
                    (rep, true, None)
                }
                #[cfg(not(feature = "postgres"))]
                {
                    return Err(HanaServiceError::Validation(
                        "PostgreSQL mirror support is not enabled in this build".to_string(),
                    ));
                }
            }
            other => {
                return Err(HanaServiceError::Validation(format!(
                    "unsupported compare source_kind '{other}'; expected postgres, http_sql, sqlite, csv_dir, or bkq_fixture"
                )));
            }
        }
    } else if let Some(locator) = meta
        .source_locator
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if locator == "bkq_fixture" {
            let source = build_bkq_sqlite_source()?;
            let rep = HanaSandboxStore::compare_vs_source_live(db, &source)?;
            (rep, true, None)
        } else if let Some(raw_path) = locator.strip_prefix("sqlite://") {
            match confine_hana_host_path(roots, raw_path)
                .ok()
                .filter(|p| p.exists())
                .and_then(|p| SqliteHanaMirrorSource::open_read_only(&p).ok())
            {
                Some(source) => {
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &source)?;
                    (rep, true, None)
                }
                None => {
                    let rep = HanaSandboxStore::compare_vs_source(db)?;
                    (
                        rep,
                        false,
                        Some(
                            "Persisted SQLite source not mounted; compared against live TenantDb vs baseline"
                                .into(),
                        ),
                    )
                }
            }
        } else if let Some(raw_path) = locator.strip_prefix("csv_dir://") {
            match confine_hana_host_path(roots, raw_path)
                .ok()
                .filter(|p| p.is_dir())
                .and_then(|p| HanaCsvExportDirSource::open(&p).ok())
            {
                Some(source) => {
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &source)?;
                    (rep, true, None)
                }
                None => {
                    let rep = HanaSandboxStore::compare_vs_source(db)?;
                    (
                        rep,
                        false,
                        Some(
                            "Persisted CSV export directory not mounted; compared against live TenantDb vs baseline"
                                .into(),
                        ),
                    )
                }
            }
        } else if let Some(url) = locator.strip_prefix("http_sql://") {
            let live_attempt = async {
                let mut http_src = HanaHttpSqlSource::new(url)?;
                if let Some(ref sc) = meta.source_schema {
                    http_src = http_src.with_schema(sc)?;
                }
                let snapshot = http_src
                    .snapshot_to_memory_source(Some(&run.mandt))
                    .await?;
                HanaSandboxStore::compare_vs_source_live(db, &snapshot)
            }
            .await;
            match live_attempt {
                Ok(rep) => (rep, true, None),
                Err(_) => {
                    let rep = HanaSandboxStore::compare_vs_source(db)?;
                    (
                        rep,
                        false,
                        Some(
                            "HTTP SQL live re-query requires credentials via POST /hana/compare-source; compared live TenantDb vs baseline"
                                .into(),
                        ),
                    )
                }
            }
        } else {
            let rep = HanaSandboxStore::compare_vs_source(db)?;
            let note = if locator.starts_with("postgres://") {
                Some(
                    "PostgreSQL credentials are not persisted in SQLite; POST /hana/compare-source with connection_url for live PostgreSQL re-query"
                        .into(),
                )
            } else {
                None
            };
            (rep, false, note)
        }
    } else {
        let rep = HanaSandboxStore::compare_vs_source(db)?;
        (rep, false, None)
    };

    let checksums: Vec<Value> = report
        .parity_checks
        .iter()
        .map(|chk| {
            let (company_code, table_group) = parse_parity_metric_metadata(&chk.metric);
            let scaling_note = format_tcurx_scaling_note(chk.currency.as_deref(), basis.as_ref());
            json!({
                "scope": chk.metric,
                "company": company_code,
                "currency": chk.currency.as_deref().unwrap_or(""),
                "table_group": table_group,
                "source_total": chk.source_value,
                "sandbox_total": chk.sandbox_value,
                "variance": chk.variance,
                "passed": chk.passed,
                "scaling_note": scaling_note,
            })
        })
        .collect();

    let local_deltas_enriched: Vec<Value> = report
        .local_deltas
        .iter()
        .map(|d| {
            json!({
                "id": d.delta_id,
                "delta_id": d.delta_id,
                "run_id": d.run_id,
                "entity": d.entity_kind,
                "entity_kind": d.entity_kind,
                "record_id": d.entity_id,
                "entity_id": d.entity_id,
                "action": d.action,
                "detail": d.summary,
                "summary": d.summary,
                "before_json": d.before_json,
                "after_json": d.after_json,
                "actor_id": d.actor_id,
                "timestamp": d.created_at,
                "created_at": d.created_at,
            })
        })
        .collect();

    Ok(json!({
        "run_id": report.run_id,
        "sandbox_id": report.sandbox_id,
        "source_label": report.source_label,
        "mandt": report.mandt,
        "as_of_date": run.as_of_date,
        "manifest_sha256": run.checksums.manifest_sha256,
        "live_source_queried": live_source_queried,
        "live_source_note": live_source_note,
        "ingestion_variance_zero": report.ingestion_variance_zero,
        "variance": if report.ingestion_variance_zero { "0.00" } else { "NONZERO" },
        "parity_checks": report.parity_checks,
        "checksums": checksums,
        "local_delta_count": report.local_delta_count,
        "local_deltas": local_deltas_enriched,
    }))
}

/// Resets sandbox deltas, event store mutations, master rows, and domain projections back to the
/// imported HANA snapshot baseline.
pub fn reset_snapshot(db: &TenantDb) -> HanaServiceResult<ResetSnapshotReport> {
    let _run = load_latest_run(db)?;
    let report = HanaSandboxStore::reset_to_snapshot_detailed(db)?;
    Ok(report)
}
