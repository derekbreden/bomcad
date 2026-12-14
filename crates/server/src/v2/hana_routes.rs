//! Customer #6 Production SAP HANA SQL Full-Copy Sandbox routes under
//! `/api/v2/tenants/{tenant}/hana/*` (all 20 endpoints).
//!
//! Security & integrity invariants:
//! - Every route fails closed via [`authenticate_for_tenant`] (ignoring `X-Bomcad-*`).
//! - Every mutating `POST` route strictly enforces human-only `!principal.is_agent` (`403 FORBIDDEN`)
//!   plus RBAC (`Permission::ManageMasterData` or `Permission::WriteDraft`).
//! - Every caller-supplied host path (`sqlite` / `csv_dir`) passes through
//!   [`confine_hana_host_path`] (tenant vault + workspace root + optional read-only
//!   `BOMCAD_HANA_EXTERNAL_PATHS` allowlist), rejecting `..` traversal (`400`) and outside-root,
//!   cross-tenant, or internal SQLite paths (`403`).
//! - All writes emit per-tenant SSE events via [`V2State::publish_tenant_event`].
//! - Read-only source isolation: local what-if actions (e.g. `simulate-release`) record
//!   [`SandboxDelta`]s in `HanaSandboxStore` without ever mutating the HANA source.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use bomcad_ecm::{
    GeometryDelta, ManufacturingProcessKind,
    sap_plm::{
        AenrChangeMaster, AeoiObjectLink, ClassificationAttribute, ClassificationProfile,
        DmsDocumentLink, PlantOrderAction, PlantRevisionSnapshot, SapOpenWorkOrder,
        SapOrderReservation, T141StatusRule, analyze_aenr_cutover_blast_radius,
        build_supplier_document_packet, detect_cross_plant_revlv_drift,
        filter_supplier_releasable_docs, validate_plant_material_status_for_action,
    },
};
use bomcad_erp_core::{
    AccountCode, AccountType, BusinessCalendar, CompanyCode, Currency, FxTable, Money, PartId,
    Permission, PlantId, VendorId,
};
use bomcad_finance::{
    AccountDef, ChartOfAccounts, FinanceEngine, FiscalYearVariant, SapSka1Account,
    UnrealizedIcInventoryPosition,
    sap_hana::{
        ControllingPnlFilter, ReconAccountFilter, SapAnlaAsset, SapAnlcValue, SapCkmlcrRecord,
        SapCkmlhdRecord, SapRbkpHeader, SapRsegLine, analyze_miro_blocks, build_controlling_pnl,
        build_dual_book_assets, build_material_ledger_pup, build_open_items_fbl1n,
        build_open_items_fbl1n_with_recon, build_open_items_fbl5n,
        build_open_items_fbl5n_with_recon, build_wrx_gr_ir_aging,
        compare_ledgers_0l_vs_2l_in_currency,
        consolidate_group_for_ledger_with_ic_inventory_in_currency,
    },
};
use bomcad_ledger::StockLedger;
use bomcad_master::MasterStore;
use bomcad_mrp::{
    DemandSource, DependentReservation, IndependentDemand, LotSizingPolicy, MakeOrBuyV2, MrpPartV2,
    MrpType, MrpV2Input, PlannedOrder, PlannedOrderKind, PlanningSegment, ScheduledReceipt,
    SupplySource,
    sap_extensions::{
        BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
        SapMrpExplosionInput, SourceListEntry, allocate_by_quota_and_source_list_on,
        explode_date_effective_bom_for_parent, filter_valid_batches, run_sap_mrp_explosion,
    },
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::sap_extensions::{
    EkbeHistoryRowV2, QmInspectionHold, SourceListRule, SubcontractMovement, UsageDecisionCode,
    check_source_list_vendor, reconcile_ekbe_history_v2, reconcile_qm_holds_against_insme,
    reconcile_subcon_541_543, select_eord_source,
};
use bomcad_sales::sap_sd::{
    CreditHoldAssessment, CreditMemoDispute, CreditStatus, DocumentFlowEdge, DocumentFlowGraph,
    DocumentFlowNode, PartnerParty, PartnerRole, PartnerSplit, PricingConditionLine,
    PricingWaterfall, ReturnOrderDisposition, ReturnOrderLine, ScheduleLine,
    VariantCharacteristicValue, VariantConfigInstance, VariantSurchargeLine,
    summarize_schedule_lines,
};
use bomcad_sap_bridge::{
    SapBridgeError,
    hana::{
        ColumnLineageRecord, CustomTablePage, DEFAULT_CUSTOM_TABLE_INLINE_CAP,
        DEFAULT_HANA_CHUNK_SIZE, HanaBasisOrgProjection, HanaChangeAuditProjection,
        HanaCsvExportDirSource, HanaEngineeringPlmProjection, HanaFinanceProjection,
        HanaHttpSqlSource, HanaImportConfig, HanaImportOptions, HanaImportReport,
        HanaInventoryMmbeProjection, HanaMrpBomProjection, HanaOpsWmPmQmProjection,
        HanaProcureMmProjection, HanaRunMetadata, HanaSalesOrderView, HanaSalesSdProjection,
        HanaSandboxStore, HanaTreasuryProjection, PiiMasker, PostgresHanaMirrorSource,
        SourceCompareReport, SqliteHanaMirrorSource, TableMappingStatus, build_bkq_sqlite_source,
        domain_keys, ingest_hana_sandbox_with_config, is_pii_field_name, is_preferred_sap_language,
        normalize_sap_table_name, parse_sap_opt_date, strip_alpha_zeros, validate_sql_identifier,
    },
};
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, confine_host_path, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

/// Optional comma-separated read-only host directory allowlist for mounted SAP HANA SQLite mirrors
/// and `EXPORT ... AS CSV` SAN/NFS directories.
const ENV_HANA_EXTERNAL_PATHS: &str = "BOMCAD_HANA_EXTERNAL_PATHS";

/// Registers all 20 authenticated `/api/v2/tenants/{tenant}/hana/*` endpoints.
pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route("/tenants/{tenant}/hana/import", post(post_hana_import))
        .route("/tenants/{tenant}/hana/coverage", get(get_hana_coverage))
        .route(
            "/tenants/{tenant}/hana/custom-tables/{table}",
            get(get_hana_custom_table_page),
        )
        .route(
            "/tenants/{tenant}/hana/lineage/{entity}/{id}",
            get(get_hana_lineage),
        )
        .route(
            "/tenants/{tenant}/hana/search-extensions",
            get(get_hana_search_extensions),
        )
        .route(
            "/tenants/{tenant}/hana/sales/orders",
            get(get_hana_sales_orders),
        )
        .route(
            "/tenants/{tenant}/hana/sales/orders/{id}/simulate-release",
            post(post_hana_sales_simulate_release),
        )
        .route(
            "/tenants/{tenant}/hana/mrp/special-stock",
            get(get_hana_mrp_special_stock),
        )
        .route("/tenants/{tenant}/hana/mrp/plan", get(get_hana_mrp_plan))
        .route(
            "/tenants/{tenant}/hana/procure/orders",
            get(get_hana_procure_orders),
        )
        .route(
            "/tenants/{tenant}/hana/finance/ledgers",
            get(get_hana_finance_ledgers),
        )
        .route(
            "/tenants/{tenant}/hana/finance/gr-ir",
            get(get_hana_finance_gr_ir),
        )
        .route(
            "/tenants/{tenant}/hana/finance/controlling",
            get(get_hana_finance_controlling),
        )
        .route(
            "/tenants/{tenant}/hana/finance/treasury",
            get(get_hana_finance_treasury),
        )
        .route(
            "/tenants/{tenant}/hana/finance/change-audit",
            get(get_hana_finance_change_audit),
        )
        .route(
            "/tenants/{tenant}/hana/ops/wm-pm-qm",
            get(get_hana_ops_wm_pm_qm),
        )
        .route(
            "/tenants/{tenant}/hana/engineering/plm",
            get(get_hana_engineering_plm),
        )
        .route(
            "/tenants/{tenant}/hana/engineering/validate-order",
            post(post_hana_engineering_validate_order),
        )
        .route(
            "/tenants/{tenant}/hana/compare-source",
            get(get_hana_compare_source).post(post_hana_compare_source),
        )
        .route(
            "/tenants/{tenant}/hana/reset-snapshot",
            post(post_hana_reset_snapshot),
        )
}

// ============================================================================
// Request & Query Deserializers
// ============================================================================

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

#[derive(Debug, Deserialize)]
struct HanaImportBody {
    #[serde(default = "default_source_kind")]
    source_kind: String,
    #[serde(default = "default_mandt")]
    mandt: String,
    #[serde(default = "default_true")]
    mask_pii: bool,
    #[serde(default)]
    pii_secret_key: Option<String>,
    #[serde(default)]
    as_of_date: Option<String>,
    #[serde(default = "default_true")]
    commit: bool,
    #[serde(default)]
    source_path: Option<String>,
    #[serde(default, alias = "http_url")]
    url: Option<String>,
    #[serde(default, alias = "postgres_url", alias = "dsn")]
    connection_url: Option<String>,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    bearer_token: Option<String>,
    #[serde(default, alias = "basic_auth_user")]
    basic_user: Option<String>,
    #[serde(default, alias = "basic_auth_pass")]
    basic_pass: Option<String>,
    #[serde(default)]
    fiscal_year_from: Option<i32>,
    #[serde(default)]
    posting_date_from: Option<String>,
    #[serde(default)]
    table_allowlist: Vec<String>,
    #[serde(default)]
    table_denylist: Vec<String>,
    #[serde(default)]
    exclude_tables: Vec<String>,
    #[serde(default)]
    allow_gdpr_sensitive_tables: bool,
    #[serde(default)]
    chunk_size: Option<usize>,
    #[serde(default)]
    tables: BTreeMap<String, String>,
    #[serde(default)]
    sandbox_id: Option<String>,
    #[serde(default = "default_kurst")]
    target_kurst: String,
}

#[derive(Debug, Default, Deserialize)]
struct CustomTablePageQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct HanaCompareSourceBody {
    #[serde(default)]
    source_kind: Option<String>,
    #[serde(default)]
    source_path: Option<String>,
    #[serde(default, alias = "http_url")]
    url: Option<String>,
    #[serde(default, alias = "postgres_url", alias = "dsn")]
    connection_url: Option<String>,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    mandt: Option<String>,
    #[serde(default)]
    bearer_token: Option<String>,
    #[serde(default, alias = "basic_auth_user")]
    basic_user: Option<String>,
    #[serde(default, alias = "basic_auth_pass")]
    basic_pass: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct TreasuryQuery {
    #[serde(default)]
    company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ChangeAuditQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct OpsWmPmQmQuery {
    #[serde(default)]
    plant: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchExtensionsQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct SimulateReleaseBody {
    #[serde(default = "default_true")]
    release: bool,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SpecialStockQuery {
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MrpPlanQuery {
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FinanceLedgersQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    ledger: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    from: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FinanceGrIrQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FinanceControllingQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    ledger: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default)]
    cost_center: Option<String>,
    #[serde(default)]
    profit_center: Option<String>,
    #[serde(default)]
    wbs: Option<String>,
    #[serde(default)]
    product_line: Option<String>,
    #[serde(default)]
    segment: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ValidatePlantOrderBody {
    material: String,
    plant: String,
    #[serde(default)]
    order_type: Option<String>,
    #[serde(default)]
    qty: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
}

// ============================================================================
// Shared Helpers
// ============================================================================

fn map_sap_err(err: SapBridgeError) -> ApiV2Err {
    match err {
        SapBridgeError::Erp(e) => map_erp_err_v2(e),
        SapBridgeError::Validation(msg) => ApiV2Err::validation(msg),
        SapBridgeError::Io(_)
        | SapBridgeError::Csv(_)
        | SapBridgeError::Json(_)
        | SapBridgeError::Utf8(_) => ApiV2Err::validation(err.to_string()),
    }
}

fn require_human_actor(is_agent: bool) -> Result<(), ApiV2Err> {
    if is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/*/hana/* write endpoints; submit a proposal instead",
        ));
    }
    Ok(())
}

fn parse_optional_date(raw: Option<&str>, fallback: NaiveDate) -> Result<NaiveDate, ApiV2Err> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => parse_sap_opt_date(s)
            .map_err(map_sap_err)?
            .ok_or_else(|| ApiV2Err::validation(format!("invalid date '{s}'"))),
        None => Ok(fallback),
    }
}

fn default_as_of_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, 15).expect("valid default date")
}

fn load_latest_run_meta_or_404(db: &TenantDb) -> Result<HanaRunMetadata, ApiV2Err> {
    HanaSandboxStore::latest_run_meta(db)
        .map_err(map_sap_err)?
        .ok_or_else(|| {
            ApiV2Err::not_found(
                "no SAP HANA sandbox snapshot imported for this tenant yet; run POST /hana/import first",
            )
        })
}

fn load_latest_run_or_404(db: &TenantDb) -> Result<HanaImportReport, ApiV2Err> {
    Ok(load_latest_run_meta_or_404(db)?.report)
}

fn load_projection_or_404<T: serde::de::DeserializeOwned>(
    db: &TenantDb,
    domain_key: &str,
) -> Result<T, ApiV2Err> {
    HanaSandboxStore::load_domain_projection::<T>(db, domain_key)
        .map_err(map_sap_err)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "HANA sandbox domain projection '{domain_key}' not found; run POST /hana/import first"
            ))
        })
}

/// Confines a caller-supplied HANA mirror/export path inside:
/// 1. The tenant's isolated vault directory,
/// 2. The optional configured workspace root, OR
/// 3. Any explicit comma-separated read-only mount root in `BOMCAD_HANA_EXTERNAL_PATHS`.
///
/// Preserves all security invariants: rejects `..` traversal (`400`), symlink escapes (`403`),
/// cross-tenant vault access (`403`), and internal Bomcad SQLite DB files (`403`).
fn confine_hana_host_path(
    state: &V2State,
    tenant_slug: &str,
    raw: &str,
) -> Result<PathBuf, ApiV2Err> {
    let mut roots = state.allowed_host_roots(tenant_slug)?;
    if let Ok(env_paths) = std::env::var(ENV_HANA_EXTERNAL_PATHS) {
        for part in env_paths.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                continue;
            }
            let p = Path::new(trimmed);
            if p.components().any(|c| matches!(c, Component::ParentDir)) {
                continue;
            }
            if let Ok(canon) = std::fs::canonicalize(p)
                && canon.is_dir()
            {
                roots.push(canon);
            }
        }
    }

    let resolved = confine_host_path(&roots, raw)?;

    // Never allow cross-tenant vault access even if an external root overlaps the parent dir.
    let canon_tenant_dir = state
        .tenants
        .tenant_dir(tenant_slug)
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    if let Ok(canon_tenants_dir) = std::fs::canonicalize(state.tenants.tenants_dir())
        && resolved.starts_with(&canon_tenants_dir)
    {
        let within_own_tenant = canon_tenant_dir
            .as_ref()
            .is_some_and(|td| resolved.starts_with(td));
        if !within_own_tenant {
            return Err(ApiV2Err::forbidden(
                "host path cannot access another tenant's isolated vault",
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
            return Err(ApiV2Err::forbidden(
                "direct host-path access to internal SQLite databases is forbidden",
            ));
        }
    }

    Ok(resolved)
}

/// Strips any embedded `user:pass@` userinfo from an HTTP/HTTPS URL before persisting it in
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
) -> Result<(tempfile::TempDir, HanaCsvExportDirSource), ApiV2Err> {
    let dir = tempfile::tempdir().map_err(|_| ApiV2Err::internal("failed to create temp CSV dir"))?;
    for (raw_name, csv_text) in tables {
        let trimmed = raw_name
            .trim()
            .trim_end_matches(".csv")
            .trim_end_matches(".CSV");
        let safe = validate_sql_identifier(trimmed).map_err(map_sap_err)?;
        if safe.contains('/') || safe.contains('\\') || safe.contains("..") {
            return Err(ApiV2Err::validation(format!(
                "invalid SAP table name in csv_tables: '{raw_name}'"
            )));
        }
        let file_path = dir.path().join(format!("{}.csv", safe.to_ascii_uppercase()));
        std::fs::write(&file_path, csv_text)
            .map_err(|_| ApiV2Err::internal("failed to stage inline CSV table"))?;
    }
    let source = HanaCsvExportDirSource::open(dir.path()).map_err(map_sap_err)?;
    Ok((dir, source))
}

fn build_fx_table_from_basis(basis: &HanaBasisOrgProjection) -> FxTable {
    let mut fx = FxTable::new();
    for rate in &basis.fx_rates {
        let src = format!("SAP TCURR {}", rate.kurst);
        let _ = fx.add_rate(rate.fcurr, rate.tcurr, rate.rate_from_to, rate.valid_from, &src);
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

/// Resolves the authoritative [`FiscalYearVariant`] for `company` from SAP `T001.PERIV` +
/// `T009`/`T009B` definitions (e.g. `K4` -> `SapK4`, `V3` Apr–Mar -> `CustomT009 { -3, 4 }`).
fn resolve_fyv_for_company(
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
            .unwrap_or_else(|| i32::from(basis.topology.fiscal_year_start_month(company.as_str())));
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

/// Computes the fiscal-year start date covering `as_of` for `company` under its `T009`/`T009B` FYV
/// (e.g. `2026-01-01` for `K4`, `2026-04-01` for `V3` when `as_of = 2026-06-15`).
fn fiscal_year_start_date(
    basis: &HanaBasisOrgProjection,
    company: &CompanyCode,
    as_of: NaiveDate,
) -> NaiveDate {
    let start_month = u32::from(basis.topology.fiscal_year_start_month(company.as_str()).clamp(1, 12));
    let fy_start_year = if as_of.month() >= start_month {
        as_of.year()
    } else {
        as_of.year() - 1
    };
    NaiveDate::from_ymd_opt(fy_start_year, start_month, 1).unwrap_or(as_of)
}

fn build_hana_finance_engine(
    db: &TenantDb,
    basis: &HanaBasisOrgProjection,
    active_company: &CompanyCode,
) -> Result<FinanceEngine, ApiV2Err> {
    let mut coa = ChartOfAccounts::standard();
    let target_ktopl = basis
        .topology
        .companies
        .get(active_company)
        .map(|c| c.chart_of_accounts.trim().to_ascii_uppercase())
        .unwrap_or_default();

    // 1. Register MasterStore COA accounts for every HANA company (active company registered last
    //    so its chart of accounts wins on code overlap while all entities remain mapped for group consolidation).
    for co_code in basis
        .topology
        .companies
        .keys()
        .filter(|c| *c != active_company)
        .chain(std::iter::once(active_company))
    {
        let master_accounts = db
            .with_reader(|conn| MasterStore::list_accounts(conn, co_code.as_str(), true))
            .unwrap_or_default();
        for acct in &master_accounts {
            let def = AccountDef::new(acct.code.clone(), acct.name.clone(), acct.account_type);
            coa.register(def);
        }
    }

    // 2. Register exact SAP SKA1 + SKAT lineage records scoped by (KTOPL, SAKNR) + SPRAS preference
    //    so 10-digit ALPHA codes (e.g. 0000113100) and multi-CoA charts (SKR04/NS4102/YCOA) inherit
    //    authoritative SAP KTOKS/XBILK classification (e.g. Asset, NEVER Expense).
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

    // Index SKB1.MITKZ for active company so AR/AP reconciliation accounts get FSV tags.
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

fn resolve_hana_company(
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
    // Prefer a company operating in the group reporting currency when fallback isn't in T001.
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

fn derive_source_system_sid(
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

fn build_recon_filter_for_company(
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

fn statutory_corporate_tax_rate_for_country(country_iso2: &str) -> Decimal {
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

// ============================================================================
// 1. POST /tenants/{tenant}/hana/import
// ============================================================================

async fn post_hana_import(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::ManageFinanceMaster,
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
    )?;

    let req: HanaImportBody = if body.is_empty() {
        HanaImportBody {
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
    } else {
        parse_json_body(&body)?
    };

    let mandt = req.mandt.trim().to_string();
    if mandt.is_empty() {
        return Err(ApiV2Err::validation("mandt must not be empty"));
    }
    let as_of_date = parse_optional_date(req.as_of_date.as_deref(), default_as_of_date())?;
    let posting_date_from = match req
        .posting_date_from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            parse_sap_opt_date(raw)
                .map_err(map_sap_err)?
                .ok_or_else(|| ApiV2Err::validation(format!("invalid posting_date_from '{raw}'")))?,
        ),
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
            .unwrap_or(&tenant)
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

    let mut config = HanaImportConfig::from(opts.clone())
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
            let source = build_bkq_sqlite_source().map_err(map_sap_err)?;
            ingest_hana_sandbox_with_config(&source, &db, &config).map_err(map_sap_err)?
        }
        "sqlite" | "sqlite_mirror" => {
            let raw_path = req
                .source_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation("source_path is required for source_kind='sqlite'")
                })?;
            let confined = confine_hana_host_path(&state, &tenant, raw_path)?;
            config = config.with_source_locator(format!("sqlite://{}", confined.display()));
            let source = SqliteHanaMirrorSource::open_read_only(&confined).map_err(map_sap_err)?;
            ingest_hana_sandbox_with_config(&source, &db, &config).map_err(map_sap_err)?
        }
        "csv_dir" | "csv-dir" | "csv_export_dir" => {
            let raw_path = req
                .source_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation("source_path is required for source_kind='csv_dir'")
                })?;
            let confined = confine_hana_host_path(&state, &tenant, raw_path)?;
            config = config.with_source_locator(format!("csv_dir://{}", confined.display()));
            let source = HanaCsvExportDirSource::open(&confined).map_err(map_sap_err)?;
            ingest_hana_sandbox_with_config(&source, &db, &config).map_err(map_sap_err)?
        }
        "csv_tables" => {
            if req.tables.is_empty() {
                return Err(ApiV2Err::validation(
                    "tables map is required and must not be empty for source_kind='csv_tables'",
                ));
            }
            let (_staged_dir, source) = build_inline_csv_dir_source(&req.tables)?;
            ingest_hana_sandbox_with_config(&source, &db, &config).map_err(map_sap_err)?
        }
        "http_sql" | "http" => {
            let url = req
                .url
                .as_deref()
                .or(req.connection_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation(
                        "url or connection_url is required for source_kind='http_sql'",
                    )
                })?;
            let mut http_src = HanaHttpSqlSource::new(url)
                .map_err(map_sap_err)?
                .with_page_size(chunk_size);
            if let Some(ref schema) = schema_opt {
                http_src = http_src.with_schema(schema).map_err(map_sap_err)?;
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
                .await
                .map_err(map_sap_err)?;
            ingest_hana_sandbox_with_config(&snapshot, &db, &config).map_err(map_sap_err)?
        }
        "postgres" | "postgresql" | "pg" | "postgres_mirror" => {
            let conn_str = req
                .connection_url
                .as_deref()
                .or(req.url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation(
                        "connection_url is required for source_kind='postgres'",
                    )
                })?;
            let pg_schema = schema_opt
                .clone()
                .unwrap_or_else(|| "public".to_string());
            config = config
                .with_schema(pg_schema.clone())
                // Never persist raw PostgreSQL credentials in SQLite; store sanitized schema locator.
                .with_source_locator(format!("postgres://schema/{pg_schema}"));
            let mut pg = PostgresHanaMirrorSource::connect(conn_str, &pg_schema)
                .await
                .map_err(map_sap_err)?;
            let snapshot = pg
                .snapshot_to_memory_source_with_options(
                    Some(&mandt),
                    req.fiscal_year_from,
                    allow_set.as_ref(),
                    deny_set.as_ref(),
                    req.allow_gdpr_sensitive_tables,
                )
                .await
                .map_err(map_sap_err)?;
            ingest_hana_sandbox_with_config(&snapshot, &db, &config).map_err(map_sap_err)?
        }
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported HANA source_kind '{other}'; expected postgres, http_sql, sqlite, csv_dir, csv_tables, or bkq_fixture"
            )));
        }
    };

    if opts.commit {
        state.publish_tenant_event(
            &tenant,
            json!({
                "event_type": "hana.sandbox.imported",
                "tenant": tenant,
                "run_id": report.run_id,
                "sandbox_id": report.sandbox_id,
                "mandt": report.mandt,
                "pii_masked": report.pii_masked,
                "tables_imported": report.scorecard.tables_imported,
                "columns_discovered": report.scorecard.columns_discovered,
                "timestamp": Utc::now().to_rfc3339(),
            }),
        );
    }

    ok_v2(report)
}

// ============================================================================
// 2. GET /tenants/{tenant}/hana/coverage & GET /hana/custom-tables/{table}
// ============================================================================

async fn get_hana_coverage(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let meta = load_latest_run_meta_or_404(&db)?;
    let run = &meta.report;
    let basis: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    // T3: Bounded inline preview (<= 100 rows) keeps small tables like ZBK_ECO_REDLINE (14 rows)
    // 100% inline for Gate 6 while capping large custom tables cleanly with total_rows & rows_truncated.
    let mut custom_tables = Vec::new();
    for entry in &run.scorecard.table_entries {
        if matches!(
            entry.mapping_status,
            TableMappingStatus::PreservedCustomZ | TableMappingStatus::PreservedRaw
        ) {
            let page = HanaSandboxStore::list_custom_table_preview(
                &db,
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
        .map(|b| b.topology.companies.keys().map(|c| c.as_str().to_string()).collect())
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
            "decoy_rows_filtered".into(),
            json!(run.scorecard.tie_out_checks.decoy_rows_filtered),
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

    ok_v2(payload)
}

async fn get_hana_custom_table_page(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, table)): AxumPath<(String, String)>,
    Query(query): Query<CustomTablePageQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let _run = load_latest_run_or_404(&db)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    let offset = query.offset.unwrap_or(0);
    let page = HanaSandboxStore::query_custom_table_page(&db, &table, limit, offset)
        .map_err(map_sap_err)?;

    ok_v2(json!({
        "sap_table": page.sap_table,
        "total_rows": page.total_rows,
        "limit": page.limit,
        "offset": page.offset,
        "rows_truncated": page.rows_truncated,
        "rows": page.rows,
    }))
}

// ============================================================================
// 3. GET /tenants/{tenant}/hana/lineage/{entity}/{id}
// ============================================================================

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

async fn get_hana_lineage(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, entity, id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let _run = load_latest_run_or_404(&db)?;

    let mut records: Vec<ColumnLineageRecord> = if entity.eq_ignore_ascii_case("table") {
        HanaSandboxStore::list_lineage_for_table(&db, &id).map_err(map_sap_err)?
    } else {
        let mapped = canonical_lineage_entity_kind(&entity);
        let mut recs = HanaSandboxStore::get_lineage(&db, mapped, &id).map_err(map_sap_err)?;
        if recs.is_empty() && mapped != entity.trim() {
            recs = HanaSandboxStore::get_lineage(&db, entity.trim(), &id).map_err(map_sap_err)?;
        }
        if recs.is_empty() {
            let stripped = strip_alpha_zeros(&id);
            if stripped != id {
                recs = HanaSandboxStore::get_lineage(&db, mapped, &stripped).map_err(map_sap_err)?;
            }
        }
        if recs.is_empty() {
            recs = HanaSandboxStore::get_lineage(&db, "*", &id).map_err(map_sap_err)?;
        }
        recs
    };

    if records.is_empty() {
        return Err(ApiV2Err::not_found(format!(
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

    ok_v2(json!({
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

// ============================================================================
// 4. GET /tenants/{tenant}/hana/search-extensions?q=...
// ============================================================================

async fn get_hana_search_extensions(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<SearchExtensionsQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let _run = load_latest_run_or_404(&db)?;
    let q = query.q.trim().to_string();
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let hits = HanaSandboxStore::search_extensions(&db, &q, limit).map_err(map_sap_err)?;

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

    ok_v2(json!({
        "query": q,
        "total_matches": hits.len(),
        "matches": matches,
        "custom_table_matches": custom_table_matches,
        "hits": hits,
    }))
}

// ============================================================================
// 5 & 6. Sales SD Hydrated Orders + Simulate Credit Release
// ============================================================================

fn build_credit_assessment(order: &HanaSalesOrderView) -> CreditHoldAssessment {
    let cmgst = CreditStatus::from_sap_cmgst(&order.credit_status_cmgst);
    let mut line_blocks = BTreeMap::new();
    for line in &order.lines {
        if let Some(ref blk) = line.delivery_block_lifsk
            && !blk.trim().is_empty()
        {
            line_blocks.insert(line.posnr.clone(), blk.clone());
        }
    }
    CreditHoldAssessment::evaluate(
        &order.vbeln,
        &order.sold_to_kunnr,
        &order.company_code,
        order.currency,
        order.credit_limit,
        order.credit_exposure,
        Decimal::ZERO,
        cmgst,
        order.delivery_block_lifsk.clone(),
        line_blocks,
        order.billing_block_faksk.clone(),
    )
}

fn hydrate_sales_order(
    order: &HanaSalesOrderView,
    proj: &HanaSalesSdProjection,
    as_of: NaiveDate,
) -> Result<Value, ApiV2Err> {
    let all_orders = &proj.orders;
    let order_vbeln_norm = strip_alpha_zeros(&order.vbeln);
    let flow_doc_ids: BTreeSet<String> = order
        .document_flow
        .iter()
        .flat_map(|e| [strip_alpha_zeros(&e.preceding_doc), strip_alpha_zeros(&e.subsequent_doc)])
        .filter(|s| !s.is_empty())
        .collect();

    // 1. VBPA PartnerSplit (preserving AG/WE/RE/RG 4-party split!)
    let mut partner_parties: Vec<PartnerParty> = order
        .partners
        .iter()
        .map(|p| PartnerParty {
            role: PartnerRole::from_sap_code(&p.parvw),
            partner_id: p.partner_id.clone(),
            name: p.name.clone(),
            city: p.city.clone(),
            country: p.country_iso2.clone(),
            tax_jurisdiction: None,
            incoterms: order.incoterms.clone(),
            ar_reconciliation_account: None,
        })
        .collect();
    if !partner_parties
        .iter()
        .any(|p| p.role == PartnerRole::SoldTo)
    {
        partner_parties.insert(
            0,
            PartnerParty {
                role: PartnerRole::SoldTo,
                partner_id: order.sold_to_kunnr.clone(),
                name: order.sold_to_name.clone(),
                city: String::new(),
                country: String::new(),
                tax_jurisdiction: None,
                incoterms: order.incoterms.clone(),
                ar_reconciliation_account: None,
            },
        );
    }
    let partner_split = PartnerSplit::from_partners(partner_parties).map_err(map_erp_err_v2)?;
    let partner_provenance = partner_split.provenance_summary();

    // 2. VBFA DocumentFlowGraph (topological 6-hop chain)
    let mut flow_nodes_map: BTreeMap<String, DocumentFlowNode> = BTreeMap::new();
    let mut flow_edges: Vec<DocumentFlowEdge> = Vec::with_capacity(order.document_flow.len());
    let mut has_incoming: BTreeSet<String> = BTreeSet::new();

    for edge in &order.document_flow {
        flow_nodes_map
            .entry(edge.preceding_doc.clone())
            .or_insert_with(|| {
                DocumentFlowNode::new(
                    &edge.preceding_doc,
                    &edge.preceding_type,
                    &edge.preceding_label,
                )
            });
        let sub_node = flow_nodes_map
            .entry(edge.subsequent_doc.clone())
            .or_insert_with(|| {
                DocumentFlowNode::new(
                    &edge.subsequent_doc,
                    &edge.subsequent_type,
                    &edge.subsequent_label,
                )
            });
        if !edge.qty.is_zero() {
            sub_node.qty = Some(edge.qty);
        }
        if !edge.value.is_zero()
            && let Ok(ccy) = Currency::new(&edge.currency)
        {
            sub_node.amount = Some(Money::new(edge.value, ccy).rounded());
        }
        has_incoming.insert(edge.subsequent_doc.clone());
        flow_edges.push(DocumentFlowEdge {
            preceding_doc: edge.preceding_doc.clone(),
            preceding_item: None,
            subsequent_doc: edge.subsequent_doc.clone(),
            subsequent_item: None,
            subsequent_vbtyp: edge.subsequent_type.clone(),
            ref_qty: Some(edge.qty),
            ref_value: Some(edge.value),
        });
    }
    if !flow_nodes_map.contains_key(&order.vbeln) {
        let root_vbtyp = if order.is_return {
            "H"
        } else if order.is_credit_memo {
            "K"
        } else if order.is_contract {
            "G"
        } else {
            "C"
        };
        flow_nodes_map.insert(
            order.vbeln.clone(),
            DocumentFlowNode::new(&order.vbeln, root_vbtyp, format!("{} {}", order.auart, order.vbeln)),
        );
    }
    let root_doc = flow_nodes_map
        .keys()
        .find(|id| !has_incoming.contains(*id))
        .cloned()
        .unwrap_or_else(|| order.vbeln.clone());
    let doc_flow_graph = DocumentFlowGraph::build(
        root_doc,
        flow_nodes_map.into_values().collect(),
        flow_edges,
    )
    .map_err(map_erp_err_v2)?;

    // 3. UKMBP_CMS_SGM Credit Hold Assessment
    let credit_assessment = build_credit_assessment(order);
    let credit_released = !credit_assessment.credit_blocked
        && matches!(
            credit_assessment.cmgst,
            CreditStatus::Released | CreditStatus::Approved
        );

    // 4. Per-line PricingWaterfall + VBEP ScheduleLineSummary + CUOBJ/AUSP VariantConfigInstance
    let mut hydrated_lines = Vec::with_capacity(order.lines.len());
    let mut line_billing_plan_ids: BTreeSet<String> = BTreeSet::new();
    for line in &order.lines {
        if let Some(ref fplnr) = line.billing_plan_fplnr
            && !fplnr.trim().is_empty()
        {
            line_billing_plan_ids.insert(strip_alpha_zeros(fplnr));
        }

        let cond_lines: Vec<PricingConditionLine> = line
            .pricing_conditions
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let step = c.stunr.trim().parse::<u32>().unwrap_or((idx as u32 + 1) * 10);
                let mut pl = PricingConditionLine::new(
                    step,
                    (idx as u32) + 1,
                    &c.kschl,
                    &c.description,
                    c.rate,
                    &c.currency_or_unit,
                    c.amount,
                    order.currency,
                )
                .with_statistical(c.is_statistical);
                if c.is_inactive {
                    pl = pl.with_inactive_reason("X");
                }
                pl
            })
            .collect();

        let pricing_waterfall = PricingWaterfall::evaluate(
            &order.knumv,
            &line.posnr,
            order.currency,
            cond_lines,
        )
        .map_err(map_erp_err_v2)?;

        let mut remaining_shipped = line.shipped_qty;
        let sched_lines: Vec<ScheduleLine> = line
            .schedule_lines
            .iter()
            .map(|sl| {
                let take = remaining_shipped.min(sl.ordered_qty);
                remaining_shipped = (remaining_shipped - take).max(Decimal::ZERO);
                ScheduleLine {
                    sales_order_id: order.vbeln.clone(),
                    item_no: line.posnr.clone(),
                    etenr: sl.etenr.clone(),
                    edatu: sl.delivery_date.unwrap_or(as_of),
                    wmeng: sl.ordered_qty,
                    bmeng: sl.confirmed_qty,
                    shipped_qty: take,
                    delivery_block: line.delivery_block_lifsk.clone(),
                }
            })
            .collect();
        let schedule_summary = summarize_schedule_lines(&sched_lines);

        let variant_config: Option<VariantConfigInstance> =
            if line.cuobj.is_some() || !line.variant_characteristics.is_empty() {
                let chars: Vec<VariantCharacteristicValue> = line
                    .variant_characteristics
                    .iter()
                    .map(|(k, v)| VariantCharacteristicValue {
                        atnam: k.clone(),
                        description: k.clone(),
                        value: v.clone(),
                        unit: None,
                        variant_key: None,
                    })
                    .collect();
                let va00_surcharges: Vec<VariantSurchargeLine> = line
                    .pricing_conditions
                    .iter()
                    .filter(|c| c.kschl.eq_ignore_ascii_case("VA00") && !c.is_inactive)
                    .map(|c| {
                        let key = c
                            .variant_key
                            .clone()
                            .unwrap_or_else(|| c.description.clone());
                        VariantSurchargeLine::new(
                            key,
                            Money::new(c.rate, order.currency),
                            line.ordered_qty,
                        )
                    })
                    .collect();
                Some(
                    VariantConfigInstance::build(
                        line.cuobj.as_deref().unwrap_or(""),
                        &line.matnr,
                        Some(order.vbeln.clone()),
                        Some(line.posnr.clone()),
                        line.ordered_qty,
                        order.currency,
                        chars,
                        va00_surcharges,
                        line.zz_tag_no.clone(),
                    )
                    .map_err(map_erp_err_v2)?,
                )
            } else {
                None
            };

        hydrated_lines.push(json!({
            "posnr": line.posnr,
            "matnr": line.matnr,
            "description": line.description,
            "werks": line.werks,
            "ordered_qty": line.ordered_qty.to_string(),
            "shipped_qty": line.shipped_qty.to_string(),
            "invoiced_qty": line.invoiced_qty.to_string(),
            "open_qty": line.open_qty.to_string(),
            "uom": line.uom,
            "net_value": line.net_value.to_string(),
            "pstyv": line.pstyv,
            "abgru": line.abgru,
            "is_rejected": line.is_rejected,
            "delivery_block_lifsk": line.delivery_block_lifsk,
            "cuobj": line.cuobj,
            "zz_tag_no": line.zz_tag_no,
            "wbs_id": line.wbs_id,
            "billing_plan_fplnr": line.billing_plan_fplnr,
            "schedule_lines": sched_lines,
            "schedule_summary": schedule_summary,
            "pricing_conditions": line.pricing_conditions,
            "pricing_waterfall": pricing_waterfall,
            "pricing_net_total": pricing_waterfall.customer_net_value.to_string(),
            "vprs_cost": pricing_waterfall.statistical_cost_vprs.to_string(),
            "contribution_margin_amount": pricing_waterfall.contribution_margin_amount.to_string(),
            "contribution_margin_pct": pricing_waterfall
                .contribution_margin_pct
                .map(|p| p.to_string())
                .unwrap_or_else(|| line.contribution_margin_pct.to_string()),
            "variant_characteristics": line.variant_characteristics,
            "variant_config": variant_config,
        }));
    }

    // 5. Return Order Disposition (AUART='RE', 651 CustomerReturns, ABGRU rejection, CR/ZRSK dispute)
    let has_rejected_line = order.lines.iter().any(|l| l.is_rejected);
    let return_disposition: Option<ReturnOrderDisposition> = if order.is_return || has_rejected_line {
        let linked_cm = all_orders.iter().find(|other| {
            other.is_credit_memo && other.reference_doc_vgbel.as_deref() == Some(order.vbeln.as_str())
        });
        let dispute: Option<CreditMemoDispute> = if let Some(cm) = linked_cm {
            let mut claimed = Decimal::ZERO;
            let mut zrsk_abs = Decimal::ZERO;
            for cm_line in &cm.lines {
                for c in &cm_line.pricing_conditions {
                    if c.kschl.eq_ignore_ascii_case("PR00") {
                        claimed += c.amount;
                    } else if c.kschl.eq_ignore_ascii_case("ZRSK") {
                        zrsk_abs += c.amount.abs();
                    }
                }
            }
            let approved = if !claimed.is_zero() {
                claimed - zrsk_abs
            } else {
                cm.active_backlog_total
            };
            if claimed.is_zero() {
                claimed = approved + cm.restocking_deduction.unwrap_or(Decimal::ZERO);
            }
            let restock_pct = if claimed > Decimal::ZERO {
                Some((zrsk_abs * Decimal::from(100) / claimed).round_dp(2))
            } else {
                None
            };
            Some(
                CreditMemoDispute::evaluate(
                    &cm.vbeln,
                    &cm.auart,
                    cm.billing_block_faksk.clone(),
                    Money::new(claimed, cm.currency),
                    Money::new(approved, cm.currency),
                    "ZRSK",
                    restock_pct,
                    cm.billing_block_faksk.is_some(),
                    None,
                )
                .map_err(map_erp_err_v2)?,
            )
        } else {
            None
        };

        let ret_lines: Vec<ReturnOrderLine> = order
            .lines
            .iter()
            .map(|l| ReturnOrderLine {
                item_no: l.posnr.clone(),
                part_id: l.matnr.clone(),
                item_category: l.pstyv.clone(),
                qty: l.ordered_qty,
                net_value: Money::new(l.net_value, order.currency),
                rejection_reason: l.abgru.clone(),
                movement_type: if order.is_return && !l.is_rejected {
                    Some("651".to_string())
                } else {
                    None
                },
                return_delivery_id: order
                    .document_flow
                    .iter()
                    .find(|e| e.subsequent_type.eq_ignore_ascii_case("T"))
                    .map(|e| e.subsequent_doc.clone()),
            })
            .collect();

        Some(
            ReturnOrderDisposition::evaluate(
                &order.vbeln,
                &order.auart,
                order.reference_doc_vgbel.clone(),
                order.currency,
                ret_lines,
                dispute,
            )
            .map_err(map_erp_err_v2)?,
        )
    } else {
        None
    };

    // 6. Order-linked LIKP/LIPS deliveries, VBRK/VBRP billing docs, FPLA/FPLT billing plans & KNVV/KNVP
    let order_deliveries: Vec<_> = proj
        .deliveries
        .iter()
        .filter(|d| {
            flow_doc_ids.contains(&strip_alpha_zeros(&d.vbeln))
                || d.lines
                    .iter()
                    .any(|dl| strip_alpha_zeros(&dl.ref_sales_order) == order_vbeln_norm)
        })
        .cloned()
        .collect();
    let order_billing_docs: Vec<_> = proj
        .billing_docs
        .iter()
        .filter(|b| {
            flow_doc_ids.contains(&strip_alpha_zeros(&b.vbeln))
                || b.lines
                    .iter()
                    .any(|bl| strip_alpha_zeros(&bl.ref_sales_order) == order_vbeln_norm)
        })
        .cloned()
        .collect();
    let order_billing_plans: Vec<_> = proj
        .billing_plans
        .iter()
        .filter(|bp| {
            strip_alpha_zeros(&bp.vbeln) == order_vbeln_norm
                || line_billing_plan_ids.contains(&strip_alpha_zeros(&bp.fplnr))
        })
        .cloned()
        .collect();
    let sold_to_norm = strip_alpha_zeros(&order.sold_to_kunnr);
    let customer_sales_area = proj
        .customer_sales_areas
        .iter()
        .find(|c| strip_alpha_zeros(&c.kunnr) == sold_to_norm && c.vkorg == order.vkorg)
        .or_else(|| {
            proj.customer_sales_areas
                .iter()
                .find(|c| strip_alpha_zeros(&c.kunnr) == sold_to_norm)
        })
        .cloned();

    let outbound_mrp_demand_qty: Decimal = if order.is_return || order.is_credit_memo || order.is_contract
    {
        Decimal::ZERO
    } else {
        order
            .lines
            .iter()
            .filter(|l| !l.is_rejected)
            .map(|l| l.open_qty)
            .sum()
    };

    let mut payload = json!({
        "vbeln": order.vbeln,
        "order_id": order.vbeln,
        "auart": order.auart,
        "is_return": order.is_return,
        "is_credit_memo": order.is_credit_memo,
        "is_contract": order.is_contract,
        "vkorg": order.vkorg,
        "company_code": order.company_code,
        "sold_to_kunnr": order.sold_to_kunnr,
        "sold_to_name": order.sold_to_name,
        "currency": order.currency,
        "order_date": order.order_date,
        "requested_delivery_date": order.requested_delivery_date,
        "knumv": order.knumv,
        "reference_doc_vgbel": order.reference_doc_vgbel,
        "customer_po": order.customer_po,
        "incoterms": order.incoterms,
        "payment_terms": order.payment_terms,
        "zz_end_use_project": order.zz_end_use_project,
        "cmgst": order.credit_status_cmgst,
        "credit_status_cmgst": order.credit_status_cmgst,
        "credit_blocked": credit_assessment.credit_blocked,
        "credit_released": credit_released,
        "credit_limit": order.credit_limit.to_string(),
        "credit_exposure": order.credit_exposure.to_string(),
        "credit_over_limit": credit_assessment.over_limit_amount.to_string(),
        "credit_assessment": credit_assessment,
        "delivery_block_lifsk": order.delivery_block_lifsk,
        "billing_block_faksk": order.billing_block_faksk,
        "active_backlog_total": order.active_backlog_total.to_string(),
        "outbound_mrp_demand_qty": outbound_mrp_demand_qty.to_string(),
        "disputed_amount": order.disputed_amount.map(|v| v.to_string()),
        "restocking_deduction": order.restocking_deduction.map(|v| v.to_string()),
        "partners": order.partners,
        "partner_split": partner_split,
        "partner_provenance": partner_provenance,
    });
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("document_flow".into(), json!(order.document_flow));
        obj.insert("document_flow_graph".into(), json!(doc_flow_graph));
        obj.insert("deliveries".into(), json!(order_deliveries));
        obj.insert("billing_docs".into(), json!(order_billing_docs));
        obj.insert("billing_plans".into(), json!(order_billing_plans));
        obj.insert("customer_sales_area".into(), json!(customer_sales_area));
        obj.insert("lines".into(), json!(hydrated_lines));
        obj.insert("return_disposition".into(), json!(return_disposition));
    }
    Ok(payload)
}

async fn get_hana_sales_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let proj: HanaSalesSdProjection = load_projection_or_404(&db, domain_keys::SALES_SD)?;
    let deltas = HanaSandboxStore::list_sandbox_deltas(&db).map_err(map_sap_err)?;
    let sales_deltas: Vec<_> = deltas
        .iter()
        .filter(|d| d.entity_kind == "sales_order")
        .cloned()
        .collect();

    let mut orders = Vec::with_capacity(proj.orders.len());
    for o in &proj.orders {
        orders.push(hydrate_sales_order(o, &proj, run.as_of_date)?);
    }

    ok_v2(json!({
        "as_of_date": run.as_of_date,
        "count": orders.len(),
        "active_delta_count": deltas.len(),
        "sales_deltas": sales_deltas,
        "orders": orders,
        "deliveries": proj.deliveries,
        "billing_docs": proj.billing_docs,
        "billing_plans": proj.billing_plans,
        "customer_sales_areas": proj.customer_sales_areas,
    }))
}

async fn post_hana_sales_simulate_release(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let req: SimulateReleaseBody = if body.is_empty() {
        SimulateReleaseBody {
            release: true,
            note: None,
            reason: None,
        }
    } else {
        parse_json_body(&body)?
    };
    let reason = req
        .note
        .or(req.reason)
        .unwrap_or_else(|| "Sandbox what-if credit hold release simulation".to_string());

    let _run = load_latest_run_or_404(&db)?;
    let mut proj: HanaSalesSdProjection = load_projection_or_404(&db, domain_keys::SALES_SD)?;
    let idx = proj
        .orders
        .iter()
        .position(|o| o.vbeln == id || strip_alpha_zeros(&o.vbeln) == strip_alpha_zeros(&id))
        .ok_or_else(|| ApiV2Err::not_found(format!("HANA sales order '{id}' not found")))?;

    let order_vbeln = proj.orders[idx].vbeln.clone();
    let before_assessment = build_credit_assessment(&proj.orders[idx]);
    let simulation = before_assessment.simulate_credit_release(&principal.actor.id, &reason);

    let before_json = json!({
        "vbeln": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "delivery_eligible": before_assessment.delivery_eligible,
    });

    if req.release {
        proj.orders[idx].credit_status_cmgst = "D".to_string();
        proj.orders[idx].credit_blocked = false;
    } else {
        proj.orders[idx].credit_status_cmgst = "B".to_string();
        proj.orders[idx].credit_blocked = true;
    }

    let after_assessment = build_credit_assessment(&proj.orders[idx]);
    let after_json = json!({
        "vbeln": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "delivery_eligible": after_assessment.delivery_eligible,
        "sandbox_only": true,
    });

    HanaSandboxStore::update_live_domain_projection(&db, domain_keys::SALES_SD, &proj)
        .map_err(map_sap_err)?;

    let summary = if req.release {
        format!(
            "Simulated credit hold release on SO {order_vbeln} (CMGST {} -> D; sandbox only)",
            before_assessment.cmgst.sap_code()
        )
    } else {
        format!("Simulated credit hold re-block on SO {order_vbeln} (CMGST -> B; sandbox only)")
    };

    let delta = HanaSandboxStore::record_sandbox_delta(
        &db,
        "sales_order",
        &order_vbeln,
        "simulate_credit_release",
        summary,
        before_json,
        after_json,
        &principal.actor.id,
    )
    .map_err(map_sap_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "event_type": "hana.sandbox.credit_release_simulated",
            "tenant": tenant,
            "order_id": order_vbeln,
            "delta_id": delta.delta_id,
            "cmgst": proj.orders[idx].credit_status_cmgst,
            "credit_blocked": proj.orders[idx].credit_blocked,
            "timestamp": Utc::now().to_rfc3339(),
        }),
    );

    ok_v2(json!({
        "sandbox_only": true,
        "order_id": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "credit_released": !proj.orders[idx].credit_blocked,
        "simulation": simulation,
        "delta": delta,
    }))
}

// ============================================================================
// 7. GET /tenants/{tenant}/hana/mrp/special-stock
// ============================================================================

fn bucket_display_label(bucket_kind: &str, special_stock_ind: &str) -> String {
    match (bucket_kind, special_stock_ind) {
        ("unrestricted", "BATCH") | ("batch_unrestricted", _) | ("expired_batch", _) | ("batch_expired", _) => {
            "Batch Stock (MCHB / MCHA.VFDAT)".into()
        }
        ("unrestricted", _) => "Unrestricted (MARD.LABST)".into(),
        ("quarantine", _) | ("quality_inspection", _) | (_, "Q-INSP") => {
            "Quality Inspection (MARD.INSME / MCHB.CINSM)".into()
        }
        ("blocked", _) => "Blocked Stock (MARD.SPEME / MCHB.CSPEM)".into(),
        ("customer_returns", _) => "Customer Returns (MARD.RETME)".into(),
        ("in_transit", _) => "In-Transit Stock (MARD.UMLME / MARC.TRAME)".into(),
        ("subcontractor_o_stock", _) | (_, "O") => "Subcontractor Stock O (MSLB)".into(),
        ("sales_order_e_stock", _) | (_, "E") => "Sales Order Stock E (MSKA)".into(),
        ("vendor_consignment_k_stock", _) | (_, "K") => {
            "Vendor Consignment K (MKOL @ $0.00 GL)".into()
        }
        _ => format!("{bucket_kind} ({special_stock_ind})"),
    }
}

/// Groups SAP `MCHB` batch rows by `(matnr, plant, sloc, batch)` so separate `CLABS`, `CINSM`,
/// and `CSPEM` stock buckets populate `unrestricted_qty`, `quality_qty`, and `blocked_qty` cleanly
/// while applying `QALS`/`QAVE` rejected-lot blocks. Expired `CLABS` rows remain in
/// `unrestricted_qty` so `filter_valid_batches(as_of)` reports exact `excluded_expired_qty`.
fn build_batch_expiry_records(
    inv: &HanaInventoryMmbeProjection,
    plant_filter: Option<&str>,
    material_filter: Option<&str>,
) -> Vec<BatchExpiryRecord> {
    let rejected_batches: BTreeSet<(String, String, String)> = inv
        .inspection_lots
        .iter()
        .filter(|lot| {
            matches!(
                UsageDecisionCode::from_sap_vcode(lot.usage_decision.as_deref()),
                UsageDecisionCode::Rejected
            )
        })
        .filter_map(|lot| {
            let charg = lot.charg.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
            Some((lot.matnr.clone(), lot.werks.clone(), charg.to_string()))
        })
        .collect();

    let mut grouped: BTreeMap<(String, String, String, String), BatchExpiryRecord> = BTreeMap::new();
    for r in &inv.stock_rows {
        if !(r.sap_table.eq_ignore_ascii_case("MCHB") || r.batch.is_some()) {
            continue;
        }
        if let Some(p) = plant_filter
            && r.plant != p
        {
            continue;
        }
        if let Some(m) = material_filter
            && r.matnr != m
        {
            continue;
        }
        let batch_id = r.batch.clone().unwrap_or_default();
        let key = (r.matnr.clone(), r.plant.clone(), r.sloc.clone(), batch_id.clone());
        let rec = grouped.entry(key).or_insert_with(|| BatchExpiryRecord {
            part_id: PartId::from(r.matnr.as_str()),
            plant: PlantId::from(r.plant.as_str()),
            storage_location: r.sloc.clone(),
            batch_id: batch_id.clone(),
            unrestricted_qty: Decimal::ZERO,
            quality_qty: Decimal::ZERO,
            blocked_qty: Decimal::ZERO,
            vfdat: r.vfdat,
            heat_lot: r.zz_heat_lot.clone(),
            mill_cert_url: r.zz_mill_cert_url.clone(),
        });
        if rec.vfdat.is_none() {
            rec.vfdat = r.vfdat;
        }
        if rec.heat_lot.is_none() {
            rec.heat_lot = r.zz_heat_lot.clone();
        }
        if rec.mill_cert_url.is_none() {
            rec.mill_cert_url = r.zz_mill_cert_url.clone();
        }
        let is_qave_rejected =
            rejected_batches.contains(&(r.matnr.clone(), r.plant.clone(), batch_id));
        match r.bucket_kind.as_str() {
            "quarantine" | "quality_inspection" => rec.quality_qty += r.qty,
            "blocked" | "customer_returns" => rec.blocked_qty += r.qty,
            _ if is_qave_rejected => rec.blocked_qty += r.qty,
            _ => rec.unrestricted_qty += r.qty,
        }
    }
    grouped.into_values().collect()
}

async fn get_hana_mrp_special_stock(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<SpecialStockQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let inv: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let mrp_opt: Option<HanaMrpBomProjection> =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::MRP_BOM)
            .ok()
            .flatten();

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let material_filter = query
        .material
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Build W3 BatchExpiryRecord list from MCHB rows (respecting CLABS/CINSM/CSPEM & QAVE)
    // and run live filter_valid_batches(as_of).
    let batch_records = build_batch_expiry_records(&inv, plant_filter, material_filter);
    let batch_filter = filter_valid_batches(&batch_records, as_of);

    // Live StockLedger::project per company from TenantDb EventStore!
    let mut stock_ledger_summaries = BTreeMap::new();
    for co in basis.topology.companies.keys() {
        if let Ok(ledger) = StockLedger::project(&*db, co) {
            let buckets: Vec<Value> = ledger
                .non_zero_positions()
                .map(|pos| {
                    json!({
                        "plant": pos.key.plant.0,
                        "sloc": pos.key.storage_location.0,
                        "part_id": pos.key.part_id.0,
                        "bucket": pos.key.bucket,
                        "lot_id": pos.key.lot_id.as_ref().map(|x| x.0.as_str()),
                        "qty": pos.on_hand.to_string(),
                        "total_value": pos.total_value().to_string(),
                        "currency": pos.currency,
                    })
                })
                .collect();
            stock_ledger_summaries.insert(
                co.as_str().to_string(),
                json!({
                    "company": co.as_str(),
                    "layer_count": buckets.len(),
                    "layers": buckets,
                }),
            );
        }
    }

    // Reconcile QALS/QAVE inspection lots against MARD.INSME / MCHB.CINSM via W3 procure engine.
    let mut qm_reconciliations = Vec::new();
    for lot in &inv.inspection_lots {
        if let Some(p) = plant_filter
            && lot.werks != p
        {
            continue;
        }
        if let Some(m) = material_filter
            && lot.matnr != m
        {
            continue;
        }
        let insme_qty: Decimal = inv
            .stock_rows
            .iter()
            .filter(|r| {
                matches!(r.bucket_kind.as_str(), "quarantine" | "quality_inspection")
                    && r.plant == lot.werks
                    && r.matnr == lot.matnr
                    && lot
                        .charg
                        .as_deref()
                        .filter(|c| !c.trim().is_empty())
                        .is_none_or(|c| r.batch.is_none() || r.batch.as_deref() == Some(c))
            })
            .map(|r| r.qty)
            .sum();
        let hold = QmInspectionHold {
            inspection_lot_id: lot.prueflos.clone(),
            part_id: PartId::from(lot.matnr.as_str()),
            plant: PlantId::from(lot.werks.as_str()),
            storage_location: inv
                .stock_rows
                .iter()
                .find(|r| {
                    matches!(r.bucket_kind.as_str(), "quarantine" | "quality_inspection")
                        && r.plant == lot.werks
                        && r.matnr == lot.matnr
                })
                .map(|r| r.sloc.clone())
                .unwrap_or_default(),
            batch_id: lot.charg.clone(),
            po_number: lot.ebeln.clone(),
            vendor_id: lot.lifnr.as_deref().map(VendorId::from),
            lot_qty: lot.lot_qty,
            insme_stock_qty: insme_qty,
            usage_decision: UsageDecisionCode::from_sap_vcode(lot.usage_decision.as_deref()),
            decision_date: None,
            created_on: as_of,
        };
        let recon = reconcile_qm_holds_against_insme(&[hold.clone()], insme_qty);
        qm_reconciliations.push(json!({
            "hold": hold,
            "reconciliation": recon,
            "jest_statuses": lot.jest_statuses,
        }));
    }

    let mut buckets = Vec::new();
    for (idx, row) in inv.stock_rows.iter().enumerate() {
        if let Some(p) = plant_filter
            && row.plant != p
        {
            continue;
        }
        if let Some(m) = material_filter
            && row.matnr != m
        {
            continue;
        }
        let is_expired =
            row.vfdat.is_some_and(|v| v < as_of) || (row.vfdat.is_none() && row.expired);
        let nettable = if row.sap_table.eq_ignore_ascii_case("MCHB") {
            matches!(
                row.bucket_kind.as_str(),
                "unrestricted" | "batch_unrestricted" | "expired_batch" | "batch_expired"
            ) && !is_expired
        } else {
            row.nettable_for_mrp && !is_expired
        };
        let note = if row.special_stock_ind == "K" {
            "Vendor-owned consignment stock: $0.00 balance-sheet GL valuation".to_string()
        } else if is_expired {
            format!(
                "EXPIRED batch (VFDAT {}) excluded from MRP/ATP netting as of {as_of}",
                row.vfdat.map(|d| d.to_string()).unwrap_or_default()
            )
        } else if let Some(ref qals) = row.qals_lot_id {
            format!("Held by QM inspection lot QALS {qals} (blocked from general ATP)")
        } else if row.special_stock_ind == "O" {
            format!(
                "Subcontractor vendor stock O at {} (GL {})",
                row.partner_or_order_ref.as_deref().unwrap_or(""),
                row.gl_account
            )
        } else if row.special_stock_ind == "E" {
            format!(
                "MTO Sales Order stock E pegged exclusively to {}",
                row.partner_or_order_ref.as_deref().unwrap_or("")
            )
        } else if row.bucket_kind == "customer_returns" {
            "Customer Return 651 receipt (MARD.RETME) — excluded from general ATP".to_string()
        } else if row.bucket_kind == "in_transit" {
            "Stock-in-transfer / STO transit (MARD.UMLME / MARC.TRAME)".to_string()
        } else {
            format!("{} {}", row.sap_table, row.sap_key)
        };

        buckets.push(json!({
            "id": format!("MMBE-{idx:03}"),
            "company_code": row.company_code,
            "sap_table": row.sap_table,
            "sap_key": row.sap_key,
            "special_stock_indicator": row.special_stock_ind,
            "bucket_kind": row.bucket_kind,
            "bucket_label": bucket_display_label(&row.bucket_kind, &row.special_stock_ind),
            "plant": row.plant,
            "sloc": row.sloc,
            "material": row.matnr,
            "matnr": row.matnr,
            "batch": row.batch,
            "batch_or_owner": row.batch.as_deref().or(row.partner_or_order_ref.as_deref()).unwrap_or(""),
            "partner_or_order_ref": row.partner_or_order_ref,
            "qty": row.qty.to_string(),
            "unit": row.uom,
            "uom": row.uom,
            "nettable_for_mrp": nettable,
            "gl_account": row.gl_account,
            "valuation": format!("{} {}", row.gl_value, row.currency),
            "gl_value": row.gl_value.to_string(),
            "currency": row.currency,
            "vfdat": row.vfdat,
            "expired": is_expired,
            "qals_lot": row.qals_lot_id,
            "zz_heat_lot": row.zz_heat_lot,
            "zz_mill_cert_url": row.zz_mill_cert_url,
            "note": note,
        }));
    }

    let in_transit_stock: Vec<_> = mrp_opt
        .as_ref()
        .map(|m| {
            m.in_transit_stock
                .iter()
                .filter(|t| plant_filter.is_none_or(|p| t.plant == p))
                .filter(|t| material_filter.is_none_or(|mat| t.matnr == mat))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    ok_v2(json!({
        "as_of_date": as_of,
        "bucket_count": buckets.len(),
        "buckets": buckets,
        "batch_filter": batch_filter,
        "inspection_lots": inv.inspection_lots,
        "qm_reconciliations": qm_reconciliations,
        "in_transit_stock": in_transit_stock,
        "stock_ledger_summaries": stock_ledger_summaries,
    }))
}

// ============================================================================
// 8. GET /tenants/{tenant}/hana/mrp/plan
// ============================================================================

async fn get_hana_mrp_plan(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<MrpPlanQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mrp_proj: HanaMrpBomProjection = load_projection_or_404(&db, domain_keys::MRP_BOM)?;
    let sales_proj: HanaSalesSdProjection = load_projection_or_404(&db, domain_keys::SALES_SD)?;
    let inv_proj: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;
    let proc_proj: HanaProcureMmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::PROCURE_MM)
            .ok()
            .flatten()
            .unwrap_or_default();
    let plm_proj: HanaEngineeringPlmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::ENGINEERING_PLM)
            .ok()
            .flatten()
            .unwrap_or_default();
    let basis_opt: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    // 1. Convert HANA BOM edges -> W3 DateEffectiveBomEdge
    let bom_edges: Vec<DateEffectiveBomEdge> = mrp_proj
        .bom_edges
        .iter()
        .map(|e| DateEffectiveBomEdge {
            plant: PlantId::from(e.werks.as_str()),
            parent: PartId::from(e.parent_matnr.as_str()),
            child: PartId::from(e.child_matnr.as_str()),
            item_no: Some(e.posnr.clone()),
            qty_per: e.qty_per,
            scrap_rate: Decimal::ZERO,
            valid_from: e.valid_from,
            valid_to: e.valid_to,
            is_phantom: e.is_phantom,
            alt_item_group: e.alt_item_group.clone(),
            alt_priority: e.alt_priority,
            alt_strategy: e.alt_strategy.clone(),
            usage_prob_pct: e.usage_prob_pct,
            eco_number: e.eco_number.clone(),
        })
        .collect();

    // 2. Convert HANA EQUK/EQUP quotas -> W3 QuotaArrangement
    let mut quota_groups: BTreeMap<(String, String, String), Vec<&bomcad_sap_bridge::hana::HanaQuotaEntry>> =
        BTreeMap::new();
    for q in &mrp_proj.quota_arrangements {
        if let Some(ref pf) = plant_filter
            && &q.werks != pf
        {
            continue;
        }
        quota_groups
            .entry((q.qunum.clone(), q.matnr.clone(), q.werks.clone()))
            .or_default()
            .push(q);
    }
    let quotas: Vec<QuotaArrangement> = quota_groups
        .into_iter()
        .map(|((qunum, matnr, werks), entries)| {
            let valid_from = entries.first().and_then(|e| e.valid_from);
            let valid_to = entries.first().and_then(|e| e.valid_to);
            let items = entries
                .into_iter()
                .map(|e| QuotaArrangementItem {
                    item_no: e.qupos.trim().parse::<u32>().unwrap_or(1),
                    vendor_id: e.vendor_id.clone(),
                    quota_pct: e.quota_pct,
                    quota_allocated_qty: Decimal::ZERO,
                    quota_base_qty: Decimal::ZERO,
                })
                .collect();
            QuotaArrangement {
                quota_number: qunum,
                part_id: PartId::from(matnr.as_str()),
                plant: PlantId::from(werks.as_str()),
                valid_from,
                valid_to,
                items,
            }
        })
        .collect();

    // 3. Convert HANA EORD source lists -> W3 SourceListEntry
    let source_list: Vec<SourceListEntry> = mrp_proj
        .source_lists
        .iter()
        .filter(|s| plant_filter.as_deref().is_none_or(|pf| s.werks == pf))
        .map(|s| SourceListEntry {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            vendor_id: s.vendor_id.clone(),
            valid_from: s.valid_from,
            valid_to: s.valid_to,
            is_fixed: s.is_fixed,
            is_blocked: s.is_blocked,
            mrp_relevant: Some("1".to_string()),
            block_reason: if s.is_blocked {
                Some("Blocked by SAP EORD.NOTKZ='X'".to_string())
            } else {
                None
            },
        })
        .collect();

    // 4. Convert MCHB batch stock -> grouped W3 BatchExpiryRecord (respecting CLABS/CINSM/CSPEM & QAVE)
    let batch_records = build_batch_expiry_records(&inv_proj, plant_filter.as_deref(), None);

    // 5. Collect phantom parts & BOM parent set
    let phantom_parts: BTreeSet<(PartId, PlantId)> = mrp_proj
        .plant_materials
        .iter()
        .filter(|m| m.is_phantom || m.sobsl.trim() == "50")
        .map(|m| (PartId::from(m.matnr.as_str()), PlantId::from(m.werks.as_str())))
        .collect();
    let bom_parents: BTreeSet<(PartId, PlantId)> = bom_edges
        .iter()
        .map(|e| (e.parent.clone(), e.plant.clone()))
        .collect();

    // 6. Extract firm, non-return, non-rejected Sales Order independent demands + active PBIM/PBED PIR forecasts!
    let mut independent_demands: Vec<IndependentDemand> = Vec::new();
    let mut date_effective_explosions: Vec<Value> = Vec::new();
    let mut combined_gross: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut combined_alpgr: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut blown_phantoms: BTreeSet<String> = BTreeSet::new();
    let mut flat_explosions: Vec<Value> = Vec::new();

    for order in &sales_proj.orders {
        if order.is_return || order.is_credit_memo || order.is_contract {
            continue;
        }
        for line in &order.lines {
            if line.is_rejected || line.open_qty <= Decimal::ZERO {
                continue;
            }
            if let Some(ref pf) = plant_filter
                && &line.werks != pf
            {
                continue;
            }
            let due_date = line
                .schedule_lines
                .iter()
                .filter_map(|s| s.delivery_date)
                .max()
                .or(order.requested_delivery_date)
                .unwrap_or(as_of);

            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            independent_demands.push(IndependentDemand {
                id: format!("{}/{}", order.vbeln, line.posnr),
                part_id: part_id.clone(),
                plant: plant_id.clone(),
                source: DemandSource::SalesOrder,
                due_date,
                qty: line.open_qty,
            });

            if bom_parents.contains(&(part_id.clone(), plant_id.clone())) {
                let expl = explode_date_effective_bom_for_parent(
                    &bom_edges,
                    &phantom_parts,
                    &part_id,
                    &plant_id,
                    due_date,
                    line.open_qty,
                    true,
                )
                .map_err(map_erp_err_v2)?;

                for ph in &expl.blown_through_phantoms {
                    blown_phantoms.insert(ph.0.clone());
                }
                for req in &expl.requirements {
                    *combined_gross
                        .entry(req.child.0.clone())
                        .or_insert(Decimal::ZERO) += req.required_qty;
                    let rule_tag = if let Some(ref g) = req.alt_item_group {
                        format!("ALPGR {g}")
                    } else if !req.via_phantoms.is_empty() {
                        format!("Phantom Blow-Through ({})", req.via_phantoms[0])
                    } else if let Some(ref eco) = req.eco_number {
                        format!("Date-Effective ECO {eco}")
                    } else {
                        "STPO BOM".to_string()
                    };
                    flat_explosions.push(json!({
                        "order_id": order.vbeln,
                        "demand_date": due_date,
                        "plant": req.plant.0,
                        "parent_material": part_id.0,
                        "component": req.child.0,
                        "rule_tag": rule_tag,
                        "req_qty": req.required_qty.to_string(),
                        "unit": "EA",
                        "planned_order": format!("PLD-{}-{}", order.vbeln, req.child.0),
                        "vendor": Value::Null,
                        "sap_table": "STPO",
                        "sap_key": format!("{}/{}", req.parent.0, req.child.0),
                        "eco_number": req.eco_number,
                        "via_phantoms": req.via_phantoms,
                        "note": format!("Exploded on {due_date} for {} EA {}", line.open_qty, part_id.0),
                    }));
                }
                for grp in &expl.alt_item_allocations {
                    for m in &grp.allocations {
                        *combined_alpgr
                            .entry((grp.alt_item_group.clone(), m.child.0.clone()))
                            .or_insert(Decimal::ZERO) += m.allocated_qty;
                    }
                }

                date_effective_explosions.push(json!({
                    "order_id": order.vbeln,
                    "parent_material": line.matnr,
                    "plant": line.werks,
                    "demand_date": due_date,
                    "parent_qty": line.open_qty.to_string(),
                    "explosion": expl,
                }));
            }
        }
    }

    // Active PBIM/PBED Planned Independent Requirements (Forecast PIRs)
    let mut active_pirs = Vec::new();
    for (idx, pir) in mrp_proj.pir_forecasts.iter().enumerate() {
        if !pir.active || pir.open_qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &pir.werks != pf
        {
            continue;
        }
        active_pirs.push(pir.clone());
        independent_demands.push(IndependentDemand {
            id: format!("PIR-{}-{:03}", pir.bdzei, idx + 1),
            part_id: PartId::from(pir.matnr.as_str()),
            plant: PlantId::from(pir.werks.as_str()),
            source: DemandSource::Forecast,
            due_date: pir.period_date.unwrap_or(as_of),
            qty: pir.open_qty,
        });
    }

    // 7. Build MrpPartV2 with real MBEW unit_cost + MARC.EISBE safety_stock + DISMM/DISLS/BSTMI/BSTMA/BSTRF/WEBAZ!
    let mut unit_cost_by_part_plant: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut make_or_buy_by_part_plant: BTreeMap<(PartId, PlantId), MakeOrBuyV2> = BTreeMap::new();
    let mut mrp_parts: Vec<MrpPartV2> = mrp_proj
        .plant_materials
        .iter()
        .map(|m| {
            let part_id = PartId::from(m.matnr.as_str());
            let plant_id = PlantId::from(m.werks.as_str());
            let make_or_buy = if m.beskz.trim().eq_ignore_ascii_case("E")
                || bom_parents.contains(&(part_id.clone(), plant_id.clone()))
            {
                MakeOrBuyV2::Make
            } else {
                MakeOrBuyV2::Buy
            };
            let lead_days = if matches!(make_or_buy, MakeOrBuyV2::Make) && m.dzeit_inhouse_days > 0 {
                m.dzeit_inhouse_days
            } else {
                m.plifz
            };
            unit_cost_by_part_plant.insert((part_id.clone(), plant_id.clone()), m.standard_unit_cost);
            make_or_buy_by_part_plant.insert((part_id.clone(), plant_id.clone()), make_or_buy.clone());

            // CRITICAL FIX: pass MBEW `m.standard_unit_cost` as unit_cost and `m.eisbe` as safety_stock!
            let safe_unit_cost = m.standard_unit_cost.max(Decimal::ZERO);
            let safe_safety_stock = m.eisbe.max(Decimal::ZERO);
            let mut p = MrpPartV2::new(
                part_id,
                plant_id,
                make_or_buy,
                lead_days,
                safe_unit_cost,
            );
            p.safety_stock = safe_safety_stock;
            p.gr_processing_days = i64::from(m.webaz_gr_days);
            p.is_phantom = m.is_phantom || m.sobsl.trim() == "50";
            p.mrp_type = if m.deleted_lvorm {
                MrpType::NdNoPlanning
            } else {
                match m.dismm.trim().to_ascii_uppercase().as_str() {
                    "ND" => MrpType::NdNoPlanning,
                    "VB" | "VM" if m.minbe_reorder_point > Decimal::ZERO => {
                        MrpType::VbReorderPoint {
                            reorder_point: m.minbe_reorder_point,
                        }
                    }
                    _ => MrpType::Pd,
                }
            };
            p.lot_sizing_policy = match m.disls.trim().to_ascii_uppercase().as_str() {
                "HB" if m.mabst_max_stock > Decimal::ZERO && m.mabst_max_stock >= safe_safety_stock => {
                    Some(LotSizingPolicy::ReplenishToMax {
                        max_stock_level: m.mabst_max_stock,
                    })
                }
                "WB" => Some(LotSizingPolicy::WeeklyBucket),
                "MB" => Some(LotSizingPolicy::MonthlyBucket),
                "FX" if m.bstmi > Decimal::ZERO => Some(LotSizingPolicy::FixedOrderQty(m.bstmi)),
                _ => None,
            };
            if m.bstmi > Decimal::ZERO {
                p.min_lot_size = Some(m.bstmi);
            }
            if m.bstma > Decimal::ZERO && m.bstma >= m.bstmi {
                p.max_lot_size = Some(m.bstma);
            }
            if m.bstrf > Decimal::ZERO {
                p.rounding_value = Some(m.bstrf);
            }
            p
        })
        .collect();

    // 8. Feed live open scheduled receipts: POs (EKKO/EKPO/EKET), WOs (AFKO/AFPO), PRs (EBAN),
    //    firmed planned orders (PLAF), WO reservations (RESB), in-transit (UMLME/TRAME), and O-stock!
    let mut scheduled_receipts: Vec<ScheduledReceipt> = Vec::new();
    let mut open_purchase_orders: Vec<Value> = Vec::new();
    for po in &proc_proj.purchase_orders {
        let supply_src = if po.is_sto {
            SupplySource::StockTransferOrder
        } else {
            SupplySource::PurchaseOrder
        };
        for line in &po.lines {
            if line.loekz_deleted
                || line.elikz_delivery_completed
                || line.open_gr_qty <= Decimal::ZERO
            {
                continue;
            }
            if let Some(ref pf) = plant_filter
                && &line.werks != pf
            {
                continue;
            }
            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            let open_sched_lines: Vec<_> = line
                .schedule_lines
                .iter()
                .filter(|sl| sl.open_qty > Decimal::ZERO)
                .collect();
            if !open_sched_lines.is_empty() {
                for sl in open_sched_lines {
                    let due = sl
                        .delivery_date
                        .or(po.earliest_delivery_date)
                        .or(po.doc_date)
                        .unwrap_or(as_of);
                    scheduled_receipts.push(ScheduledReceipt {
                        id: format!("PO-{}/{}/{}", po.ebeln, line.ebelp, sl.etenr),
                        part_id: part_id.clone(),
                        plant: plant_id.clone(),
                        source: supply_src,
                        due_date: due,
                        qty: sl.open_qty,
                    });
                }
            } else {
                let due = po.earliest_delivery_date.or(po.doc_date).unwrap_or(as_of);
                scheduled_receipts.push(ScheduledReceipt {
                    id: format!("PO-{}/{}", po.ebeln, line.ebelp),
                    part_id,
                    plant: plant_id,
                    source: supply_src,
                    due_date: due,
                    qty: line.open_gr_qty,
                });
            }
            open_purchase_orders.push(json!({
                "ebeln": po.ebeln,
                "ebelp": line.ebelp,
                "bsart": po.bsart,
                "is_sto": po.is_sto,
                "vendor_id": po.vendor_id,
                "matnr": line.matnr,
                "werks": line.werks,
                "ordered_qty": line.ordered_qty.to_string(),
                "received_qty": line.received_qty_net.to_string(),
                "open_gr_qty": line.open_gr_qty.to_string(),
                "due_date": line
                    .schedule_lines
                    .iter()
                    .filter(|sl| sl.open_qty > Decimal::ZERO)
                    .filter_map(|sl| sl.delivery_date)
                    .min()
                    .or(po.earliest_delivery_date)
                    .or(po.doc_date),
            }));
        }
    }

    let mut open_work_orders: Vec<Value> = Vec::new();
    let mut wo_reservations: Vec<DependentReservation> = Vec::new();
    for wo in &plm_proj.production_orders {
        if wo.is_closed_or_deleted {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &wo.werks != pf
        {
            continue;
        }
        let open_wo_qty = (wo.qty - wo.delivered_qty_wemng).max(Decimal::ZERO);
        let due_date = wo.finish_date.or(wo.start_date).unwrap_or(as_of);
        if open_wo_qty > Decimal::ZERO {
            scheduled_receipts.push(ScheduledReceipt {
                id: format!("WO-{}", wo.aufnr),
                part_id: PartId::from(wo.matnr.as_str()),
                plant: PlantId::from(wo.werks.as_str()),
                source: SupplySource::WorkOrder,
                due_date,
                qty: open_wo_qty,
            });
            open_work_orders.push(json!({
                "aufnr": wo.aufnr,
                "matnr": wo.matnr,
                "werks": wo.werks,
                "qty": wo.qty.to_string(),
                "delivered_qty_wemng": wo.delivered_qty_wemng.to_string(),
                "open_qty": open_wo_qty.to_string(),
                "start_date": wo.start_date,
                "finish_date": wo.finish_date,
                "status_codes": wo.status_codes,
                "operations_count": wo.operations.len(),
            }));
        }
        let req_date = wo.start_date.unwrap_or(as_of);
        for (idx, res) in wo.reservations.iter().enumerate() {
            let open_res_qty = (res.required_qty - res.withdrawn_qty).max(Decimal::ZERO);
            if open_res_qty > Decimal::ZERO {
                wo_reservations.push(DependentReservation {
                    reservation_id: format!("RES-{}-{:04}", wo.aufnr, idx + 1),
                    work_order_id: wo.aufnr.clone(),
                    part_id: PartId::from(res.matnr.as_str()),
                    plant: PlantId::from(wo.werks.as_str()),
                    segment: PlanningSegment::PlantUnrestricted,
                    required_date: req_date,
                    open_qty: open_res_qty,
                });
            }
        }
    }

    let mut open_purchase_requisitions = Vec::new();
    for pr in &mrp_proj.purchase_requisitions {
        if pr.is_closed_or_deleted || pr.open_qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &pr.werks != pf
        {
            continue;
        }
        open_purchase_requisitions.push(pr.clone());
        scheduled_receipts.push(ScheduledReceipt {
            id: format!("PR-{}/{}", pr.banfn, pr.bnfpo),
            part_id: PartId::from(pr.matnr.as_str()),
            plant: PlantId::from(pr.werks.as_str()),
            source: SupplySource::PurchaseRequisition,
            due_date: pr.delivery_date.unwrap_or(as_of),
            qty: pr.open_qty,
        });
    }

    let mut open_planned_orders = Vec::new();
    let mut firmed_planned_orders: Vec<PlannedOrder> = Vec::new();
    for plaf in &mrp_proj.planned_orders {
        if plaf.qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref pf) = plant_filter
            && &plaf.werks != pf
        {
            continue;
        }
        open_planned_orders.push(plaf.clone());
        if plaf.is_firmed {
            let part_id = PartId::from(plaf.matnr.as_str());
            let plant_id = PlantId::from(plaf.werks.as_str());
            let kind = match plaf.order_type_paart.trim().to_ascii_uppercase().as_str() {
                "NB" | "PR" => PlannedOrderKind::Buy,
                "LA" | "PE" | "KD" => PlannedOrderKind::Make,
                _ => match make_or_buy_by_part_plant.get(&(part_id.clone(), plant_id.clone())) {
                    Some(MakeOrBuyV2::Make) => PlannedOrderKind::Make,
                    Some(MakeOrBuyV2::Transfer { source_plant, .. }) => {
                        PlannedOrderKind::Transfer {
                            source_plant: source_plant.clone(),
                        }
                    }
                    _ => PlannedOrderKind::Buy,
                },
            };
            let uc = unit_cost_by_part_plant
                .get(&(part_id.clone(), plant_id.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let start_date = plaf.start_date.or(plaf.finish_date).unwrap_or(as_of);
            let due_date = plaf.finish_date.or(plaf.start_date).unwrap_or(start_date);
            firmed_planned_orders.push(PlannedOrder {
                id: format!("PLAF-{}", plaf.plnum),
                part_id,
                plant: plant_id,
                kind,
                llc: 0,
                start_date,
                due_date,
                qty: plaf.qty,
                estimated_cost: (plaf.qty * uc).normalize(),
            });
        }
    }

    // Ensure every referenced part/plant in demands, receipts, firmed orders, or reservations is registered.
    let mut seen_part_plant: BTreeSet<(PartId, PlantId)> = mrp_parts
        .iter()
        .map(|p| (p.part_id.clone(), p.plant.clone()))
        .collect();
    for (pid, pl) in independent_demands
        .iter()
        .map(|d| (d.part_id.clone(), d.plant.clone()))
        .chain(
            scheduled_receipts
                .iter()
                .map(|r| (r.part_id.clone(), r.plant.clone())),
        )
        .chain(
            firmed_planned_orders
                .iter()
                .map(|o| (o.part_id.clone(), o.plant.clone())),
        )
        .chain(
            wo_reservations
                .iter()
                .map(|r| (r.part_id.clone(), r.plant.clone())),
        )
    {
        if seen_part_plant.insert((pid.clone(), pl.clone())) {
            let mob = if bom_parents.contains(&(pid.clone(), pl.clone())) {
                MakeOrBuyV2::Make
            } else {
                MakeOrBuyV2::Buy
            };
            mrp_parts.push(MrpPartV2::new(pid, pl, mob, 5, Decimal::ZERO));
        }
    }

    // Nettable initial stock strictly from nettable_for_mrp MARD rows (batch parts handled by batch_filter).
    let mut plant_initial_stock: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut subcontractor_stock: BTreeMap<(PartId, PlantId, String), Decimal> = BTreeMap::new();
    for row in &inv_proj.stock_rows {
        if let Some(ref pf) = plant_filter
            && &row.plant != pf
        {
            continue;
        }
        if row.sap_table.eq_ignore_ascii_case("MARD") && row.nettable_for_mrp && !row.expired {
            *plant_initial_stock
                .entry((PartId::from(row.matnr.as_str()), PlantId::from(row.plant.as_str())))
                .or_insert(Decimal::ZERO) += row.qty;
        } else if row.special_stock_ind == "O"
            && row.qty > Decimal::ZERO
            && let Some(ref vendor) = row.partner_or_order_ref
            && !vendor.trim().is_empty()
        {
            *subcontractor_stock
                .entry((
                    PartId::from(row.matnr.as_str()),
                    PlantId::from(row.plant.as_str()),
                    vendor.clone(),
                ))
                .or_insert(Decimal::ZERO) += row.qty;
        }
    }

    // In-transit stock (MARD.UMLME / MARC.TRAME)
    let mut in_transit_stock_map: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut filtered_in_transit = Vec::new();
    for t in &mrp_proj.in_transit_stock {
        if let Some(ref pf) = plant_filter
            && &t.plant != pf
        {
            continue;
        }
        if t.qty > Decimal::ZERO {
            filtered_in_transit.push(t.clone());
            *in_transit_stock_map
                .entry((PartId::from(t.matnr.as_str()), PlantId::from(t.plant.as_str())))
                .or_insert(Decimal::ZERO) += t.qty;
        }
    }

    let mut base_input = MrpV2Input::new(as_of, BusinessCalendar::standard_mon_fri("HANA-MRP"));
    base_input.parts = mrp_parts;
    base_input.plant_initial_stock = plant_initial_stock;
    base_input.scheduled_receipts = scheduled_receipts;
    base_input.independent_demands = independent_demands;
    base_input.firmed_planned_orders = firmed_planned_orders;
    base_input.wo_reservations = wo_reservations.clone();
    base_input.subcontractor_stock = subcontractor_stock;
    base_input.in_transit_stock = in_transit_stock_map;
    if let Some(ref basis) = basis_opt {
        for plant_info in basis.topology.plants.values() {
            if !plant_info.factory_calendar.trim().is_empty()
                || !plant_info.country_iso2.trim().is_empty()
            {
                base_input.plant_calendars.insert(
                    plant_info.plant_id.clone(),
                    BusinessCalendar::from_code(
                        &plant_info.factory_calendar,
                        &plant_info.country_iso2,
                        as_of.year(),
                    ),
                );
            }
        }
    }

    let sap_mrp_input = SapMrpExplosionInput {
        base_input,
        date_effective_bom: bom_edges.clone(),
        batch_records,
        quota_arrangements: quotas.clone(),
        source_list: source_list.clone(),
    };
    let mrp_output = run_sap_mrp_explosion(&sap_mrp_input).map_err(map_erp_err_v2)?;

    // 9. Live EQUK/EQUP Quota & EORD Source-List allocations (zero hardcoded BKQ part/qty constants!)
    let mut quota_allocations = Vec::new();
    for q in &quotas {
        let req_qty = combined_gross
            .get(&q.part_id.0)
            .copied()
            .filter(|v| *v > Decimal::ZERO)
            .or_else(|| {
                let plo_qty: Decimal = mrp_output
                    .mrp_output
                    .planned_orders
                    .iter()
                    .filter(|o| o.part_id == q.part_id && o.plant == q.plant)
                    .map(|o| o.qty)
                    .sum();
                (plo_qty > Decimal::ZERO).then_some(plo_qty)
            })
            .or_else(|| {
                let pr_qty: Decimal = open_purchase_requisitions
                    .iter()
                    .filter(|pr| pr.matnr == q.part_id.0 && pr.werks == q.plant.0)
                    .map(|pr| pr.open_qty)
                    .sum();
                (pr_qty > Decimal::ZERO).then_some(pr_qty)
            })
            .unwrap_or(Decimal::ZERO);
        if req_qty <= Decimal::ZERO {
            continue;
        }
        let parent_material = bom_edges
            .iter()
            .find(|e| e.child == q.part_id && e.plant == q.plant)
            .map(|e| e.parent.0.clone())
            .unwrap_or_else(|| q.part_id.0.clone());
        let part_eord: Vec<SourceListEntry> = source_list
            .iter()
            .filter(|e| e.part_id == q.part_id && e.plant == q.plant)
            .cloned()
            .collect();
        let alloc =
            allocate_by_quota_and_source_list_on(req_qty, std::slice::from_ref(q), &part_eord, Some(as_of))
                .map_err(map_erp_err_v2)?;
        for a in &alloc.allocations {
            flat_explosions.push(json!({
                "order_id": "QUOTA-ALLOC",
                "demand_date": as_of,
                "plant": q.plant.0,
                "parent_material": parent_material,
                "component": q.part_id.0,
                "rule_tag": format!("EQUK/EQUP {}%", a.effective_share_pct),
                "req_qty": a.allocated_qty.to_string(),
                "unit": "EA",
                "planned_order": format!("PR-{}-{}", q.part_id.0, a.vendor_id),
                "vendor": a.vendor_id,
                "sap_table": "EQUP",
                "sap_key": format!("{}/{}", q.quota_number, a.vendor_id),
                "note": format!("Quota split ({:?}) for {} EA total", a.reason, req_qty),
            }));
        }
        quota_allocations.push(json!({
            "part_id": q.part_id.0,
            "plant": q.plant.0,
            "quota_number": q.quota_number,
            "requested_qty": req_qty.to_string(),
            "allocation": alloc,
        }));
    }

    let mut source_list_evaluations = Vec::new();
    let eord_keys: BTreeSet<(PartId, PlantId)> = source_list
        .iter()
        .map(|s| (s.part_id.clone(), s.plant.clone()))
        .collect();
    for (part_id, plant) in eord_keys {
        let part_eord: Vec<SourceListEntry> = source_list
            .iter()
            .filter(|s| s.part_id == part_id && s.plant == plant)
            .cloned()
            .collect();
        let part_quotas: Vec<QuotaArrangement> = quotas
            .iter()
            .filter(|q| q.part_id == part_id && q.plant == plant)
            .cloned()
            .collect();
        let sample_qty = combined_gross
            .get(&part_id.0)
            .copied()
            .filter(|v| *v > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        let eval = allocate_by_quota_and_source_list_on(
            sample_qty,
            &part_quotas,
            &part_eord,
            Some(as_of),
        )
        .map_err(map_erp_err_v2)?;
        source_list_evaluations.push(json!({
            "part_id": part_id.0,
            "plant": plant.0,
            "evaluation": eval,
        }));
    }

    let phantom_planned_order_count = mrp_output
        .mrp_output
        .planned_orders
        .iter()
        .filter(|o| blown_phantoms.contains(&o.part_id.0))
        .count();

    let combined_gross_str: BTreeMap<String, String> = combined_gross
        .into_iter()
        .map(|(k, v)| (k, v.normalize().to_string()))
        .collect();
    let combined_alpgr_vec: Vec<Value> = combined_alpgr
        .into_iter()
        .map(|((grp, part), qty)| {
            json!({
                "alt_item_group": grp,
                "part_id": part,
                "allocated_qty": qty.normalize().to_string(),
            })
        })
        .collect();

    ok_v2(json!({
        "as_of_date": as_of,
        "plant_filter": plant_filter,
        "date_effective_explosions": date_effective_explosions,
        "combined_gross_requirements": combined_gross_str,
        "combined_alt_item_allocations": combined_alpgr_vec,
        "blown_through_phantoms": blown_phantoms,
        "phantom_planned_order_count": phantom_planned_order_count,
        "quota_allocations": quota_allocations,
        "source_list_evaluations": source_list_evaluations,
        "open_purchase_orders": open_purchase_orders,
        "open_work_orders": open_work_orders,
        "open_purchase_requisitions": open_purchase_requisitions,
        "open_planned_orders": open_planned_orders,
        "pir_forecasts": active_pirs,
        "wo_reservations": wo_reservations,
        "in_transit_stock": filtered_in_transit,
        "purchasing_info_records": mrp_proj.purchasing_info_records,
        "mrp_explosion": mrp_output,
        "explosions": flat_explosions,
    }))
}

// ============================================================================
// 9. GET /tenants/{tenant}/hana/procure/orders
// ============================================================================

async fn get_hana_procure_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let as_of = run.as_of_date;
    let proc_proj: HanaProcureMmProjection = load_projection_or_404(&db, domain_keys::PROCURE_MM)?;
    let mrp_proj: HanaMrpBomProjection = load_projection_or_404(&db, domain_keys::MRP_BOM)?;
    let inv_proj: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;
    let basis_opt: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    let eord_rules: Vec<SourceListRule> = mrp_proj
        .source_lists
        .iter()
        .map(|s| SourceListRule {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            vendor_id: VendorId::from(s.vendor_id.as_str()),
            valid_from: s.valid_from,
            valid_to: s.valid_to,
            is_fixed: s.is_fixed,
            is_blocked: s.is_blocked,
            reason: if s.is_blocked {
                Some("Blocked by SAP EORD.NOTKZ='X'".to_string())
            } else {
                None
            },
        })
        .collect();

    // Run W3 reconcile_subcon_541_543 for every subcontract PO reconciliation with dynamic MBEW/T001 currency!
    let mut subcon_reconciliations = Vec::new();
    for sc in &proc_proj.subcontract_reconciliations {
        let comp_row = inv_proj.stock_rows.iter().find(|r| {
            r.special_stock_ind == "O"
                && r.plant == sc.plant
                && r.matnr == sc.component_matnr
        });
        let (unit_cost, ccy) = comp_row
            .map(|r| {
                let uc = if r.qty > Decimal::ZERO {
                    (r.gl_value / r.qty).round_dp(r.currency.minor_units())
                } else {
                    Decimal::ZERO
                };
                (uc, r.currency)
            })
            .or_else(|| {
                mrp_proj
                    .plant_materials
                    .iter()
                    .find(|m| m.matnr == sc.component_matnr && m.werks == sc.plant)
                    .map(|m| (m.standard_unit_cost, m.valuation_currency))
            })
            .unwrap_or_else(|| {
                let co_ccy = basis_opt
                    .as_ref()
                    .and_then(|b| {
                        b.topology
                            .company_for_plant(&sc.plant)
                            .map(|co| b.topology.currency_for_company(&co))
                    })
                    .unwrap_or(Currency::USD);
                (Decimal::ZERO, co_ccy)
            });

        let movements = vec![
            SubcontractMovement {
                doc_number: format!("{}-541", sc.po_number),
                posting_date: as_of,
                bwart: "541".to_string(),
                qty: sc.issued_541_qty,
            },
            SubcontractMovement {
                doc_number: format!("{}-543", sc.po_number),
                posting_date: as_of,
                bwart: "543".to_string(),
                qty: sc.consumed_543_qty,
            },
        ];
        let expected_po_gl = Money::new(sc.remaining_po_mslb_qty * unit_cost, ccy).rounded();
        let actual_po_gl = Money::new(
            (sc.remaining_po_mslb_qty * unit_cost) - sc.gl_1315_delta,
            ccy,
        )
        .rounded();
        let recon = reconcile_subcon_541_543(
            &sc.po_number,
            VendorId::from(sc.vendor_id.as_str()),
            PlantId::from(sc.plant.as_str()),
            PartId::from(sc.finished_matnr.as_str()),
            PartId::from(sc.component_matnr.as_str()),
            sc.finished_101_qty,
            Decimal::ONE,
            &movements,
            sc.remaining_po_mslb_qty,
            Money::new(unit_cost, ccy),
            actual_po_gl,
        )
        .map_err(map_erp_err_v2)?;

        subcon_reconciliations.push(json!({
            "po_number": sc.po_number,
            "company_code": sc.company_code,
            "plant": sc.plant,
            "vendor_id": sc.vendor_id,
            "finished_matnr": sc.finished_matnr,
            "component_matnr": sc.component_matnr,
            "issued_541_qty": recon.issued_541_qty.to_string(),
            "consumed_543_qty": recon.consumed_543_qty.to_string(),
            "finished_101_qty": recon.finished_received_qty.to_string(),
            "scrap_variance_qty": recon.scrap_variance_qty.to_string(),
            "remaining_po_mslb_qty": recon.remaining_mslb_qty.to_string(),
            "total_vendor_mslb_qty": sc.total_vendor_mslb_qty.to_string(),
            "expected_gl_1315_value": expected_po_gl,
            "gl_1315_delta": recon.gl_1315_variance.amount.to_string(),
            "is_reconciled": recon.is_reconciled,
            "reconciliation": recon,
        }));
    }

    let default_doc_year = as_of.year() as u16;
    let mut orders = Vec::new();
    for po in &proc_proj.purchase_orders {
        let mut line_states = Vec::new();
        let mut primary_exec: Option<bomcad_procure::sap_extensions::PoExecutionState> = None;
        let mut eord_blocked = po.vendor_eord_blocked;
        let mut fixed_alt_vendor: Option<String> = None;
        let mut eord_outcomes = Vec::new();

        for line in &po.lines {
            let ekbe_rows: Vec<EkbeHistoryRowV2> = line
                .ekbe_history
                .iter()
                .enumerate()
                .map(|(i, ev)| EkbeHistoryRowV2 {
                    po_number: po.ebeln.clone(),
                    po_line: line.ebelp.clone(),
                    doc_number: ev.belnr.clone(),
                    doc_year: ev
                        .posting_date
                        .map(|d| d.year() as u16)
                        .unwrap_or(default_doc_year),
                    doc_item: format!("{:04}", i + 1),
                    vgabe: ev.vgabe.clone(),
                    bwart: if ev.bwart.trim().is_empty() {
                        None
                    } else {
                        Some(ev.bwart.clone())
                    },
                    shkzg: ev.shkzg.clone(),
                    posting_date: ev.posting_date.unwrap_or(as_of),
                    qty: ev.qty,
                    // Already TCURX-scaled by W1 ingestor — pass *_tcurx_currdec: None!
                    doc_amount: Some(ev.amount_scaled),
                    doc_currency: Some(ev.currency),
                    doc_tcurx_currdec: None,
                    local_amount: ev.local_amount_scaled,
                    local_currency: ev.local_currency,
                    local_tcurx_currdec: None,
                })
                .collect();

            let exec = reconcile_ekbe_history_v2(
                &po.ebeln,
                &line.ebelp,
                line.ordered_qty,
                Money::new(line.unit_price_normalized, po.currency),
                &ekbe_rows,
            )
            .map_err(map_erp_err_v2)?;

            let part_id = PartId::from(line.matnr.as_str());
            let plant_id = PlantId::from(line.werks.as_str());
            let vendor_id = VendorId::from(po.vendor_id.as_str());
            let eord_check =
                check_source_list_vendor(&eord_rules, &part_id, &plant_id, &vendor_id, as_of);
            if eord_check.is_blocked() {
                eord_blocked = true;
            }
            let alt = select_eord_source(&eord_rules, &part_id, &plant_id, as_of)
                .ok()
                .flatten()
                .map(|v| v.0);
            if fixed_alt_vendor.is_none() && alt.as_deref() != Some(po.vendor_id.as_str()) {
                fixed_alt_vendor = alt.clone();
            }
            eord_outcomes.push(json!({
                "ebelp": line.ebelp,
                "matnr": line.matnr,
                "werks": line.werks,
                "outcome": eord_check,
                "fixed_alternative_vendor": alt,
            }));

            if primary_exec.is_none() {
                primary_exec = Some(exec.clone());
            }
            line_states.push(json!({
                "ebelp": line.ebelp,
                "matnr": line.matnr,
                "werks": line.werks,
                "pstyp": line.pstyp,
                "knttp": line.knttp,
                "is_subcontract": line.is_subcontract,
                "elikz_delivery_completed": line.elikz_delivery_completed,
                "erekz_final_invoice": line.erekz_final_invoice,
                "loekz_deleted": line.loekz_deleted,
                "ordered_qty": line.ordered_qty.to_string(),
                "uom": line.uom,
                "peinh": line.peinh.to_string(),
                "netpr_scaled": line.netpr_scaled.to_string(),
                "unit_price_normalized": line.unit_price_normalized.to_string(),
                "line_total": line.line_total.to_string(),
                "schedule_lines": line.schedule_lines,
                "execution_state": exec,
            }));
        }

        let first_line = po.lines.first();
        let total_ordered_value: Decimal = po.lines.iter().map(|l| l.line_total).sum();
        let subcon_match = subcon_reconciliations
            .iter()
            .find(|s| s.get("po_number").and_then(Value::as_str) == Some(po.ebeln.as_str()))
            .cloned();

        orders.push(json!({
            "ebeln": po.ebeln,
            "bsart": po.bsart,
            "is_sto": po.is_sto,
            "earliest_delivery_date": po.earliest_delivery_date,
            "company": po.company_code,
            "company_code": po.company_code,
            "plant": first_line.map(|l| l.werks.as_str()).unwrap_or(""),
            "currency": po.currency,
            "doc_date": po.doc_date,
            "vendor_id": po.vendor_id,
            "vendor_name": po.vendor_name,
            "material": first_line.map(|l| l.matnr.as_str()).unwrap_or(""),
            "pstyp": first_line.map(|l| l.pstyp.as_str()).unwrap_or("0"),
            "ordered_qty": first_line.map(|l| l.ordered_qty.to_string()).unwrap_or_else(|| "0".into()),
            "unit_price": first_line.map(|l| l.unit_price_normalized.to_string()).unwrap_or_else(|| "0".into()),
            "po_total": total_ordered_value.to_string(),
            "net_received_qty": primary_exec.as_ref().map(|e| e.net_received_qty.to_string()).unwrap_or_else(|| "0".into()),
            "open_gr_qty": primary_exec.as_ref().map(|e| e.open_gr_qty.to_string()).unwrap_or_else(|| "0".into()),
            "invoiced_qty": primary_exec.as_ref().map(|e| e.invoiced_qty.to_string()).unwrap_or_else(|| "0".into()),
            "gr_ir_imbalance_qty": primary_exec.as_ref().map(|e| e.gr_ir_imbalance_qty.to_string()).unwrap_or_else(|| "0".into()),
            "gr_ir_imbalance_value": primary_exec.as_ref().map(|e| e.gr_ir_imbalance_value.amount.to_string()).unwrap_or_else(|| "0".into()),
            "is_over_billed": primary_exec.as_ref().is_some_and(|e| e.is_over_billed),
            "eord_blocked": eord_blocked,
            "eord_note": if eord_blocked {
                format!(
                    "Vendor {} blocked by EORD.NOTKZ='X'; fixed alternative: {}",
                    po.vendor_id,
                    fixed_alt_vendor.as_deref().unwrap_or("none")
                )
            } else {
                "Vendor active in EORD".to_string()
            },
            "fixed_alternative_vendor": fixed_alt_vendor,
            "eord_checks": eord_outcomes,
            "ekbe_timeline": primary_exec.as_ref().map(|e| &e.timeline),
            "execution_state": primary_exec,
            "subcontract_summary": subcon_match,
            "scaling_note": po.scaling_note,
            "lines": line_states,
        }));
    }

    ok_v2(json!({
        "as_of_date": as_of,
        "count": orders.len(),
        "orders": orders,
        "subcontract_reconciliations": subcon_reconciliations,
        "eord_source_list_rules": eord_rules,
        "purchase_requisitions": mrp_proj.purchase_requisitions,
        "purchasing_info_records": mrp_proj.purchasing_info_records,
    }))
}

// ============================================================================
// 10. GET /tenants/{tenant}/hana/finance/ledgers
// ============================================================================

/// Derives explicit unsold intercompany ending inventory positions dynamically from
/// imported HANA `ACDOCA` (any `0L` Revenue/Expense/IC posting carrying a distinct trading
/// partner `RASSC`), `CKMLHD`/`CKMLCR` (`STPRS`), and buyer `MARD`/`MBEW` ending stock so
/// group consolidation eliminates exact unrealized IC profit across any chart of accounts.
fn derive_unrealized_ic_positions(
    engine: &FinanceEngine,
    fin: &HanaFinanceProjection,
    inv: &HanaInventoryMmbeProjection,
    basis: &HanaBasisOrgProjection,
    fx_table: &FxTable,
    as_of: NaiveDate,
) -> Vec<UnrealizedIcInventoryPosition> {
    // Identify active (seller, buyer) intercompany pairs dynamically via RASSC + COA classification
    // (no hardcoded account numbers like 4050/5055!).
    let mut ic_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for line in &fin.acdoca_lines {
        if line.rldnr != "0L" {
            continue;
        }
        let Some(ref partner) = line.rassc else {
            continue;
        };
        if partner.trim().is_empty() || partner == &line.rbukrs {
            continue;
        }
        let acct = AccountCode::from(line.racct.as_str());
        let acct_type = engine.coa().classify(&acct);
        let is_ic_pnl = matches!(acct_type, AccountType::Revenue | AccountType::Expense)
            || engine.coa().get(&acct).is_some_and(|d| d.is_intercompany);
        if is_ic_pnl {
            ic_pairs.insert((line.rbukrs.clone(), partner.clone()));
        }
    }

    let mut positions = Vec::new();
    let mut seen_positions: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (seller_str, buyer_str) in ic_pairs {
        let seller = CompanyCode::new(&seller_str);
        let buyer = CompanyCode::new(&buyer_str);
        let seller_ccy = basis.topology.currency_for_company(&seller);

        // Deduplicate multi-CURTP CKMLCR records per (bwkey, matnr), preferring CURTP='10' or seller_ccy.
        let mut ml_by_mat: BTreeMap<(String, String), &bomcad_sap_bridge::hana::HanaMaterialLedgerView> =
            BTreeMap::new();
        for ml in &fin.material_ledger {
            let ml_co = basis.topology.company_for_plant(&ml.bwkey);
            if ml_co.as_ref() != Some(&seller) || ml.standard_price_stprs <= Decimal::ZERO {
                continue;
            }
            let key = (ml.bwkey.clone(), ml.matnr.clone());
            let prefer = ml.curtp.is_empty() || ml.curtp == "10" || ml.currency == seller_ccy;
            match ml_by_mat.get(&key) {
                None => {
                    ml_by_mat.insert(key, ml);
                }
                Some(prev) => {
                    let prev_prefer =
                        prev.curtp.is_empty() || prev.curtp == "10" || prev.currency == seller_ccy;
                    if (prefer && !prev_prefer)
                        || (prefer == prev_prefer && (ml.year, ml.period) > (prev.year, prev.period))
                    {
                        ml_by_mat.insert(key, ml);
                    }
                }
            }
        }

        // Find materials manufactured/costed in seller company (CKMLHD/CKMLCR) and currently
        // held in buyer company ending inventory (`MARD` unrestricted).
        for ml in ml_by_mat.into_values() {
            if !seen_positions.insert((seller_str.clone(), buyer_str.clone(), ml.matnr.clone())) {
                continue;
            }
            let buyer_stock: Vec<_> = inv
                .stock_rows
                .iter()
                .filter(|r| {
                    r.company_code == buyer_str
                        && r.matnr == ml.matnr
                        && r.sap_table.eq_ignore_ascii_case("MARD")
                        && r.qty > Decimal::ZERO
                        && r.gl_value > Decimal::ZERO
                })
                .collect();
            let total_unsold_qty: Decimal = buyer_stock.iter().map(|r| r.qty).sum();
            let total_buyer_val: Decimal = buyer_stock.iter().map(|r| r.gl_value).sum();
            if total_unsold_qty <= Decimal::ZERO || total_buyer_val <= Decimal::ZERO {
                continue;
            }
            let buyer_ccy = buyer_stock[0].currency;
            let buyer_unit_in_buyer_ccy = total_buyer_val / total_unsold_qty;
            let ml_ccy = ml.currency;
            let transfer_unit_in_ml_ccy = if buyer_ccy == ml_ccy {
                buyer_unit_in_buyer_ccy
            } else if let Ok(rate_s_to_b) = fx_table.rate(ml_ccy, buyer_ccy, as_of)
                && rate_s_to_b > Decimal::ZERO
            {
                (buyer_unit_in_buyer_ccy / rate_s_to_b).round_dp(ml_ccy.minor_units())
            } else {
                continue;
            };
            if transfer_unit_in_ml_ccy > ml.standard_price_stprs {
                positions.push(UnrealizedIcInventoryPosition {
                    seller: seller.clone(),
                    buyer: buyer.clone(),
                    part_id: Some(PartId::from(ml.matnr.as_str())),
                    unsold_qty: total_unsold_qty,
                    transfer_unit_price: transfer_unit_in_ml_ccy,
                    seller_unit_cost: ml.standard_price_stprs,
                    seller_currency: ml_ccy,
                });
            }
        }
    }
    positions
}

async fn get_hana_finance_ledgers(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<FinanceLedgersQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection_or_404(&db, domain_keys::FINANCE_FI)?;
    let inv: HanaInventoryMmbeProjection =
        load_projection_or_404(&db, domain_keys::INVENTORY_MMBE)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_tenant_read(&principal, &co)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let from = parse_optional_date(
        query.from.as_deref(),
        fiscal_year_start_date(&basis, &co, as_of),
    )?;
    let requested_ledger = query
        .ledger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("compare");
    let active_ledger = if requested_ledger.eq_ignore_ascii_case("2L") {
        "2L"
    } else {
        "0L"
    };

    let engine = build_hana_finance_engine(&db, &basis, &co)?;
    let fx_table = build_fx_table_from_basis(&basis);
    let group_currency = basis.group_currency;
    let fyv_code = basis
        .topology
        .companies
        .get(&co)
        .map(|c| c.fiscal_year_variant.as_str())
        .unwrap_or("K4");

    let trial_balance = engine
        .trial_balance_for_ledger(&*db, &co, as_of, active_ledger)
        .map_err(map_erp_err_v2)?;
    let income_statement = engine
        .income_statement_for_ledger(&*db, &co, from, as_of, active_ledger)
        .map_err(map_erp_err_v2)?;
    let balance_sheet = engine
        .balance_sheet_for_ledger(&*db, &co, as_of, active_ledger)
        .map_err(map_erp_err_v2)?;

    let ledger_comparison = compare_ledgers_0l_vs_2l_in_currency(
        &engine,
        &*db,
        &co,
        as_of,
        group_currency,
        Some(&fx_table),
    )
    .map_err(map_erp_err_v2)?;

    let recon_filter = build_recon_filter_for_company(&db, &fin, &co);
    let open_items_fbl1n = if !recon_filter.ap_accounts.is_empty() {
        build_open_items_fbl1n_with_recon(&engine, &*db, &co, as_of, "0L", &recon_filter)
            .map_err(map_erp_err_v2)?
    } else {
        build_open_items_fbl1n(&engine, &*db, &co, as_of, "0L").map_err(map_erp_err_v2)?
    };
    let open_items_fbl5n = if !recon_filter.ar_accounts.is_empty() {
        build_open_items_fbl5n_with_recon(&engine, &*db, &co, as_of, "0L", &recon_filter)
            .map_err(map_erp_err_v2)?
    } else {
        build_open_items_fbl5n(&engine, &*db, &co, as_of, "0L").map_err(map_erp_err_v2)?
    };

    // Consolidated 0L group report across all HANA companies in dynamic group_currency (T000/FINSC_LEDGER)!
    let group_companies: Vec<CompanyCode> = basis.topology.companies.keys().cloned().collect();
    let ic_positions = derive_unrealized_ic_positions(&engine, &fin, &inv, &basis, &fx_table, as_of);
    let consolidation = if !group_companies.is_empty() {
        Some(
            consolidate_group_for_ledger_with_ic_inventory_in_currency(
                &engine,
                &*db,
                &group_companies,
                group_currency,
                &fx_table,
                from,
                as_of,
                "0L",
                &ic_positions,
            )
            .map_err(map_erp_err_v2)?,
        )
    } else {
        None
    };

    // Dynamically map differing accounts to actual ACDOCA document numbers (BELNR) instead of hardcoded refs!
    let mut doc_ref_by_acct: BTreeMap<String, String> = BTreeMap::new();
    let mut acct_ledger_docs: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for line in &fin.acdoca_lines {
        if line.rbukrs != co.as_str() || line.budat > as_of {
            continue;
        }
        let acct_disp = strip_alpha_zeros(&line.racct);
        acct_ledger_docs
            .entry(acct_disp)
            .or_default()
            .entry(line.belnr.clone())
            .or_default()
            .insert(line.rldnr.clone());
    }
    for (acct_disp, by_doc) in &acct_ledger_docs {
        // Prefer a document posted exclusively to 0L or 2L (ledger-specific adjustment), else first BELNR.
        let picked = by_doc
            .iter()
            .find(|(_, ledgers)| ledgers.len() == 1)
            .or_else(|| by_doc.iter().next())
            .map(|(belnr, _)| belnr.clone());
        if let Some(doc) = picked {
            doc_ref_by_acct.insert(acct_disp.clone(), doc);
        }
    }

    // Flattened comparison rows for ReportsCpaView.tsx
    let comparison: Vec<Value> = ledger_comparison
        .accounts
        .iter()
        .map(|row| {
            let doc_ref = if row.has_difference {
                doc_ref_by_acct
                    .get(&row.account_display)
                    .map(String::as_str)
                    .unwrap_or("")
            } else {
                ""
            };
            json!({
                "racct": row.account.as_str(),
                "account_display": row.account_display,
                "name": row.name,
                "account_type": row.account_type,
                "ledger_0l_hsl": row.leading_hsl.to_string(),
                "ledger_2l_hsl": row.parallel_hsl.to_string(),
                "delta_hsl": row.delta_hsl.to_string(),
                "ledger_0l_ksl": row.leading_ksl.to_string(),
                "ledger_2l_ksl": row.parallel_ksl.to_string(),
                "delta_ksl": row.delta_ksl.to_string(),
                "has_difference": row.has_difference,
                "doc_ref": doc_ref,
                "note": if row.has_difference {
                    "0L leading vs 2L parallel ledger treatment delta"
                } else {
                    "Matched across 0L and 2L"
                },
            })
        })
        .collect();

    // Dynamic COA classifications across all SKA1 accounts for active company + comparison accounts
    let mut coa_classifications = BTreeMap::new();
    let active_ktopl = basis
        .topology
        .companies
        .get(&co)
        .map(|c| c.chart_of_accounts.trim())
        .filter(|s| !s.is_empty());
    let ska1_recs = HanaSandboxStore::list_lineage_for_table(&db, "SKA1").unwrap_or_default();
    for rec in &ska1_recs {
        if let Some(ktopl) = active_ktopl {
            let row_ktopl = rec.raw_columns.get("KTOPL").map(|s| s.trim()).unwrap_or("");
            if !row_ktopl.is_empty() && !row_ktopl.eq_ignore_ascii_case(ktopl) {
                continue;
            }
        }
        if let Some(raw_saknr) = rec.raw_columns.get("SAKNR").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let acct = AccountCode::from(raw_saknr);
            let entry = json!({
                "account": raw_saknr,
                "account_display": strip_alpha_zeros(raw_saknr),
                "account_type": engine.coa().classify(&acct),
                "name": engine.coa().name_or_code(&acct),
            });
            coa_classifications.insert(raw_saknr.to_string(), entry.clone());
            let stripped = strip_alpha_zeros(raw_saknr);
            coa_classifications.entry(stripped).or_insert(entry);
        }
    }
    for row in &ledger_comparison.accounts {
        let entry = json!({
            "account": row.account.as_str(),
            "account_display": row.account_display,
            "account_type": row.account_type,
            "name": row.name,
        });
        coa_classifications
            .entry(row.account.as_str().to_string())
            .or_insert_with(|| entry.clone());
        coa_classifications
            .entry(row.account_display.clone())
            .or_insert(entry);
    }

    ok_v2(json!({
        "company": co.as_str(),
        "requested_ledger": requested_ledger,
        "ledger": active_ledger,
        "as_of": as_of,
        "from": from,
        "functional_currency": trial_balance.functional_currency,
        "group_currency": group_currency,
        "fiscal_year_variant": fyv_code,
        "trial_balance": trial_balance,
        "income_statement": income_statement,
        "balance_sheet": balance_sheet,
        "ledger_comparison": ledger_comparison,
        "comparison": comparison,
        "open_items_fbl1n": open_items_fbl1n,
        "open_items_fbl5n": open_items_fbl5n,
        "consolidation": consolidation,
        "unrealized_ic_positions": ic_positions,
        "coa_classifications": coa_classifications,
    }))
}

// ============================================================================
// 11. GET /tenants/{tenant}/hana/finance/gr-ir
// ============================================================================

async fn get_hana_finance_gr_ir(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<FinanceGrIrQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection_or_404(&db, domain_keys::FINANCE_FI)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_tenant_read(&principal, &co)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let engine = build_hana_finance_engine(&db, &basis, &co)?;

    // Build W2 SapRbkpHeader + SapRsegLine inputs from imported MIRO invoices
    let mut rbkp_headers = Vec::new();
    let mut rseg_lines = Vec::new();
    for inv in &fin.miro_invoices {
        if inv.bukrs != co.as_str() {
            continue;
        }
        let post_dt = inv.posting_date.unwrap_or(as_of);
        rbkp_headers.push(SapRbkpHeader {
            belnr: inv.belnr.clone(),
            gjahr: inv.gjahr,
            bukrs: CompanyCode::new(&inv.bukrs),
            lifnr: inv.lifnr.clone(),
            vendor_name: inv.vendor_name.clone(),
            budat: post_dt,
            bldat: post_dt,
            waers: inv.currency,
            rmwwr: inv.gross_amount,
            rbstat: inv.rbstat.clone(),
            zlspr: inv.zlspr.clone(),
            xblnr: format!("MIRO-{}", inv.belnr),
        });
        for line in &inv.lines {
            rseg_lines.push(SapRsegLine {
                belnr: inv.belnr.clone(),
                gjahr: inv.gjahr,
                buzei: line.buzei.clone(),
                ebeln: line.ebeln.clone(),
                ebelp: line.ebelp.clone(),
                matnr: line.matnr.clone(),
                werks: String::new(),
                invoiced_qty: line.invoiced_qty,
                invoiced_amount: line.invoiced_amount,
                po_unit_price: line.po_unit_price,
                gr_received_qty: line.gr_qty,
                spgrp: line.spgrp_price_block,
                spgrm: line.spgrm_qty_block,
                spgrt: false,
                spgrq: false,
                spgr_manual: false,
            });
        }
    }

    let miro_blocked_invoices = analyze_miro_blocks(&rbkp_headers, &rseg_lines);
    let gr_ir_aging =
        build_wrx_gr_ir_aging(&engine, &*db, &co, as_of, "0L").map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": co.as_str(),
        "ledger": "0L",
        "as_of": as_of,
        "wrx_total": format!("{} {}", gr_ir_aging.total_net_balance, gr_ir_aging.functional_currency),
        "miro_blocked_invoices": miro_blocked_invoices,
        "gr_ir_aging": gr_ir_aging,
    }))
}

// ============================================================================
// 12. GET /tenants/{tenant}/hana/finance/controlling
// ============================================================================

async fn get_hana_finance_controlling(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<FinanceControllingQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection_or_404(&db, domain_keys::FINANCE_FI)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_tenant_read(&principal, &co)?;

    let to = parse_optional_date(
        query.to.as_deref().or(query.as_of.as_deref()),
        run.as_of_date,
    )?;
    let from = parse_optional_date(
        query.from.as_deref(),
        fiscal_year_start_date(&basis, &co, to),
    )?;
    let ledger = query
        .ledger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("0L");

    let filter = ControllingPnlFilter {
        cost_center: query.cost_center.clone().filter(|s| !s.trim().is_empty()),
        profit_center: query.profit_center.clone().filter(|s| !s.trim().is_empty()),
        wbs: query.wbs.clone().filter(|s| !s.trim().is_empty()),
        product_line: query.product_line.clone().filter(|s| !s.trim().is_empty()),
        segment: query.segment.clone().filter(|s| !s.trim().is_empty()),
    };

    let engine = build_hana_finance_engine(&db, &basis, &co)?;
    let controlling_report =
        build_controlling_pnl(&engine, &*db, &co, from, to, ledger, &filter)
            .map_err(map_erp_err_v2)?;

    // Dual-book Fixed Assets resolved dynamically from T093 + ANLA/ANLC (supports 01/30 BKQ AND 32/01 NHP!)
    let mut anla_assets = Vec::new();
    let mut anlc_values = Vec::new();
    let mut resolved_book_area: Option<String> = None;
    let mut resolved_tax_area: Option<String> = None;
    let mut asset_fy: Option<i32> = None;

    // First check T093 asset_area_ledgers for company or chart mappings
    for mapping in basis.topology.asset_area_ledgers.values() {
        let matches_co = mapping.chart_or_bukrs.is_empty()
            || mapping.chart_or_bukrs.eq_ignore_ascii_case(co.as_str())
            || basis
                .topology
                .companies
                .get(&co)
                .is_some_and(|c| mapping.chart_or_bukrs.eq_ignore_ascii_case(&c.country_iso2));
        if !matches_co && !basis.topology.asset_area_ledgers.values().all(|m| {
            !m.chart_or_bukrs.eq_ignore_ascii_case(co.as_str())
        }) {
            continue;
        }
        if mapping.ledger.eq_ignore_ascii_case("0L") && resolved_book_area.is_none() {
            resolved_book_area = Some(mapping.afabe.clone());
        } else if mapping.ledger.eq_ignore_ascii_case("2L") && resolved_tax_area.is_none() {
            resolved_tax_area = Some(mapping.afabe.clone());
        }
    }

    for fa in &fin.fixed_assets {
        if fa.bukrs != co.as_str() {
            continue;
        }
        for area in &fa.areas {
            if let Some(g) = area.gjahr {
                asset_fy = Some(asset_fy.map_or(g, |prev| prev.max(g)));
            }
            if area.ledger.eq_ignore_ascii_case("0L") && resolved_book_area.is_none() {
                resolved_book_area = Some(area.afabe.clone());
            } else if (area.ledger.eq_ignore_ascii_case("2L")
                || resolved_book_area.as_deref().is_some_and(|b| b != area.afabe.as_str()))
                && resolved_tax_area.is_none()
            {
                resolved_tax_area = Some(area.afabe.clone());
            }
        }
    }
    let book_area = resolved_book_area.unwrap_or_else(|| "01".to_string());
    let tax_area = resolved_tax_area.unwrap_or_else(|| "30".to_string());
    let effective_asset_fy = asset_fy.unwrap_or_else(|| to.year());

    for fa in &fin.fixed_assets {
        if fa.bukrs != co.as_str() {
            continue;
        }
        anla_assets.push(SapAnlaAsset {
            bukrs: CompanyCode::new(&fa.bukrs),
            anln1: fa.anln1.clone(),
            anln2: fa.anln2.clone(),
            anlkl: fa.asset_class.clone(),
            txt50: fa.description.clone(),
            aktiv: fa.cap_date.unwrap_or(from),
            kostl: fa.cost_center.clone(),
            currency: fa.currency,
        });
        for area in &fa.areas {
            anlc_values.push(SapAnlcValue {
                bukrs: CompanyCode::new(&fa.bukrs),
                anln1: fa.anln1.clone(),
                anln2: fa.anln2.clone(),
                gjahr: area.gjahr.unwrap_or(effective_asset_fy),
                afabe: area.afabe.clone(),
                ledger: area.ledger.clone(),
                depreciation_key: area
                    .afasl
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| area.method_label.clone()),
                useful_life_years: area.useful_life_years.unwrap_or(0),
                kansw: area.acquisition_cost,
                answl: Decimal::ZERO,
                knafa: area.accum_depreciation,
                nafap: Decimal::ZERO,
            });
        }
    }
    let co_country = basis
        .topology
        .companies
        .get(&co)
        .map(|c| c.country_iso2.as_str())
        .unwrap_or("");
    let statutory_tax_rate = statutory_corporate_tax_rate_for_country(co_country);
    let dual_book_assets = build_dual_book_assets(
        &co,
        effective_asset_fy,
        &book_area,
        &tax_area,
        &anla_assets,
        &anlc_values,
        Some(statutory_tax_rate),
    )
    .map_err(map_erp_err_v2)?;

    // Material Ledger Actual Costing / PUP (CKMLHD / CKMLCR) — dynamic plant, fiscal year, period & CURTP!
    let plant = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            basis
                .topology
                .plants
                .values()
                .find(|p| p.company_code == co)
                .map(|p| p.plant_id.0.clone())
        })
        .or_else(|| {
            fin.material_ledger
                .iter()
                .find(|ml| basis.topology.company_for_plant(&ml.bwkey).as_ref() == Some(&co))
                .map(|ml| ml.bwkey.clone())
        })
        .or_else(|| fin.material_ledger.first().map(|ml| ml.bwkey.clone()))
        .unwrap_or_default();

    // Look up MBEW ending inventory qty for each ML material if available.
    let mbew_recs = HanaSandboxStore::list_lineage_for_table(&db, "MBEW").unwrap_or_default();
    let mut mbew_qty_map: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for rec in &mbew_recs {
        if let (Some(mat), Some(bwkey), Some(lbkum)) = (
            rec.raw_columns.get("MATNR"),
            rec.raw_columns.get("BWKEY"),
            rec.raw_columns.get("LBKUM"),
        ) && let Ok(qty) = lbkum.trim().parse::<Decimal>()
        {
            mbew_qty_map.insert((strip_alpha_zeros(mat), bwkey.trim().to_string()), qty);
        }
    }

    let plant_ml_rows: Vec<_> = fin
        .material_ledger
        .iter()
        .filter(|ml| ml.bwkey == plant)
        .collect();
    let (ml_year, ml_period) = plant_ml_rows
        .iter()
        .map(|ml| (ml.year, ml.period))
        .max()
        .unwrap_or((to.year(), to.month() as u8));

    // Select one canonical company-currency record (CURTP='10' preferred) per KALNR for build_material_ledger_pup,
    // while also exposing all raw CURTP rows (`10` Company + `30` Group) in `material_ledger_all_currencies`.
    let mut chosen_ml_by_kalnr: BTreeMap<String, &bomcad_sap_bridge::hana::HanaMaterialLedgerView> =
        BTreeMap::new();
    for ml in &plant_ml_rows {
        if ml.year != ml_year || ml.period != ml_period {
            continue;
        }
        let is_co_curtp = ml.curtp.is_empty() || ml.curtp == "10";
        match chosen_ml_by_kalnr.get(&ml.kalnr) {
            None => {
                chosen_ml_by_kalnr.insert(ml.kalnr.clone(), *ml);
            }
            Some(prev) => {
                let prev_is_co = prev.curtp.is_empty() || prev.curtp == "10";
                if is_co_curtp && !prev_is_co {
                    chosen_ml_by_kalnr.insert(ml.kalnr.clone(), *ml);
                }
            }
        }
    }

    let mut ckmlhd = Vec::new();
    let mut ckmlcr = Vec::new();
    for ml in chosen_ml_by_kalnr.into_values() {
        let ending_qty = mbew_qty_map
            .get(&(ml.matnr.clone(), ml.bwkey.clone()))
            .copied()
            .filter(|q| *q > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        ckmlhd.push(SapCkmlhdRecord {
            kalnr: ml.kalnr.clone(),
            matnr: ml.matnr.clone(),
            bwkey: ml.bwkey.clone(),
            description: ml.matnr.clone(),
        });
        ckmlcr.push(SapCkmlcrRecord {
            kalnr: ml.kalnr.clone(),
            bdatj: ml.year,
            poper: ml.period,
            curtp: if ml.curtp.is_empty() {
                "10".to_string()
            } else {
                ml.curtp.clone()
            },
            waers: ml.currency,
            vprsv: ml.vprsv.clone(),
            peinh: Decimal::ONE,
            stprs: ml.standard_price_stprs,
            // Scale per-unit PRD by ending_qty with cumulative_qty = ending_qty so
            // periodic_unit_price == STPRS + PRD and total ending actual value ties cleanly!
            prd_single_level: ml.price_diff_prd * ending_qty,
            pry_multi_level: Decimal::ZERO,
            kdm_fx_diff: Decimal::ZERO,
            ending_inventory_qty: ending_qty,
            cumulative_qty: ending_qty,
            reported_pvprs: Some(ml.actual_pup_pvprs),
        });
    }
    let material_ledger =
        build_material_ledger_pup(&plant, ml_year, ml_period, &ckmlhd, &ckmlcr, None)
            .map_err(map_erp_err_v2)?;

    // True multi-dimensional controlling_pnl grouped by actual (rcntr, prctr, wbs, zz_product_line, segment)
    // tuples from ACDOCA (zero cross-dimension `.first()` contamination!).
    #[derive(Default)]
    struct DimBucket {
        revenue: Decimal,
        cogs: Decimal,
        opex: Decimal,
    }
    let mut dim_buckets: BTreeMap<(String, String, String, String, String), DimBucket> =
        BTreeMap::new();
    for line in &fin.acdoca_lines {
        if line.rbukrs != co.as_str()
            || !line.rldnr.eq_ignore_ascii_case(ledger)
            || line.is_carryforward
            || line.budat < from
            || line.budat > to
        {
            continue;
        }
        let rcntr = line.rcntr.as_deref().map(str::trim).unwrap_or("");
        let prctr = line.prctr.as_deref().map(str::trim).unwrap_or("");
        let wbs = line.ps_posid.as_deref().map(str::trim).unwrap_or("");
        let prod_line = line.zz_product_line.as_deref().map(str::trim).unwrap_or("");
        let seg = line.segment.as_deref().map(str::trim).unwrap_or("");

        if let Some(ref f) = filter.cost_center
            && !rcntr.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.profit_center
            && !prctr.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.wbs
            && !wbs.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.product_line
            && !prod_line.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.segment
            && !seg.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if rcntr.is_empty()
            && prctr.is_empty()
            && wbs.is_empty()
            && prod_line.is_empty()
            && seg.is_empty()
        {
            continue;
        }

        let acct = AccountCode::from(line.racct.as_str());
        let acct_type = engine.coa().classify(&acct);
        match acct_type {
            AccountType::Revenue => {
                // Revenue in ACDOCA: credit is negative HSL, so revenue = -hsl
                let b = dim_buckets
                    .entry((
                        rcntr.to_string(),
                        prctr.to_string(),
                        wbs.to_string(),
                        prod_line.to_string(),
                        seg.to_string(),
                    ))
                    .or_default();
                b.revenue += -line.hsl;
            }
            AccountType::Expense => {
                let fsv = engine.coa().fsv_node(&acct).map(str::to_ascii_lowercase);
                let stripped = strip_alpha_zeros(&line.racct);
                let is_cogs = matches!(fsv.as_deref(), Some("cogs" | "variance"))
                    || stripped.starts_with('5');
                let b = dim_buckets
                    .entry((
                        rcntr.to_string(),
                        prctr.to_string(),
                        wbs.to_string(),
                        prod_line.to_string(),
                        seg.to_string(),
                    ))
                    .or_default();
                if is_cogs {
                    b.cogs += line.hsl;
                } else {
                    b.opex += line.hsl;
                }
            }
            _ => {}
        }
    }

    let controlling_pnl: Vec<Value> = dim_buckets
        .into_iter()
        .map(|((rcntr, prctr, wbs, zz_product_line, segment), b)| {
            let total_exp = b.cogs + b.opex;
            let margin = b.revenue - total_exp;
            let margin_pct = if b.revenue > Decimal::ZERO {
                format!("{}%", ((margin * Decimal::from(100)) / b.revenue).round_dp(2))
            } else {
                "—".to_string()
            };
            let dimension = if !rcntr.is_empty() {
                "cost_center"
            } else if !prctr.is_empty() {
                "profit_center"
            } else if !wbs.is_empty() {
                "wbs"
            } else if !zz_product_line.is_empty() {
                "product_line"
            } else {
                "segment"
            };
            json!({
                "dimension": dimension,
                "rcntr": rcntr,
                "prctr": prctr,
                "wbs": wbs,
                "zz_product_line": zz_product_line,
                "segment": segment,
                "revenue": b.revenue.normalize().to_string(),
                "cogs": b.cogs.normalize().to_string(),
                "opex": b.opex.normalize().to_string(),
                "margin": margin.normalize().to_string(),
                "margin_pct": margin_pct,
            })
        })
        .collect();

    let company_cost_centers: Vec<_> = basis
        .cost_centers
        .iter()
        .filter(|cc| cc.bukrs.is_empty() || cc.bukrs == co.as_str())
        .cloned()
        .collect();
    let company_wbs: Vec<_> = basis
        .wbs_elements
        .iter()
        .filter(|w| w.pbukr.is_empty() || w.pbukr == co.as_str())
        .cloned()
        .collect();

    ok_v2(json!({
        "company": co.as_str(),
        "ledger": ledger,
        "from": from,
        "to": to,
        "plant": plant,
        "controlling_pnl": controlling_pnl,
        "controlling_report": controlling_report,
        "dual_book_assets": dual_book_assets,
        "material_ledger": material_ledger,
        "material_ledger_all_currencies": plant_ml_rows,
        "cost_centers": company_cost_centers,
        "profit_centers": basis.profit_centers,
        "wbs_elements": company_wbs,
    }))
}

// ============================================================================
// 12a. GET /tenants/{tenant}/hana/finance/treasury
// ============================================================================

async fn get_hana_finance_treasury(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<TreasuryQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let _run = load_latest_run_or_404(&db)?;
    let basis: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();
    let treasury: HanaTreasuryProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::TREASURY_FI)
            .map_err(map_sap_err)?
            .unwrap_or_default();

    let company_filter = query
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(co_str) = company_filter {
        enforce_tenant_read(&principal, &CompanyCode::new(co_str))?;
    }

    let bank_statements: Vec<_> = treasury
        .bank_statements
        .iter()
        .filter(|s| company_filter.is_none_or(|c| s.bukrs.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();
    let payment_runs: Vec<_> = treasury
        .payment_runs
        .iter()
        .filter(|p| company_filter.is_none_or(|c| p.bukrs.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();
    let cash_flows: Vec<_> = treasury
        .cash_flows
        .iter()
        .filter(|f| company_filter.is_none_or(|c| f.bukrs.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();

    let ob52_periods: Vec<_> = if let Some(co_str) = company_filter {
        let opvar = basis
            .as_ref()
            .and_then(|b| b.topology.companies.get(&CompanyCode::new(co_str)))
            .map(|c| c.posting_period_variant.as_str())
            .filter(|s| !s.is_empty());
        let matched: Vec<_> = treasury
            .ob52_periods
            .iter()
            .filter(|p| {
                p.variant_or_bukrs.eq_ignore_ascii_case(co_str)
                    || opvar.is_some_and(|v| p.variant_or_bukrs.eq_ignore_ascii_case(v))
                    || p.variant_or_bukrs == "*"
            })
            .cloned()
            .collect();
        if matched.is_empty() {
            treasury.ob52_periods.clone()
        } else {
            matched
        }
    } else {
        treasury.ob52_periods.clone()
    };

    let fyv_rules: Vec<_> = if let Some(co_str) = company_filter {
        let periv = basis
            .as_ref()
            .and_then(|b| b.topology.companies.get(&CompanyCode::new(co_str)))
            .map(|c| c.fiscal_year_variant.as_str())
            .filter(|s| !s.is_empty());
        let matched: Vec<_> = treasury
            .fyv_rules
            .iter()
            .filter(|f| periv.is_some_and(|v| f.periv.eq_ignore_ascii_case(v)))
            .cloned()
            .collect();
        if matched.is_empty() {
            treasury.fyv_rules.clone()
        } else {
            matched
        }
    } else {
        treasury.fyv_rules.clone()
    };

    ok_v2(json!({
        "company": company_filter,
        "bank_statements": bank_statements,
        "payment_runs": payment_runs,
        "cash_flows": cash_flows,
        "vat_codes": treasury.vat_codes,
        "ob52_periods": ob52_periods,
        "fyv_rules": fyv_rules,
    }))
}

// ============================================================================
// 12b. GET /tenants/{tenant}/hana/finance/change-audit
// ============================================================================

/// Collects known SAP object IDs (vendors `LFB1`, customers `KNB1`, fixed assets `ANLA`,
/// FI documents `BKPF`/`ACDOCA`) scoped to `company_code` so `?company=` filters `CDHDR`/`CDPOS`
/// accurately even when `CDHDR.OBJECTID` is a vendor/customer key without an embedded `BUKRS`.
fn collect_company_object_ids(db: &TenantDb, company_code: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let target = company_code.trim();
    if target.is_empty() {
        return ids;
    }
    ids.insert(target.to_string());
    let mut insert_key = |raw: &str| {
        let t = raw.trim();
        if !t.is_empty() {
            ids.insert(t.to_string());
            ids.insert(strip_alpha_zeros(t));
        }
    };
    for (table, co_col, key_cols) in [
        ("LFB1", "BUKRS", &["LIFNR"][..]),
        ("KNB1", "BUKRS", &["KUNNR"][..]),
        ("ANLA", "BUKRS", &["ANLN1"][..]),
        ("BKPF", "BUKRS", &["BELNR"][..]),
        ("ACDOCA", "RBUKRS", &["BELNR", "LIFNR", "KUNNR"][..]),
    ] {
        for rec in HanaSandboxStore::list_lineage_for_table(db, table).unwrap_or_default() {
            let row_co = rec.raw_columns.get(co_col).map(|s| s.trim()).unwrap_or("");
            if !row_co.eq_ignore_ascii_case(target) {
                continue;
            }
            for col in key_cols {
                if let Some(val) = rec.raw_columns.get(*col) {
                    insert_key(val);
                }
            }
        }
    }
    ids
}

async fn get_hana_finance_change_audit(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<ChangeAuditQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let fallback_co = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &fallback_co)?;

    let run = load_latest_run_or_404(&db)?;
    let audit: HanaChangeAuditProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::CHANGE_AUDIT)
            .map_err(map_sap_err)?
            .unwrap_or_default();

    let company_filter = query
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(co_str) = company_filter {
        enforce_tenant_read(&principal, &CompanyCode::new(co_str))?;
    }
    let table_filter = query
        .table
        .as_deref()
        .map(normalize_sap_table_name)
        .filter(|s| !s.is_empty());
    let limit = query.limit.unwrap_or(100).clamp(1, 1000);

    let company_object_ids = company_filter.map(|c| collect_company_object_ids(&db, c));
    let masker = PiiMasker::for_sandbox(&run.sandbox_id);

    let mut filtered = Vec::new();
    for entry in &audit.changes {
        if let Some(ref tbl) = table_filter
            && normalize_sap_table_name(&entry.tabname) != *tbl
        {
            continue;
        }
        if let (Some(co_str), Some(obj_ids)) = (company_filter, &company_object_ids) {
            let oid = entry.objectid.trim();
            let oid_stripped = strip_alpha_zeros(oid);
            let matches_company = obj_ids.contains(oid)
                || obj_ids.contains(&oid_stripped)
                || oid.starts_with(co_str)
                || oid.contains(co_str);
            if !matches_company {
                continue;
            }
        }
        let mut sanitized = entry.clone();
        // Defense-in-depth PII guarantee: ensure sensitive CDPOS fields are ALWAYS masked before response!
        let fname_upper = sanitized.fname.trim().to_ascii_uppercase();
        if is_pii_field_name(&fname_upper) && !sanitized.pii_masked {
            if let Some(m) = masker.mask_value_for_field(
                "CDPOS",
                &fname_upper,
                &sanitized.value_old,
                Some(&sanitized.objectid),
            ) {
                sanitized.value_old = m;
            }
            if let Some(m) = masker.mask_value_for_field(
                "CDPOS",
                &fname_upper,
                &sanitized.value_new,
                Some(&sanitized.objectid),
            ) {
                sanitized.value_new = m;
            }
            sanitized.pii_masked = true;
        }
        filtered.push(sanitized);
    }

    let total_count = filtered.len();
    filtered.truncate(limit);

    ok_v2(json!({
        "company": company_filter,
        "table": table_filter,
        "total_count": total_count,
        "limit": limit,
        "changes": filtered,
    }))
}

// ============================================================================
// 12c. GET /tenants/{tenant}/hana/ops/wm-pm-qm
// ============================================================================

async fn get_hana_ops_wm_pm_qm(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<OpsWmPmQmQuery>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let _run = load_latest_run_or_404(&db)?;
    let ops: HanaOpsWmPmQmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::OPS_WM_PM_QM)
            .map_err(map_sap_err)?
            .unwrap_or_default();
    let mrp: HanaMrpBomProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::MRP_BOM)
            .ok()
            .flatten()
            .unwrap_or_default();
    let inv: HanaInventoryMmbeProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::INVENTORY_MMBE)
            .ok()
            .flatten()
            .unwrap_or_default();

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let wm_bins: Vec<_> = ops
        .wm_quants
        .iter()
        .filter(|q| plant_filter.is_none_or(|p| q.werks == p))
        .cloned()
        .collect();
    let pm_equipment: Vec<_> = ops
        .equipment
        .iter()
        .filter(|e| plant_filter.is_none_or(|p| e.werks == p))
        .cloned()
        .collect();
    let pm_outages: Vec<_> = ops
        .maintenance_orders
        .iter()
        .filter(|m| plant_filter.is_none_or(|p| m.werks == p))
        .cloned()
        .collect();
    let qm_notifications: Vec<_> = ops
        .quality_notifications
        .iter()
        .filter(|n| plant_filter.is_none_or(|p| n.werks == p))
        .cloned()
        .collect();
    let inspection_lots: Vec<_> = inv
        .inspection_lots
        .iter()
        .filter(|l| plant_filter.is_none_or(|p| l.werks == p))
        .cloned()
        .collect();
    let open_prs: Vec<_> = mrp
        .purchase_requisitions
        .iter()
        .filter(|pr| !pr.is_closed_or_deleted && pr.open_qty > Decimal::ZERO)
        .filter(|pr| plant_filter.is_none_or(|p| pr.werks == p))
        .cloned()
        .collect();
    let planned_orders: Vec<_> = mrp
        .planned_orders
        .iter()
        .filter(|pl| pl.qty > Decimal::ZERO)
        .filter(|pl| plant_filter.is_none_or(|p| pl.werks == p))
        .cloned()
        .collect();
    let forecast_pirs: Vec<_> = mrp
        .pir_forecasts
        .iter()
        .filter(|f| f.active && f.open_qty > Decimal::ZERO)
        .filter(|f| plant_filter.is_none_or(|p| f.werks == p))
        .cloned()
        .collect();

    ok_v2(json!({
        "plant": plant_filter,
        "wm_bins": wm_bins,
        "warehouse_bins": wm_bins,
        "pm_equipment": pm_equipment,
        "pm_outages": pm_outages,
        "maintenance_orders": pm_outages,
        "qm_notifications": qm_notifications,
        "quality_notifications": qm_notifications,
        "inspection_lots": inspection_lots,
        "open_prs": open_prs,
        "planned_orders": planned_orders,
        "forecast_pirs": forecast_pirs,
    }))
}

// ============================================================================
// 13 & 14. Engineering PLM (ECM Blast Radius, DMS RL vs IA, AUSP, MMSTA 422, REVLV Drift)
// ============================================================================

fn convert_t141_rules(plm: &HanaEngineeringPlmProjection) -> Vec<T141StatusRule> {
    if plm.plant_status_rules.is_empty() {
        return T141StatusRule::standard_sap_defaults();
    }
    plm.plant_status_rules
        .iter()
        .map(|r| T141StatusRule {
            status_code: r.mmsta.clone(),
            description: r.description.clone(),
            block_purchasing: r.blocks_procurement,
            block_production: r.blocks_production,
            block_bom: r.blocks_bom,
            block_mrp: r.blocks_procurement && r.blocks_production,
            warn_purchasing: !r.blocks_procurement && r.blocks_production,
            warn_production: false,
        })
        .collect()
}

async fn get_hana_engineering_plm(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let run = load_latest_run_or_404(&db)?;
    let plm: HanaEngineeringPlmProjection =
        load_projection_or_404(&db, domain_keys::ENGINEERING_PLM)?;
    let mrp_proj: HanaMrpBomProjection = load_projection_or_404(&db, domain_keys::MRP_BOM)?;
    let basis: HanaBasisOrgProjection = load_projection_or_404(&db, domain_keys::BASIS_ORG)?;
    let ops_opt: Option<HanaOpsWmPmQmProjection> =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::OPS_WM_PM_QM)
            .ok()
            .flatten();

    // Build dynamic MBEW standard/moving-average unit cost map per (matnr, plant) using already
    // TCURX-scaled & PEINH-normalized plant_materials first, supplemented by MBEW lineage.
    let mut std_cost_map: BTreeMap<(String, String), (Decimal, Currency)> = BTreeMap::new();
    for pm in &mrp_proj.plant_materials {
        if pm.standard_unit_cost > Decimal::ZERO {
            std_cost_map.insert(
                (pm.matnr.clone(), pm.werks.clone()),
                (pm.standard_unit_cost, pm.valuation_currency),
            );
        }
    }
    let mbew_recs = HanaSandboxStore::list_lineage_for_table(&db, "MBEW").unwrap_or_default();
    for rec in &mbew_recs {
        if let (Some(mat), Some(bwkey)) = (
            rec.raw_columns.get("MATNR"),
            rec.raw_columns.get("BWKEY"),
        ) {
            let key = (strip_alpha_zeros(mat), bwkey.trim().to_string());
            if std_cost_map.contains_key(&key) {
                continue;
            }
            let vprsv = rec
                .raw_columns
                .get("VPRSV")
                .map(|s| s.trim())
                .unwrap_or("S");
            let raw_price_str = if vprsv.eq_ignore_ascii_case("V") {
                rec.raw_columns
                    .get("VERPR")
                    .or_else(|| rec.raw_columns.get("STPRS"))
            } else {
                rec.raw_columns
                    .get("STPRS")
                    .or_else(|| rec.raw_columns.get("VERPR"))
            };
            if let Some(price_s) = raw_price_str
                && let Ok(raw_cost) = price_s.trim().parse::<Decimal>()
            {
                let peinh = rec
                    .raw_columns
                    .get("PEINH")
                    .and_then(|p| p.trim().parse::<Decimal>().ok())
                    .filter(|p| *p > Decimal::ZERO)
                    .unwrap_or(Decimal::ONE);
                let ccy = rec
                    .raw_columns
                    .get("WAERS")
                    .and_then(|w| Currency::new(w).ok())
                    .or_else(|| {
                        basis
                            .topology
                            .company_for_plant(bwkey.trim())
                            .map(|co| basis.topology.currency_for_company(&co))
                    })
                    .unwrap_or(basis.group_currency);
                let currdec = basis
                    .tcurx
                    .get(ccy.as_str())
                    .copied()
                    .unwrap_or(ccy.minor_units() as u8);
                let scale = bomcad_erp_core::tcurx_scale_factor(currdec);
                let unit_cost = ((raw_cost * scale) / peinh).round_dp(u32::from(currdec));
                std_cost_map.insert(key, (unit_cost, ccy));
            }
        }
    }

    // Look up MARA ZZ_* extensions to attach to ClassificationProfiles (e.g. ZZ_EXPORT_ECCN='2B201').
    let mara_recs = HanaSandboxStore::list_lineage_for_table(&db, "MARA").unwrap_or_default();
    let mut mara_zz: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for rec in &mara_recs {
        if !rec.zz_extensions.is_empty() {
            mara_zz.insert(rec.entity_id.clone(), rec.zz_extensions.clone());
        }
    }

    let default_plant = basis
        .topology
        .plants
        .keys()
        .next()
        .map(|p| p.0.clone())
        .unwrap_or_default();

    // 1. AENR / AEOI Cutover Blast-Radius Reports (3D GeometryDelta + live open AFKO/AFPO/RESB)
    let mut blast_radius_reports = Vec::new();
    for cm in &plm.change_masters {
        let primary_obj = cm
            .objects
            .iter()
            .find(|o| o.object_type.eq_ignore_ascii_case("MARA") || o.object_type == "41")
            .or_else(|| cm.objects.first());
        let Some(primary_obj) = primary_obj else {
            continue;
        };
        let primary_part = primary_obj.object_key.clone();
        let from_rev = primary_obj.from_rev.clone();
        let to_rev = primary_obj.to_rev.clone();

        let matching_wo = plm
            .production_orders
            .iter()
            .find(|w| !w.is_closed_or_deleted && w.matnr == primary_part)
            .or_else(|| plm.production_orders.iter().find(|w| w.matnr == primary_part));
        let plant = matching_wo
            .map(|w| w.werks.clone())
            .or_else(|| {
                mrp_proj
                    .plant_materials
                    .iter()
                    .find(|m| m.matnr == primary_part)
                    .map(|m| m.werks.clone())
            })
            .unwrap_or_else(|| default_plant.clone());
        let plant_ccy = basis
            .topology
            .company_for_plant(&plant)
            .map(|co| basis.topology.currency_for_company(&co))
            .unwrap_or(basis.group_currency);
        let (wip_unit_cost, ccy) = std_cost_map
            .get(&(primary_part.clone(), plant.clone()))
            .copied()
            .unwrap_or((Decimal::ZERO, plant_ccy));

        // Resolve replacement blank/component unit cost dynamically from WO reservations or BOM child MBEW!
        let replacement_blank_unit_cost = matching_wo
            .and_then(|wo| {
                wo.reservations
                    .iter()
                    .find_map(|r| std_cost_map.get(&(r.matnr.clone(), wo.werks.clone())).map(|(c, _)| *c))
            })
            .or_else(|| {
                mrp_proj
                    .bom_edges
                    .iter()
                    .filter(|e| e.parent_matnr == primary_part && e.werks == plant)
                    .find_map(|e| std_cost_map.get(&(e.child_matnr.clone(), plant.clone())).map(|(c, _)| *c))
            })
            .unwrap_or(Decimal::ZERO);

        let datuv = cm.datuv.unwrap_or(run.as_of_date);
        // Detect replaced & replacement BOM components linked to this AENNR from STPO edges.
        let old_bom_comp = mrp_proj
            .bom_edges
            .iter()
            .find(|e| {
                e.eco_number.as_deref() == Some(cm.aennr.as_str())
                    && e.valid_to.is_some_and(|vt| vt < datuv)
            })
            .map(|e| PartId::from(e.child_matnr.as_str()));
        let new_bom_comp = mrp_proj
            .bom_edges
            .iter()
            .find(|e| {
                e.eco_number.as_deref() == Some(cm.aennr.as_str())
                    && e.valid_from.is_some_and(|vf| vf >= datuv)
            })
            .map(|e| PartId::from(e.child_matnr.as_str()));

        let aenr = AenrChangeMaster {
            aennr: cm.aennr.clone(),
            datuv,
            aenst: cm.aenst.clone(),
            rlkey: cm.released,
            description: cm.description.clone(),
            primary_part_id: PartId::from(primary_part.as_str()),
            plant: PlantId::from(plant.as_str()),
            from_rev: from_rev.clone(),
            to_rev: to_rev.clone(),
            process_kind: ManufacturingProcessKind::SubtractiveCnc,
            currency: ccy,
            wip_unit_cost,
            replacement_blank_unit_cost,
        };

        let aeoi: Vec<AeoiObjectLink> = cm
            .objects
            .iter()
            .map(|o| {
                let is_bom = o.object_type.eq_ignore_ascii_case("STPO")
                    || o.object_type == "02";
                AeoiObjectLink {
                    aennr: cm.aennr.clone(),
                    object_type: o.object_type.clone(),
                    object_id: o.object_key.clone(),
                    old_component: if is_bom { old_bom_comp.clone() } else { None },
                    new_component: if is_bom { new_bom_comp.clone() } else { None },
                    from_rev: Some(o.from_rev.clone()),
                    to_rev: Some(o.to_rev.clone()),
                }
            })
            .collect();

        let geom_delta = GeometryDelta {
            shape_changed: cm.added_mm3 > Decimal::ZERO || cm.removed_mm3 > Decimal::ZERO,
            same_count: 0,
            remeshed_count: 0,
            moved_count: 0,
            changed_count: if cm.added_mm3 > Decimal::ZERO || cm.removed_mm3 > Decimal::ZERO {
                1
            } else {
                0
            },
            added_count: 0,
            removed_count: 0,
            changed_solids: vec![primary_part.clone()],
            moved_solids: Vec::new(),
            added_solids: Vec::new(),
            removed_solids: Vec::new(),
            remeshed_solids: Vec::new(),
            added_mm3: Some(cm.added_mm3.to_f64().unwrap_or(0.0)),
            removed_mm3: Some(cm.removed_mm3.to_f64().unwrap_or(0.0)),
            precision_mm3: 0.01,
            surface_moved_mm: 0.0,
            moved_mm: 0.0,
            mesh_mm: 0.0,
            size_before: None,
            size_after: None,
            summary_text: cm.description.clone(),
            solids: Vec::new(),
            computed_solids: 1,
            compare_ms: 0.0,
        };

        let parent_assemblies_of_part: BTreeSet<String> = mrp_proj
            .bom_edges
            .iter()
            .filter(|e| e.child_matnr == primary_part)
            .map(|e| e.parent_matnr.clone())
            .collect();

        let mut open_wos = Vec::new();
        let mut resb = Vec::new();
        for wo in &plm.production_orders {
            if wo.is_closed_or_deleted {
                continue;
            }
            let wo_impacted = wo.matnr == primary_part
                || wo.aennr.as_deref() == Some(cm.aennr.as_str())
                || wo.reservations.iter().any(|r| r.matnr == primary_part)
                || parent_assemblies_of_part.contains(&wo.matnr);
            if !wo_impacted {
                continue;
            }
            let qty_past_op: Decimal = wo
                .confirmations
                .iter()
                .map(|c| c.confirmed_yield_qty)
                .max()
                .unwrap_or(Decimal::ZERO);
            let affected_op = wo
                .confirmations
                .first()
                .and_then(|c| c.vornr.trim().parse::<u32>().ok())
                .or_else(|| {
                    wo.operations
                        .first()
                        .and_then(|op| op.vornr.trim().parse::<u32>().ok())
                })
                .or(Some(20));
            let gstrp = wo.start_date.unwrap_or(run.as_of_date);
            let gltrp = wo.finish_date.unwrap_or(gstrp);
            open_wos.push(SapOpenWorkOrder {
                aufnr: wo.aufnr.clone(),
                part_id: PartId::from(wo.matnr.as_str()),
                plant: PlantId::from(wo.werks.as_str()),
                revlv: wo.revlv.clone(),
                planned_qty: wo.qty,
                gstrp,
                gltrp,
                qty_past_affected_op: qty_past_op,
                affected_op_seq: affected_op,
                wip_unit_cost_override: None,
            });
            for (idx, r) in wo.reservations.iter().enumerate() {
                resb.push(SapOrderReservation {
                    rsnum: format!("RES-{}", wo.aufnr),
                    rspos: format!("{:04}", idx + 1),
                    aufnr: wo.aufnr.clone(),
                    component_part_id: PartId::from(r.matnr.as_str()),
                    plant: PlantId::from(wo.werks.as_str()),
                    required_qty: r.required_qty,
                    withdrawn_qty: r.withdrawn_qty,
                    required_date: gstrp,
                    component_rev: None,
                });
            }
        }

        let report = analyze_aenr_cutover_blast_radius(&aenr, &aeoi, &geom_delta, &open_wos, &resb)
            .map_err(map_erp_err_v2)?;
        blast_radius_reports.push(report);
    }

    // 2. DMS DRAW / DRAD / DRAT Supplier-Releasable Packet (preserving real DOKTL & language!)
    let dms_links: Vec<DmsDocumentLink> = plm
        .dms_documents
        .iter()
        .map(|d| DmsDocumentLink {
            dokar: d.dokar.clone(),
            doknr: d.doknr.clone(),
            dokvr: d.dokvr.clone(),
            doktl: if d.doktl.trim().is_empty() {
                "000".to_string()
            } else {
                d.doktl.clone()
            },
            dokst: d.dokst.clone(),
            description: d.description.clone(),
            linked_object_type: d.linked_object_type.clone(),
            linked_object_key: d.linked_object_key.clone(),
            file_path_or_url: None,
        })
        .collect();
    let supplier_releasable_docs: Vec<DmsDocumentLink> =
        filter_supplier_releasable_docs(&dms_links)
            .into_iter()
            .cloned()
            .collect();
    let linked_keys: BTreeSet<String> = dms_links
        .iter()
        .map(|d| d.linked_object_key.clone())
        .collect();
    let supplier_packets: Vec<_> = linked_keys
        .iter()
        .map(|k| build_supplier_document_packet(&dms_links, k))
        .collect();

    // 3. Classification Profiles (KLAH/KSSK/CABN/CAWN/AUSP + MARA ZZ_* extensions)
    let classifications: Vec<Value> = plm
        .classifications
        .iter()
        .map(|c| {
            let profile = ClassificationProfile {
                object_key: c.object_key.clone(),
                class_type: c.class_type.clone(),
                class_name: c.class_name.clone(),
                attributes: c
                    .attributes
                    .iter()
                    .map(|(k, v)| ClassificationAttribute::new(k, k, v, None))
                    .collect(),
                zz_extensions: mara_zz.get(&c.object_key).cloned().unwrap_or_default(),
            };
            let mut val = serde_json::to_value(&profile).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("allowed_values".into(), json!(c.allowed_values));
            }
            val
        })
        .collect();

    // 4. Cross-Plant MARC.REVLV Drift Detection
    let plant_revs: Vec<PlantRevisionSnapshot> = plm
        .material_plant_statuses
        .iter()
        .map(|s| PlantRevisionSnapshot {
            part_id: PartId::from(s.matnr.as_str()),
            plant: PlantId::from(s.werks.as_str()),
            revlv: s.revlv.clone(),
            mmsta: if s.mmsta.trim().is_empty() {
                None
            } else {
                Some(s.mmsta.clone())
            },
            mmstd: s.mmstd,
        })
        .collect();
    let revlv_drift_findings = detect_cross_plant_revlv_drift(&plant_revs);

    // 5. QMEL / QMFE Quality Notifications surfaced directly in PLM view
    let quality_notifications = ops_opt
        .map(|o| o.quality_notifications)
        .unwrap_or_default();

    let primary_report = blast_radius_reports.first();
    ok_v2(json!({
        "aennr": primary_report.map(|r| r.aennr.as_str()).unwrap_or(""),
        "datuv": primary_report.map(|r| r.datuv),
        "primary_blast_radius": primary_report,
        "blast_radius_reports": blast_radius_reports,
        "dms_documents": dms_links,
        "dms_documents_detail": plm.dms_documents,
        "supplier_releasable_docs": supplier_releasable_docs,
        "supplier_packets": supplier_packets,
        "classifications": classifications,
        "quality_notifications": quality_notifications,
        "production_orders": plm.production_orders,
        "material_plant_statuses": plm.material_plant_statuses,
        "plant_status_rules": convert_t141_rules(&plm),
        "revlv_drift_findings": revlv_drift_findings,
    }))
}

async fn post_hana_engineering_validate_order(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let req: ValidatePlantOrderBody = parse_json_body(&body)?;
    let material = strip_alpha_zeros(req.material.trim());
    let plant = req.plant.trim().to_string();
    if material.is_empty() || plant.is_empty() {
        return Err(ApiV2Err::validation("material and plant are required"));
    }

    let run = load_latest_run_or_404(&db)?;
    let as_of = parse_optional_date(req.as_of.as_deref(), run.as_of_date)?;
    let plm: HanaEngineeringPlmProjection =
        load_projection_or_404(&db, domain_keys::ENGINEERING_PLM)?;
    let t141_rules = convert_t141_rules(&plm);

    let action = match req
        .order_type
        .as_deref()
        .unwrap_or("PO")
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "WO" | "WORK_ORDER" | "PRODUCTION_ORDER" => PlantOrderAction::WorkOrder,
        "SO" | "SALES_ORDER" => PlantOrderAction::SalesOrder,
        "MRP" | "MRP_PLANNING" => PlantOrderAction::MrpPlanning,
        _ => PlantOrderAction::PurchaseOrder,
    };

    let status_row = plm
        .material_plant_statuses
        .iter()
        .find(|s| strip_alpha_zeros(&s.matnr) == material && s.werks == plant);

    let (mstae, mmsta, mmstd, status_desc) = match status_row {
        Some(row) => (
            Some(row.mstae.as_str()),
            Some(row.mmsta.as_str()),
            row.mmstd,
            row.status_description.clone(),
        ),
        None => (None, None, None, String::new()),
    };

    match validate_plant_material_status_for_action(
        mstae,
        mmsta,
        &t141_rules,
        action,
        mmstd,
        Some(as_of),
    ) {
        Ok(res) => ok_v2(json!({
            "allowed": res.allowed,
            "material": material,
            "plant": plant,
            "order_type": req.order_type.unwrap_or_else(|| "PO".into()),
            "qty": req.qty,
            "as_of": as_of,
            "active_mstae": res.active_mstae,
            "active_mmsta": res.active_mmsta,
            "warnings": res.warnings,
        })),
        Err(err) => Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PLANT_MATERIAL_BLOCKED",
            message: err.to_string(),
            details: json!({
                "allowed": false,
                "material": material,
                "plant": plant,
                "order_type": req.order_type.unwrap_or_else(|| "PO".into()),
                "mstae": mstae.unwrap_or(""),
                "mmsta": mmsta.unwrap_or(""),
                "mmstd": mmstd,
                "status_description": status_desc,
            }),
        }),
    }
}

// ============================================================================
// 15 & 16. Live Compare vs HANA Source (GET + POST) & Full 3-Store Reset Snapshot
// ============================================================================

/// Extracts `(company_code, table_group)` dynamically from a [`SourceParityCheck`] metric label
/// (zero hardcoded `"1000"`/`"2000"`/`"3000"` company codes!).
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

async fn run_hana_compare_source_inner(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    meta: &HanaRunMetadata,
    override_req: Option<HanaCompareSourceBody>,
) -> Result<Value, ApiV2Err> {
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
                let source = build_bkq_sqlite_source().map_err(map_sap_err)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &source)
                    .map_err(map_sap_err)?;
                (rep, true, None)
            }
            "sqlite" | "sqlite_mirror" => {
                let raw_path = req
                    .source_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ApiV2Err::validation("source_path is required for source_kind='sqlite'")
                    })?;
                let confined = confine_hana_host_path(state, tenant, raw_path)?;
                let source =
                    SqliteHanaMirrorSource::open_read_only(&confined).map_err(map_sap_err)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &source)
                    .map_err(map_sap_err)?;
                (rep, true, None)
            }
            "csv_dir" | "csv-dir" | "csv_export_dir" => {
                let raw_path = req
                    .source_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ApiV2Err::validation("source_path is required for source_kind='csv_dir'")
                    })?;
                let confined = confine_hana_host_path(state, tenant, raw_path)?;
                let source = HanaCsvExportDirSource::open(&confined).map_err(map_sap_err)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &source)
                    .map_err(map_sap_err)?;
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
                        ApiV2Err::validation(
                            "url or connection_url is required for source_kind='http_sql'",
                        )
                    })?;
                let mut http_src = HanaHttpSqlSource::new(url).map_err(map_sap_err)?;
                if let Some(ref sc) = schema_opt {
                    http_src = http_src.with_schema(sc).map_err(map_sap_err)?;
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
                let snapshot = http_src
                    .snapshot_to_memory_source(Some(mandt))
                    .await
                    .map_err(map_sap_err)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &snapshot)
                    .map_err(map_sap_err)?;
                (rep, true, None)
            }
            "postgres" | "postgresql" | "pg" | "postgres_mirror" => {
                let conn_str = req
                    .connection_url
                    .as_deref()
                    .or(req.url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ApiV2Err::validation(
                            "connection_url is required for source_kind='postgres'",
                        )
                    })?;
                let pg_schema = schema_opt.unwrap_or_else(|| "public".to_string());
                let mut pg = PostgresHanaMirrorSource::connect(conn_str, &pg_schema)
                    .await
                    .map_err(map_sap_err)?;
                let snapshot = pg
                    .snapshot_to_memory_source(Some(mandt))
                    .await
                    .map_err(map_sap_err)?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &snapshot)
                    .map_err(map_sap_err)?;
                (rep, true, None)
            }
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported compare source_kind '{other}'; expected postgres, http_sql, sqlite, csv_dir, or bkq_fixture"
                )));
            }
        }
    } else if let Some(locator) = meta.source_locator.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if locator == "bkq_fixture" {
            let source = build_bkq_sqlite_source().map_err(map_sap_err)?;
            let rep =
                HanaSandboxStore::compare_vs_source_live(db, &source).map_err(map_sap_err)?;
            (rep, true, None)
        } else if let Some(raw_path) = locator.strip_prefix("sqlite://") {
            match confine_hana_host_path(state, tenant, raw_path)
                .ok()
                .filter(|p| p.exists())
                .and_then(|p| SqliteHanaMirrorSource::open_read_only(&p).ok())
            {
                Some(source) => {
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &source)
                        .map_err(map_sap_err)?;
                    (rep, true, None)
                }
                None => {
                    let rep = HanaSandboxStore::compare_vs_source(db).map_err(map_sap_err)?;
                    (
                        rep,
                        false,
                        Some("Persisted SQLite source not mounted; compared against live TenantDb vs baseline".into()),
                    )
                }
            }
        } else if let Some(raw_path) = locator.strip_prefix("csv_dir://") {
            match confine_hana_host_path(state, tenant, raw_path)
                .ok()
                .filter(|p| p.is_dir())
                .and_then(|p| HanaCsvExportDirSource::open(&p).ok())
            {
                Some(source) => {
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &source)
                        .map_err(map_sap_err)?;
                    (rep, true, None)
                }
                None => {
                    let rep = HanaSandboxStore::compare_vs_source(db).map_err(map_sap_err)?;
                    (
                        rep,
                        false,
                        Some("Persisted CSV export directory not mounted; compared against live TenantDb vs baseline".into()),
                    )
                }
            }
        } else if let Some(url) = locator.strip_prefix("http_sql://") {
            let live_attempt = async {
                let mut http_src = HanaHttpSqlSource::new(url)?;
                if let Some(ref sc) = meta.source_schema {
                    http_src = http_src.with_schema(sc)?;
                }
                let snapshot = http_src.snapshot_to_memory_source(Some(&run.mandt)).await?;
                HanaSandboxStore::compare_vs_source_live(db, &snapshot)
            }
            .await;
            match live_attempt {
                Ok(rep) => (rep, true, None),
                Err(_) => {
                    let rep = HanaSandboxStore::compare_vs_source(db).map_err(map_sap_err)?;
                    (
                        rep,
                        false,
                        Some("HTTP SQL live re-query requires credentials via POST /hana/compare-source; compared live TenantDb vs baseline".into()),
                    )
                }
            }
        } else {
            let rep = HanaSandboxStore::compare_vs_source(db).map_err(map_sap_err)?;
            let note = if locator.starts_with("postgres://") {
                Some("PostgreSQL credentials are not persisted in SQLite; POST /hana/compare-source with connection_url for live PostgreSQL re-query".into())
            } else {
                None
            };
            (rep, false, note)
        }
    } else {
        let rep = HanaSandboxStore::compare_vs_source(db).map_err(map_sap_err)?;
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

async fn get_hana_compare_source(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let meta = load_latest_run_meta_or_404(&db)?;
    let payload = run_hana_compare_source_inner(&state, &tenant, &db, &meta, None).await?;
    ok_v2(payload)
}

async fn post_hana_compare_source(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    enforce_tenant_read(&principal, &company)?;

    let req: Option<HanaCompareSourceBody> = if body.is_empty() {
        None
    } else {
        Some(parse_json_body(&body)?)
    };
    let meta = load_latest_run_meta_or_404(&db)?;
    let payload = run_hana_compare_source_inner(&state, &tenant, &db, &meta, req).await?;
    ok_v2(payload)
}

async fn post_hana_reset_snapshot(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_actor(principal.is_agent)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, None)?;
    crate::v2::ops_routes::enforce_tenant_write_any(
        &principal,
        &company,
        None,
        &[
            Permission::ManageFinanceMaster,
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
    )?;

    let _run = load_latest_run_or_404(&db)?;
    let reset_report =
        HanaSandboxStore::reset_to_snapshot_detailed(&db).map_err(map_sap_err)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "event_type": "hana.sandbox.snapshot_reset",
            "tenant": tenant,
            "reverted_delta_count": reset_report.reverted_delta_count,
            "reverted_event_count": reset_report.reverted_event_count,
            "restored_master_rows": reset_report.restored_master_rows,
            "restored_domain_projections": reset_report.restored_domain_projections,
            "local_delta_count": 0,
            "timestamp": Utc::now().to_rfc3339(),
        }),
    );

    ok_v2(json!({
        "reset": true,
        "reverted_delta_count": reset_report.reverted_delta_count,
        "reverted_event_count": reset_report.reverted_event_count,
        "restored_master_rows": reset_report.restored_master_rows,
        "restored_domain_projections": reset_report.restored_domain_projections,
        "local_delta_count": 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, header};
    use bomcad_auth::{AuthMode, CorsPolicy};
    use bomcad_sap_bridge::hana::{
        HanaInspectionLot, HanaStockBucketRow, SapCompanyInfo, SapFyvDefinition,
        SapFyvPeriodRule, SapOrgTopology, write_nhp_sqlite_fixture,
    };
    use tower::ServiceExt;

    use crate::v2::v2_router;

    #[test]
    fn parity_metric_parser_handles_arbitrary_company_codes() {
        assert_eq!(
            parse_parity_metric_metadata("ACDOCA 0L:DE10 GL Debit Parity (Live Source)"),
            ("DE10".to_string(), "ACDOCA")
        );
        assert_eq!(
            parse_parity_metric_metadata("ACDOCA 2L:NO10 GL Debit Parity (Baseline)"),
            ("NO10".to_string(), "ACDOCA")
        );
        assert_eq!(
            parse_parity_metric_metadata("Stock On-Hand Qty Company US10 (Live Source)"),
            ("US10".to_string(), "MMBE")
        );
        assert_eq!(
            parse_parity_metric_metadata("EKPO Active Purchase Orders (NOK, Live Source)"),
            ("GROUP".to_string(), "EKPO")
        );
        assert_eq!(
            parse_parity_metric_metadata("VBAP Active Sales Orders (EUR, Live Source)"),
            ("GROUP".to_string(), "VBAP")
        );
    }

    #[test]
    fn sanitize_http_url_strips_embedded_credentials() {
        assert_eq!(
            sanitize_http_url_for_locator("https://svc_ro:s3cr3t@hana-proxy.internal:8443/sql/"),
            "https://hana-proxy.internal:8443/sql"
        );
        assert_eq!(
            sanitize_http_url_for_locator("http://localhost:9000/query"),
            "http://localhost:9000/query"
        );
    }

    #[test]
    fn batch_expiry_records_split_clabs_cinsm_cspem_and_qave_rejections() {
        let mk = |batch: &str, bucket_kind: &str, qty: i64, nettable: bool| HanaStockBucketRow {
            company_code: "DE10".into(),
            plant: "DE11".into(),
            sloc: "0001".into(),
            matnr: "NHP-SEAL".into(),
            bucket_kind: bucket_kind.into(),
            special_stock_ind: "BATCH".into(),
            partner_or_order_ref: None,
            batch: Some(batch.into()),
            vfdat: NaiveDate::from_ymd_opt(2027, 1, 1),
            expired: false,
            nettable_for_mrp: nettable,
            qty: Decimal::from(qty),
            uom: "EA".into(),
            gl_account: "1400".into(),
            gl_value: Decimal::from(qty * 10),
            currency: Currency::EUR,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MCHB".into(),
            sap_key: format!("DE11/0001/{batch}"),
        };
        let inv = HanaInventoryMmbeProjection {
            as_of_date: NaiveDate::from_ymd_opt(2026, 6, 15),
            stock_rows: vec![
                mk("B-OK", "unrestricted", 40, true),
                mk("B-OK", "quarantine", 12, false),
                mk("B-OK", "blocked", 5, false),
                mk("B-REJ", "unrestricted", 15, true),
            ],
            inspection_lots: vec![HanaInspectionLot {
                prueflos: "8900001".into(),
                werks: "DE11".into(),
                matnr: "NHP-SEAL".into(),
                lot_qty: Decimal::from(15),
                uom: "EA".into(),
                status: "UD".into(),
                usage_decision: Some("R1".into()),
                charg: Some("B-REJ".into()),
                ebeln: None,
                lifnr: None,
                aufnr: None,
                jest_statuses: Vec::new(),
            }],
        };

        let records = build_batch_expiry_records(&inv, Some("DE11"), None);
        assert_eq!(records.len(), 2);
        let ok = records.iter().find(|r| r.batch_id == "B-OK").expect("B-OK");
        assert_eq!(ok.unrestricted_qty, Decimal::from(40));
        assert_eq!(ok.quality_qty, Decimal::from(12));
        assert_eq!(ok.blocked_qty, Decimal::from(5));

        let rej = records.iter().find(|r| r.batch_id == "B-REJ").expect("B-REJ");
        assert_eq!(rej.unrestricted_qty, Decimal::ZERO);
        assert_eq!(rej.blocked_qty, Decimal::from(15));
    }

    #[test]
    fn resolve_fyv_and_start_date_supports_t009_v3_april_march() {
        let mut topo = SapOrgTopology::default();
        topo.companies.insert(
            CompanyCode::new("DE10"),
            SapCompanyInfo {
                company_code: CompanyCode::new("DE10"),
                legal_name: "Nordhavn Germany GmbH".into(),
                city: "Hamburg".into(),
                country_iso2: "DE".into(),
                currency: Currency::EUR,
                chart_of_accounts: "SKR04".into(),
                fiscal_year_variant: "V3".into(),
                posting_period_variant: "DE10".into(),
                credit_control_area: "NHP1".into(),
            },
        );
        topo.fyv_definitions.insert(
            "V3".into(),
            SapFyvDefinition {
                periv: "V3".into(),
                is_calendar_year: false,
                regular_periods: 12,
                special_periods: 4,
                description: "April to March".into(),
                period_rules: vec![SapFyvPeriodRule {
                    calendar_month: 4,
                    calendar_day: 30,
                    fiscal_period: 1,
                    year_shift: 1,
                }],
            },
        );
        let basis = HanaBasisOrgProjection {
            mandt: "300".into(),
            as_of_date: NaiveDate::from_ymd_opt(2026, 6, 15).expect("valid date"),
            topology: topo,
            tcurx: BTreeMap::new(),
            fx_rates: Vec::new(),
            client_info: None,
            ledgers: Vec::new(),
            group_currency: Currency::new("NOK").expect("NOK"),
            cost_centers: Vec::new(),
            profit_centers: Vec::new(),
            wbs_elements: Vec::new(),
        };
        let co = CompanyCode::new("DE10");
        assert_eq!(
            resolve_fyv_for_company(&basis, &co),
            FiscalYearVariant::CustomT009 {
                variant_code: "V3".into(),
                month_shift: -3,
                special_periods: 4,
            }
        );
        assert_eq!(
            fiscal_year_start_date(&basis, &co, NaiveDate::from_ymd_opt(2026, 6, 15).expect("valid date")),
            NaiveDate::from_ymd_opt(2026, 4, 1).expect("valid date")
        );
        assert_eq!(
            fiscal_year_start_date(&basis, &co, NaiveDate::from_ymd_opt(2027, 2, 15).expect("valid date")),
            NaiveDate::from_ymd_opt(2026, 4, 1).expect("valid date")
        );
    }

    async fn call_json(
        app: &Router,
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut req_builder = Request::builder().method(method).uri(uri);
        if let Some(c) = cookie {
            req_builder = req_builder.header(header::COOKIE, c);
        }
        let body_bytes = match body {
            Some(v) => {
                req_builder = req_builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).expect("serialize body"))
            }
            None => Body::empty(),
        };
        let req = req_builder.body(body_bytes).expect("request");
        let resp = app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let raw = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
        let parsed: Value = serde_json::from_slice(&raw).unwrap_or_else(|e| {
            panic!("invalid JSON for {uri} ({status}): {e}: {}", String::from_utf8_lossy(&raw))
        });
        (status, headers, parsed)
    }

    #[tokio::test]
    async fn production_nhp_mandt300_routes_end_to_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = Arc::new(
            V2State::open_with_cors(
                tmp.path(),
                Some(AuthMode::MultiUser),
                CorsPolicy::for_local_port(3480),
            )
            .expect("open V2State"),
        );
        let app = v2_router(state.clone());

        // Register admin & login
        let (st, _, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/register",
            None,
            Some(&json!({
                "email": "admin@nordhavn.test",
                "password": "StrongPassword!2026",
                "display_name": "Ingrid Solberg"
            })),
        )
        .await;
        assert!(st == StatusCode::OK || st == StatusCode::CREATED, "register status {st}");

        let (st, hdrs, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/login",
            None,
            Some(&json!({
                "email": "admin@nordhavn.test",
                "password": "StrongPassword!2026"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let cookie = hdrs
            .get(header::SET_COOKIE)
            .expect("Set-Cookie")
            .to_str()
            .expect("cookie utf8")
            .split(';')
            .next()
            .expect("cookie kv")
            .trim()
            .to_string();

        let tenant = "nordhavn-nhp";
        let (st, _, create_resp) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            Some(&cookie),
            Some(&json!({
                "slug": tenant,
                "legal_name": "Nordhavn Marine Propulsion (NHP)",
                "currency": "NOK"
            })),
        )
        .await;
        assert!(st == StatusCode::OK || st == StatusCode::CREATED, "{create_resp}");

        // Write NHP MANDT=300 SAPHANADB.* SQLite mirror into tenant vault
        let nhp_mirror = state
            .tenants
            .tenant_dir(tenant)
            .expect("tenant dir")
            .join("nhp_mirror.sqlite");
        write_nhp_sqlite_fixture(&nhp_mirror, Some("SAPHANADB")).expect("write NHP mirror");

        // C10: "hdb" source_kind is cleanly rejected with HTTP 400
        let (st_hdb, _, _) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/{tenant}/hana/import"),
            Some(&cookie),
            Some(&json!({ "source_kind": "hdb", "mandt": "300" })),
        )
        .await;
        assert!(
            st_hdb == StatusCode::BAD_REQUEST || st_hdb == StatusCode::UNPROCESSABLE_ENTITY,
            "expected 400 or 422 for unsupported hdb source_kind, got {st_hdb}"
        );

        // Import NHP MANDT=300 mirror via POST /hana/import
        let (st_imp, _, imp_resp) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/{tenant}/hana/import"),
            Some(&cookie),
            Some(&json!({
                "source_kind": "sqlite",
                "source_path": nhp_mirror.to_string_lossy(),
                "schema": "SAPHANADB",
                "mandt": "300",
                "as_of_date": "2026-06-15",
                "mask_pii": true,
                "commit": true
            })),
        )
        .await;
        assert_eq!(st_imp, StatusCode::OK, "{imp_resp}");
        assert_eq!(imp_resp["data"]["mandt"], "300");

        // T3: GET /hana/coverage returns bounded 100-row cap on ZNH_THRUSTER_SPEC (120 rows) + GDPR exclusions + real companies
        let (st_cov, _, cov_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/coverage"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_cov, StatusCode::OK, "{cov_resp}");
        let cov = &cov_resp["data"];
        assert_eq!(cov["mandt"], "300");
        assert_eq!(cov["source_schema"], "SAPHANADB");
        assert_eq!(cov["group_currency"], "EUR");
        let companies = cov["companies"].as_array().expect("companies");
        assert!(companies.iter().any(|c| c == "DE10"));
        assert!(companies.iter().any(|c| c == "NO10"));
        assert!(companies.iter().any(|c| c == "US10"));
        assert!(
            !cov["tables_excluded_gdpr"]
                .as_array()
                .expect("gdpr")
                .is_empty(),
            "GDPR HR/security tables must be transparently excluded: {cov}"
        );
        let znh = cov["custom_tables"]
            .as_array()
            .expect("custom_tables")
            .iter()
            .find(|t| t["sap_table"] == "ZNH_THRUSTER_SPEC")
            .expect("ZNH_THRUSTER_SPEC in custom_tables");
        assert_eq!(znh["rows_truncated"], true);
        assert_eq!(znh["rows"].as_array().expect("inline rows").len(), 100);
        assert_eq!(znh["total_rows"].as_u64(), Some(120));

        // T3: Paginated custom table endpoint fetches remaining 20 rows beyond inline cap
        let (st_pg, _, pg_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/custom-tables/ZNH_THRUSTER_SPEC?limit=50&offset=100"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_pg, StatusCode::OK, "{pg_resp}");
        assert_eq!(pg_resp["data"]["total_rows"].as_u64(), Some(120));
        assert_eq!(pg_resp["data"]["rows"].as_array().expect("page rows").len(), 20);

        // C4: Both GET and POST /hana/compare-source query live SQLite source with dynamic DE10 labels
        let (st_cg, _, cmp_get) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/compare-source"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_cg, StatusCode::OK, "{cmp_get}");
        assert_eq!(cmp_get["data"]["live_source_queried"], true);
        assert_eq!(cmp_get["data"]["ingestion_variance_zero"], true);
        let checksums = cmp_get["data"]["checksums"].as_array().expect("checksums");
        assert!(checksums.iter().any(|c| c["company"] == "DE10"));
        assert!(!checksums.iter().any(|c| c["company"] == "2000"));

        let (st_cp, _, cmp_post) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/{tenant}/hana/compare-source"),
            Some(&cookie),
            Some(&json!({
                "source_kind": "sqlite",
                "source_path": nhp_mirror.to_string_lossy(),
                "mandt": "300"
            })),
        )
        .await;
        assert_eq!(st_cp, StatusCode::OK, "{cmp_post}");
        assert_eq!(cmp_post["data"]["live_source_queried"], true);
        assert_eq!(cmp_post["data"]["ingestion_variance_zero"], true);

        // Sales SD surfaces VBRK/VBRP billing_docs, FPLA/FPLT billing_plans & KNVV/KNVP customer_sales_areas
        let (st_sd, _, sd_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/sales/orders"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_sd, StatusCode::OK, "{sd_resp}");
        assert!(!sd_resp["data"]["billing_docs"].as_array().expect("billing_docs").is_empty());
        assert!(!sd_resp["data"]["billing_plans"].as_array().expect("billing_plans").is_empty());
        assert!(
            !sd_resp["data"]["customer_sales_areas"]
                .as_array()
                .expect("customer_sales_areas")
                .is_empty()
        );

        // MRP plan feeds live open POs, WOs, PRs, PLAF, PIRs, RESB & in-transit stock
        let (st_mrp, _, mrp_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/mrp/plan?as_of=2026-06-15"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_mrp, StatusCode::OK, "{mrp_resp}");
        assert!(!mrp_resp["data"]["open_purchase_orders"].as_array().expect("open POs").is_empty());
        assert!(!mrp_resp["data"]["open_work_orders"].as_array().expect("open WOs").is_empty());
        assert!(
            !mrp_resp["data"]["open_purchase_requisitions"]
                .as_array()
                .expect("open PRs")
                .is_empty()
        );
        assert!(!mrp_resp["data"]["open_planned_orders"].as_array().expect("PLAF").is_empty());
        assert!(!mrp_resp["data"]["pir_forecasts"].as_array().expect("PIR").is_empty());
        assert!(!mrp_resp["data"]["wo_reservations"].as_array().expect("RESB").is_empty());
        assert!(!mrp_resp["data"]["in_transit_stock"].as_array().expect("in-transit").is_empty());

        // Finance Ledgers: V3 FYV, EUR group currency, SKB1.MITKZ dynamic recon
        let (st_fi, _, fi_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/finance/ledgers?company=DE10&as_of=2026-06-15"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_fi, StatusCode::OK, "{fi_resp}");
        assert_eq!(fi_resp["data"]["group_currency"], "EUR");
        assert_eq!(fi_resp["data"]["fiscal_year_variant"], "V3");
        assert_eq!(fi_resp["data"]["from"], "2026-04-01");

        // Finance Controlling: T093 Area 32 vs 01, GJAHR=2027, multi-CURTP ML, tuple-keyed P&L
        let (st_co, _, co_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/finance/controlling?company=DE10&as_of=2026-06-15"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_co, StatusCode::OK, "{co_resp}");
        assert_eq!(co_resp["data"]["dual_book_assets"]["book_area"], "32");
        assert_eq!(co_resp["data"]["dual_book_assets"]["tax_area"], "01");
        assert!(
            !co_resp["data"]["dual_book_assets"]["assets"]
                .as_array()
                .expect("assets")
                .is_empty()
        );
        assert!(
            !co_resp["data"]["material_ledger"]["materials"]
                .as_array()
                .expect("ML materials")
                .is_empty()
        );

        // Section 5 New Route 1: GET /hana/finance/treasury
        let (st_tr, _, tr_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/finance/treasury?company=DE10"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_tr, StatusCode::OK, "{tr_resp}");
        assert!(!tr_resp["data"]["bank_statements"].as_array().expect("bank_statements").is_empty());
        assert!(!tr_resp["data"]["payment_runs"].as_array().expect("payment_runs").is_empty());
        assert!(!tr_resp["data"]["cash_flows"].as_array().expect("cash_flows").is_empty());
        assert!(!tr_resp["data"]["vat_codes"].as_array().expect("vat_codes").is_empty());
        assert!(!tr_resp["data"]["ob52_periods"].as_array().expect("ob52_periods").is_empty());
        assert!(!tr_resp["data"]["fyv_rules"].as_array().expect("fyv_rules").is_empty());

        // Section 5 New Route 2: GET /hana/finance/change-audit (company scoped + PII masked!)
        let (st_ca, _, ca_de) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/finance/change-audit?company=DE10&limit=50"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_ca, StatusCode::OK, "{ca_de}");
        let changes_de = ca_de["data"]["changes"].as_array().expect("changes");
        assert!(!changes_de.is_empty(), "expected LFB1-linked vendor change for DE10: {ca_de}");
        assert!(
            changes_de.iter().any(|c| c["fname"] == "ZTERM" && c["value_new"] == "NT45"),
            "non-PII ZTERM change must stay readable: {ca_de}"
        );
        assert!(
            changes_de.iter().all(|c| c["pii_masked"] == true || c["fname"] != "IBAN"),
            "IBAN change must be PII masked: {ca_de}"
        );
        let ca_raw_str = ca_de.to_string();
        assert!(!ca_raw_str.contains("DE89370400440532013000"), "raw old IBAN leaked in change-audit");
        assert!(!ca_raw_str.contains("DE12500105170648489890"), "raw new IBAN leaked in change-audit");

        let (st_ca_us, _, ca_us) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/finance/change-audit?company=US10&limit=50"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_ca_us, StatusCode::OK, "{ca_us}");
        assert!(
            ca_us["data"]["changes"].as_array().expect("us changes").is_empty(),
            "vendor 0002000200 is not in US10 LFB1: {ca_us}"
        );

        // Section 5 New Route 3: GET /hana/ops/wm-pm-qm
        let (st_ops, _, ops_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/ops/wm-pm-qm?plant=DE11"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_ops, StatusCode::OK, "{ops_resp}");
        assert!(!ops_resp["data"]["wm_bins"].as_array().expect("wm_bins").is_empty());
        assert!(!ops_resp["data"]["pm_equipment"].as_array().expect("pm_equipment").is_empty());
        assert!(!ops_resp["data"]["pm_outages"].as_array().expect("pm_outages").is_empty());
        assert!(!ops_resp["data"]["qm_notifications"].as_array().expect("qm_notifications").is_empty());
        assert!(!ops_resp["data"]["open_prs"].as_array().expect("open_prs").is_empty());
        assert!(!ops_resp["data"]["planned_orders"].as_array().expect("planned_orders").is_empty());
        assert!(!ops_resp["data"]["forecast_pirs"].as_array().expect("forecast_pirs").is_empty());

        // Engineering PLM: QMEL/QMFE, DRAW.DOKTL='001', CAWN allowed_values, closed TECO WO excluded
        let (st_plm, _, plm_resp) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{tenant}/hana/engineering/plm"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_plm, StatusCode::OK, "{plm_resp}");
        assert!(
            !plm_resp["data"]["quality_notifications"]
                .as_array()
                .expect("QMEL")
                .is_empty()
        );
        assert!(
            plm_resp["data"]["dms_documents"]
                .as_array()
                .expect("dms_documents")
                .iter()
                .any(|d| d["doktl"] == "001"),
            "expected real DRAW.DOKTL='001': {plm_resp}"
        );

        // Full 3-store POST /hana/reset-snapshot returns detailed rollback fields
        let (st_rst, _, rst_resp) = call_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/{tenant}/hana/reset-snapshot"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(st_rst, StatusCode::OK, "{rst_resp}");
        assert_eq!(rst_resp["data"]["reset"], true);
        assert!(rst_resp["data"].get("reverted_event_count").is_some());
        assert!(rst_resp["data"].get("restored_master_rows").is_some());
        assert!(rst_resp["data"].get("restored_domain_projections").is_some());
    }
}
