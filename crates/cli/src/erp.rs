use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use bomcad_compliance::{DeEuCompliancePack, MxCfdiPack, NexusConfig, UsSalesTaxPack};
use bomcad_configurator::{run_cpq_configure, soda_dispenser_model, volttrack_model};
use bomcad_erp_core::{
    ComplianceArtifact, CompliancePack, EventStore, JsonlSqliteStore, SqliteWalServerStore,
};
use bomcad_procure::reconcile_homesodamachine;
use bomcad_server::{ServerConfig, serve};
use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::Invocation;

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Workspace directory storing `.bomcad/auth.sqlite` and tenant databases.
    #[arg(long, default_value = ".")]
    pub workspace: PathBuf,

    /// TCP port to listen on.
    #[arg(long, default_value_t = bomcad_server::DEFAULT_PORT)]
    pub port: u16,

    /// Interface address to bind to.
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,

    /// Optional explicit directory containing the unified Web Application bundle (`web/app/dist/`).
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ErpArgs {
    #[command(subcommand)]
    pub command: ErpCommand,
}

#[derive(Debug, Subcommand)]
pub enum ErpCommand {
    /// Reconcile a homesodamachine hardware ledger strictly read-only into an isolated event store.
    ReconcileHsm {
        /// Path to the ledger repository (defaults to BOMCAD_HSM_ROOT or current directory).
        path: Option<PathBuf>,
        /// Optional explicit directory for the isolated Tier 1 event store (default: temporary dir).
        #[arg(long)]
        store_dir: Option<PathBuf>,
    },
    /// Run the live 3D geometry-coupled CPQ configurator + bomcad-fit clearance proof.
    Configure {
        /// Product family code (`VT-MCR` or `HSM-CFG`).
        family_id: String,
        /// Characteristic assignments as KEY=VALUE (e.g. drum_diameter_mm=600 motor_frame=IEC132).
        selections: Vec<String>,
        /// Optional path to write the generated 3D `.mesh` scene file.
        #[arg(long)]
        mesh_out: Option<PathBuf>,
    },
    /// List available configurable CPQ product families and their characteristic domains.
    Families,
    /// Validate a statutory compliance XML/JSON artifact offline using xmllint (XSD/DTD/Schematron).
    ValidateCompliance {
        /// Path to the compliance artifact file (.xml or .json).
        file: PathBuf,
        /// Jurisdiction code override (`US`, `DE`, `MX`). Auto-detected from filename when omitted.
        #[arg(long)]
        jurisdiction: Option<String>,
        /// Format override (`cfdi-4.0`, `xrechnung-3.0-ubl-2.1`, `peppol-bis-3.0-ubl-2.1`, `gobd`, `us-sales-tax-json`).
        #[arg(long)]
        format: Option<String>,
    },
    /// One-way solo Tier 1 JSONL -> Tier 2-4 SQLite WAL server store graduation.
    Graduate {
        /// Solo Tier 1 project folder containing `ledger/events/`.
        source_dir: PathBuf,
        /// Output path for the ACID `server.sqlite` database.
        #[arg(long)]
        out: PathBuf,
    },
}

pub fn hosted(workspace: &Path, invite: Option<String>) -> Result<i32> {
    anyhow::ensure!(
        std::env::var_os("BOMCAD_HOSTED_OWNER").is_some(),
        "Set the hosted owner first."
    );
    let server = bomcad_server::boot_local_workspace(&ServerConfig::local(workspace, 3480))?;
    let store = server.app.auth().store();
    if let Some(email) = invite {
        let domain = std::env::var("BOMCAD_DOMAIN")?;
        anyhow::ensure!(
            !domain.is_empty()
                && domain
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'),
            "Set the hosted domain."
        );
        println!("https://{domain}/#access={}", store.issue_link(&email)?);
    } else {
        let (first_day, last_day) = store.activity()?;
        let companies = server.app.verify_companies()?;
        println!(
            "{}",
            json!({
                "version": env!("CARGO_PKG_VERSION"), "companies": companies,
                "first_day": first_day, "last_day": last_day
            })
        );
    }
    Ok(0)
}

/// Launches the live Axum HTTP + SSE server (`bomcad serve`).
pub fn run_serve(args: ServeArgs, start: &Path) -> Result<i32> {
    let workspace = if args.workspace.is_absolute() {
        args.workspace
    } else {
        start.join(args.workspace)
    };
    let web_dir = args
        .web_dir
        .map(|p| if p.is_absolute() { p } else { start.join(p) });
    let cfg = ServerConfig::local(workspace, args.port)
        .with_host(args.host.clone())
        .with_web_dir(web_dir);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime for bomcad serve")?;
    rt.block_on(serve(cfg, &args.host, args.port))?;
    Ok(0)
}

fn run_hsm_reconciliation(hsm_path: &Path) -> Result<bomcad_procure::HsmReconciliationReport> {
    let tmp = tempfile::tempdir().context("creating temporary reconciliation directory")?;
    reconcile_homesodamachine(hsm_path, tmp.path()).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Executes `bomcad erp <subcommand>`.
pub fn run_erp(context: &Invocation, args: ErpArgs, started: Instant) -> Result<i32> {
    match args.command {
        ErpCommand::ReconcileHsm { path, store_dir } => {
            let path = path.filter(|p| !p.to_string_lossy().trim().is_empty());
            let hsm_path = match path {
                Some(p) if p.is_absolute() => p,
                Some(p) => context.start.join(p),
                None => {
                    if let Some(env_root) = std::env::var("BOMCAD_HSM_ROOT")
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                    {
                        let p = PathBuf::from(env_root);
                        if p.is_absolute() {
                            p
                        } else {
                            context.start.join(p)
                        }
                    } else if context.start.join("hardware/ledger/materials.json").is_file() {
                        context.start.clone()
                    } else {
                        bail!(
                            "missing ledger path for `bomcad erp reconcile-hsm`: pass a path (`bomcad erp reconcile-hsm /path/to/ledger`), run from a checkout containing hardware/ledger/materials.json, or set BOMCAD_HSM_ROOT"
                        );
                    }
                }
            };
            let report = match store_dir {
                Some(sd) => {
                    let abs = if sd.is_absolute() { sd } else { context.start.join(sd) };
                    reconcile_homesodamachine(&hsm_path, &abs)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                }
                None => run_hsm_reconciliation(&hsm_path).map_err(|e| anyhow::anyhow!("{e}"))?,
            };
            if context.json {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": report,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "homesodamachine reconciliation · {} · clean={}",
                    report.hsm_root,
                    report.is_clean()
                );
                println!(
                    "  parts: {} · bom edges: {} (acyclic={}) · vendors: {} · orders: {}",
                    report.parts_total,
                    report.bom_edges,
                    report.bom_is_acyclic,
                    report.vendors_total,
                    report.orders_total
                );
                println!(
                    "  spend: computed {} vs declared {} (delta {})",
                    report.purchase_spend_computed,
                    report.purchase_spend_summary_declared,
                    report.purchase_spend_delta
                );
                println!(
                    "  stock resources: {} · labor: {} min · machine: {} min · fitted: {} · events ingested: {}",
                    report.stock_resources_total,
                    report.labor_total_minutes,
                    report.machine_time_declared_minutes,
                    report.fitted_checks_total,
                    report.events_ingested
                );
                if !report.discrepancies.is_empty() {
                    println!("  discrepancies ({}):", report.discrepancies.len());
                    for d in &report.discrepancies {
                        println!("    - {d}");
                    }
                }
            }
            Ok(if report.is_clean() { 0 } else { 1 })
        }
        ErpCommand::Families => {
            let models = [volttrack_model(), soda_dispenser_model()];
            if context.json {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": models.iter().map(|m| json!({
                        "family_id": m.family_code,
                        "name": m.name,
                        "description": m.description,
                        "base_price": m.pricing.base_price.to_string(),
                        "currency": m.pricing.currency,
                        "characteristics": m.characteristics,
                        "rules_count": m.rules.len(),
                    })).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                for m in &models {
                    println!("{} · {} (base {} {})", m.family_code, m.name, m.pricing.base_price, m.pricing.currency);
                    for c in &m.characteristics {
                        println!("  - {} ({})", c.name, c.label);
                    }
                }
            }
            Ok(0)
        }
        ErpCommand::Configure {
            family_id,
            selections,
            mesh_out,
        } => {
            let mut map: BTreeMap<String, Value> = BTreeMap::new();
            for item in &selections {
                let Some((k, v)) = item.split_once('=') else {
                    bail!("expected KEY=VALUE selection, got '{item}'");
                };
                map.insert(k.trim().to_string(), parse_cli_scalar(v.trim()));
            }
            let out_path = mesh_out.map(|p| {
                if p.is_absolute() {
                    p
                } else {
                    context.start.join(p)
                }
            });
            let resp = run_cpq_configure(&family_id, &map, None, out_path.as_deref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;

            if context.json {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": resp,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("CPQ {} · status={}", resp.family_id, resp.status);
                if let (Some(price), Some(cost), Some(margin), Some(lead)) = (
                    resp.selling_price,
                    resp.unit_cost,
                    resp.margin_pct,
                    resp.lead_days,
                ) {
                    println!("  price: {price} · cost: {cost} · margin: {margin}% · lead: {lead}d");
                }
                if let Some(ref mp) = resp.mesh_path {
                    println!(
                        "  mesh: {mp} ({} solids, {} triangles)",
                        resp.solid_count.unwrap_or(0),
                        resp.triangle_count.unwrap_or(0)
                    );
                }
                for fit in &resp.fit_results {
                    println!(
                        "  fit {}: {} ({}) gap={:.2}mm interference={:.1}mm³",
                        fit.spec_id,
                        if fit.passed { "PASS" } else { "FAIL" },
                        fit.fit_state,
                        fit.gap_mm,
                        fit.interference_mm3
                    );
                }
                for gv in &resp.geometry_violations {
                    println!("  GEOMETRY VIOLATION {}: {}", gv.spec_id, gv.recommendation);
                }
                for cv in &resp.constraint_violations {
                    println!("  CONSTRAINT VIOLATION {}: {}", cv.rule_id, cv.explanation);
                }
            }
            Ok(0)
        }
        ErpCommand::ValidateCompliance {
            file,
            jurisdiction,
            format,
        } => {
            let abs = if file.is_absolute() {
                file
            } else {
                context.start.join(file)
            };
            let bytes = fs::read(&abs).with_context(|| format!("reading {}", abs.display()))?;
            let filename = abs
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("artifact.xml");
            let lower = filename.to_ascii_lowercase();
            let jur = jurisdiction
                .unwrap_or_else(|| {
                    if lower.contains("cfdi") || lower.starts_with("mx-") {
                        "MX".into()
                    } else if lower.ends_with(".json") || lower.starts_with("us-") {
                        "US".into()
                    } else {
                        "DE".into()
                    }
                })
                .to_ascii_uppercase();
            let fmt = format.unwrap_or_default();

            let report = if jur == "MX" || fmt.contains("cfdi") {
                let pack = MxCfdiPack::new();
                pack.validate_artifact(&ComplianceArtifact {
                    format: if fmt.is_empty() { "cfdi-4.0".into() } else { fmt },
                    filename: filename.into(),
                    mime_type: "application/xml".into(),
                    content: bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?
            } else if fmt.contains("gobd") || lower.ends_with("index.xml") {
                DeEuCompliancePack::default()
                    .validate_gobd_index_xml(&bytes)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
            } else if jur == "DE" || jur == "EU" {
                let pack = DeEuCompliancePack::default();
                pack.validate_artifact(&ComplianceArtifact {
                    format: if fmt.is_empty() {
                        if lower.contains("peppol") {
                            "peppol-bis-3.0-ubl-2.1".into()
                        } else {
                            "xrechnung-3.0-ubl-2.1".into()
                        }
                    } else {
                        fmt
                    },
                    filename: filename.into(),
                    mime_type: "application/xml".into(),
                    content: bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?
            } else {
                let pack = UsSalesTaxPack::with_default_rates(NexusConfig::new());
                pack.validate_artifact(&ComplianceArtifact {
                    format: if fmt.is_empty() { "us-sales-tax-json".into() } else { fmt },
                    filename: filename.into(),
                    mime_type: "application/json".into(),
                    content: bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?
            };

            if context.json {
                let out = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": report,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "{} · {} · validator={}",
                    if report.valid { "VALID" } else { "INVALID" },
                    abs.display(),
                    report.validator
                );
                for err in &report.errors {
                    println!("  ERROR: {err}");
                }
                for warn in &report.warnings {
                    println!("  WARN:  {warn}");
                }
            }
            Ok(if report.valid { 0 } else { 1 })
        }
        ErpCommand::Graduate { source_dir, out } => {
            let src = if source_dir.is_absolute() {
                source_dir
            } else {
                context.start.join(source_dir)
            };
            let dst = if out.is_absolute() {
                out
            } else {
                context.start.join(out)
            };
            let jsonl = JsonlSqliteStore::open(&src).map_err(|e| anyhow::anyhow!("{e}"))?;
            let server = SqliteWalServerStore::open(&dst).map_err(|e| anyhow::anyhow!("{e}"))?;
            let graduated = server
                .graduate_from_jsonl(&jsonl)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let total = server.latest_seq().map_err(|e| anyhow::anyhow!("{e}"))?;

            if context.json {
                let payload = json!({
                    "ok": true,
                    "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "result": {
                        "source_dir": src.display().to_string(),
                        "target_sqlite": dst.display().to_string(),
                        "graduated_events": graduated,
                        "total_server_events": total,
                    }
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                println!(
                    "graduated {graduated} events from {} -> {} (total server events: {total})",
                    src.display(),
                    dst.display()
                );
            }
            Ok(0)
        }
    }
}

fn parse_cli_scalar(raw: &str) -> Value {
    if raw.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if raw.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if let Ok(i) = raw.parse::<i64>() {
        return json!(i);
    }
    if let Ok(f) = raw.parse::<f64>()
        && f.is_finite()
    {
        return json!(f);
    }
    Value::String(raw.to_string())
}
