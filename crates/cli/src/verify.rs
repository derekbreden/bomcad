//! CLI subcommand for verifying a workspace's live ledger, period locks, checkpoint hashes,
//! inventory valuation, customer deposits, and subledger tie-outs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use bomcad_books::{WorkspaceVerificationReport, verify_tenant_db};
use bomcad_erp_core::CompanyCode;
use bomcad_platform_db::{TenantDb, stage_verified_backup_bundle, validate_tenant_slug};
use clap::Args;
use serde::Serialize;

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Path to a `workspace.sqlite` file, `.tar.gz` backup archive, tenant folder, or workspace root.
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
    /// Print the compiled binary's machine-readable trust-boundary manifest and exit 0.
    #[arg(long)]
    pub manifest: bool,
    /// Fail unless the verified head chain hash or audit digest starts with this hex value (detects tail truncation).
    #[arg(long)]
    pub expect_head: Option<String>,
    /// Fail unless the verified ledger has reached at least this sequence number (detects tail truncation).
    #[arg(long)]
    pub expect_min_seq: Option<u64>,
}

#[derive(Debug, Serialize)]
struct TrustBoundaryManifest {
    bomcad_version: &'static str,
    trust_doc: &'static str,
    proofs_doc: &'static str,
    verify_script: &'static str,
    kernel_crate: &'static str,
    kernel_modules: &'static [&'static str],
    verus_verified_conditions: u32,
    lean_models: u32,
    lean_theorems: u32,
    lean_parity_harnesses: u32,
    proptest_fuzz_suites: u32,
    mutation_chokepoints: u32,
    live_verify_checks: &'static [&'static str],
    financial_clippy_locked_crates: &'static [&'static str],
    storage_guarantees: &'static [&'static str],
    out_of_scope: &'static [&'static str],
}

fn trust_boundary_manifest() -> TrustBoundaryManifest {
    TrustBoundaryManifest {
        bomcad_version: env!("CARGO_PKG_VERSION"),
        trust_doc: "proofs/TRUST.md",
        proofs_doc: "proofs/README.md",
        verify_script: "scripts/verify_kernel.py",
        kernel_crate: "crates/erp-kernel",
        kernel_modules: &[
            "journal",
            "allocation",
            "fifo",
            "reservation",
            "settlement",
            "checks",
            "period",
            "consolidation",
            "op_flow",
            "tax_payroll",
        ],
        verus_verified_conditions: 249,
        lean_models: 6,
        lean_theorems: 87,
        lean_parity_harnesses: 12,
        proptest_fuzz_suites: 9,
        mutation_chokepoints: 18,
        live_verify_checks: &[
            "event_chain",
            "journals",
            "trial_balance",
            "closed_periods",
            "inventory",
            "deposits",
            "subledgers",
            "attachments",
        ],
        financial_clippy_locked_crates: &[
            "bomcad-erp-kernel",
            "bomcad-erp-core",
            "bomcad-ledger",
            "bomcad-finance",
            "bomcad-books",
        ],
        storage_guarantees: &[
            "SQLite WAL mode with PRAGMA synchronous = FULL",
            "Migration v5 SHA-256 hash-chained event_chain_hash plus closed-period chart/tax-line binding and job-level WIP-to-GL reconciliation",
            "Mandatory manifest.json + SHA-256 + snapshot-consistent stats + staged verification and rollback-guarded directory replacement (standard & stored gzip)",
            "Migration v6 commit-bound SQLite http_idempotency_keys: ledger commits atomically transition keys to durable committed recovery; read-only verify/export never clears active claims",
            "CPA ZIP and QuickBooks IIF exports fail closed if live ledger verification fails, and flag GL balances lacking supporting subledger registers in manifest.json",
            "Least-privilege Role::Cashier separated from stock write-offs/reversals (AdjustStock), below-catalog/below-cost price overrides (OverridePrice), GL posting, period close, and COA mutation",
        ],
        out_of_scope: &[
            "rustc/LLVM code generation, SQLite C engine, OS kernel, and disk hardware under power loss",
            "Direct ACH payroll disbursement, EFTPS tax remittance, and IRS/state e-filing submission",
            "Hosted bank aggregator credentials (imports use CSV, OFX/QFX/QBO, or JSON files)",
            "3D CAD floating-point geometry crates (scene, query, fit, render)",
            "External TLS termination, reverse proxy hardening, and off-machine backup retention",
        ],
    }
}

pub fn run_verify(
    args: VerifyArgs,
    cwd: &Path,
    root: Option<&Path>,
    as_json: bool,
) -> Result<i32> {
    if args.manifest {
        let manifest = trust_boundary_manifest();
        if as_json {
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        } else {
            print_human_manifest(&manifest);
        }
        return Ok(0);
    }
    let db_path = resolve_db_path(&args, cwd, root)?;
    if !db_path.is_file() {
        bail!("workspace database not found at {}", db_path.display());
    }

    let is_archive = db_path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.ends_with(".tar.gz") || n.ends_with(".tgz"));

    let _staged_dir;
    let open_path = if is_archive {
        let bytes = std::fs::read(&db_path)
            .with_context(|| format!("reading backup archive {}", db_path.display()))?;
        let tmp = tempfile::tempdir().context("creating temporary archive verification dir")?;
        let staged = stage_verified_backup_bundle(&bytes, tmp.path())
            .with_context(|| format!("validating backup archive {}", db_path.display()))?;
        _staged_dir = Some(tmp);
        staged
    } else {
        _staged_dir = None;
        db_path.clone()
    };

    let db = Arc::new(
        TenantDb::open_read_only(&open_path)
            .with_context(|| format!("opening workspace database read-only {}", db_path.display()))?,
    );
    let company = args
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);

    let mut report = verify_tenant_db(&db, company.as_ref())
        .with_context(|| format!("verifying {}", db_path.display()))?;

    let mut pin_issues = Vec::new();
    if let Some(min_seq) = args.expect_min_seq
        && report.latest_seq < min_seq
    {
        pin_issues.push(format!(
            "Ledger truncated or behind pinned checkpoint: latest_seq {} < expected minimum {}",
            report.latest_seq, min_seq
        ));
    }
    if let Some(raw_head) = args.expect_head.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let want = raw_head.to_ascii_lowercase();
        let head_ok = report
            .head_chain_hash
            .as_deref()
            .is_some_and(|h| h.to_ascii_lowercase().starts_with(&want))
            || report.audit_digest_sha256.to_ascii_lowercase().starts_with(&want);
        if !head_ok {
            pin_issues.push(format!(
                "Pinned head mismatch: expected prefix '{want}', observed chain head '{}' and audit digest '{}'",
                report.head_chain_hash.as_deref().unwrap_or("none"),
                report.audit_digest_sha256
            ));
        }
    }
    if !pin_issues.is_empty() {
        report.passed = false;
        report.checks.push(bomcad_books::VerificationCheck {
            id: "pinned_head".to_string(),
            label: "Pinned head check".to_string(),
            passed: false,
            summary: format!("{} external checkpoint mismatch(es)", pin_issues.len()),
            count: pin_issues.len(),
            issues: pin_issues,
        });
    }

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

fn print_human_manifest(m: &TrustBoundaryManifest) {
    println!("Bomcad Trust-Boundary Manifest (v{})", m.bomcad_version);
    println!("Docs:    {} · {}", m.trust_doc, m.proofs_doc);
    println!("Verify:  python3 {} [--with-rust]", m.verify_script);
    println!();
    println!(
        "Formal kernel ({}): {} modules, {} Verus VCs (--no-cheating)",
        m.kernel_crate,
        m.kernel_modules.len(),
        m.verus_verified_conditions
    );
    println!("  modules: {}", m.kernel_modules.join(", "));
    println!(
        "Independent models: {} Lean 4 files, {} theorems, {} parity harnesses",
        m.lean_models, m.lean_theorems, m.lean_parity_harnesses
    );
    println!(
        "Fuzzing & mutation: {} proptest suites, {} mutation chokepoints",
        m.proptest_fuzz_suites, m.mutation_chokepoints
    );
    println!("Live verify checks: {}", m.live_verify_checks.join(", "));
    println!(
        "Clippy float/unwrap denied: {}",
        m.financial_clippy_locked_crates.join(", ")
    );
    println!();
    println!("Storage & runtime guarantees:");
    for item in m.storage_guarantees {
        println!("  - {item}");
    }
    println!();
    println!("Explicit out-of-scope boundaries:");
    for item in m.out_of_scope {
        println!("  - {item}");
    }
}
