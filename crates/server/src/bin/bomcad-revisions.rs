//! Local CLI (`bomcad-revisions`) for engineering agents and operators to inspect pending
//! part revision requests and supply structured proposals (with fit, slice, and cost evidence)
//! inside a project's confined `.bomcad/revisions.sqlite` queue.
//!
//! Safety invariants:
//! - Confined strictly to `<project>/.bomcad/revisions.sqlite`; fails closed on symlinks.
//! - Validates project configuration & catalog part IDs via `bomcad_project`.
//! - Enforces compare-and-swap (`--expected-version`) inside IMMEDIATE SQLite transactions.
//! - Opens existing stores strictly read-only (`SQLITE_OPEN_READ_ONLY`) for `pending`/`list`/`show`.
//! - Records proposals and audit history only: never executes commands from data, never modifies
//!   project source files, never assumes an AI provider exists, and never claims changes applied.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bomcad_project::{catalog, config};
use bomcad_server::revisions::{
    CostEvidence, FitEvidence, FitPairEvidence, RevisionRequest, RevisionStorePermGuard,
    SliceEvidence, compute_proposal_digest, insert_event, load_requests_if_present,
    load_single_request, open_existing_store_ro, open_store_rw, resolve_bomcad_dir,
    tighten_sqlite_permissions, validate_part_id, validate_request_id, validate_text,
    verify_request_proposals_integrity, verify_sqlite_files_confined,
};
use chrono::Utc;
use clap::{Parser, Subcommand};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

const CATALOG_LIMIT: u64 = 8 << 20;
const EVIDENCE_FILE_LIMIT: u64 = 256 << 10;
const DECISION_DISCLAIMER: &str =
    "Proposals and decisions are recorded in .bomcad/ only. Source files are not modified automatically.";

const MAX_AGENT_NAME_LEN: usize = 120;
const MAX_SUMMARY_LEN: usize = 2_000;
const MAX_RATIONALE_LEN: usize = 4_000;
const MAX_EVIDENCE_SUMMARY_LEN: usize = 1_000;
const MAX_SHORT_TEXT_LEN: usize = 120;
const MAX_AFFECTED_FILES: usize = 64;
const MAX_PATH_LEN: usize = 260;
const MAX_FIT_PAIRS: usize = 32;

const FIT_STATUSES: &[&str] = &[
    "pass",
    "fits",
    "tight",
    "loose",
    "fail",
    "cuts",
    "warn",
    "unmeasured",
    "not_applicable",
];

const SLICE_STATUSES: &[&str] = &[
    "pass",
    "current",
    "stale",
    "warn",
    "fail",
    "unmeasured",
    "not_applicable",
];

const COST_STATUSES: &[&str] = &[
    "pass",
    "within_budget",
    "warn",
    "over_budget",
    "fail",
    "unmeasured",
    "not_applicable",
];

#[derive(Debug, Parser)]
#[command(
    name = "bomcad-revisions",
    about = "Read pending engineering revision requests and supply structured agent proposals in .bomcad/revisions.sqlite"
)]
struct Cli {
    /// Emit pretty-printed JSON.
    #[arg(long, global = true)]
    pretty: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// List pending revision requests waiting for an agent proposal.
    Pending {
        /// Path to the Bomcad engineering project directory.
        #[arg(long)]
        project: PathBuf,
        /// Optional catalog part ID filter.
        #[arg(long)]
        part: Option<String>,
    },
    /// List revision requests across any status.
    List {
        /// Path to the Bomcad engineering project directory.
        #[arg(long)]
        project: PathBuf,
        /// Optional catalog part ID filter.
        #[arg(long)]
        part: Option<String>,
        /// Optional status filter (pending, proposed, approved, rejected, withdrawn).
        #[arg(long)]
        status: Option<String>,
    },
    /// Show a single revision request with all proposals and audit history.
    Show {
        /// Path to the Bomcad engineering project directory.
        #[arg(long)]
        project: PathBuf,
        /// Revision request ID (e.g. REV-...).
        #[arg(long)]
        id: String,
    },
    /// Supply a structured revision proposal with fit, slice, and cost evidence for a pending request.
    Propose {
        /// Path to the Bomcad engineering project directory.
        #[arg(long)]
        project: PathBuf,
        /// Revision request ID (e.g. REV-...).
        #[arg(long)]
        id: String,
        /// Expected current version of the request (compare-and-swap guard).
        #[arg(long)]
        expected_version: i64,
        /// Optional JSON file containing `{ agent_name, summary, rationale, affected_files, fit, slice, cost }`.
        #[arg(long)]
        proposal_json: Option<PathBuf>,
        /// Name identifying the submitting agent or tool (never assumes a fixed provider).
        #[arg(long)]
        agent: Option<String>,
        /// Plain-language summary of the proposed revision.
        #[arg(long)]
        summary: Option<String>,
        /// Engineering rationale and tradeoffs.
        #[arg(long)]
        rationale: Option<String>,
        /// Relative project file paths this proposal would affect (informational only; repeatable).
        #[arg(long = "affected-file")]
        affected_files: Vec<String>,
        /// Inline JSON for structured fit evidence.
        #[arg(long, conflicts_with = "fit_file")]
        fit_json: Option<String>,
        /// Path to a JSON file containing structured fit evidence.
        #[arg(long, conflicts_with = "fit_json")]
        fit_file: Option<PathBuf>,
        /// Inline JSON for structured slice/print evidence.
        #[arg(long, conflicts_with = "slice_file")]
        slice_json: Option<String>,
        /// Path to a JSON file containing structured slice/print evidence.
        #[arg(long, conflicts_with = "slice_json")]
        slice_file: Option<PathBuf>,
        /// Inline JSON for structured cost evidence.
        #[arg(long, conflicts_with = "cost_file")]
        cost_json: Option<String>,
        /// Path to a JSON file containing structured cost evidence.
        #[arg(long, conflicts_with = "cost_json")]
        cost_file: Option<PathBuf>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposalFileInput {
    agent_name: Option<String>,
    summary: Option<String>,
    rationale: Option<String>,
    #[serde(default)]
    affected_files: Vec<String>,
    fit: Option<FitEvidence>,
    slice: Option<SliceEvidence>,
    cost: Option<CostEvidence>,
}

struct OpenedProject {
    root: PathBuf,
    name: String,
    catalog: catalog::Catalog,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(data) => {
            let out = json!({ "ok": true, "data": data });
            let text = if cli.pretty {
                serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
            } else {
                serde_json::to_string(&out).unwrap_or_else(|_| "{}".into())
            };
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            let out = json!({ "ok": false, "error": msg });
            let text = if cli.pretty {
                serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into())
            } else {
                serde_json::to_string(&out).unwrap_or_else(|_| "{}".into())
            };
            eprintln!("{text}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Commands) -> Result<serde_json::Value, String> {
    match command {
        Commands::Pending { project, part } => {
            let opened = open_project(&project)?;
            let part_filter = match part {
                Some(raw) => {
                    let id = validate_part_id(&raw).map_err(|e| e.to_string())?;
                    ensure_part_exists(&opened.catalog, &id)?;
                    Some(id)
                }
                None => None,
            };
            let requests =
                load_requests_if_present(&opened.root, part_filter.as_deref(), Some("pending"))
                    .map_err(|e| e.to_string())?;
            Ok(json!({
                "project": opened.name,
                "applies_changes": false,
                "disclaimer": DECISION_DISCLAIMER,
                "count": requests.len(),
                "requests": requests,
            }))
        }
        Commands::List {
            project,
            part,
            status,
        } => {
            let opened = open_project(&project)?;
            let part_filter = match part {
                Some(raw) => {
                    let id = validate_part_id(&raw).map_err(|e| e.to_string())?;
                    ensure_part_exists(&opened.catalog, &id)?;
                    Some(id)
                }
                None => None,
            };
            let status_filter = match status {
                Some(raw) => {
                    let s = raw.trim().to_ascii_lowercase();
                    if !matches!(
                        s.as_str(),
                        "pending" | "proposed" | "approved" | "rejected" | "withdrawn"
                    ) {
                        return Err(format!(
                            "Invalid status '{s}': expected pending, proposed, approved, rejected, or withdrawn."
                        ));
                    }
                    Some(s)
                }
                None => None,
            };
            let requests = load_requests_if_present(
                &opened.root,
                part_filter.as_deref(),
                status_filter.as_deref(),
            )
            .map_err(|e| e.to_string())?;
            Ok(json!({
                "project": opened.name,
                "applies_changes": false,
                "disclaimer": DECISION_DISCLAIMER,
                "count": requests.len(),
                "requests": requests,
            }))
        }
        Commands::Show { project, id } => {
            let opened = open_project(&project)?;
            let req_id = validate_request_id(Some(&id)).map_err(|e| e.to_string())?;
            let Some(conn) = open_existing_store_ro(&opened.root).map_err(|e| e.to_string())?
            else {
                return Err(format!("Revision request '{req_id}' not found."));
            };
            let req = load_single_request(&conn, &req_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("Revision request '{req_id}' not found."))?;
            Ok(json!({
                "project": opened.name,
                "applies_changes": false,
                "disclaimer": DECISION_DISCLAIMER,
                "request": req,
            }))
        }
        Commands::Propose {
            project,
            id,
            expected_version,
            proposal_json,
            agent,
            summary,
            rationale,
            affected_files,
            fit_json,
            fit_file,
            slice_json,
            slice_file,
            cost_json,
            cost_file,
        } => {
            let opened = open_project(&project)?;
            let req_id = validate_request_id(Some(&id)).map_err(|e| e.to_string())?;
            if expected_version < 1 {
                return Err("`--expected-version` must be a positive integer.".into());
            }

            let file_input = match proposal_json {
                Some(path) => Some(read_json_file::<ProposalFileInput>(&path)?),
                None => None,
            };

            let raw_agent = agent
                .or_else(|| file_input.as_ref().and_then(|f| f.agent_name.clone()))
                .unwrap_or_else(|| "local-agent".to_string());
            let agent_name = validate_text(Some(&raw_agent), "agent", true, MAX_AGENT_NAME_LEN)
                .map_err(|e| e.to_string())?;

            let raw_summary = summary
                .or_else(|| file_input.as_ref().and_then(|f| f.summary.clone()))
                .ok_or_else(|| {
                    "A proposal `--summary` (or `summary` in `--proposal-json`) is required."
                        .to_string()
                })?;
            let clean_summary =
                validate_text(Some(&raw_summary), "summary", true, MAX_SUMMARY_LEN)
                    .map_err(|e| e.to_string())?;

            let raw_rationale = rationale
                .or_else(|| file_input.as_ref().and_then(|f| f.rationale.clone()))
                .unwrap_or_default();
            let clean_rationale =
                validate_text(Some(&raw_rationale), "rationale", false, MAX_RATIONALE_LEN)
                    .map_err(|e| e.to_string())?;

            let merged_files = if !affected_files.is_empty() {
                affected_files
            } else {
                file_input
                    .as_ref()
                    .map(|f| f.affected_files.clone())
                    .unwrap_or_default()
            };
            let clean_files = validate_affected_files(&merged_files)?;

            let fit = parse_optional_evidence::<FitEvidence>(
                fit_json.as_deref(),
                fit_file.as_deref(),
                file_input.as_ref().and_then(|f| f.fit.clone()),
                "fit",
            )?
            .map(validate_fit_evidence)
            .transpose()?;

            let slice = parse_optional_evidence::<SliceEvidence>(
                slice_json.as_deref(),
                slice_file.as_deref(),
                file_input.as_ref().and_then(|f| f.slice.clone()),
                "slice",
            )?
            .map(validate_slice_evidence)
            .transpose()?;

            let cost = parse_optional_evidence::<CostEvidence>(
                cost_json.as_deref(),
                cost_file.as_deref(),
                file_input.as_ref().and_then(|f| f.cost.clone()),
                "cost",
            )?
            .map(validate_cost_evidence)
            .transpose()?;

            let _rev_perm_guard = RevisionStorePermGuard::new(&opened.root);
            let mut conn = open_store_rw(&opened.root).map_err(|e| e.to_string())?;
            let updated = submit_proposal(
                &mut conn,
                &opened.catalog,
                &req_id,
                expected_version,
                &agent_name,
                &clean_summary,
                &clean_rationale,
                &clean_files,
                &fit,
                &slice,
                &cost,
            )?;
            if let Ok(Some(bomcad_dir)) = resolve_bomcad_dir(&opened.root, false)
                && verify_sqlite_files_confined(&bomcad_dir).is_ok()
            {
                tighten_sqlite_permissions(&bomcad_dir);
            }

            Ok(json!({
                "project": opened.name,
                "applies_changes": false,
                "disclaimer": DECISION_DISCLAIMER,
                "request": updated,
            }))
        }
    }
}

// ============================================================================
// Project & Catalog Validation (Fail-Closed on Symlinks)
// ============================================================================

fn safe_project_file(root: &Path, rel: &str, limit: u64) -> Option<PathBuf> {
    if rel
        .split('/')
        .any(|seg| seg.is_empty() || seg.starts_with('.'))
        || rel.contains('\\')
    {
        return None;
    }
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    let meta = fs::symlink_metadata(&cur).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let canon = fs::canonicalize(&cur).ok()?;
    canon.starts_with(root).then_some(canon)
}

fn open_project(project_dir: &Path) -> Result<OpenedProject, String> {
    let meta = fs::symlink_metadata(project_dir)
        .map_err(|_| "Project directory could not be inspected.".to_string())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("Refusing to open a symlinked or non-directory project path.".into());
    }
    let root = fs::canonicalize(project_dir)
        .map_err(|_| "Project directory could not be resolved.".to_string())?;

    if root.join("vault.json").symlink_metadata().is_ok() {
        return Err("Refusing to open a private Books vault as an Engineering project.".into());
    }

    let missing = |file: &str| {
        root.join(file)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let read_file = |file: &str| -> Result<String, String> {
        let path = safe_project_file(&root, file, CATALOG_LIMIT)
            .ok_or_else(|| format!("Project file '{file}' could not be read safely."))?;
        fs::read_to_string(path).map_err(|_| format!("Project file '{file}' could not be read."))
    };

    let cfg = if missing(config::FILE) {
        config::Config::default()
    } else {
        let (cfg, problems) = config::read(&read_file(config::FILE)?);
        if !problems.is_empty() {
            return Err("Project configuration (bomcad.toml) has errors.".into());
        }
        cfg
    };

    let name = cfg.name.clone().unwrap_or_else(|| {
        root.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project")
            .to_string()
    });

    let parts_file = cfg
        .parts_file
        .as_ref()
        .ok_or_else(|| "Project configuration could not determine parts file.".to_string())?;
    let cat = if parts_file.is_none() && missing("parts.json") {
        catalog::Catalog::default()
    } else {
        let path = parts_file.as_deref().unwrap_or("parts.json");
        if !path.ends_with(".json") {
            return Err("Project parts catalog path must end in .json.".into());
        }
        let base = cfg
            .parts_base
            .as_deref()
            .ok_or_else(|| "Project parts base path is invalid.".to_string())?;
        let (cat_opt, problems) = catalog::read(&read_file(path)?, path, base);
        let mut cat = cat_opt.ok_or_else(|| "Parts catalog could not be parsed.".to_string())?;
        if !problems.is_empty()
            || !catalog::units(&mut cat, path).is_empty()
            || !catalog::integrity(&cat, path).is_empty()
        {
            return Err("Parts catalog failed integrity validation.".into());
        }
        cat
    };

    Ok(OpenedProject {
        root,
        name,
        catalog: cat,
    })
}

fn ensure_part_exists(cat: &catalog::Catalog, part_id: &str) -> Result<(), String> {
    if cat.parts.iter().any(|p| p.id == part_id) {
        Ok(())
    } else {
        Err(format!("Part '{part_id}' not found in this project catalog."))
    }
}

// ============================================================================
// CLI Evidence Parsing & Validation
// ============================================================================

fn validate_opt_text(
    raw: Option<String>,
    field: &str,
    max_len: usize,
) -> Result<Option<String>, String> {
    match raw {
        Some(v) => {
            let clean =
                validate_text(Some(&v), field, false, max_len).map_err(|e| e.to_string())?;
            Ok((!clean.is_empty()).then_some(clean))
        }
        None => Ok(None),
    }
}

fn validate_affected_files(raw: &[String]) -> Result<Vec<String>, String> {
    if raw.len() > MAX_AFFECTED_FILES {
        return Err(format!(
            "Too many `affected_files` (max {MAX_AFFECTED_FILES})."
        ));
    }
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let s = entry.trim();
        if s.is_empty()
            || s.len() > MAX_PATH_LEN
            || s.starts_with('/')
            || s.contains('\\')
            || s.contains('\0')
            || s.chars().any(char::is_control)
            || s.split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.'))
        {
            return Err(format!(
                "Invalid affected file path '{s}': expected safe relative project path without '..' or hidden segments."
            ));
        }
        if !out.iter().any(|existing: &String| existing == s) {
            out.push(s.to_string());
        }
    }
    Ok(out)
}

fn read_json_file<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| format!("Could not inspect JSON file '{}'.", path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Refusing to read symlinked or non-regular evidence JSON file.".into());
    }
    if meta.len() > EVIDENCE_FILE_LIMIT {
        return Err("Evidence JSON file exceeds 256 KB limit.".into());
    }
    let text = fs::read_to_string(path)
        .map_err(|_| format!("Could not read JSON file '{}'.", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("Invalid JSON in '{}': {e}", path.display()))
}

fn parse_optional_evidence<T: for<'de> Deserialize<'de>>(
    inline_json: Option<&str>,
    file_path: Option<&Path>,
    from_bundle: Option<T>,
    label: &str,
) -> Result<Option<T>, String> {
    if let Some(raw) = inline_json {
        if raw.len() as u64 > EVIDENCE_FILE_LIMIT {
            return Err(format!("`--{label}-json` exceeds size limit."));
        }
        let parsed: T = serde_json::from_str(raw)
            .map_err(|e| format!("Invalid `{label}` evidence JSON: {e}"))?;
        return Ok(Some(parsed));
    }
    if let Some(path) = file_path {
        let parsed: T = read_json_file(path)?;
        return Ok(Some(parsed));
    }
    Ok(from_bundle)
}

fn validate_finite(
    val: Option<f64>,
    field: &str,
    non_negative: bool,
) -> Result<Option<f64>, String> {
    let Some(v) = val else {
        return Ok(None);
    };
    if !v.is_finite() {
        return Err(format!("`{field}` must be a finite number."));
    }
    if non_negative && v < 0.0 {
        return Err(format!("`{field}` must be non-negative."));
    }
    Ok(Some(v))
}

fn validate_status(raw: &str, allowed: &[&str], field: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if !allowed.contains(&s.as_str()) {
        return Err(format!(
            "Invalid `{field}` '{s}': expected one of {}.",
            allowed.join(", ")
        ));
    }
    Ok(s)
}

fn validate_fit_evidence(ev: FitEvidence) -> Result<FitEvidence, String> {
    let status = validate_status(&ev.status, FIT_STATUSES, "fit.status")?;
    let summary = validate_text(
        Some(&ev.summary),
        "fit.summary",
        true,
        MAX_EVIDENCE_SUMMARY_LEN,
    )
    .map_err(|e| e.to_string())?;
    let min_clearance_mm = validate_finite(ev.min_clearance_mm, "fit.min_clearance_mm", false)?;
    let target_range_mm =
        validate_opt_text(ev.target_range_mm, "fit.target_range_mm", MAX_SHORT_TEXT_LEN)?;
    let interference_mm3 = validate_finite(ev.interference_mm3, "fit.interference_mm3", true)?;
    if ev.pairs.len() > MAX_FIT_PAIRS {
        return Err(format!("Too many fit pairs (max {MAX_FIT_PAIRS})."));
    }
    let mut pairs = Vec::with_capacity(ev.pairs.len());
    for p in ev.pairs {
        let a = validate_text(Some(&p.a), "fit.pairs[].a", true, MAX_SHORT_TEXT_LEN)
            .map_err(|e| e.to_string())?;
        let b = validate_text(Some(&p.b), "fit.pairs[].b", true, MAX_SHORT_TEXT_LEN)
            .map_err(|e| e.to_string())?;
        let gap_mm = validate_finite(p.gap_mm, "fit.pairs[].gap_mm", false)?;
        let state = match p.state {
            Some(st) if !st.trim().is_empty() => {
                Some(validate_status(&st, FIT_STATUSES, "fit.pairs[].state")?)
            }
            _ => None,
        };
        pairs.push(FitPairEvidence {
            a,
            b,
            gap_mm,
            state,
        });
    }
    Ok(FitEvidence {
        status,
        summary,
        min_clearance_mm,
        target_range_mm,
        interference_mm3,
        pairs,
    })
}

fn validate_slice_evidence(ev: SliceEvidence) -> Result<SliceEvidence, String> {
    let status = validate_status(&ev.status, SLICE_STATUSES, "slice.status")?;
    let summary = validate_text(
        Some(&ev.summary),
        "slice.summary",
        true,
        MAX_EVIDENCE_SUMMARY_LEN,
    )
    .map_err(|e| e.to_string())?;
    let printer = validate_opt_text(ev.printer, "slice.printer", MAX_SHORT_TEXT_LEN)?;
    let material = validate_opt_text(ev.material, "slice.material", MAX_SHORT_TEXT_LEN)?;
    let print_time_minutes =
        validate_finite(ev.print_time_minutes, "slice.print_time_minutes", true)?;
    let filament_grams = validate_finite(ev.filament_grams, "slice.filament_grams", true)?;
    Ok(SliceEvidence {
        status,
        summary,
        printer,
        material,
        layers: ev.layers,
        print_time_minutes,
        filament_grams,
        slice_fresh: ev.slice_fresh,
    })
}

fn validate_cost_evidence(ev: CostEvidence) -> Result<CostEvidence, String> {
    let status = validate_status(&ev.status, COST_STATUSES, "cost.status")?;
    let summary = validate_text(
        Some(&ev.summary),
        "cost.summary",
        true,
        MAX_EVIDENCE_SUMMARY_LEN,
    )
    .map_err(|e| e.to_string())?;
    let currency = validate_opt_text(ev.currency, "cost.currency", 12)?;
    let current_unit_cost =
        validate_finite(ev.current_unit_cost, "cost.current_unit_cost", true)?;
    let proposed_unit_cost =
        validate_finite(ev.proposed_unit_cost, "cost.proposed_unit_cost", true)?;
    let delta_unit_cost = match ev.delta_unit_cost {
        Some(d) => validate_finite(Some(d), "cost.delta_unit_cost", false)?,
        None => match (current_unit_cost, proposed_unit_cost) {
            (Some(c), Some(p)) => Some(((p - c) * 10_000.0).round() / 10_000.0),
            _ => None,
        },
    };
    let tooling_cost = validate_finite(ev.tooling_cost, "cost.tooling_cost", true)?;
    let notes = validate_opt_text(ev.notes, "cost.notes", MAX_EVIDENCE_SUMMARY_LEN)?;
    Ok(CostEvidence {
        status,
        summary,
        currency,
        current_unit_cost,
        proposed_unit_cost,
        delta_unit_cost,
        tooling_cost,
        lead_time_days: ev.lead_time_days,
        notes,
    })
}

// ============================================================================
// Proposal Submission (CAS-guarded inside IMMEDIATE SQLite transaction)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn submit_proposal(
    conn: &mut Connection,
    catalog: &catalog::Catalog,
    request_id: &str,
    expected_version: i64,
    agent_name: &str,
    summary: &str,
    rationale: &str,
    affected_files: &[String],
    fit: &Option<FitEvidence>,
    slice: &Option<SliceEvidence>,
    cost: &Option<CostEvidence>,
) -> Result<RevisionRequest, String> {
    let now = Utc::now().to_rfc3339();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| "Could not start database transaction.".to_string())?;

    let guard: Option<(String, String, i64, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT part_id, status, version, proposal_id, proposal_digest
             FROM revision_requests WHERE id = ?1",
            params![request_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|_| "Could not read revision request.".to_string())?;

    let (part_id, status, version, existing_pid, existing_digest) =
        guard.ok_or_else(|| format!("Revision request '{request_id}' not found."))?;
    ensure_part_exists(catalog, &part_id)?;

    if version != expected_version {
        return Err(format!(
            "Compare-and-swap conflict: expected version {expected_version}, current version is {version}."
        ));
    }
    if status != "pending" {
        return Err(format!(
            "Cannot attach a proposal to request '{request_id}' in '{status}' state; only 'pending' requests accept new proposals."
        ));
    }
    verify_request_proposals_integrity(
        &tx,
        request_id,
        &part_id,
        existing_pid.as_deref(),
        existing_digest.as_deref(),
        false,
    )
    .map_err(|e| e.to_string())?;

    let next_proposal_number: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(proposal_number), 0) + 1 FROM revision_proposals WHERE request_id = ?1",
            params![request_id],
            |r| r.get(0),
        )
        .map_err(|_| "Could not allocate proposal sequence number.".to_string())?;

    let proposal_id = format!("PROP-{}", Uuid::now_v7().simple());
    let content_digest = compute_proposal_digest(
        request_id,
        &part_id,
        next_proposal_number,
        agent_name,
        summary,
        rationale,
        affected_files,
        fit,
        slice,
        cost,
    );

    let affected_json = serde_json::to_string(affected_files)
        .map_err(|_| "Could not serialize affected files.".to_string())?;
    let fit_json = fit
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| "Could not serialize fit evidence.".to_string())?;
    let slice_json = slice
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| "Could not serialize slice evidence.".to_string())?;
    let cost_json = cost
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| "Could not serialize cost evidence.".to_string())?;

    tx.execute(
        "INSERT INTO revision_proposals (
            id, request_id, part_id, proposal_number, agent_name, summary, rationale,
            affected_files_json, fit_evidence_json, slice_evidence_json, cost_evidence_json,
            content_digest, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            proposal_id,
            request_id,
            part_id,
            next_proposal_number,
            agent_name,
            summary,
            rationale,
            affected_json,
            fit_json,
            slice_json,
            cost_json,
            content_digest,
            now
        ],
    )
    .map_err(|_| "Could not store revision proposal.".to_string())?;

    let next_version = version + 1;
    let changed = tx
        .execute(
            "UPDATE revision_requests
             SET status = 'proposed',
                 version = ?1,
                 proposal_id = ?2,
                 proposal_digest = ?3,
                 updated_at = ?4
             WHERE id = ?5 AND version = ?6 AND status = 'pending'",
            params![
                next_version,
                proposal_id,
                content_digest,
                now,
                request_id,
                expected_version
            ],
        )
        .map_err(|_| "Could not update revision request with proposal.".to_string())?;
    if changed != 1 {
        return Err(format!(
            "Compare-and-swap conflict while attaching proposal to '{request_id}'."
        ));
    }

    insert_event(
        &tx,
        request_id,
        &part_id,
        "proposed",
        Some("pending"),
        "proposed",
        next_version,
        agent_name,
        "agent",
        Some(&proposal_id),
        Some(&content_digest),
        summary,
        &now,
    )
    .map_err(|e| e.to_string())?;

    tx.commit()
        .map_err(|_| "Could not commit revision proposal.".to_string())?;

    load_single_request(conn, request_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Updated request disappeared after commit.".to_string())
}
