//! CLI subcommands for everyday Books workflows: bank statement import, CPA `.zip` package
//! export, and bidirectional QuickBooks `.IIF` export.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use bomcad_books::{
    ActionSignOff, BooksWorkspace, StatementFormat,
    build_accountant_zip_bytes_extended, export_quickbooks_iif,
    import_cpa_adjusting_entries_csv,
};
use bomcad_erp_core::CompanyCode;
use bomcad_master::{CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::{TenantDb, validate_tenant_slug};
use chrono::NaiveDate;
use clap::{Args, Subcommand};
use serde_json::json;

#[derive(Debug, Args)]
pub struct BooksArgs {
    #[command(subcommand)]
    pub command: BooksCommand,
}

#[derive(Debug, Subcommand)]
pub enum BooksCommand {
    /// Import a bank or credit-card statement (`.csv`, `.ofx`, `.qfx`, `.qbo`, `.json`) into a tenant's Books ledger.
    ImportBank {
        /// Path to the statement file (`.csv`, `.ofx`, `.qfx`, `.qbo`, or `.json`).
        path: PathBuf,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Workspace root containing `.bomcad/tenants/` (defaults to `--root` or current directory).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target company code inside the tenant vault (defaults to the tenant's first company).
        #[arg(long)]
        company: Option<String>,
        /// Bank or credit-card GL account code (default: `1100`).
        #[arg(long, default_value = "1100")]
        account: String,
        /// Input format: `auto`, `csv`, `ofx`, or `json`.
        #[arg(long, default_value = "auto")]
        format: String,
        /// Optional sign convention override: `bank` or `credit-card`.
        #[arg(long)]
        sign_convention: Option<String>,
        /// Invert imported line signs (`true` when card purchases are negative, `false` when positive).
        #[arg(long)]
        invert_signs: Option<bool>,
        /// Actor ID recorded in the immutable audit log.
        #[arg(long, default_value = "cli-books")]
        actor: String,
    },
    /// Export the checksum-verified CPA Accountant Package (`.zip`) for a date range.
    ExportCpa {
        /// Output path for the `.zip` archive.
        out: PathBuf,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Period start date (`YYYY-MM-DD`).
        #[arg(long)]
        from: String,
        /// Period end date (`YYYY-MM-DD`).
        #[arg(long)]
        to: String,
        /// Workspace root containing `.bomcad/tenants/` (defaults to `--root` or current directory).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target company code inside the tenant vault (defaults to the tenant's first company).
        #[arg(long)]
        company: Option<String>,
        /// Tax profile: `auto`, `smb_general`, `ag_farm`, or `enterprise_mfg`.
        #[arg(long, default_value = "auto")]
        profile: String,
        /// Include supplemental CPA tax schedules (cash-to-accrual bridge, Form 4136, Form 943, loan schedule).
        #[arg(long)]
        extended: bool,
    },
    /// Export the Chart of Accounts and balanced journals in portable QuickBooks Desktop `.IIF` format.
    ExportIif {
        /// Output path for the `.iif` file.
        out: PathBuf,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Optional start date filter (`YYYY-MM-DD`).
        #[arg(long)]
        from: Option<String>,
        /// Optional end date filter (`YYYY-MM-DD`).
        #[arg(long)]
        to: Option<String>,
        /// Workspace root containing `.bomcad/tenants/` (defaults to `--root` or current directory).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target company code inside the tenant vault (defaults to the tenant's first company).
        #[arg(long)]
        company: Option<String>,
    },
    /// Import CPA year-end adjusting journal entries from `10_cpa_adjustments_template.csv`.
    ImportCpaAdjustments {
        /// Path to the filled CPA adjustments CSV file.
        path: PathBuf,
        /// Target tenant slug (`[a-z0-9_-]{1,64}`).
        #[arg(long)]
        tenant: String,
        /// Workspace root containing `.bomcad/tenants/` (defaults to `--root` or current directory).
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Target company code inside the tenant vault (defaults to the tenant's first company).
        #[arg(long)]
        company: Option<String>,
        /// Actor ID recorded in the immutable audit log.
        #[arg(long, default_value = "cli-cpa")]
        actor: String,
    },
}

pub fn run_books(
    args: BooksArgs,
    cwd: &Path,
    root: Option<&Path>,
    json_mode: bool,
    started: Instant,
) -> Result<i32> {
    match args.command {
        BooksCommand::ImportBank {
            path,
            tenant,
            workspace,
            company,
            account,
            format,
            sign_convention,
            invert_signs,
            actor,
        } => {
            let input_path = resolve_path(cwd, &path);
            let raw_content = std::fs::read_to_string(&input_path)
                .with_context(|| format!("reading statement {}", input_path.display()))?;
            let fmt = parse_statement_format(&format, &input_path)?;
            let parsed_sign_conv = match sign_convention
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                None => None,
                Some("bank") | Some("bank_checking") | Some("checking") => {
                    Some(bomcad_books::StatementSignConvention::BankChecking)
                }
                Some("credit-card") | Some("credit_card") | Some("card") => {
                    Some(bomcad_books::StatementSignConvention::CreditCard)
                }
                Some(other) => {
                    anyhow::bail!(
                        "unsupported --sign-convention '{other}' (expected bank or credit-card)"
                    );
                }
            };
            let source_label = input_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("statement")
                .to_string();

            let ws = open_books_workspace(
                cwd,
                workspace.as_deref().or(root),
                &tenant,
                company.as_deref(),
            )?;
            let sign_off = ActionSignOff {
                confirmed: true,
                actor_id: Some(actor),
                display_name: Some("CLI Books".to_string()),
                role: Some("admin".to_string()),
            };
            let result = bomcad_books::import_statement_with_options(
                &ws,
                bomcad_books::ImportStatementOptionsRequest {
                    account_code: account,
                    format: fmt,
                    source_label,
                    sign_convention: parsed_sign_conv,
                    statement_id: None,
                    period_start: None,
                    period_end: None,
                    opening_balance: None,
                    closing_balance: None,
                    raw_content: Some(raw_content),
                    lines: Vec::new(),
                    invert_signs,
                    csv_column_map: None,
                    sign_off,
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;

            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "result": result,
                    }))?
                );
            } else {
                println!(
                    "Imported bank statement into {} ({}) account {}",
                    tenant,
                    ws.company(),
                    result.account_code.as_str()
                );
                println!("  File:           {}", input_path.display());
                println!("  Imported:       {} new line(s)", result.imported_count);
                println!("  Duplicates:     {} skipped", result.duplicate_skipped_count);
                println!("  Signs inverted: {}", result.signs_inverted);
                println!("  Import ID:      {}", result.import_id);
                for warn in &result.warnings {
                    println!("  Warning:        {warn}");
                }
            }
            Ok(0)
        }
        BooksCommand::ExportCpa {
            out,
            tenant,
            from,
            to,
            workspace,
            company,
            profile,
            extended,
        } => {
            let from_date = parse_iso_date(&from, "--from")?;
            let to_date = parse_iso_date(&to, "--to")?;
            let out_path = resolve_path(cwd, &out);
            let ws = open_books_workspace_read_only(
                cwd,
                workspace.as_deref().or(root),
                &tenant,
                company.as_deref(),
            )?;
            require_verified_before_export(&ws, "CPA export")?;
            let artifact =
                build_accountant_zip_bytes_extended(&ws, from_date, to_date, &profile, extended)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&out_path, &artifact.zip_bytes)
                .with_context(|| format!("writing CPA package {}", out_path.display()))?;

            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "result": {
                            "path": out_path,
                            "filename": artifact.filename,
                            "sha256": artifact.sha256,
                            "size_bytes": artifact.size_bytes,
                            "files": artifact.files,
                            "review_exceptions": artifact.review_exceptions,
                        },
                    }))?
                );
            } else {
                println!("Exported CPA Accountant Package for {} ({})", tenant, ws.company());
                println!("  Output: {}", out_path.display());
                println!("  Files:  {} ({} bytes)", artifact.files.len(), artifact.size_bytes);
                println!("  SHA256: {}", artifact.sha256);
                if !artifact.review_exceptions.is_empty() {
                    println!("  CPA Review Exceptions ({}):", artifact.review_exceptions.len());
                    for exc in &artifact.review_exceptions {
                        println!("    - {exc}");
                    }
                }
            }
            Ok(0)
        }
        BooksCommand::ExportIif {
            out,
            tenant,
            from,
            to,
            workspace,
            company,
        } => {
            let from_date = match from.as_deref() {
                Some(s) => Some(parse_iso_date(s, "--from")?),
                None => None,
            };
            let to_date = match to.as_deref() {
                Some(s) => Some(parse_iso_date(s, "--to")?),
                None => None,
            };
            let out_path = resolve_path(cwd, &out);
            let ws = open_books_workspace_read_only(
                cwd,
                workspace.as_deref().or(root),
                &tenant,
                company.as_deref(),
            )?;
            require_verified_before_export(&ws, "IIF export")?;
            let export = export_quickbooks_iif(&ws, from_date, to_date)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&out_path, export.content.as_bytes())
                .with_context(|| format!("writing IIF export {}", out_path.display()))?;
            let stock_layers_path = if let Some(ref layers_csv) = export.stock_layers_csv {
                let p = out_path.with_extension("stock-layers.csv");
                std::fs::write(&p, layers_csv.as_bytes())
                    .with_context(|| format!("writing stock layers CSV {}", p.display()))?;
                Some(p)
            } else {
                None
            };
            let open_receipts_path = if let Some(ref receipts_csv) = export.open_receipts_csv {
                let p = out_path.with_extension("open-receipts.csv");
                std::fs::write(&p, receipts_csv.as_bytes())
                    .with_context(|| format!("writing open receipts CSV {}", p.display()))?;
                Some(p)
            } else {
                None
            };
            let open_deposits_path = if let Some(ref deposits_csv) = export.open_deposits_csv {
                let p = out_path.with_extension("open-deposits.csv");
                std::fs::write(&p, deposits_csv.as_bytes())
                    .with_context(|| format!("writing open deposits CSV {}", p.display()))?;
                Some(p)
            } else {
                None
            };

            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "result": {
                            "path": out_path,
                            "stock_layers_path": stock_layers_path,
                            "open_receipts_path": open_receipts_path,
                            "open_deposits_path": open_deposits_path,
                            "company_code": export.company_code,
                            "legal_name": export.legal_name,
                            "currency": export.currency,
                            "account_count": export.account_count,
                            "transaction_count": export.transaction_count,
                            "stock_layer_count": export.stock_layer_count,
                            "open_receipt_count": export.open_receipt_count,
                            "open_deposit_count": export.open_deposit_count,
                            "sha256": export.sha256,
                        },
                    }))?
                );
            } else {
                println!(
                    "Exported QuickBooks IIF for {} ({})",
                    tenant, export.company_code
                );
                println!("  Output:        {}", out_path.display());
                if let Some(ref lp) = stock_layers_path {
                    println!(
                        "  Stock layers:  {} ({} open FIFO layer(s))",
                        lp.display(),
                        export.stock_layer_count
                    );
                }
                if let Some(ref rp) = open_receipts_path {
                    println!(
                        "  Open receipts: {} ({} goods receipt(s))",
                        rp.display(),
                        export.open_receipt_count
                    );
                }
                if let Some(ref dp) = open_deposits_path {
                    println!(
                        "  Open deposits: {} ({} open customer deposit(s))",
                        dp.display(),
                        export.open_deposit_count
                    );
                }
                println!("  Accounts:      {}", export.account_count);
                println!("  Transactions:  {}", export.transaction_count);
                println!("  SHA256:        {}", export.sha256);
            }
            Ok(0)
        }
        BooksCommand::ImportCpaAdjustments {
            path,
            tenant,
            workspace,
            company,
            actor,
        } => {
            let input_path = resolve_path(cwd, &path);
            let csv_text = std::fs::read_to_string(&input_path)
                .with_context(|| format!("reading CPA adjustments CSV {}", input_path.display()))?;
            let ws = open_books_workspace(
                cwd,
                workspace.as_deref().or(root),
                &tenant,
                company.as_deref(),
            )?;
            let sign_off = ActionSignOff {
                confirmed: true,
                actor_id: Some(actor),
                display_name: Some("CPA Accountant".to_string()),
                role: Some("accountant".to_string()),
            };
            let result = import_cpa_adjusting_entries_csv(&ws, &csv_text, sign_off)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "result": result,
                    }))?
                );
            } else {
                println!("Imported CPA adjusting entries for {} ({})", tenant, ws.company());
                println!("  Posted:  {} journal(s)", result.posted_count);
                println!("  Skipped: {} already posted", result.skipped_existing_count);
                println!("  Debits:  {} · Credits: {}", result.total_debits, result.total_credits);
            }
            Ok(0)
        }
    }
}

fn resolve_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn parse_iso_date(raw: &str, flag: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .with_context(|| format!("invalid {flag} date '{raw}' (expected YYYY-MM-DD)"))
}

fn parse_statement_format(format: &str, path: &Path) -> Result<StatementFormat> {
    match format.trim().to_ascii_lowercase().as_str() {
        "csv" => Ok(StatementFormat::Csv),
        "ofx" | "qfx" | "qbo" => Ok(StatementFormat::Ofx),
        "json" | "jsonl" => Ok(StatementFormat::JsonLines),
        "auto" => {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match ext.as_str() {
                "ofx" | "qfx" | "qbo" => Ok(StatementFormat::Ofx),
                "json" | "jsonl" => Ok(StatementFormat::JsonLines),
                _ => Ok(StatementFormat::Csv),
            }
        }
        other => bail!("unsupported --format '{other}' (expected auto, csv, ofx, or json)"),
    }
}

fn require_verified_before_export(ws: &BooksWorkspace, label: &str) -> Result<()> {
    let report = bomcad_books::verify_workspace(ws).map_err(|e| anyhow::anyhow!("{e}"))?;
    if !report.passed {
        let failed: Vec<String> = report
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| {
                let first = c.issues.first().map(String::as_str).unwrap_or(&c.summary);
                format!("{}: {}", c.label, first)
            })
            .collect();
        bail!(
            "refusing {label} because workspace verification failed ({})",
            failed.join("; ")
        );
    }
    Ok(())
}

fn open_books_workspace_read_only(
    cwd: &Path,
    data_root_opt: Option<&Path>,
    tenant: &str,
    requested_company: Option<&str>,
) -> Result<BooksWorkspace> {
    let (tenant_dir, db_path) = resolve_books_tenant_db(cwd, data_root_opt, tenant)?;
    let _ = tenant_dir;
    let db = Arc::new(
        TenantDb::open_read_only(&db_path)
            .with_context(|| format!("opening tenant database read-only {}", db_path.display()))?,
    );
    let company = resolve_company_code(&db, requested_company);
    BooksWorkspace::open_read_only(db, company).map_err(|e| anyhow::anyhow!("{e}"))
}

fn open_books_workspace(
    cwd: &Path,
    data_root_opt: Option<&Path>,
    tenant: &str,
    requested_company: Option<&str>,
) -> Result<BooksWorkspace> {
    let (tenant_dir, db_path) = resolve_books_tenant_db(cwd, data_root_opt, tenant)?;
    let db = Arc::new(
        TenantDb::open(&db_path)
            .with_context(|| format!("opening tenant database {}", db_path.display()))?,
    );
    let company = resolve_company_code(&db, requested_company);
    BooksWorkspace::open_on_tenant_db(db, company, tenant_dir.join("attachments"), None)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

fn resolve_books_tenant_db(
    cwd: &Path,
    data_root_opt: Option<&Path>,
    tenant: &str,
) -> Result<(PathBuf, PathBuf)> {
    let slug = tenant.trim();
    validate_tenant_slug(slug).map_err(|e| anyhow::anyhow!("invalid --tenant '{slug}': {e}"))?;

    let base = resolve_path(cwd, data_root_opt.unwrap_or(Path::new(".")));
    let reg_root = if base.file_name().and_then(|s| s.to_str()) == Some(".bomcad")
        || base.join("tenants").is_dir()
    {
        base
    } else {
        base.join(".bomcad")
    };
    let tenant_dir = reg_root.join("tenants").join(slug);
    let db_path = tenant_dir.join("workspace.sqlite");
    if !db_path.is_file() {
        bail!(
            "tenant database not found at {} (migrate or create tenant '{}' first)",
            db_path.display(),
            slug
        );
    }
    Ok((tenant_dir, db_path))
}

fn resolve_company_code(db: &TenantDb, requested_company: Option<&str>) -> CompanyCode {
    requested_company
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .or_else(|| {
            db.with_reader(|conn| {
                MasterStore::list::<CompanyRecord>(
                    conn,
                    &ListQuery {
                        include_archived: false,
                        limit: Some(5),
                        ..Default::default()
                    },
                )
            })
            .ok()
            .and_then(|page| page.items.into_iter().next())
            .map(|stored| stored.data.company_code)
        })
        .unwrap_or_else(|| CompanyCode::new("US01"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::{MigrateArgs, MigrateCommand, run_migrate};
    use bomcad_books::verify_tenant_db;
    use tempfile::tempdir;

    #[test]
    fn cli_books_import_bank_export_cpa_and_iif_roundtrip() {
        let dir = tempdir().unwrap();
        let data_root = dir.path().join("ws");

        let iif_path = dir.path().join("source.iif");
        std::fs::write(
            &iif_path,
            concat!(
                "!ACCNT\tNAME\tACCNTTYPE\tACCNUM\n",
                "ACCNT\tChecking\tBANK\t1100\n",
                "ACCNT\tAccounts Receivable\tAR\t1200\n",
                "ACCNT\tAccounts Payable\tAP\t2100\n",
                "ACCNT\tOwner Equity\tEQUITY\t3000\n",
                "ACCNT\tShop Sales\tINC\t4000\n",
                "ACCNT\tParts Expense\tEXP\t6100\n",
                "!TRNS\tTRNSID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
                "!SPL\tSPLID\tTRNSTYPE\tDATE\tACCNT\tNAME\tAMOUNT\tDOCNUM\tMEMO\n",
                "!ENDTRNS\n",
                "TRNS\t1\tGENERAL JOURNAL\t01/02/2026\tChecking\t\t10000.00\tOPEN-1\tOpening cash\n",
                "SPL\t2\tGENERAL JOURNAL\t01/02/2026\tOwner Equity\t\t-10000.00\tOPEN-1\tOpening equity\n",
                "ENDTRNS\n",
                "TRNS\t3\tBILL\t01/10/2026\tAccounts Payable\tQBP Distributors\t-450.00\tBILL-1\tParts\n",
                "SPL\t4\tBILL\t01/10/2026\tParts Expense\tQBP Distributors\t450.00\tBILL-1\tParts\n",
                "ENDTRNS\n",
                "TRNS\t5\tINVOICE\t01/12/2026\tAccounts Receivable\tRiverside Courier\t640.00\tINV-1\tTune-up\n",
                "SPL\t6\tINVOICE\t01/12/2026\tShop Sales\tRiverside Courier\t-640.00\tINV-1\tTune-up\n",
                "ENDTRNS\n",
                "TRNS\t7\tPAYMENT\t01/15/2026\tChecking\tRiverside Courier\t640.00\tPMT-1\tPayment INV-1\n",
                "SPL\t8\tPAYMENT\t01/15/2026\tAccounts Receivable\tRiverside Courier\t-640.00\tPMT-1\tPayment INV-1\n",
                "ENDTRNS\n",
            ),
        )
        .unwrap();

        let code = run_migrate(
            MigrateArgs {
                command: MigrateCommand::Quickbooks {
                    path: iif_path,
                    tenant: "shop-a".into(),
                    format: "iif".into(),
                    company: Some("US01".into()),
                    currency: "USD".into(),
                    as_of: None,
                    actor: "test".into(),
                    stock_layers: None,
                    profile: "auto".into(),
                    commit: true,
                },
            },
            dir.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .unwrap();
        assert_eq!(code, 0);

        // 1. Import bank CSV.
        let bank_csv = dir.path().join("bank.csv");
        std::fs::write(
            &bank_csv,
            "Date,Description,Amount\n2026-01-15,Riverside Courier ACH,640.00\n",
        )
        .unwrap();
        let code = run_books(
            BooksArgs {
                command: BooksCommand::ImportBank {
                    path: bank_csv,
                    tenant: "shop-a".into(),
                    workspace: Some(data_root.clone()),
                    company: None,
                    account: "1100".into(),
                    format: "auto".into(),
                    sign_convention: None,
                    invert_signs: None,
                    actor: "test".into(),
                },
            },
            dir.path(),
            None,
            true,
            Instant::now(),
        )
        .unwrap();
        assert_eq!(code, 0);

        // 2. Export CPA ZIP.
        let cpa_zip = dir.path().join("cpa.zip");
        let code = run_books(
            BooksArgs {
                command: BooksCommand::ExportCpa {
                    out: cpa_zip.clone(),
                    tenant: "shop-a".into(),
                    from: "2026-01-01".into(),
                    to: "2026-12-31".into(),
                    workspace: Some(data_root.clone()),
                    company: None,
                    profile: "auto".into(),
                    extended: false,
                },
            },
            dir.path(),
            None,
            true,
            Instant::now(),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(std::fs::metadata(&cpa_zip).unwrap().len() > 200);

        // 3. Export IIF and re-import into a brand-new tenant, then verify 7/7 checks pass.
        let exported_iif = dir.path().join("exported.iif");
        let code = run_books(
            BooksArgs {
                command: BooksCommand::ExportIif {
                    out: exported_iif.clone(),
                    tenant: "shop-a".into(),
                    from: None,
                    to: None,
                    workspace: Some(data_root.clone()),
                    company: None,
                },
            },
            dir.path(),
            None,
            true,
            Instant::now(),
        )
        .unwrap();
        assert_eq!(code, 0);

        let reimport_code = run_migrate(
            MigrateArgs {
                command: MigrateCommand::Quickbooks {
                    path: exported_iif,
                    tenant: "shop-b".into(),
                    format: "iif".into(),
                    company: Some("US01".into()),
                    currency: "USD".into(),
                    as_of: None,
                    actor: "test".into(),
                    stock_layers: None,
                    profile: "auto".into(),
                    commit: true,
                },
            },
            dir.path(),
            Some(&data_root),
            true,
            Instant::now(),
        )
        .unwrap();
        assert_eq!(reimport_code, 0);

        let reimported_db = Arc::new(
            TenantDb::open(
                data_root
                    .join(".bomcad")
                    .join("tenants")
                    .join("shop-b")
                    .join("workspace.sqlite"),
            )
            .unwrap(),
        );
        let report = verify_tenant_db(&reimported_db, Some(&CompanyCode::new("US01"))).unwrap();
        assert!(report.passed, "round-tripped IIF failed verify: {report:#?}");
    }
}
