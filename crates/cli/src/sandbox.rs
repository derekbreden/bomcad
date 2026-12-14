//! CLI subcommands for SAP HANA SQL production sandbox import and day-2 inspection.
//!
//! Commands:
//! - `bomcad sandbox hana-import <source> --tenant <slug> [--workspace <dir>] [--mandt 100] [--source-type auto|sqlite|postgres|http|csv-dir|bkq-demo] [--schema SAPHANADB] [--fiscal-year-from 2026] [--exclude-tables TBL1,TBL2] [--allow-gdpr-sensitive-tables] [--basic-auth-user U --basic-auth-pass P | --bearer-token TOK] [--chunk-size 5000] [--mask-pii] [--pii-key KEY] [--as-of 2026-06-15] [--commit] [--json]`
//! - `bomcad sandbox hana-coverage --tenant <slug> [--workspace <dir>] [--json]`
//! - `bomcad sandbox hana-compare --tenant <slug> [--workspace <dir>] [--source <override>] [--source-type auto|...] [--schema SAPHANADB] [--json]`
//! - `bomcad sandbox hana-reset --tenant <slug> [--workspace <dir>] [--json]`
//! - `bomcad sandbox hana-lineage --tenant <slug> --entity <kind> --id <id> [--workspace <dir>] [--json]`
//! - `bomcad sandbox hana-search --tenant <slug> --query <q> [--limit 100] [--workspace <dir>] [--json]`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use bomcad_erp_core::Currency;
use bomcad_master::MasterStore;
use bomcad_platform_db::{TenantDb, TenantRegistry, validate_tenant_slug};
use bomcad_sap_bridge::hana::{
    ColumnLineageRecord, CoverageScorecard, CustomTablePage, DEFAULT_CUSTOM_TABLE_INLINE_CAP,
    DEFAULT_HANA_CHUNK_SIZE, ExtensionSearchHit, HanaBasisOrgProjection, HanaCsvExportDirSource,
    HanaHttpSqlSource, HanaImportConfig, HanaImportOptions, HanaImportReport, HanaRunMetadata,
    HanaSandboxStore, PostgresHanaMirrorSource, ResetSnapshotReport, SourceCompareReport,
    SqliteHanaMirrorSource, TableMappingStatus, build_bkq_sqlite_source, domain_keys,
    ingest_hana_sandbox_with_config, normalize_sap_table_name, parse_sap_opt_date,
    strip_alpha_zeros,
};
use clap::{Args, Subcommand};
use serde_json::{Value, json};

#[derive(Debug, Args)]
pub struct SandboxArgs {
    #[command(subcommand)]
    pub command: SandboxCommand,
}

#[derive(Debug, Subcommand)]
pub enum SandboxCommand {
    /// Import a read-only SAP HANA SQL sandbox copy into a tenant vault.
    HanaImport {
        /// Source path, PostgreSQL DSN (`postgres://...`), HTTPS/HTTP SQL gateway URL, CSV dir, or `bkq-demo`.
        source: String,
        /// Workspace / data root directory (overrides global `--root`; default: `.`).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// SAP client (`MANDT`/`RCLNT`), e.g. `100` or `300`.
        #[arg(long, default_value = "100")]
        mandt: String,
        /// Source adapter type: `auto`, `sqlite`, `postgres`, `http_sql`, `csv-dir`, or `bkq-demo`.
        #[arg(long, default_value = "auto")]
        source_type: String,
        /// Deterministically mask PII columns (IBAN, VAT/tax ID, email, phone, street, CDPOS).
        #[arg(long)]
        mask_pii: bool,
        /// Optional explicit HMAC secret key for deterministic PII masking (defaults to tenant slug).
        #[arg(long)]
        pii_key: Option<String>,
        /// Cutoff / as-of date (`YYYY-MM-DD`).
        #[arg(long)]
        as_of: Option<String>,
        /// Optional SAP HANA schema prefix (e.g. `SAPHANADB`; defaults to `public` for postgres, `SAPHANADB` for http_sql).
        #[arg(long)]
        schema: Option<String>,
        /// Optional fiscal year lower bound (`GJAHR >= year`) pushed down to high-volume transactional tables.
        #[arg(long)]
        fiscal_year_from: Option<i32>,
        /// Optional comma-separated (or repeated) SAP table denylist (`TBL1,TBL2`).
        #[arg(long, value_delimiter = ',')]
        exclude_tables: Vec<String>,
        /// Explicitly opt in to ingest GDPR-sensitive HR/Payroll/Security tables (`PA0*`, `PCL2`, `USR02`, `USH02`). Fail-closed by default.
        #[arg(long, default_value_t = false)]
        allow_gdpr_sensitive_tables: bool,
        /// Optional HTTP Basic Auth username for `http_sql` HANA Cloud / XSA SQL gateways.
        #[arg(long, alias = "basic-user")]
        basic_auth_user: Option<String>,
        /// Optional HTTP Basic Auth password for `http_sql` HANA Cloud / XSA SQL gateways.
        #[arg(long, alias = "basic-pass")]
        basic_auth_pass: Option<String>,
        /// Optional Bearer token for `http_sql` HANA Cloud / XSA SQL gateways.
        #[arg(long)]
        bearer_token: Option<String>,
        /// Streaming batch / pagination size for table reads (default `5000`).
        #[arg(long, default_value_t = DEFAULT_HANA_CHUNK_SIZE)]
        chunk_size: usize,
        /// Persist imported masters, events, and HANA lineage into the tenant vault (omit for dry-run).
        #[arg(long)]
        commit: bool,
    },
    /// Inspect the honest HANA coverage scorecard, GDPR/policy exclusions, and custom `Z*` tables summary.
    HanaCoverage {
        /// Workspace / data root directory (overrides global `--root`; default: `.`).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
    },
    /// Reconcile live `TenantDb` sandbox stores against the read-only HANA source (or baseline).
    HanaCompare {
        /// Workspace / data root directory (overrides global `--root`; default: `.`).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Optional live source override (SQLite path, CSV dir, `postgres://...`, `https://...`, or `bkq-demo`).
        #[arg(long)]
        source: Option<String>,
        /// Source adapter type when `--source` is supplied: `auto`, `sqlite`, `postgres`, `http_sql`, `csv-dir`, or `bkq-demo`.
        #[arg(long, default_value = "auto")]
        source_type: String,
        /// Optional SAP HANA schema override for live `postgres` or `http_sql` comparison.
        #[arg(long)]
        schema: Option<String>,
        /// Optional HTTP Basic Auth username for live `http_sql` comparison.
        #[arg(long, alias = "basic-user")]
        basic_auth_user: Option<String>,
        /// Optional HTTP Basic Auth password for live `http_sql` comparison.
        #[arg(long, alias = "basic-pass")]
        basic_auth_pass: Option<String>,
        /// Optional Bearer token for live `http_sql` comparison.
        #[arg(long)]
        bearer_token: Option<String>,
    },
    /// Atomically roll back all 3 sandbox stores (`HanaSandboxStore`, `MasterStore`, `EventStore`) to the baseline snapshot.
    HanaReset {
        /// Workspace / data root directory (overrides global `--root`; default: `.`).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
    },
    /// Show SAP source table(s), `MANDT`, `ZZ_*` append extensions, and raw column lineage for an entity.
    HanaLineage {
        /// Workspace / data root directory (overrides global `--root`; default: `.`).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Entity kind (e.g. `item`, `sales_order`, `purchase_order`, `work_order`, `business_partner`, `journal_entry`, `fixed_asset`, `eco`, `table`, or `*`).
        #[arg(long)]
        entity: String,
        /// Entity ID, SAP key, or SAP table name (when `--entity table`).
        #[arg(long)]
        id: String,
    },
    /// Search custom `ZZ_*` append fields and raw/custom `Z*` tables across `hana_lineage_extensions` & `hana_custom_tables`.
    HanaSearch {
        /// Workspace / data root directory (overrides global `--root`; default: `.`).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Substring query matched across `ZZ_*` extensions, lineage columns, and custom `Z*` tables.
        #[arg(short = 'q', long, alias = "q")]
        query: String,
        /// Maximum number of search matches to return (`1..=500`, default `100`).
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolvedSourceType {
    BkqDemo,
    Sqlite,
    CsvDir,
    Http,
    Postgres,
}

fn resolve_source_type(source: &str, explicit: &str, cwd: &Path) -> Result<ResolvedSourceType> {
    match explicit.trim().to_ascii_lowercase().as_str() {
        "bkq-demo" | "bkq_demo" | "bkq_fixture" | "bkq-fixture" => {
            return Ok(ResolvedSourceType::BkqDemo);
        }
        "sqlite" | "sqlite-mirror" | "sqlite_mirror" => return Ok(ResolvedSourceType::Sqlite),
        "csv-dir" | "csv_dir" | "csv-export-dir" | "csv_export_dir" => {
            return Ok(ResolvedSourceType::CsvDir);
        }
        "http" | "http-sql" | "http_sql" | "https" => return Ok(ResolvedSourceType::Http),
        "postgres" | "postgresql" | "pg" | "postgres-mirror" | "postgres_mirror" => {
            return Ok(ResolvedSourceType::Postgres);
        }
        "hdb" | "hdbsql" | "sap-hdb" | "sap_hdb" => bail!(
            "native SAP HDB protocol ('{explicit}') is not supported; use --source-type http_sql (SAP HANA Cloud / XSA SQL Gateway), postgres, sqlite, csv-dir, or bkq-demo"
        ),
        "" | "auto" => {}
        other => bail!(
            "unsupported --source-type '{other}'; expected auto, sqlite, postgres, http_sql, csv-dir, or bkq-demo"
        ),
    }

    let trimmed = source.trim();
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "bkq-demo" | "bkq_demo" | "bkq_fixture" | "bkq") {
        return Ok(ResolvedSourceType::BkqDemo);
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(ResolvedSourceType::Http);
    }
    if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        return Ok(ResolvedSourceType::Postgres);
    }
    let resolved_path = resolve_path(cwd, Path::new(trimmed));
    if resolved_path.is_dir() {
        return Ok(ResolvedSourceType::CsvDir);
    }
    Ok(ResolvedSourceType::Sqlite)
}

fn resolve_path(base: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

fn resolve_workspace_dir(
    cwd: &Path,
    workspace: Option<&Path>,
    data_root_opt: Option<&Path>,
) -> PathBuf {
    let raw = workspace.or(data_root_opt).unwrap_or(Path::new("."));
    resolve_path(cwd, raw)
}

fn resolve_registry_root(data_dir: &Path) -> PathBuf {
    if data_dir.join("tenants").is_dir()
        || data_dir.join("auth.sqlite").is_file()
        || data_dir.file_name().and_then(|n| n.to_str()) == Some(".bomcad")
    {
        data_dir.to_path_buf()
    } else {
        data_dir.join(".bomcad")
    }
}

fn open_sandbox_target(data_dir: &Path, tenant: &str, commit: bool) -> Result<Arc<TenantDb>> {
    if !commit {
        let mem = Arc::new(TenantDb::open_in_memory().map_err(|e| anyhow::anyhow!("{e}"))?);
        mem.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        return Ok(mem);
    }

    let reg_root = resolve_registry_root(data_dir);
    let registry = TenantRegistry::open(&reg_root).map_err(|e| anyhow::anyhow!("{e}"))?;
    let db = registry
        .open_or_create_tenant(tenant, None)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    db.with_writer_tx(|tx| MasterStore::init_schema(tx))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(db)
}

fn open_existing_sandbox_tenant(data_dir: &Path, tenant: &str) -> Result<Arc<TenantDb>> {
    validate_tenant_slug(tenant).map_err(|e| anyhow::anyhow!("{e}"))?;
    let reg_root = resolve_registry_root(data_dir);
    let expected_db = reg_root.join("tenants").join(tenant).join("workspace.sqlite");
    if !expected_db.is_file() {
        bail!(
            "tenant '{tenant}' not found under '{}' (expected '{}'); run `bomcad sandbox hana-import --commit` first",
            data_dir.display(),
            expected_db.display()
        );
    }
    let registry = TenantRegistry::open(&reg_root).map_err(|e| anyhow::anyhow!("{e}"))?;
    let db = registry
        .open_tenant(tenant)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(db)
}

fn build_tokio_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow::anyhow!("failed to start async runtime: {e}"))
}

/// Strips embedded `user:pass@` userinfo from an HTTP/HTTPS URL before persisting in `source_locator`.
fn sanitize_url_for_locator(raw_url: &str) -> String {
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

fn configure_http_auth(
    mut http_src: HanaHttpSqlSource,
    bearer_token: Option<&str>,
    basic_auth_user: Option<&str>,
    basic_auth_pass: Option<&str>,
) -> Result<HanaHttpSqlSource> {
    let tok = bearer_token.map(str::trim).filter(|s| !s.is_empty());
    let user = basic_auth_user.map(str::trim).filter(|s| !s.is_empty());
    let pass = basic_auth_pass.filter(|s| !s.is_empty());

    if user.is_some() != pass.is_some() {
        bail!("--basic-auth-user and --basic-auth-pass must be provided together");
    }
    if let Some(token) = tok {
        http_src = http_src.with_bearer_token(token);
    } else if let (Some(u), Some(p)) = (user, pass) {
        http_src = http_src.with_basic_auth(u, p);
    }
    Ok(http_src)
}

fn load_latest_run_meta_or_bail(db: &TenantDb, tenant: &str) -> Result<HanaRunMetadata> {
    HanaSandboxStore::latest_run_meta(db)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no SAP HANA sandbox snapshot imported for tenant '{tenant}' yet; run `bomcad sandbox hana-import --tenant {tenant} --commit` first"
            )
        })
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

fn is_import_report_ok(report: &HanaImportReport, commit: bool) -> bool {
    let sc = &report.scorecard;
    let accounted_tables =
        sc.tables_imported + sc.tables_excluded_gdpr.len() + sc.tables_excluded_policy.len();
    accounted_tables == sc.tables_discovered
        && sc.columns_silently_dropped == 0
        && sc.tie_out_checks.acdoca_0l_balanced
        && sc.tie_out_checks.acdoca_2l_balanced
        && sc.tie_out_checks.mandt_isolated
        && (!commit || report.committed)
}

// ============================================================================
// Structured Day-2 Execution Helpers (shared by CLI printer + unit tests)
// ============================================================================

struct CoverageSummary {
    meta: HanaRunMetadata,
    source_schema: String,
    companies: Vec<String>,
    plants: Vec<String>,
    group_currency: Currency,
    custom_tables: Vec<CustomTableSummary>,
    json_result: Value,
}

struct CustomTableSummary {
    sap_table: String,
    domain: String,
    is_custom_z: bool,
    page: CustomTablePage,
    columns: Vec<String>,
    business_need_note: Option<String>,
}

fn execute_hana_coverage(db: &TenantDb, tenant: &str) -> Result<CoverageSummary> {
    let meta = load_latest_run_meta_or_bail(db, tenant)?;
    let run = &meta.report;
    let basis: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();

    let mut custom_tables = Vec::new();
    let mut custom_tables_json = Vec::new();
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
            let is_custom_z = entry.mapping_status == TableMappingStatus::PreservedCustomZ;
            custom_tables_json.push(json!({
                "sap_table": entry.sap_table,
                "table_name": entry.sap_table,
                "domain": entry.domain,
                "mapping_status": entry.mapping_status,
                "is_custom_z": is_custom_z,
                "total_rows": page.total_rows,
                "row_count": page.total_rows,
                "inline_limit": page.limit,
                "rows_truncated": page.rows_truncated,
                "columns": entry.column_names,
                "business_need_note": entry.business_need_note,
                "rows": page.rows,
            }));
            custom_tables.push(CustomTableSummary {
                sap_table: entry.sap_table.clone(),
                domain: entry.domain.clone(),
                is_custom_z,
                page,
                columns: entry.column_names.clone(),
                business_need_note: entry.business_need_note.clone(),
            });
        }
    }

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
    let group_currency = basis
        .as_ref()
        .map(|b| b.group_currency)
        .unwrap_or(Currency::USD);

    let json_result = json!({
        "tenant": tenant,
        "run_id": run.run_id,
        "sandbox_id": run.sandbox_id,
        "source_kind": run.source_kind,
        "source_label": run.source_label,
        "source_schema": source_schema,
        "mandt": run.mandt,
        "as_of_date": run.as_of_date,
        "pii_masked": run.pii_masked,
        "imported_at": run.imported_at,
        "companies": companies,
        "plants": plants,
        "group_currency": group_currency,
        "scorecard": run.scorecard,
        "custom_tables": custom_tables_json,
        "dual_write_counts": run.dual_write_counts,
        "checksums": run.checksums,
    });

    Ok(CoverageSummary {
        meta,
        source_schema,
        companies,
        plants,
        group_currency,
        custom_tables,
        json_result,
    })
}

struct CompareSummary {
    report: SourceCompareReport,
    live_source_queried: bool,
    live_source_note: Option<String>,
    json_result: Value,
}

#[allow(clippy::too_many_arguments)]
fn execute_hana_compare(
    db: &TenantDb,
    tenant: &str,
    cwd: &Path,
    source_override: Option<&str>,
    source_type: &str,
    schema_override: Option<&str>,
    bearer_token: Option<&str>,
    basic_auth_user: Option<&str>,
    basic_auth_pass: Option<&str>,
) -> Result<CompareSummary> {
    let meta = load_latest_run_meta_or_bail(db, tenant)?;
    let run = &meta.report;
    let schema_opt = schema_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| meta.source_schema.clone());

    let (report, live_source_queried, live_source_note) =
        if let Some(src_raw) = source_override.map(str::trim).filter(|s| !s.is_empty()) {
            let resolved = resolve_source_type(src_raw, source_type, cwd)?;
            let rep = match resolved {
                ResolvedSourceType::BkqDemo => {
                    let src = build_bkq_sqlite_source().map_err(|e| anyhow::anyhow!("{e}"))?;
                    HanaSandboxStore::compare_vs_source_live(db, &src)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Sqlite => {
                    let path = resolve_path(cwd, Path::new(src_raw));
                    let src = SqliteHanaMirrorSource::open_read_only(&path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    HanaSandboxStore::compare_vs_source_live(db, &src)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::CsvDir => {
                    let path = resolve_path(cwd, Path::new(src_raw));
                    let src = HanaCsvExportDirSource::open(&path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    HanaSandboxStore::compare_vs_source_live(db, &src)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Http => {
                    let mut http_src =
                        HanaHttpSqlSource::new(src_raw).map_err(|e| anyhow::anyhow!("{e}"))?;
                    if let Some(ref sc) = schema_opt {
                        http_src = http_src
                            .with_schema(sc)
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                    }
                    http_src = configure_http_auth(
                        http_src,
                        bearer_token,
                        basic_auth_user,
                        basic_auth_pass,
                    )?;
                    let rt = build_tokio_runtime()?;
                    let snapshot = rt
                        .block_on(http_src.snapshot_to_memory_source(Some(&run.mandt)))
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    HanaSandboxStore::compare_vs_source_live(db, &snapshot)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Postgres => {
                    let pg_schema = schema_opt.unwrap_or_else(|| "public".to_string());
                    let rt = build_tokio_runtime()?;
                    let snapshot = rt
                        .block_on(async {
                            let mut pg =
                                PostgresHanaMirrorSource::connect(src_raw, &pg_schema).await?;
                            pg.snapshot_to_memory_source(Some(&run.mandt)).await
                        })
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    HanaSandboxStore::compare_vs_source_live(db, &snapshot)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
            };
            (rep, true, None)
        } else if let Some(locator) = meta
            .source_locator
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if locator == "bkq_fixture" {
                let src = build_bkq_sqlite_source().map_err(|e| anyhow::anyhow!("{e}"))?;
                let rep = HanaSandboxStore::compare_vs_source_live(db, &src)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                (rep, true, None)
            } else if let Some(raw_path) = locator.strip_prefix("sqlite://") {
                let path = Path::new(raw_path);
                if path.is_file() {
                    let src = SqliteHanaMirrorSource::open_read_only(path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &src)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    (rep, true, None)
                } else {
                    let rep = HanaSandboxStore::compare_vs_source(db)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    (
                        rep,
                        false,
                        Some(format!(
                            "Persisted SQLite source '{}' not found; compared live TenantDb against baseline",
                            path.display()
                        )),
                    )
                }
            } else if let Some(raw_path) = locator.strip_prefix("csv_dir://") {
                let path = Path::new(raw_path);
                if path.is_dir() {
                    let src = HanaCsvExportDirSource::open(path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let rep = HanaSandboxStore::compare_vs_source_live(db, &src)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    (rep, true, None)
                } else {
                    let rep = HanaSandboxStore::compare_vs_source(db)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    (
                        rep,
                        false,
                        Some(format!(
                            "Persisted CSV export directory '{}' not found; compared live TenantDb against baseline",
                            path.display()
                        )),
                    )
                }
            } else if let Some(url) = locator.strip_prefix("http_sql://") {
                let live_attempt = (|| -> Result<SourceCompareReport> {
                    let mut http_src =
                        HanaHttpSqlSource::new(url).map_err(|e| anyhow::anyhow!("{e}"))?;
                    if let Some(ref sc) = schema_opt {
                        http_src = http_src
                            .with_schema(sc)
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                    }
                    http_src = configure_http_auth(
                        http_src,
                        bearer_token,
                        basic_auth_user,
                        basic_auth_pass,
                    )?;
                    let rt = build_tokio_runtime()?;
                    let snapshot = rt
                        .block_on(http_src.snapshot_to_memory_source(Some(&run.mandt)))
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    HanaSandboxStore::compare_vs_source_live(db, &snapshot)
                        .map_err(|e| anyhow::anyhow!("{e}"))
                })();
                match live_attempt {
                    Ok(rep) => (rep, true, None),
                    Err(_) => {
                        let rep = HanaSandboxStore::compare_vs_source(db)
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                        (
                            rep,
                            false,
                            Some(
                                "HTTP SQL live re-query unavailable without credentials; pass --source <url> with auth flags or compared live TenantDb against baseline"
                                    .to_string(),
                            ),
                        )
                    }
                }
            } else {
                let rep =
                    HanaSandboxStore::compare_vs_source(db).map_err(|e| anyhow::anyhow!("{e}"))?;
                let note = if locator.starts_with("postgres://") {
                    Some(
                        "PostgreSQL credentials are not persisted in SQLite; pass --source postgres://... for live PostgreSQL re-query"
                            .to_string(),
                    )
                } else {
                    None
                };
                (rep, false, note)
            }
        } else {
            let rep = HanaSandboxStore::compare_vs_source(db).map_err(|e| anyhow::anyhow!("{e}"))?;
            (rep, false, None)
        };

    let json_result = json!({
        "tenant": tenant,
        "run_id": report.run_id,
        "sandbox_id": report.sandbox_id,
        "source_label": report.source_label,
        "mandt": report.mandt,
        "live_source_queried": live_source_queried,
        "live_source_note": live_source_note,
        "ingestion_variance_zero": report.ingestion_variance_zero,
        "parity_checks": report.parity_checks,
        "local_delta_count": report.local_delta_count,
        "local_deltas": report.local_deltas,
    });

    Ok(CompareSummary {
        report,
        live_source_queried,
        live_source_note,
        json_result,
    })
}

fn execute_hana_reset(db: &TenantDb, tenant: &str) -> Result<(ResetSnapshotReport, Value)> {
    let _meta = load_latest_run_meta_or_bail(db, tenant)?;
    let report =
        HanaSandboxStore::reset_to_snapshot_detailed(db).map_err(|e| anyhow::anyhow!("{e}"))?;
    let json_result = json!({
        "tenant": tenant,
        "reset": true,
        "reverted_delta_count": report.reverted_delta_count,
        "reverted_event_count": report.reverted_event_count,
        "restored_master_rows": report.restored_master_rows,
        "restored_domain_projections": report.restored_domain_projections,
        "local_delta_count": 0,
    });
    Ok((report, json_result))
}

struct LineageSummary {
    entity_kind: String,
    entity_id: String,
    mandt: String,
    pii_masked: bool,
    source_tables: Vec<String>,
    scaling_note: Option<String>,
    zz_extensions: BTreeMap<String, String>,
    records: Vec<ColumnLineageRecord>,
    json_result: Value,
}

fn execute_hana_lineage(
    db: &TenantDb,
    tenant: &str,
    entity: &str,
    id: &str,
) -> Result<LineageSummary> {
    let _meta = load_latest_run_meta_or_bail(db, tenant)?;
    let entity_trim = entity.trim();
    let id_trim = id.trim();
    if entity_trim.is_empty() || id_trim.is_empty() {
        bail!("--entity and --id must not be empty");
    }

    let mut records: Vec<ColumnLineageRecord> = if entity_trim.eq_ignore_ascii_case("table") {
        HanaSandboxStore::list_lineage_for_table(db, id_trim)
            .map_err(|e| anyhow::anyhow!("{e}"))?
    } else {
        let mapped = canonical_lineage_entity_kind(entity_trim);
        let mut recs = HanaSandboxStore::get_lineage(db, mapped, id_trim)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        if recs.is_empty() && mapped != entity_trim {
            recs = HanaSandboxStore::get_lineage(db, entity_trim, id_trim)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        if recs.is_empty() {
            let stripped = strip_alpha_zeros(id_trim);
            if stripped != id_trim {
                recs = HanaSandboxStore::get_lineage(db, mapped, &stripped)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
            }
        }
        if recs.is_empty() {
            recs = HanaSandboxStore::get_lineage(db, "*", id_trim)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        recs
    };

    if records.is_empty() {
        bail!("no SAP HANA column lineage found for entity '{entity_trim}' id '{id_trim}' in tenant '{tenant}'");
    }

    records.sort_by(|a, b| {
        lineage_table_priority(&a.sap_table)
            .cmp(&lineage_table_priority(&b.sap_table))
            .then_with(|| a.sap_table.cmp(&b.sap_table))
            .then_with(|| a.sap_key.cmp(&b.sap_key))
    });

    let primary = &records[0];
    let mut source_tables: Vec<String> = Vec::new();
    let mut seen_tables: BTreeSet<String> = BTreeSet::new();
    let mut merged_zz: BTreeMap<String, String> = BTreeMap::new();
    let mut merged_scaling: Option<String> = primary.scaling_note.clone();
    for rec in &records {
        if seen_tables.insert(rec.sap_table.clone()) {
            source_tables.push(rec.sap_table.clone());
        }
        for (k, v) in &rec.zz_extensions {
            merged_zz.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if merged_scaling.is_none() && rec.scaling_note.is_some() {
            merged_scaling = rec.scaling_note.clone();
        }
    }

    let json_result = json!({
        "tenant": tenant,
        "entity_kind": primary.entity_kind,
        "entity_id": primary.entity_id,
        "source_tables": source_tables,
        "sap_table": primary.sap_table,
        "sap_key": primary.sap_key,
        "mandt": primary.mandt,
        "pii_masked": primary.pii_masked,
        "scaling_note": merged_scaling,
        "zz_extensions": merged_zz,
        "raw_columns": primary.raw_columns,
        "record_count": records.len(),
        "records": records,
    });

    Ok(LineageSummary {
        entity_kind: primary.entity_kind.clone(),
        entity_id: primary.entity_id.clone(),
        mandt: primary.mandt.clone(),
        pii_masked: primary.pii_masked,
        source_tables,
        scaling_note: merged_scaling,
        zz_extensions: merged_zz,
        records,
        json_result,
    })
}

fn execute_hana_search(
    db: &TenantDb,
    tenant: &str,
    query: &str,
    limit: usize,
) -> Result<(Vec<ExtensionSearchHit>, Value)> {
    let _meta = load_latest_run_meta_or_bail(db, tenant)?;
    let q = query.trim();
    if q.is_empty() {
        bail!("--query must not be empty");
    }
    let eff_limit = limit.clamp(1, 500);
    let hits = HanaSandboxStore::search_extensions(db, q, eff_limit)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let json_result = json!({
        "tenant": tenant,
        "query": q,
        "total_matches": hits.len(),
        "matches": hits,
    });
    Ok((hits, json_result))
}

// ============================================================================
// Top-Level CLI Dispatcher
// ============================================================================

/// Executes `bomcad sandbox <subcommand>`, returning `0` on success / clean verification
/// or `1` if a coverage drop, tie-out failure, or source comparison variance is detected.
pub fn run_sandbox(
    args: SandboxArgs,
    cwd: &Path,
    data_root_opt: Option<&Path>,
    json_mode: bool,
    started: Instant,
) -> Result<i32> {
    match args.command {
        SandboxCommand::HanaImport {
            source,
            workspace,
            tenant,
            mandt,
            source_type,
            mask_pii,
            pii_key,
            as_of,
            schema,
            fiscal_year_from,
            exclude_tables,
            allow_gdpr_sensitive_tables,
            basic_auth_user,
            basic_auth_pass,
            bearer_token,
            chunk_size,
            commit,
        } => {
            validate_tenant_slug(&tenant).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mandt_clean = mandt.trim().to_string();
            if mandt_clean.is_empty() {
                bail!("--mandt must not be empty");
            }
            if chunk_size == 0 {
                bail!("--chunk-size must be >= 1");
            }
            let eff_chunk_size = chunk_size.clamp(1, 100_000);
            if let Some(fy) = fiscal_year_from
                && !(1900..=2200).contains(&fy)
            {
                bail!("invalid --fiscal-year-from '{fy}'; expected a 4-digit year in 1900..=2200");
            }

            let mut opts = HanaImportOptions {
                mandt: mandt_clean.clone(),
                mask_pii,
                pii_secret_key: pii_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                sandbox_id: tenant.clone(),
                commit,
                ..HanaImportOptions::default()
            };
            if let Some(ref iso) = as_of {
                let parsed = parse_sap_opt_date(iso)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
                    .ok_or_else(|| anyhow::anyhow!("invalid --as-of date '{iso}'"))?;
                opts.as_of_date = parsed;
            }

            let schema_opt = schema
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let mut normalized_denylist: Vec<String> = exclude_tables
                .iter()
                .map(|t| normalize_sap_table_name(t))
                .filter(|t| !t.is_empty())
                .collect();
            normalized_denylist.sort();
            normalized_denylist.dedup();
            let deny_set: Option<BTreeSet<String>> = if normalized_denylist.is_empty() {
                None
            } else {
                Some(normalized_denylist.iter().cloned().collect())
            };

            let mut config = HanaImportConfig::from(opts)
                .with_chunk_size(eff_chunk_size)
                .with_allow_gdpr_sensitive_tables(allow_gdpr_sensitive_tables);
            if let Some(ref sch) = schema_opt {
                config = config.with_schema(sch.clone());
            }
            if let Some(fy) = fiscal_year_from {
                config = config.with_fiscal_year_from(fy);
            }
            if !normalized_denylist.is_empty() {
                config = config.with_table_denylist(normalized_denylist);
            }

            let resolved_kind = resolve_source_type(&source, &source_type, cwd)?;
            let data_dir = resolve_workspace_dir(cwd, workspace.as_deref(), data_root_opt);
            let db = open_sandbox_target(&data_dir, &tenant, commit)?;

            let report = match resolved_kind {
                ResolvedSourceType::BkqDemo => {
                    config = config.with_source_locator("bkq_fixture");
                    let src = build_bkq_sqlite_source().map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox_with_config(&src, &db, &config)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Sqlite => {
                    let path = resolve_path(cwd, Path::new(source.trim()));
                    let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    config = config.with_source_locator(format!("sqlite://{}", canon.display()));
                    let src = SqliteHanaMirrorSource::open_read_only(&path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox_with_config(&src, &db, &config)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::CsvDir => {
                    let path = resolve_path(cwd, Path::new(source.trim()));
                    let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    config = config.with_source_locator(format!("csv_dir://{}", canon.display()));
                    let src = HanaCsvExportDirSource::open(&path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox_with_config(&src, &db, &config)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Http => {
                    let mut http_src = HanaHttpSqlSource::new(source.trim())
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                        .with_page_size(eff_chunk_size);
                    if let Some(ref sch) = schema_opt {
                        http_src = http_src
                            .with_schema(sch)
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                    }
                    http_src = configure_http_auth(
                        http_src,
                        bearer_token.as_deref(),
                        basic_auth_user.as_deref(),
                        basic_auth_pass.as_deref(),
                    )?;
                    let sanitized = sanitize_url_for_locator(source.trim());
                    config = config.with_source_locator(format!("http_sql://{sanitized}"));
                    let rt = build_tokio_runtime()?;
                    let snapshot = rt
                        .block_on(http_src.snapshot_to_memory_source_with_options(
                            Some(&mandt_clean),
                            fiscal_year_from,
                            None,
                            deny_set.as_ref(),
                            allow_gdpr_sensitive_tables,
                        ))
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox_with_config(&snapshot, &db, &config)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Postgres => {
                    let pg_schema = schema_opt.clone().unwrap_or_else(|| "public".to_string());
                    config = config
                        .with_schema(pg_schema.clone())
                        // Never persist raw PostgreSQL credentials into SQLite.
                        .with_source_locator(format!("postgres://schema/{pg_schema}"));
                    let rt = build_tokio_runtime()?;
                    let snapshot = rt
                        .block_on(async {
                            let mut pg =
                                PostgresHanaMirrorSource::connect(source.trim(), &pg_schema)
                                    .await?;
                            pg.snapshot_to_memory_source_with_options(
                                Some(&mandt_clean),
                                fiscal_year_from,
                                None,
                                deny_set.as_ref(),
                                allow_gdpr_sensitive_tables,
                            )
                            .await
                        })
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox_with_config(&snapshot, &db, &config)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
            };

            let ok = is_import_report_ok(&report, commit);

            if json_mode {
                let out = json!({
                    "ok": ok,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": report,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_hana_scorecard(&tenant, &report);
            }

            Ok(if ok { 0 } else { 1 })
        }

        SandboxCommand::HanaCoverage { workspace, tenant } => {
            let data_dir = resolve_workspace_dir(cwd, workspace.as_deref(), data_root_opt);
            let db = open_existing_sandbox_tenant(&data_dir, &tenant)?;
            let summary = execute_hana_coverage(&db, &tenant)?;

            if json_mode {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": summary.json_result,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_hana_coverage_summary(&tenant, &summary);
            }

            Ok(0)
        }

        SandboxCommand::HanaCompare {
            workspace,
            tenant,
            source,
            source_type,
            schema,
            basic_auth_user,
            basic_auth_pass,
            bearer_token,
        } => {
            let data_dir = resolve_workspace_dir(cwd, workspace.as_deref(), data_root_opt);
            let db = open_existing_sandbox_tenant(&data_dir, &tenant)?;
            let summary = execute_hana_compare(
                &db,
                &tenant,
                cwd,
                source.as_deref(),
                &source_type,
                schema.as_deref(),
                bearer_token.as_deref(),
                basic_auth_user.as_deref(),
                basic_auth_pass.as_deref(),
            )?;

            let ok = summary.report.ingestion_variance_zero;
            if json_mode {
                let out = json!({
                    "ok": ok,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": summary.json_result,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_hana_compare_summary(&tenant, &summary);
            }

            Ok(if ok { 0 } else { 1 })
        }

        SandboxCommand::HanaReset { workspace, tenant } => {
            let data_dir = resolve_workspace_dir(cwd, workspace.as_deref(), data_root_opt);
            let db = open_existing_sandbox_tenant(&data_dir, &tenant)?;
            let (report, json_result) = execute_hana_reset(&db, &tenant)?;

            if json_mode {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": json_result,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_hana_reset_summary(&tenant, &report);
            }

            Ok(0)
        }

        SandboxCommand::HanaLineage {
            workspace,
            tenant,
            entity,
            id,
        } => {
            let data_dir = resolve_workspace_dir(cwd, workspace.as_deref(), data_root_opt);
            let db = open_existing_sandbox_tenant(&data_dir, &tenant)?;
            let summary = execute_hana_lineage(&db, &tenant, &entity, &id)?;

            if json_mode {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": summary.json_result,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_hana_lineage_summary(&tenant, &summary);
            }

            Ok(0)
        }

        SandboxCommand::HanaSearch {
            workspace,
            tenant,
            query,
            limit,
        } => {
            let data_dir = resolve_workspace_dir(cwd, workspace.as_deref(), data_root_opt);
            let db = open_existing_sandbox_tenant(&data_dir, &tenant)?;
            let (hits, json_result) = execute_hana_search(&db, &tenant, &query, limit)?;

            if json_mode {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": json_result,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_hana_search_summary(&tenant, query.trim(), &hits);
            }

            Ok(0)
        }
    }
}

// ============================================================================
// Human-Readable CLI Printers
// ============================================================================

fn print_scorecard_sections(sc: &CoverageScorecard) {
    println!("Coverage Scorecard (Honest Zero-Drop Verification)");
    println!(
        "  Tables:       {}/{} imported ({} first-class, {} custom Z*, {} preserved raw, {} GDPR excluded, {} policy excluded)",
        sc.tables_imported,
        sc.tables_discovered,
        sc.tables_mapped_first_class,
        sc.tables_custom_z,
        sc.tables_preserved_raw,
        sc.tables_excluded_gdpr.len(),
        sc.tables_excluded_policy.len(),
    );
    println!(
        "  Columns:      {}/{} covered ({:.1}% total, {:.1}% first-class) — {} first-class, {} ZZ_*/raw extensions, {} silently dropped",
        sc.columns_mapped_first_class + sc.columns_preserved_as_extensions,
        sc.columns_discovered,
        sc.column_coverage_pct,
        sc.first_class_column_coverage_pct,
        sc.columns_mapped_first_class,
        sc.columns_preserved_as_extensions,
        sc.columns_silently_dropped,
    );
    println!();
    println!("Tie-Out & Isolation Checks");
    println!(
        "  ACDOCA 0L Balanced:   {}",
        if sc.tie_out_checks.acdoca_0l_balanced {
            "PASS"
        } else {
            "FAIL"
        }
    );
    println!(
        "  ACDOCA 2L Balanced:   {}",
        if sc.tie_out_checks.acdoca_2l_balanced {
            "PASS"
        } else {
            "FAIL"
        }
    );
    println!(
        "  MBEW/MARD Tie-Out:    {}",
        if sc.tie_out_checks.mbew_mard_tieout {
            "PASS"
        } else {
            "FAIL"
        }
    );
    println!(
        "  TCURX JPY Scaling:    {}",
        if sc.tie_out_checks.jpy_tcurx_verified {
            "PASS"
        } else {
            "FAIL"
        }
    );
    println!(
        "  MANDT Isolation:      {} (filtered {} decoy rows from {:?})",
        if sc.tie_out_checks.mandt_isolated {
            "PASS"
        } else {
            "FAIL"
        },
        sc.tie_out_checks.decoy_rows_filtered,
        sc.tie_out_checks.excluded_clients,
    );

    if !sc.tables_excluded_gdpr.is_empty() {
        println!();
        println!(
            "GDPR Fail-Closed Excluded Tables ({})",
            sc.tables_excluded_gdpr.len()
        );
        for note in &sc.tables_excluded_gdpr {
            println!(
                "  [GDPR] {:<16} {:>3} cols — {}",
                note.sap_table, note.columns_discovered, note.reason
            );
        }
    }

    if !sc.tables_excluded_policy.is_empty() {
        println!();
        println!(
            "Policy Excluded Tables ({})",
            sc.tables_excluded_policy.len()
        );
        for note in &sc.tables_excluded_policy {
            println!(
                "  [DENY] {:<16} {:>3} cols — {}",
                note.sap_table, note.columns_discovered, note.reason
            );
        }
    }

    if !sc.tables_unmapped.is_empty() {
        println!();
        println!(
            "Custom Z* & Preserved Raw Tables ({})",
            sc.tables_unmapped.len()
        );
        for note in &sc.tables_unmapped {
            let tag = if note.is_custom_z { "Z*" } else { "RAW" };
            println!(
                "  [{tag}] {:<18} {:>4} rows | {:>3} cols — {}",
                note.sap_table,
                note.rows_preserved_raw,
                note.columns_preserved_raw,
                note.business_need_note
            );
        }
    }
}

fn print_hana_scorecard(tenant: &str, report: &HanaImportReport) {
    let sc = &report.scorecard;
    let dw = &report.dual_write_counts;
    let mode = if report.committed {
        "COMMITTED"
    } else {
        "DRY-RUN (no disk changes)"
    };

    println!("SAP HANA SQL Full-Copy Sandbox Import — {mode}");
    println!("  Tenant:       {tenant}");
    println!("  Source:       {} ({})", report.source_label, report.source_kind);
    println!("  SAP Client:   MANDT={}", report.mandt);
    println!("  As-Of Date:   {}", report.as_of_date);
    println!(
        "  PII Masking:  {}",
        if report.pii_masked {
            "ENABLED (deterministic HMAC)"
        } else {
            "DISABLED"
        }
    );
    println!();
    print_scorecard_sections(sc);
    println!();
    println!("Dual-Write Persistence Summary");
    println!(
        "  Masters:      {} companies, {} plants, {} GL accounts, {} BPs, {} items, {} BOMs, {} routings",
        dw.companies, dw.plants, dw.accounts, dw.business_partners, dw.items, dw.boms, dw.routings
    );
    println!(
        "  Operations:   {} sales orders, {} purchase orders, {} work orders, {} stock events",
        dw.sales_orders, dw.purchase_orders, dw.work_orders, dw.stock_events
    );
    println!(
        "  Finance/HANA: {} 0L journals, {} 2L journals, {} lineage records, {} custom Z* rows",
        dw.journal_entries_0l, dw.journal_entries_2l, dw.lineage_records, dw.custom_table_rows
    );
}

fn print_hana_coverage_summary(tenant: &str, summary: &CoverageSummary) {
    let run = &summary.meta.report;
    println!("SAP HANA Sandbox Coverage Report");
    println!("  Tenant:         {tenant}");
    println!("  Run ID:         {}", run.run_id);
    println!("  Source:         {} ({})", run.source_label, run.source_kind);
    println!("  Schema:         {}", summary.source_schema);
    println!("  SAP Client:     MANDT={}", run.mandt);
    println!("  As-Of Date:     {}", run.as_of_date);
    println!("  Companies:      {:?}", summary.companies);
    println!("  Plants:         {:?}", summary.plants);
    println!("  Group Currency: {}", summary.group_currency.as_str());
    println!();
    print_scorecard_sections(&run.scorecard);
    if !summary.custom_tables.is_empty() {
        println!();
        println!("Custom / Raw Table Previews ({})", summary.custom_tables.len());
        for ct in &summary.custom_tables {
            let tag = if ct.is_custom_z { "Z*" } else { "RAW" };
            let trunc = if ct.page.rows_truncated {
                format!("showing {}/{} rows", ct.page.rows.len(), ct.page.total_rows)
            } else {
                format!("{} rows", ct.page.total_rows)
            };
            println!(
                "  [{tag}] {:<18} ({}) — {} | {} cols",
                ct.sap_table,
                ct.domain,
                trunc,
                ct.columns.len()
            );
            if let Some(ref note) = ct.business_need_note {
                println!("      {note}");
            }
        }
    }
}

fn print_hana_compare_summary(tenant: &str, summary: &CompareSummary) {
    let rep = &summary.report;
    println!("SAP HANA Sandbox Source Comparison");
    println!("  Tenant:       {tenant}");
    println!("  Run ID:       {}", rep.run_id);
    println!("  Source:       {}", rep.source_label);
    println!("  SAP Client:   MANDT={}", rep.mandt);
    println!(
        "  Mode:         {}",
        if summary.live_source_queried {
            "LIVE READ-ONLY SOURCE RE-QUERY"
        } else {
            "LIVE TENANTDB VS BASELINE"
        }
    );
    if let Some(ref note) = summary.live_source_note {
        println!("  Note:         {note}");
    }
    println!(
        "  Parity:       {}",
        if rep.ingestion_variance_zero {
            "PASS (zero variance)"
        } else {
            "DRIFT DETECTED (nonzero variance)"
        }
    );
    println!("  Local Deltas: {}", rep.local_delta_count);
    println!();
    println!("Parity Checks ({})", rep.parity_checks.len());
    for chk in &rep.parity_checks {
        let status = if chk.passed { "PASS" } else { "DIFF" };
        let ccy = chk.currency.as_deref().unwrap_or("");
        println!(
            "  [{status}] {} {ccy}: source={} | sandbox={} | variance={}",
            chk.metric, chk.source_value, chk.sandbox_value, chk.variance
        );
    }
    if !rep.local_deltas.is_empty() {
        println!();
        println!("Recorded Local Sandbox Deltas ({})", rep.local_deltas.len());
        for d in &rep.local_deltas {
            println!(
                "  - [{}] {}:{} ({}) — {} (by {})",
                d.delta_id, d.entity_kind, d.entity_id, d.action, d.summary, d.actor_id
            );
        }
    }
}

fn print_hana_reset_summary(tenant: &str, report: &ResetSnapshotReport) {
    println!("SAP HANA Sandbox 3-Store Snapshot Reset — COMPLETE");
    println!("  Tenant:                      {tenant}");
    println!("  Reverted Local Deltas:       {}", report.reverted_delta_count);
    println!("  Reverted EventStore Events:  {}", report.reverted_event_count);
    println!("  Restored MasterStore Rows:   {}", report.restored_master_rows);
    println!(
        "  Restored Domain Projections: {}",
        report.restored_domain_projections
    );
}

fn print_hana_lineage_summary(tenant: &str, summary: &LineageSummary) {
    println!("SAP HANA Column Lineage");
    println!("  Tenant:        {tenant}");
    println!("  Entity:        {}:{}", summary.entity_kind, summary.entity_id);
    println!("  SAP Client:    MANDT={}", summary.mandt);
    println!(
        "  PII Masking:   {}",
        if summary.pii_masked {
            "ENABLED"
        } else {
            "DISABLED"
        }
    );
    println!("  Source Tables: {}", summary.source_tables.join(", "));
    if let Some(ref note) = summary.scaling_note {
        println!("  Scaling Note:  {note}");
    }
    if !summary.zz_extensions.is_empty() {
        println!();
        println!("ZZ_* Custom Append Extensions ({})", summary.zz_extensions.len());
        for (k, v) in &summary.zz_extensions {
            println!("  {k} = {v}");
        }
    }
    println!();
    println!("Source Table Records ({})", summary.records.len());
    for rec in &summary.records {
        println!(
            "  [{}/{}] key={} ({} raw cols, {} ZZ_* cols)",
            rec.sap_table,
            rec.mandt,
            rec.sap_key,
            rec.raw_columns.len(),
            rec.zz_extensions.len()
        );
        for (col, val) in &rec.raw_columns {
            if !val.trim().is_empty() {
                println!("    {col} = {val}");
            }
        }
    }
}

fn print_hana_search_summary(tenant: &str, query: &str, hits: &[ExtensionSearchHit]) {
    println!("SAP HANA Custom Extension & Z* Table Search");
    println!("  Tenant:  {tenant}");
    println!("  Query:   \"{query}\"");
    println!("  Matches: {}", hits.len());
    for hit in hits {
        println!(
            "  [{}] {} ({}:{} | key={}) -> {} = {}",
            hit.source_kind,
            hit.sap_table,
            hit.entity_kind,
            hit.entity_id,
            hit.sap_key,
            hit.matched_field,
            hit.matched_value
        );
        if !hit.zz_extensions.is_empty() {
            let pairs: Vec<String> = hit
                .zz_extensions
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            println!("      ZZ_*: {}", pairs.join(", "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{EventFilter, EventId, EventStore};
    use bomcad_master::{ListQuery, PurchaseOrderRecord};
    use bomcad_sap_bridge::hana::{
        export_bkq_to_csv_dir, export_nhp_native_hana_csv_dir, find_raw_pii_leaks,
        write_bkq_sqlite_fixture, write_nhp_sqlite_fixture,
    };
    use clap::Parser;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[derive(Debug, Parser)]
    struct TestSandboxCli {
        #[command(flatten)]
        sandbox: SandboxArgs,
    }

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(tag: &str) -> Self {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "bomcad-sandbox-cli-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn default_hana_import_cmd(source: String, tenant: String, commit: bool) -> SandboxCommand {
        SandboxCommand::HanaImport {
            source,
            workspace: None,
            tenant,
            mandt: "100".to_string(),
            source_type: "auto".to_string(),
            mask_pii: true,
            pii_key: None,
            as_of: Some("2026-06-15".to_string()),
            schema: None,
            fiscal_year_from: None,
            exclude_tables: Vec::new(),
            allow_gdpr_sensitive_tables: false,
            basic_auth_user: None,
            basic_auth_pass: None,
            bearer_token: None,
            chunk_size: DEFAULT_HANA_CHUNK_SIZE,
            commit,
        }
    }

    #[test]
    fn cli_sandbox_source_type_auto_detection() {
        let td = TestDir::new("autodetect");
        let csv_dir = td.path().join("export_csv");
        fs::create_dir_all(&csv_dir).unwrap();
        let db_file = td.path().join("bkq.sqlite");
        fs::write(&db_file, b"").unwrap();

        assert_eq!(
            resolve_source_type("bkq-demo", "auto", td.path()).unwrap(),
            ResolvedSourceType::BkqDemo
        );
        assert_eq!(
            resolve_source_type("https://hana.example/api", "auto", td.path()).unwrap(),
            ResolvedSourceType::Http
        );
        assert_eq!(
            resolve_source_type("postgres://ro@host/bkq", "auto", td.path()).unwrap(),
            ResolvedSourceType::Postgres
        );
        assert_eq!(
            resolve_source_type(csv_dir.to_str().unwrap(), "auto", td.path()).unwrap(),
            ResolvedSourceType::CsvDir
        );
        assert_eq!(
            resolve_source_type(db_file.to_str().unwrap(), "auto", td.path()).unwrap(),
            ResolvedSourceType::Sqlite
        );
        // C10: native HDB source type must be rejected cleanly
        let hdb_err = resolve_source_type("hdb://host:30015", "hdb", td.path())
            .expect_err("hdb source type must be rejected");
        assert!(hdb_err.to_string().contains("http_sql"));
    }

    #[test]
    fn cli_sandbox_bkq_demo_dry_run_and_commit() {
        let td = TestDir::new("bkq-demo");
        let data_root = td.path().join("data");

        // 1. Dry-run writes zero files to disk!
        let dry_code = run_sandbox(
            SandboxArgs {
                command: default_hana_import_cmd(
                    "bkq-demo".to_string(),
                    "brenner-kessler-bkq".to_string(),
                    false,
                ),
            },
            td.path(),
            Some(&data_root),
            false,
            Instant::now(),
        )
        .expect("dry-run bkq-demo");
        assert_eq!(dry_code, 0);
        assert!(!data_root.exists(), "dry-run must not write tenant vault to disk");

        // 2. Commit persists full sandbox into TenantDb + HanaSandboxStore with 100% coverage!
        let mut commit_cmd = default_hana_import_cmd(
            "bkq-demo".to_string(),
            "brenner-kessler-bkq".to_string(),
            true,
        );
        if let SandboxCommand::HanaImport {
            ref mut source_type,
            ..
        } = commit_cmd
        {
            *source_type = "bkq-demo".to_string();
        }
        let commit_code = run_sandbox(
            SandboxArgs {
                command: commit_cmd,
            },
            td.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .expect("commit bkq-demo");
        assert_eq!(commit_code, 0);

        let tenant_dir = data_root
            .join(".bomcad")
            .join("tenants")
            .join("brenner-kessler-bkq");
        assert!(tenant_dir.join("workspace.sqlite").is_file());

        let db = TenantDb::open(tenant_dir.join("workspace.sqlite")).expect("reopen committed tenant db");
        let run = HanaSandboxStore::latest_run(&db)
            .expect("load latest run")
            .expect("latest run persisted");
        assert_eq!(run.mandt, "100");
        assert!(run.pii_masked);
        assert_eq!(run.scorecard.tables_imported, run.scorecard.tables_discovered);
        assert_eq!(run.scorecard.columns_silently_dropped, 0);
        assert!((run.scorecard.column_coverage_pct - 100.0).abs() < 1e-6);

        let redlines = HanaSandboxStore::list_custom_table_rows(&db, "ZBK_ECO_REDLINE")
            .expect("list ZBK_ECO_REDLINE");
        assert_eq!(redlines.len(), 14);
    }

    #[test]
    fn cli_sandbox_sqlite_mirror_and_csv_dir_imports() {
        let td = TestDir::new("sqlite-csv");
        let sqlite_path = td.path().join("bkq_mirror.sqlite");
        let csv_dir = td.path().join("bkq_csv_export");
        let data_root = td.path().join("data");

        write_bkq_sqlite_fixture(&sqlite_path).expect("write BKQ sqlite mirror");
        export_bkq_to_csv_dir(&csv_dir).expect("export BKQ csv dir");

        // Import from read-only SQLite mirror via auto-detect
        let sqlite_code = run_sandbox(
            SandboxArgs {
                command: default_hana_import_cmd(
                    sqlite_path.to_str().unwrap().to_string(),
                    "bkq-sqlite".to_string(),
                    true,
                ),
            },
            td.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .expect("import sqlite mirror");
        assert_eq!(sqlite_code, 0);

        // Verify zero raw PII leaked into committed SQLite mirror tenant!
        let tenant_db = TenantDb::open(
            data_root
                .join(".bomcad")
                .join("tenants")
                .join("bkq-sqlite")
                .join("workspace.sqlite"),
        )
        .expect("open bkq-sqlite tenant db");
        let raw_dump: String = tenant_db
            .with_reader(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT raw_columns_json || ' ' || zz_extensions_json FROM hana_lineage_extensions",
                )?;
                let mut buf = String::new();
                for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                    buf.push_str(&row?);
                    buf.push('\n');
                }
                Ok(buf)
            })
            .expect("scan lineage json");
        const RAW_BKQ_PII: &[&str] = &[
            "NO9386011117947",
            "NO987654321MVA",
            "ap@nordicmarine.no",
            "orders@chevrongulf.example.com",
            "+47-55-550100",
            "Strandgaten 18",
        ];
        assert!(
            find_raw_pii_leaks(&raw_dump, RAW_BKQ_PII).is_empty(),
            "raw PII leaked into masked sandbox: {:?}",
            find_raw_pii_leaks(&raw_dump, RAW_BKQ_PII)
        );

        // Import from SAP HANA EXPORT AS CSV directory via auto-detect
        let csv_code = run_sandbox(
            SandboxArgs {
                command: default_hana_import_cmd(
                    csv_dir.to_str().unwrap().to_string(),
                    "bkq-csv".to_string(),
                    true,
                ),
            },
            td.path(),
            Some(&data_root),
            false,
            Instant::now(),
        )
        .expect("import csv-dir export");
        assert_eq!(csv_code, 0);
    }

    #[test]
    fn cli_sandbox_clap_parses_all_production_flags_and_subcommands() {
        let parsed_imp = TestSandboxCli::try_parse_from([
            "sandbox",
            "hana-import",
            "https://hana-gw.example.com/api",
            "--workspace",
            "/tmp/ws",
            "--tenant",
            "nordhavn-nhp",
            "--mandt",
            "300",
            "--source-type",
            "http_sql",
            "--schema",
            "SAPHANADB",
            "--fiscal-year-from",
            "2026",
            "--exclude-tables",
            "TST03,BALHDR",
            "--allow-gdpr-sensitive-tables",
            "--basic-auth-user",
            "hana_ro",
            "--basic-auth-pass",
            "s3cr3t",
            "--chunk-size",
            "2500",
            "--mask-pii",
            "--commit",
        ])
        .expect("parse hana-import flags");

        match parsed_imp.sandbox.command {
            SandboxCommand::HanaImport {
                source,
                workspace,
                tenant,
                mandt,
                source_type,
                schema,
                fiscal_year_from,
                exclude_tables,
                allow_gdpr_sensitive_tables,
                basic_auth_user,
                basic_auth_pass,
                chunk_size,
                mask_pii,
                commit,
                ..
            } => {
                assert_eq!(source, "https://hana-gw.example.com/api");
                assert_eq!(workspace, Some(PathBuf::from("/tmp/ws")));
                assert_eq!(tenant, "nordhavn-nhp");
                assert_eq!(mandt, "300");
                assert_eq!(source_type, "http_sql");
                assert_eq!(schema.as_deref(), Some("SAPHANADB"));
                assert_eq!(fiscal_year_from, Some(2026));
                assert_eq!(exclude_tables, vec!["TST03", "BALHDR"]);
                assert!(allow_gdpr_sensitive_tables);
                assert_eq!(basic_auth_user.as_deref(), Some("hana_ro"));
                assert_eq!(basic_auth_pass.as_deref(), Some("s3cr3t"));
                assert_eq!(chunk_size, 2500);
                assert!(mask_pii);
                assert!(commit);
            }
            other => panic!("expected HanaImport, got {other:?}"),
        }

        // Verify all 5 Day-2 subcommands parse cleanly via clap
        assert!(matches!(
            TestSandboxCli::try_parse_from([
                "sandbox",
                "hana-coverage",
                "--workspace",
                "/tmp/ws",
                "--tenant",
                "nhp",
            ])
            .unwrap()
            .sandbox
            .command,
            SandboxCommand::HanaCoverage { .. }
        ));
        assert!(matches!(
            TestSandboxCli::try_parse_from([
                "sandbox",
                "hana-compare",
                "--workspace",
                "/tmp/ws",
                "--tenant",
                "nhp",
                "--source",
                "postgres://ro@db/nhp",
                "--schema",
                "SAPHANADB",
            ])
            .unwrap()
            .sandbox
            .command,
            SandboxCommand::HanaCompare { .. }
        ));
        assert!(matches!(
            TestSandboxCli::try_parse_from([
                "sandbox",
                "hana-reset",
                "--workspace",
                "/tmp/ws",
                "--tenant",
                "nhp",
            ])
            .unwrap()
            .sandbox
            .command,
            SandboxCommand::HanaReset { .. }
        ));
        assert!(matches!(
            TestSandboxCli::try_parse_from([
                "sandbox",
                "hana-lineage",
                "--workspace",
                "/tmp/ws",
                "--tenant",
                "nhp",
                "--entity",
                "item",
                "--id",
                "NHP-AZI-3500",
            ])
            .unwrap()
            .sandbox
            .command,
            SandboxCommand::HanaLineage { .. }
        ));
        assert!(matches!(
            TestSandboxCli::try_parse_from([
                "sandbox",
                "hana-search",
                "--workspace",
                "/tmp/ws",
                "--tenant",
                "nhp",
                "--query",
                "DNV-1A1-ICE",
            ])
            .unwrap()
            .sandbox
            .command,
            SandboxCommand::HanaSearch { .. }
        ));
    }

    #[test]
    fn cli_sandbox_postgres_adapter_is_wired_not_stubbed() {
        let td = TestDir::new("pg-wired");
        let err = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaImport {
                    source: "postgres://ro:pw@127.0.0.1:1/nhp?connect_timeout=1".to_string(),
                    workspace: Some(td.path().join("ws")),
                    tenant: "nhp-pg".to_string(),
                    mandt: "300".to_string(),
                    source_type: "postgres".to_string(),
                    mask_pii: true,
                    pii_key: None,
                    as_of: Some("2026-06-15".to_string()),
                    schema: Some("SAPHANADB".to_string()),
                    fiscal_year_from: Some(2026),
                    exclude_tables: vec!["BALHDR".to_string()],
                    allow_gdpr_sensitive_tables: false,
                    basic_auth_user: None,
                    basic_auth_pass: None,
                    bearer_token: None,
                    chunk_size: 5000,
                    commit: false,
                },
            },
            td.path(),
            None,
            false,
            Instant::now(),
        )
        .expect_err("unreachable loopback Postgres should return real connection error");

        let msg = err.to_string();
        assert!(
            !msg.contains("requires compiling `bomcad-sap-bridge` with the `postgres` feature"),
            "PostgresHanaMirrorSource must be wired, not the old feature-missing stub: {msg}"
        );
        assert!(
            msg.contains("PostgreSQL connect failed"),
            "expected real PostgresHanaMirrorSource::connect error, got: {msg}"
        );
    }

    #[test]
    fn cli_sandbox_nhp_mandt300_saphanadb_full_lifecycle() {
        let td = TestDir::new("nhp-lifecycle");
        let nhp_sqlite = td.path().join("nhp_saphanadb.sqlite");
        let workspace = td.path().join("ws");
        let tenant = "nordhavn-nhp";

        write_nhp_sqlite_fixture(&nhp_sqlite, Some("SAPHANADB"))
            .expect("write NHP MANDT=300 SAPHANADB.* fixture");

        // 1. Import NHP MANDT=300 SAPHANADB.* mirror with production flags (GDPR fail-closed,
        //    --exclude-tables LAGP, --fiscal-year-from 2027, --chunk-size 50, --commit).
        let import_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaImport {
                    source: nhp_sqlite.to_str().unwrap().to_string(),
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                    mandt: "300".to_string(),
                    source_type: "sqlite".to_string(),
                    mask_pii: true,
                    pii_key: None,
                    as_of: Some("2026-06-15".to_string()),
                    schema: Some("SAPHANADB".to_string()),
                    fiscal_year_from: Some(2027),
                    exclude_tables: vec!["SAPHANADB.LAGP".to_string()],
                    allow_gdpr_sensitive_tables: false,
                    basic_auth_user: None,
                    basic_auth_pass: None,
                    bearer_token: None,
                    chunk_size: 50,
                    commit: true,
                },
            },
            td.path(),
            None,
            true,
            Instant::now(),
        )
        .expect("import NHP SAPHANADB sqlite");
        assert_eq!(import_code, 0, "NHP MANDT=300 import must succeed with exit code 0");

        let db = open_existing_sandbox_tenant(&workspace, tenant).expect("open NHP tenant");

        // Verify fail-closed GDPR secrets never entered TenantDb
        let raw_text_dump: String = db
            .with_reader(|conn| {
                let mut buf = String::new();
                for sql in [
                    "SELECT raw_columns_json || ' ' || zz_extensions_json FROM hana_lineage_extensions",
                    "SELECT columns_json FROM hana_custom_tables",
                ] {
                    let mut stmt = conn.prepare(sql)?;
                    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                        buf.push_str(&row?);
                        buf.push('\n');
                    }
                }
                Ok(buf)
            })
            .expect("scan committed NHP store");
        const NHP_FORBIDDEN_SECRETS: &[&str] = &[
            "SECRET-PAYROLL-CLUSTER-NHP",
            "SECRET-BCRYPT-HASH-ADMIN",
            "SECRET-EMP-DOB-19800101",
            "DE89370400440532013000",
            "DE12500105170648489890",
            "treasury@nordicoffshore.no",
        ];
        assert!(
            find_raw_pii_leaks(&raw_text_dump, NHP_FORBIDDEN_SECRETS).is_empty(),
            "GDPR or PII leaked into NHP sandbox: {:?}",
            find_raw_pii_leaks(&raw_text_dump, NHP_FORBIDDEN_SECRETS)
        );

        // 2. hana-coverage: honest CoverageScorecard + GDPR/policy exclusions + bounded ZNH_THRUSTER_SPEC preview
        let cov_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaCoverage {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                },
            },
            td.path(),
            None,
            true,
            Instant::now(),
        )
        .expect("run hana-coverage");
        assert_eq!(cov_code, 0);

        let cov = execute_hana_coverage(&db, tenant).expect("execute_hana_coverage");
        assert_eq!(cov.meta.report.mandt, "300");
        assert_eq!(cov.source_schema, "SAPHANADB");
        assert_eq!(cov.group_currency, Currency::EUR);
        assert!(cov.companies.contains(&"DE10".to_string()));
        assert!(cov.companies.contains(&"NO10".to_string()));
        assert!(cov.companies.contains(&"US10".to_string()));
        assert_eq!(
            cov.meta.report.scorecard.tables_excluded_gdpr.len(),
            5,
            "all 5 GDPR tables (PA0002/PA0009/PCL2/USR02/USH02) must be excluded fail-closed"
        );
        assert!(
            cov.meta
                .report
                .scorecard
                .tables_excluded_policy
                .iter()
                .any(|t| t.sap_table == "LAGP"),
            "explicit --exclude-tables LAGP must appear in tables_excluded_policy"
        );
        let znh = cov
            .custom_tables
            .iter()
            .find(|ct| ct.sap_table == "ZNH_THRUSTER_SPEC")
            .expect("ZNH_THRUSTER_SPEC custom table present");
        assert_eq!(znh.page.total_rows, 120);
        assert_eq!(znh.page.rows.len(), DEFAULT_CUSTOM_TABLE_INLINE_CAP);
        assert!(znh.page.rows_truncated);

        // 3. hana-lineage: MARA/MARC/MBEW source tables, MANDT=300, ZZ_DNV_CLASS, raw columns
        let lin_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaLineage {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                    entity: "material".to_string(),
                    id: "NHP-AZI-3500".to_string(),
                },
            },
            td.path(),
            None,
            false,
            Instant::now(),
        )
        .expect("run hana-lineage");
        assert_eq!(lin_code, 0);

        let lin = execute_hana_lineage(&db, tenant, "item", "NHP-AZI-3500")
            .expect("execute_hana_lineage");
        assert_eq!(lin.mandt, "300");
        assert!(lin.source_tables.contains(&"MARA".to_string()));
        assert!(lin.source_tables.contains(&"MARC".to_string()));
        assert_eq!(
            lin.zz_extensions.get("ZZ_DNV_CLASS").map(String::as_str),
            Some("DNV-1A1-ICE")
        );
        assert!(!lin.records[0].raw_columns.is_empty());

        // 4. hana-search: ZZ_* append columns (MARA/VBAP) & Z* custom table (ZNH_THRUSTER_SPEC)
        let search_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaSearch {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                    query: "DNV-1A1-ICE".to_string(),
                    limit: 50,
                },
            },
            td.path(),
            None,
            true,
            Instant::now(),
        )
        .expect("run hana-search");
        assert_eq!(search_code, 0);

        let (zz_hits, _) = execute_hana_search(&db, tenant, "DNV-1A1-ICE", 50).unwrap();
        assert!(
            zz_hits
                .iter()
                .any(|h| h.sap_table == "MARA" && h.matched_field == "ZZ_DNV_CLASS"),
            "expected MARA.ZZ_DNV_CLASS hit, got {zz_hits:?}"
        );
        let (vessel_hits, _) = execute_hana_search(&db, tenant, "IMO9876543", 50).unwrap();
        assert!(
            vessel_hits
                .iter()
                .any(|h| h.sap_table == "VBAP" && h.matched_field == "ZZ_VESSEL_IMO"),
            "expected VBAP.ZZ_VESSEL_IMO hit, got {vessel_hits:?}"
        );
        let (custom_hits, _) = execute_hana_search(&db, tenant, "SPEC-0042", 50).unwrap();
        assert!(
            custom_hits
                .iter()
                .any(|h| h.source_kind == "custom_table" && h.sap_table == "ZNH_THRUSTER_SPEC"),
            "expected ZNH_THRUSTER_SPEC hit, got {custom_hits:?}"
        );

        // 5. hana-compare (clean): auto-reopens persisted sqlite:// source_locator & runs live compare
        let cmp_clean_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaCompare {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                    source: None,
                    source_type: "auto".to_string(),
                    schema: None,
                    basic_auth_user: None,
                    basic_auth_pass: None,
                    bearer_token: None,
                },
            },
            td.path(),
            None,
            true,
            Instant::now(),
        )
        .expect("run hana-compare clean");
        assert_eq!(cmp_clean_code, 0);

        let cmp_clean = execute_hana_compare(
            &db,
            tenant,
            td.path(),
            Some(nhp_sqlite.to_str().unwrap()),
            "sqlite",
            Some("SAPHANADB"),
            None,
            None,
            None,
        )
        .expect("execute_hana_compare with explicit --source");
        assert!(cmp_clean.live_source_queried);
        assert!(cmp_clean.report.ingestion_variance_zero);
        assert_eq!(cmp_clean.report.local_delta_count, 0);

        // 6. Simulate local sandbox mutations across all 3 stores (HanaSandboxStore delta,
        //    MasterStore PO mutation, EventStore journal append) and verify hana-compare catches drift!
        HanaSandboxStore::record_sandbox_delta(
            &db,
            "purchase_order",
            "4500900001",
            "sandbox_what_if",
            "Doubled PO line qty in local sandbox simulation",
            json!({"qty": 4}),
            json!({"qty": 8}),
            "cli-test-operator",
        )
        .expect("record local sandbox delta");

        db.with_writer_tx(|tx| {
            let page = MasterStore::list::<PurchaseOrderRecord>(
                tx,
                &ListQuery {
                    limit: Some(10),
                    offset: 0,
                    ..Default::default()
                },
            )?;
            let mut env = page.items.into_iter().next().expect("at least 1 NHP PO");
            let mut extra_line = env.data.lines[0].clone();
            extra_line.line_no = 999;
            env.data.lines.push(extra_line);
            MasterStore::update(tx, &env.data, env.version)?;
            Ok(())
        })
        .expect("mutate local MasterStore PO");

        let existing_events = db
            .query(&EventFilter::default())
            .expect("query existing events");
        let mut cloned_journal = existing_events
            .into_iter()
            .find(|e| e.aggregate_type == "journal")
            .expect("at least 1 NHP journal event");
        cloned_journal.id = EventId::now();
        cloned_journal.seq = None;
        db.append(&[cloned_journal])
            .expect("append local post-baseline journal event");

        let cmp_drift_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaCompare {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                    source: Some(nhp_sqlite.to_str().unwrap().to_string()),
                    source_type: "auto".to_string(),
                    schema: Some("SAPHANADB".to_string()),
                    basic_auth_user: None,
                    basic_auth_pass: None,
                    bearer_token: None,
                },
            },
            td.path(),
            None,
            false,
            Instant::now(),
        )
        .expect("run hana-compare with drift");
        assert_eq!(
            cmp_drift_code, 1,
            "hana-compare must exit 1 when local sandbox mutations create variance vs live source"
        );

        let cmp_drift = execute_hana_compare(
            &db,
            tenant,
            td.path(),
            None,
            "auto",
            None,
            None,
            None,
            None,
        )
        .expect("inspect drift report");
        assert!(cmp_drift.live_source_queried);
        assert!(!cmp_drift.report.ingestion_variance_zero);
        assert_eq!(cmp_drift.report.local_delta_count, 1);
        assert!(
            cmp_drift.report.parity_checks.iter().any(|c| !c.passed),
            "at least one parity check must report nonzero variance"
        );

        // 7. hana-reset: full 3-store atomic rollback restores all 3 stores cleanly!
        let (reset_rep, _) = execute_hana_reset(&db, tenant).expect("execute_hana_reset");
        assert_eq!(reset_rep.reverted_delta_count, 1);
        assert_eq!(reset_rep.reverted_event_count, 1);
        assert!(reset_rep.restored_master_rows > 0);
        assert!(reset_rep.restored_domain_projections > 0);

        // Also confirm CLI hana-reset runs cleanly when already at baseline
        let reset_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaReset {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                },
            },
            td.path(),
            None,
            false,
            Instant::now(),
        )
        .expect("run hana-reset CLI");
        assert_eq!(reset_code, 0);

        // 8. Re-run hana-compare after reset: zero variance & zero local deltas restored!
        let cmp_after_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaCompare {
                    workspace: Some(workspace.clone()),
                    tenant: tenant.to_string(),
                    source: None,
                    source_type: "auto".to_string(),
                    schema: None,
                    basic_auth_user: None,
                    basic_auth_pass: None,
                    bearer_token: None,
                },
            },
            td.path(),
            None,
            true,
            Instant::now(),
        )
        .expect("run hana-compare after reset");
        assert_eq!(
            cmp_after_code, 0,
            "hana-compare must return 0 (zero variance) after 3-store hana-reset"
        );

        // 9. Bonus: native SAP HANA EXPORT AS CSV layout (`index/SAPHANADB/<TBL>/create.sql` + `data`)
        let native_csv_dir = td.path().join("nhp_native_csv");
        export_nhp_native_hana_csv_dir(&native_csv_dir).expect("export NHP native HANA CSV");
        let native_csv_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaImport {
                    source: native_csv_dir.to_str().unwrap().to_string(),
                    workspace: Some(workspace.clone()),
                    tenant: "nordhavn-nhp-csv".to_string(),
                    mandt: "300".to_string(),
                    source_type: "auto".to_string(),
                    mask_pii: true,
                    pii_key: None,
                    as_of: Some("2026-06-15".to_string()),
                    schema: Some("SAPHANADB".to_string()),
                    fiscal_year_from: None,
                    exclude_tables: Vec::new(),
                    allow_gdpr_sensitive_tables: false,
                    basic_auth_user: None,
                    basic_auth_pass: None,
                    bearer_token: None,
                    chunk_size: DEFAULT_HANA_CHUNK_SIZE,
                    commit: false,
                },
            },
            td.path(),
            None,
            false,
            Instant::now(),
        )
        .expect("dry-run NHP native HANA CSV export");
        assert_eq!(native_csv_code, 0);
    }
}
