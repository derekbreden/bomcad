//! CLI subcommand for verifying a workspace's live ledger, period locks, checkpoint hashes,
//! inventory valuation, customer deposits, and subledger tie-outs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use bomcad_books::{WorkspaceVerificationReport, verify_tenant_db};
use bomcad_erp_core::CompanyCode;
use bomcad_platform_db::{TenantDb, validate_tenant_slug};
use clap::Args;

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Path to a `workspace.sqlite` file, tenant folder, or workspace root.
    pub target: Option<PathBuf>,
    /// Tenant slug under `<workspace>/.bomcad/tenants/<slug>/workspace.sqlite`.
    #[arg(long)]
    pub tenant: Option<String>,
    /// Workspace root containing `.bomcad/tenants/` (defaults to `--root` or current directory).
    #[arg(long)]
    pub workspace: Option<PathBuf>,
    /// Company code to verify (defaults to the workspace's first company).
    #[arg(long)]
    pub company: Option<String>,
}

pub fn run_verify(
    args: VerifyArgs,
    cwd: &Path,
    root: Option<&Path>,
    as_json: bool,
) -> Result<i32> {
    let db_path = resolve_db_path(&args, cwd, root)?;
    if !db_path.is_file() {
        bail!("workspace database not found at {}", db_path.display());
    }

    let db = Arc::new(
        TenantDb::open(&db_path)
            .with_context(|| format!("opening workspace database {}", db_path.display()))?,
    );
    let company = args
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);

    let report = verify_tenant_db(&db, company.as_ref())
        .with_context(|| format!("verifying {}", db_path.display()))?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_human_report(&db_path, &report);
    }

    Ok(if report.passed { 0 } else { 1 })
}

fn resolve_db_path(args: &VerifyArgs, cwd: &Path, root: Option<&Path>) -> Result<PathBuf> {
    let base = args
        .workspace
        .as_deref()
        .or(root)
        .map(|p| if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) })
        .unwrap_or_else(|| cwd.to_path_buf());

    if let Some(target) = &args.target {
        let resolved = if target.is_absolute() {
            target.clone()
        } else {
            cwd.join(target)
        };
        if resolved.is_file() {
            return Ok(resolved);
        }
        if resolved.is_dir() {
            let direct = resolved.join("workspace.sqlite");
            if direct.is_file() {
                return Ok(direct);
            }
            return resolve_from_workspace_root(&resolved, args.tenant.as_deref());
        }
        return Ok(resolved);
    }

    resolve_from_workspace_root(&base, args.tenant.as_deref())
}

fn resolve_from_workspace_root(root: &Path, tenant: Option<&str>) -> Result<PathBuf> {
    if let Some(slug) = tenant {
        let slug = slug.trim();
        validate_tenant_slug(slug).map_err(|e| anyhow::anyhow!("invalid --tenant '{slug}': {e}"))?;
        return Ok(root
            .join(".bomcad")
            .join("tenants")
            .join(slug)
            .join("workspace.sqlite"));
    }

    let direct = root.join("workspace.sqlite");
    if direct.is_file() {
        return Ok(direct);
    }

    let tenants_dir = root.join(".bomcad").join("tenants");
    if tenants_dir.is_dir() {
        let mut slugs: Vec<String> = std::fs::read_dir(&tenants_dir)?
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let path = entry.path();
                if path.join("workspace.sqlite").is_file() {
                    path.file_name().and_then(|s| s.to_str()).map(str::to_owned)
                } else {
                    None
                }
            })
            .collect();
        slugs.sort();

        if slugs.len() == 1 {
            return Ok(tenants_dir.join(&slugs[0]).join("workspace.sqlite"));
        }
        if slugs.iter().any(|s| s == "default") {
            return Ok(tenants_dir.join("default").join("workspace.sqlite"));
        }
        if !slugs.is_empty() {
            bail!(
                "multiple tenants found under {}: {} (pass --tenant <slug>)",
                tenants_dir.display(),
                slugs.join(", ")
            );
        }
    }

    bail!(
        "no workspace.sqlite found under {} (pass a path to workspace.sqlite or --workspace <dir> --tenant <slug>)",
        root.display()
    )
}

fn print_human_report(db_path: &Path, report: &WorkspaceVerificationReport) {
    let status = if report.passed {
        "PASSED (every balance and period ties out)"
    } else {
        "FAILED (issues found)"
    };
    let closed = if report.closed_periods.is_empty() {
        "None closed yet".to_string()
    } else {
        report.closed_periods.join(", ")
    };

    println!(
        "Books verification — {} ({}) [{}]",
        report.company_name, report.company_code, report.currency
    );
    println!("Database: {}", db_path.display());
    println!("Status:   {status}");
    println!(
        "Ledger:   {} events (seq #{}) · Bomcad {}",
        report.event_count, report.latest_seq, report.bomcad_version
    );
    println!("Periods:  {closed}");
    println!();

    for check in &report.checks {
        let tag = if check.passed { "[OK]  " } else { "[FAIL]" };
        println!(
            "  {tag} {:<24} {} ({})",
            check.label, check.summary, check.count
        );
        for issue in &check.issues {
            println!("         - {issue}");
        }
    }

    println!();
    println!("Audit digest (SHA-256): {}", report.audit_digest_sha256);
}
