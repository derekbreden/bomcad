//! CLI subcommands for QuickBooks (`.IIF` / CSV / QBO JSON) and SAP `LTMC` tenant migrations.
//!
//! Commands:
//! - `bomcad migrate quickbooks <path> --tenant <slug> [--root <data_dir>] [--format auto|iif|csv|qbo-json] [--commit]`
//! - `bomcad migrate sap <dir> --tenant <slug> [--root <data_dir>] [--commit]`

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Instant;

use anyhow::Result;
use bomcad_erp_core::{CompanyCode, Currency};
use bomcad_integrations::migrate::{
    MigrationTieOutReport, QuickBooksFormat, QuickBooksImportOptions, QuickBooksImporter,
    SapCutoverImporter, SapCutoverOptions, SapCutoverReport,
};
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::{TenantDb, TenantRegistry, validate_tenant_slug};
use clap::{Args, Subcommand};
use serde_json::json;

#[derive(Debug, Args)]
pub struct MigrateArgs {
    #[command(subcommand)]
    pub command: MigrateCommand,
}

#[derive(Debug, Subcommand)]
pub enum MigrateCommand {
    /// Import QuickBooks Desktop `.IIF`, QuickBooks CSV, or QuickBooks Online JSON with automatic Trial Balance tie-out.
    Quickbooks {
        /// Path to a `.iif`, `.csv`, `.json` file or a directory of QuickBooks export files.
        path: PathBuf,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Input format: `auto`, `iif`, `csv`, or `qbo-json`.
        #[arg(long, default_value = "auto")]
        format: String,
        /// Target company code inside the tenant vault (default: tenant's existing company or `US01`).
        #[arg(long)]
        company: Option<String>,
        /// Functional currency ISO code (default: `USD`).
        #[arg(long, default_value = "USD")]
        currency: String,
        /// Optional `YYYY-MM-DD` cutoff/posting date for Trial Balance CSV imports.
        #[arg(long)]
        as_of: Option<String>,
        /// Actor ID recorded in the immutable migration audit log.
        #[arg(long, default_value = "cli-migrate")]
        actor: String,
        /// Optional companion stock-layers CSV (auto-discovered at `<path>.stock-layers.csv` if present).
        #[arg(long)]
        stock_layers: Option<PathBuf>,
        /// Business profile (`auto`, `smb_general`, `ag_farm`, `local_service`, `hardware_d2c`, `cnc_job_shop`, `enterprise_mfg`).
        #[arg(long, default_value = "auto")]
        profile: String,
        /// Persist migrated accounts, master entities, and balanced journals (omit for dry-run preview).
        #[arg(long)]
        commit: bool,
    },
    /// Import SAP S/4HANA (`MARA`/`MARC`/`MBEW`/`STKO`/`STPO`/`PLKO`/`PLPO`/`CRHD`/`LFA1`/`KNA1`/`EINA`/`MARD`)
    /// and optional SAP Business One LTMC CSV/JSON directories into a tenant vault.
    Sap {
        /// Directory containing SAP S/4HANA LTMC CSV/JSON files.
        dir: PathBuf,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Optional companion SAP Business One extract directory (`OITM`/`OITT`/`ITT1`/`OCRD`).
        #[arg(long)]
        b1_dir: Option<PathBuf>,
        /// Target company code inside the tenant vault (default: tenant's existing company or `US01`).
        #[arg(long)]
        company: Option<String>,
        /// Default plant code (`WERKS`) when omitted in source tables.
        #[arg(long, default_value = "US-01")]
        plant: String,
        /// Functional currency ISO code (default: `USD`).
        #[arg(long, default_value = "USD")]
        currency: String,
        /// Optional `YYYY-MM-DD` effective date for shadow-diff audit checks.
        #[arg(long)]
        as_of: Option<String>,
        /// Quarantine offending entities instead of aborting whole cutover on blocking errors.
        #[arg(long)]
        skip_blocked: bool,
        /// Treat shadow-diff warnings as blocking errors.
        #[arg(long)]
        strict_warnings: bool,
        /// Actor ID recorded in the immutable migration audit log.
        #[arg(long, default_value = "cli-migrate")]
        actor: String,
        /// Persist cutover master records and opening stock balances (omit for dry-run preview).
        #[arg(long)]
        commit: bool,
    },
}

/// Executes `bomcad migrate <quickbooks|sap>`, returning `0` on balanced/clean run or `1` if
/// Trial Balance tie-out fails or SAP pre-check blocks cutover.
pub fn run_migrate(
    args: MigrateArgs,
    cwd: &Path,
    data_root_opt: Option<&Path>,
    json_mode: bool,
    started: Instant,
) -> Result<i32> {
    let data_dir = resolve_path(cwd, data_root_opt.unwrap_or(Path::new(".")));

    match args.command {
        MigrateCommand::Quickbooks {
            path,
            tenant,
            format,
            company,
            currency,
            as_of,
            actor,
            stock_layers,
            profile,
            commit,
        } => {
            validate_tenant_slug(&tenant).map_err(|e| anyhow::anyhow!("{e}"))?;
            let input_path = resolve_path(cwd, &path);
            let stock_layers_resolved = stock_layers.as_deref().map(|p| resolve_path(cwd, p));
            let fmt = QuickBooksFormat::from_str(&format).map_err(|e| anyhow::anyhow!("{e}"))?;
            let ccy = Currency::new(&currency).map_err(|e| anyhow::anyhow!("{e}"))?;
            let profile_clean = profile.trim().to_ascii_lowercase();
            let business_profile = if profile_clean.is_empty() || profile_clean == "auto" {
                None
            } else {
                Some(BusinessProfile::from_str(&profile_clean).map_err(|e| anyhow::anyhow!("{e}"))?)
            };

            let (db, resolved_company) =
                open_migration_target(&data_dir, &tenant, company.as_deref(), commit)?;

            let mut opts = QuickBooksImportOptions {
                company: resolved_company,
                currency: ccy,
                format: fmt,
                commit,
                actor_id: actor,
                business_profile,
                ..Default::default()
            };
            if let Some(ref iso) = as_of {
                opts = opts
                    .with_as_of_iso(iso)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
            }

            let report = QuickBooksImporter::import_path_with_stock_layers(
                &input_path,
                stock_layers_resolved.as_deref(),
                &db,
                &opts,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;

            let ok = report.balanced
                && report.tied_out_to_source
                && report.errors.is_empty()
                && (!commit || report.committed);

            if json_mode {
                let out = json!({
                    "ok": ok,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": report,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_quickbooks_report(&tenant, &input_path, &report);
            }
            Ok(if ok { 0 } else { 1 })
        }
        MigrateCommand::Sap {
            dir,
            tenant,
            b1_dir,
            company,
            plant,
            currency,
            as_of,
            skip_blocked,
            strict_warnings,
            actor,
            commit,
        } => {
            validate_tenant_slug(&tenant).map_err(|e| anyhow::anyhow!("{e}"))?;
            let s4_path = resolve_path(cwd, &dir);
            let b1_path = b1_dir.as_ref().map(|p| resolve_path(cwd, p));
            let ccy = Currency::new(&currency).map_err(|e| anyhow::anyhow!("{e}"))?;

            let (db, resolved_company) =
                open_migration_target(&data_dir, &tenant, company.as_deref(), commit)?;

            let mut opts = SapCutoverOptions {
                company: resolved_company.as_str().to_string(),
                default_plant: plant,
                currency: ccy,
                commit,
                allow_warnings: !strict_warnings,
                skip_blocked_entities: skip_blocked,
                as_of_date: None,
                actor_id: actor,
            };
            if let Some(ref iso) = as_of {
                opts = opts
                    .with_as_of_iso(iso)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
            }

            let report =
                SapCutoverImporter::import_dir(Some(&s4_path), b1_path.as_deref(), &db, &opts)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;

            let ok = !report.blocked
                && report.blocking_errors.is_empty()
                && (!commit || report.committed);

            if json_mode {
                let out = json!({
                    "ok": ok,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": report,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_sap_report(&tenant, &s4_path, &report);
            }
            Ok(if ok { 0 } else { 1 })
        }
    }
}

fn resolve_path(base: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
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

fn open_migration_target(
    data_dir: &Path,
    tenant_slug: &str,
    requested_company: Option<&str>,
    commit: bool,
) -> Result<(std::sync::Arc<TenantDb>, CompanyCode)> {
    let reg_root = resolve_registry_root(data_dir);
    if !commit {
        // Pure dry-run: zero disk directories or SQLite files created.
        let existing_company = if reg_root.join("tenants").join(tenant_slug).join("workspace.sqlite").is_file() {
            TenantRegistry::open(&reg_root)
                .ok()
                .and_then(|reg| reg.open_tenant(tenant_slug).ok())
                .and_then(|db| infer_existing_company(&db))
        } else {
            None
        };
        let company = requested_company
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(CompanyCode::new)
            .or(existing_company)
            .unwrap_or_else(|| CompanyCode::new("US01"));
        let mem = std::sync::Arc::new(
            TenantDb::open_in_memory().map_err(|e| anyhow::anyhow!("{e}"))?,
        );
        return Ok((mem, company));
    }

    let registry = TenantRegistry::open(&reg_root).map_err(|e| anyhow::anyhow!("{e}"))?;
    let db = registry
        .open_or_create_tenant(tenant_slug, None)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let company = requested_company
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .or_else(|| infer_existing_company(&db))
        .unwrap_or_else(|| CompanyCode::new("US01"));
    Ok((db, company))
}

fn infer_existing_company(db: &TenantDb) -> Option<CompanyCode> {
    if let Ok(page) = db.with_reader(|conn| {
        MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(5),
                ..Default::default()
            },
        )
    }) && let Some(first) = page.items.into_iter().next()
    {
        return Some(first.data.company_code);
    }
    db.known_companies().ok().and_then(|v| v.into_iter().next())
}

fn print_quickbooks_report(tenant: &str, path: &Path, r: &MigrationTieOutReport) {
    let mode = if r.committed {
        "COMMITTED"
    } else if r.commit_requested {
        "REJECTED (0 WRITTEN)"
    } else {
        "DRY-RUN PREVIEW"
    };
    let status = if r.balanced && r.tied_out_to_source && r.errors.is_empty() {
        "BALANCED ($0.00 variance)"
    } else {
        "OUT OF BALANCE / ERRORS"
    };
    println!(
        "QuickBooks migration ({}) · tenant={} company={} · {} · {}",
        r.source_format,
        tenant,
        r.company.as_str(),
        mode,
        status
    );
    println!("  source:       {}", path.display());
    println!(
        "  staged:       {} accounts · {} customers · {} vendors · {} items · {} transactions ({} lines)",
        r.accounts_mapped,
        r.customers,
        r.vendors,
        r.items,
        r.transactions,
        r.journal_lines
    );
    println!(
        "  trial balance: DR {} · CR {} · variance {} · source_tb_verified={} ({})",
        r.trial_balance_debits,
        r.trial_balance_credits,
        r.trial_balance_variance,
        r.source_trial_balance_verified,
        r.source_tie_out_status
    );
    if r.committed {
        println!(
            "  persisted:    {} accounts · {} customers · {} vendors · {} items · {} journals",
            r.accounts_persisted,
            r.customers_persisted,
            r.vendors_persisted,
            r.items_persisted,
            r.journals_persisted
        );
    }
    if !r.warnings.is_empty() {
        println!("  warnings ({}):", r.warnings.len());
        for w in &r.warnings {
            println!("    - {w}");
        }
    }
    if !r.errors.is_empty() {
        println!("  errors ({}):", r.errors.len());
        for e in &r.errors {
            println!("    - {e}");
        }
    }
}

fn print_sap_report(tenant: &str, dir: &Path, r: &SapCutoverReport) {
    let mode = if r.committed {
        "COMMITTED"
    } else if r.commit_requested {
        "BLOCKED (0 WRITTEN)"
    } else {
        "DRY-RUN PREVIEW"
    };
    let status = if !r.blocked && r.blocking_errors.is_empty() {
        "READY / CLEAN"
    } else {
        "BLOCKED"
    };
    println!(
        "SAP LTMC cutover · tenant={} company={} plants=[{}] · {} · {}",
        tenant,
        r.company.as_str(),
        r.plants_discovered.join(", "),
        mode,
        status
    );
    println!("  source:    {}", dir.display());
    println!(
        "  tables:    S/4=[{}] B1=[{}]",
        r.s4_tables_loaded.join(", "),
        r.b1_tables_loaded.join(", ")
    );
    println!(
        "  staged:    {} plants · {} vendors · {} customers · {} work_centers · {} items · {} boms · {} routings · {} stock_positions",
        r.staged_counts.plants,
        r.staged_counts.vendors,
        r.staged_counts.customers,
        r.staged_counts.work_centers,
        r.staged_counts.items,
        r.staged_counts.boms,
        r.staged_counts.routings,
        r.staged_counts.stock_positions
    );
    println!(
        "  stock tie: qty={} · value={} {}",
        r.total_stock_qty,
        r.total_stock_value,
        r.currency.as_str()
    );
    if r.committed {
        println!(
            "  imported:  {} plants · {} vendors · {} customers · {} work_centers · {} items · {} boms · {} routings · {} stock_positions",
            r.imported_counts.plants,
            r.imported_counts.vendors,
            r.imported_counts.customers,
            r.imported_counts.work_centers,
            r.imported_counts.items,
            r.imported_counts.boms,
            r.imported_counts.routings,
            r.imported_counts.stock_positions
        );
    }
    if !r.warnings.is_empty() {
        println!("  warnings ({}):", r.warnings.len());
        for w in &r.warnings {
            println!("    - {w}");
        }
    }
    if !r.blocking_errors.is_empty() {
        println!("  blocking errors ({}):", r.blocking_errors.len());
        for e in &r.blocking_errors {
            println!("    - {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Args};
    use clap::Parser;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(tag: &str) -> Self {
            let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!(
                "bomcad-cli-migrate-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).expect("create test dir");
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cli_parses_migrate_quickbooks_and_sap_with_global_root_and_json() {
        let qb = Args::try_parse_from([
            "bomcad",
            "migrate",
            "quickbooks",
            "farm.iif",
            "--tenant",
            "voss-farms",
            "--root",
            "/tmp/bomcad-data",
            "--format",
            "iif",
            "--commit",
            "--json",
        ])
        .expect("parse quickbooks migrate");
        assert!(qb.json);
        assert_eq!(qb.root, Some(PathBuf::from("/tmp/bomcad-data")));
        match qb.command {
            Action::Migrate(MigrateArgs {
                command:
                    MigrateCommand::Quickbooks {
                        path,
                        tenant,
                        format,
                        commit,
                        ..
                    },
            }) => {
                assert_eq!(path, PathBuf::from("farm.iif"));
                assert_eq!(tenant, "voss-farms");
                assert_eq!(format, "iif");
                assert!(commit);
            }
            _ => panic!("expected Migrate::Quickbooks"),
        }

        let sap = Args::try_parse_from([
            "bomcad",
            "migrate",
            "sap",
            "./sap-ltmc",
            "--tenant",
            "volttrack-us",
            "--root",
            "/tmp/bomcad-data",
            "--commit",
        ])
        .expect("parse sap migrate");
        assert_eq!(sap.root, Some(PathBuf::from("/tmp/bomcad-data")));
        match sap.command {
            Action::Migrate(MigrateArgs {
                command:
                    MigrateCommand::Sap {
                        dir,
                        tenant,
                        commit,
                        ..
                    },
            }) => {
                assert_eq!(dir, PathBuf::from("./sap-ltmc"));
                assert_eq!(tenant, "volttrack-us");
                assert!(commit);
            }
            _ => panic!("expected Migrate::Sap"),
        }
    }

    #[test]
    fn cli_migrate_quickbooks_returns_zero_on_balanced_and_nonzero_on_unbalanced() {
        let td = TestDir::new("qb");
        let data_root = td.path().join("data");
        let balanced_path = td.path().join("balanced.iif");
        let unbalanced_path = td.path().join("unbalanced.iif");

        fs::write(
            &balanced_path,
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
             ACCNT\tChecking\tBANK\t1100\n\
             ACCNT\tSales\tINC\t4000\n\
             !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
             !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
             !ENDTRNS\n\
             TRNS\t1\tDEPOSIT\t04/01/2026\tChecking\t2500.00\tD-1\tDeposit\n\
             SPL\t2\tDEPOSIT\t04/01/2026\tSales\t-2500.00\tD-1\tDeposit\n\
             ENDTRNS\n",
        )
        .unwrap();

        fs::write(
            &unbalanced_path,
            "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n\
             ACCNT\tChecking\tBANK\t1100\n\
             ACCNT\tSales\tINC\t4000\n\
             !TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
             !SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tAMOUNT\tDOCNUM\tMEMO\n\
             !ENDTRNS\n\
             TRNS\t1\tDEPOSIT\t04/01/2026\tChecking\t2500.00\tD-1\tBad\n\
             SPL\t2\tDEPOSIT\t04/01/2026\tSales\t-2400.00\tD-1\tShort $100\n\
             ENDTRNS\n",
        )
        .unwrap();

        // Unbalanced returns exit code 1.
        let code = run_migrate(
            MigrateArgs {
                command: MigrateCommand::Quickbooks {
                    path: unbalanced_path,
                    tenant: "voss-farms".to_string(),
                    format: "iif".to_string(),
                    company: Some("VOSS".to_string()),
                    currency: "USD".to_string(),
                    as_of: None,
                    actor: "test".to_string(),
                    stock_layers: None,
                    profile: "auto".to_string(),
                    commit: false,
                },
            },
            td.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .expect("run unbalanced");
        assert_eq!(code, 1);
        assert!(!data_root.exists(), "dry-run must not create data_root");

        // Balanced with --commit returns exit code 0 and creates tenant SQLite vault.
        let code = run_migrate(
            MigrateArgs {
                command: MigrateCommand::Quickbooks {
                    path: balanced_path,
                    tenant: "voss-farms".to_string(),
                    format: "iif".to_string(),
                    company: Some("VOSS".to_string()),
                    currency: "USD".to_string(),
                    as_of: None,
                    actor: "test".to_string(),
                    stock_layers: None,
                    profile: "auto".to_string(),
                    commit: true,
                },
            },
            td.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .expect("run balanced commit");
        assert_eq!(code, 0);
        assert!(
            data_root
                .join(".bomcad")
                .join("tenants")
                .join("voss-farms")
                .join("workspace.sqlite")
                .is_file()
        );
    }

    #[test]
    fn cli_migrate_sap_commits_multi_plant_dir() {
        let td = TestDir::new("sap");
        let sap_dir = td.path().join("s4");
        let data_root = td.path().join("data");
        fs::create_dir_all(&sap_dir).unwrap();
        fs::write(
            sap_dir.join("MARA.csv"),
            "MATNR,MTART,MEINS,MAKTX\nMTR-100,ROH,EA,Servo Motor\n",
        )
        .unwrap();
        fs::write(
            sap_dir.join("MARC.csv"),
            "MATNR,WERKS,DISMM,DISPO,STRGR,DISLS,PLIFZ,EISBE,BESKZ\nMTR-100,US-01,PD,B01,10,EX,14,5,F\n",
        )
        .unwrap();
        fs::write(
            sap_dir.join("MBEW.csv"),
            "MATNR,BWKEY,VPRSV,STPRS,VERPR,PEINH,WAERS\nMTR-100,US-01,S,500.00,500.00,1,USD\n",
        )
        .unwrap();
        fs::write(
            sap_dir.join("MARD.csv"),
            "MATNR,WERKS,LGORT,LABST,INSME,SPEME\nMTR-100,US-01,RAW,8,0,0\n",
        )
        .unwrap();

        let code = run_migrate(
            MigrateArgs {
                command: MigrateCommand::Sap {
                    dir: sap_dir,
                    tenant: "volttrack-us".to_string(),
                    b1_dir: None,
                    company: Some("US01".to_string()),
                    plant: "US-01".to_string(),
                    currency: "USD".to_string(),
                    as_of: None,
                    skip_blocked: false,
                    strict_warnings: false,
                    actor: "test".to_string(),
                    commit: true,
                },
            },
            td.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .expect("run sap commit");
        assert_eq!(code, 0);
        assert!(
            data_root
                .join(".bomcad")
                .join("tenants")
                .join("volttrack-us")
                .join("workspace.sqlite")
                .is_file()
        );
    }
}
