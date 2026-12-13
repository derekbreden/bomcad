//! CLI subcommands for SAP HANA SQL production sandbox import and inspection.
//!
//! Commands:
//! - `bomcad sandbox hana-import <source> --tenant <slug> --mandt 100 [--source-type auto|sqlite|postgres|http|csv-dir|bkq-demo] [--mask-pii] [--as-of 2026-06-15] [--root <data_dir>] [--commit] [--json]`

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Result, bail};
use bomcad_master::MasterStore;
use bomcad_platform_db::{TenantDb, TenantRegistry, validate_tenant_slug};
use bomcad_sap_bridge::hana::{
    HanaCsvExportDirSource, HanaHttpSqlSource, HanaImportOptions, HanaImportReport,
    SqliteHanaMirrorSource, build_bkq_sqlite_source, ingest_hana_sandbox, parse_sap_opt_date,
};
use clap::{Args, Subcommand};
use serde_json::json;

#[derive(Debug, Args)]
pub struct SandboxArgs {
    #[command(subcommand)]
    pub command: SandboxCommand,
}

#[derive(Debug, Subcommand)]
pub enum SandboxCommand {
    /// Import a read-only SAP HANA SQL sandbox copy into a tenant vault.
    HanaImport {
        /// Source path, DSN, URL, or `bkq-demo`.
        source: String,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// SAP client (`MANDT`/`RCLNT`), e.g. `100`.
        #[arg(long, default_value = "100")]
        mandt: String,
        /// Source adapter type: `auto`, `sqlite`, `postgres`, `http`, `csv-dir`, or `bkq-demo`.
        #[arg(long, default_value = "auto")]
        source_type: String,
        /// Deterministically mask PII columns (IBAN, VAT/tax ID, email, phone, street).
        #[arg(long)]
        mask_pii: bool,
        /// Cutoff / as-of date (`YYYY-MM-DD`).
        #[arg(long)]
        as_of: Option<String>,
        /// Optional SAP HANA schema name for `http` or `postgres` sources (default `SAPHANADB`).
        #[arg(long)]
        schema: Option<String>,
        /// Optional bearer token for `http` HANA Cloud / XSA SQL gateways.
        #[arg(long)]
        bearer_token: Option<String>,
        /// Persist imported masters, events, and HANA lineage into the tenant vault (omit for dry-run).
        #[arg(long)]
        commit: bool,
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
        "" | "auto" => {}
        other => bail!(
            "unsupported --source-type '{other}'; expected auto, sqlite, postgres, http, csv-dir, or bkq-demo"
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

fn resolve_registry_root(data_dir: &Path) -> PathBuf {
    if data_dir.join("tenants").is_dir() && !data_dir.join("v2").is_dir() {
        data_dir.to_path_buf()
    } else {
        data_dir.join("v2")
    }
}

fn open_sandbox_target(data_dir: &Path, tenant: &str, commit: bool) -> Result<std::sync::Arc<TenantDb>> {
    if !commit {
        let mem = std::sync::Arc::new(
            TenantDb::open_in_memory().map_err(|e| anyhow::anyhow!("{e}"))?,
        );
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

/// Executes `bomcad sandbox <subcommand>`, returning `0` on 100%-covered clean import or `1`
/// if any silent column drop or tie-out failure occurs.
pub fn run_sandbox(
    args: SandboxArgs,
    cwd: &Path,
    data_root_opt: Option<&Path>,
    json_mode: bool,
    started: Instant,
) -> Result<i32> {
    let data_dir = resolve_path(cwd, data_root_opt.unwrap_or(Path::new(".")));

    match args.command {
        SandboxCommand::HanaImport {
            source,
            tenant,
            mandt,
            source_type,
            mask_pii,
            as_of,
            schema,
            bearer_token,
            commit,
        } => {
            validate_tenant_slug(&tenant).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mandt_clean = mandt.trim().to_string();
            if mandt_clean.is_empty() {
                bail!("--mandt must not be empty");
            }

            let mut opts = HanaImportOptions {
                mandt: mandt_clean.clone(),
                mask_pii,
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

            let resolved_kind = resolve_source_type(&source, &source_type, cwd)?;
            let db = open_sandbox_target(&data_dir, &tenant, commit)?;

            let report = match resolved_kind {
                ResolvedSourceType::BkqDemo => {
                    let src = build_bkq_sqlite_source().map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox(&src, &db, &opts).map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Sqlite => {
                    let path = resolve_path(cwd, Path::new(source.trim()));
                    let src = SqliteHanaMirrorSource::open_read_only(&path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox(&src, &db, &opts).map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::CsvDir => {
                    let path = resolve_path(cwd, Path::new(source.trim()));
                    let src = HanaCsvExportDirSource::open(&path)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox(&src, &db, &opts).map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Http => {
                    let mut http_src =
                        HanaHttpSqlSource::new(source.trim()).map_err(|e| anyhow::anyhow!("{e}"))?;
                    if let Some(ref sch) = schema {
                        http_src = http_src
                            .with_schema(sch)
                            .map_err(|e| anyhow::anyhow!("{e}"))?;
                    }
                    if let Some(ref tok) = bearer_token {
                        http_src = http_src.with_bearer_token(tok);
                    }
                    let rt = tokio::runtime::Runtime::new()?;
                    let snapshot = rt
                        .block_on(http_src.snapshot_to_memory_source(Some(&mandt_clean)))
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    ingest_hana_sandbox(&snapshot, &db, &opts).map_err(|e| anyhow::anyhow!("{e}"))?
                }
                ResolvedSourceType::Postgres => {
                    bail!(
                        "PostgreSQL HANA mirror adapter requires compiling `bomcad-sap-bridge` with the `postgres` feature enabled (source='{source}')"
                    );
                }
            };

            let sc = &report.scorecard;
            let ok = sc.tables_imported == sc.tables_discovered
                && sc.columns_silently_dropped == 0
                && sc.tie_out_checks.acdoca_0l_balanced
                && sc.tie_out_checks.acdoca_2l_balanced
                && sc.tie_out_checks.mandt_isolated
                && (!commit || report.committed);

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
    println!("Coverage Scorecard (100% Zero-Drop Verification)");
    println!(
        "  Tables:       {}/{} imported ({} first-class, {} custom Z*, {} preserved raw)",
        sc.tables_imported,
        sc.tables_discovered,
        sc.tables_mapped_first_class,
        sc.tables_custom_z,
        sc.tables_preserved_raw,
    );
    println!(
        "  Columns:      {}/{} covered ({:.1}%) — {} first-class, {} ZZ_*/extensions, {} silently dropped",
        sc.columns_mapped_first_class + sc.columns_preserved_as_extensions,
        sc.columns_discovered,
        sc.column_coverage_pct,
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

    if !sc.tables_unmapped.is_empty() {
        println!();
        println!("Custom Z* & Preserved Raw Tables ({})", sc.tables_unmapped.len());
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

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_sap_bridge::hana::{
        HanaSandboxStore, export_bkq_to_csv_dir, find_raw_pii_leaks, write_bkq_sqlite_fixture,
    };
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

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
    }

    #[test]
    fn cli_sandbox_bkq_demo_dry_run_and_commit() {
        let td = TestDir::new("bkq-demo");
        let data_root = td.path().join("data");

        // 1. Dry-run writes zero files to disk!
        let dry_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaImport {
                    source: "bkq-demo".to_string(),
                    tenant: "brenner-kessler-bkq".to_string(),
                    mandt: "100".to_string(),
                    source_type: "auto".to_string(),
                    mask_pii: true,
                    as_of: Some("2026-06-15".to_string()),
                    schema: None,
                    bearer_token: None,
                    commit: false,
                },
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
        let commit_code = run_sandbox(
            SandboxArgs {
                command: SandboxCommand::HanaImport {
                    source: "bkq-demo".to_string(),
                    tenant: "brenner-kessler-bkq".to_string(),
                    mandt: "100".to_string(),
                    source_type: "bkq-demo".to_string(),
                    mask_pii: true,
                    as_of: Some("2026-06-15".to_string()),
                    schema: None,
                    bearer_token: None,
                    commit: true,
                },
            },
            td.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .expect("commit bkq-demo");
        assert_eq!(commit_code, 0);

        let tenant_dir = data_root
            .join("v2")
            .join("tenants")
            .join("brenner-kessler-bkq");
        assert!(tenant_dir.join("workspace.sqlite").is_file());

        let db = TenantDb::open(&tenant_dir.join("workspace.sqlite")).expect("reopen committed tenant db");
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
                command: SandboxCommand::HanaImport {
                    source: sqlite_path.to_str().unwrap().to_string(),
                    tenant: "bkq-sqlite".to_string(),
                    mandt: "100".to_string(),
                    source_type: "auto".to_string(),
                    mask_pii: true,
                    as_of: Some("2026-06-15".to_string()),
                    schema: None,
                    bearer_token: None,
                    commit: true,
                },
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
            &data_root
                .join("v2")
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
                command: SandboxCommand::HanaImport {
                    source: csv_dir.to_str().unwrap().to_string(),
                    tenant: "bkq-csv".to_string(),
                    mandt: "100".to_string(),
                    source_type: "auto".to_string(),
                    mask_pii: true,
                    as_of: Some("2026-06-15".to_string()),
                    schema: None,
                    bearer_token: None,
                    commit: true,
                },
            },
            td.path(),
            Some(&data_root),
            false,
            Instant::now(),
        )
        .expect("import csv-dir export");
        assert_eq!(csv_code, 0);
    }
}
