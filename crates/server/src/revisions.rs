//! Durable shared engineering agent revision request & approval queue.
//!
//! - Storage is confined strictly inside `<project>/.bomcad/revisions.sqlite` (SQLite WAL),
//!   failing closed on any symlinked directory, database file, or WAL/SHM sidecar.
//! - Records operator requests, local-agent proposals (with structured fit, slice, and cost
//!   evidence), and human approval/rejection/withdrawal decisions ONLY.
//! - Never executes commands from stored data, never modifies project CAD/print/catalog source
//!   files, never assumes an AI provider exists, and never claims an approval applied changes.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use bomcad_erp_core::{Actor, Role};
use bomcad_project::Part;
use chrono::Utc;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::AppState;
use crate::engineering::{Project, check_access};
use crate::rbac::{HEADER_ROLE, extract_actor_for_state};
use crate::routes::{ApiResult, err_json, ok_json};

type Failure = (StatusCode, Json<Value>);

pub const BOMCAD_DIR: &str = ".bomcad";
pub const DB_FILENAME: &str = "revisions.sqlite";
const DECISION_DISCLAIMER: &str =
    "Decisions are recorded in .bomcad/ only. Approving a proposal does not modify project source files or execute local commands.";

pub const MAX_PART_ID_LEN: usize = 128;
pub const MAX_REQUEST_ID_LEN: usize = 128;
const MAX_PROMPT_LEN: usize = 4_000;
const MAX_CONSTRAINTS_LEN: usize = 2_000;
const MAX_NOTE_LEN: usize = 2_000;

/// Typed error returned by shared `.bomcad/revisions.sqlite` storage, validation, and integrity
/// routines so HTTP handlers map status codes faithfully while `bomcad-revisions` CLI surfaces
/// plain-text errors without duplicating storage code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionStoreError {
    Confinement(String),
    Integrity(String),
    NotFound(String),
    Conflict(String),
    Validation(String),
    Internal(String),
}

impl fmt::Display for RevisionStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Confinement(m)
            | Self::Integrity(m)
            | Self::NotFound(m)
            | Self::Conflict(m)
            | Self::Validation(m)
            | Self::Internal(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for RevisionStoreError {}

impl RevisionStoreError {
    fn into_http_failure(self) -> Failure {
        let (status, msg) = match self {
            Self::Confinement(m) | Self::Integrity(m) => (StatusCode::UNPROCESSABLE_ENTITY, m),
            Self::NotFound(m) => (StatusCode::NOT_FOUND, m),
            Self::Conflict(m) => (StatusCode::CONFLICT, m),
            Self::Validation(m) => (StatusCode::BAD_REQUEST, m),
            Self::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
        };
        err_json(status, msg)
    }
}

pub(crate) fn attach(router: Router<AppState>) -> Router<AppState> {
    router.route(
        "/api/engineering/revisions",
        get(get_revisions).post(post_revisions),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionsQuery {
    part: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionPostBody {
    action: String,
    part: String,
    id: Option<String>,
    expected_version: Option<i64>,
    prompt: Option<String>,
    constraints: Option<String>,
    note: Option<String>,
    reason: Option<String>,
    confirm: Option<bool>,
    proposal_id: Option<String>,
    proposal_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FitPairEvidence {
    pub a: String,
    pub b: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FitEvidence {
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_clearance_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_range_mm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interference_mm3: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pairs: Vec<FitPairEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SliceEvidence {
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub print_time_minutes: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filament_grams: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_fresh: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CostEvidence {
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_unit_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_unit_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_unit_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooling_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevisionProposal {
    pub id: String,
    pub request_id: String,
    pub part_id: String,
    pub proposal_number: i64,
    pub agent_name: String,
    pub summary: String,
    pub rationale: String,
    pub affected_files: Vec<String>,
    pub fit: Option<FitEvidence>,
    pub slice: Option<SliceEvidence>,
    pub cost: Option<CostEvidence>,
    pub content_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevisionEvent {
    pub seq: i64,
    pub request_id: String,
    pub part_id: String,
    pub event_type: String,
    pub from_status: Option<String>,
    pub to_status: String,
    pub request_version: i64,
    pub actor: String,
    pub actor_role: String,
    pub proposal_id: Option<String>,
    pub proposal_digest: Option<String>,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevisionRequest {
    pub id: String,
    pub part_id: String,
    pub part_name: String,
    pub status: String,
    pub version: i64,
    pub prompt: String,
    pub constraints: String,
    pub requested_by: String,
    pub requested_role: String,
    pub proposal_id: Option<String>,
    pub proposal_digest: Option<String>,
    pub decision_by: Option<String>,
    pub decision_role: Option<String>,
    pub decision_note: Option<String>,
    pub decision_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub latest_proposal: Option<RevisionProposal>,
    pub proposals: Vec<RevisionProposal>,
    pub history: Vec<RevisionEvent>,
}

#[derive(Debug, Clone, Serialize, Default)]
struct QueueCounts {
    total: usize,
    pending: usize,
    proposed: usize,
    approved: usize,
    rejected: usize,
    withdrawn: usize,
}

impl QueueCounts {
    fn from_requests(requests: &[RevisionRequest]) -> Self {
        let mut counts = Self {
            total: requests.len(),
            ..Default::default()
        };
        for req in requests {
            match req.status.as_str() {
                "pending" => counts.pending += 1,
                "proposed" => counts.proposed += 1,
                "approved" => counts.approved += 1,
                "rejected" => counts.rejected += 1,
                "withdrawn" => counts.withdrawn += 1,
                _ => {}
            }
        }
        counts
    }
}

#[derive(Debug, Serialize)]
struct PartSummary {
    id: String,
    name: String,
    kind: String,
}

#[derive(Debug, Serialize)]
struct QueuePayload {
    project: String,
    part: Option<PartSummary>,
    applies_changes: bool,
    disclaimer: &'static str,
    counts: QueueCounts,
    requests: Vec<RevisionRequest>,
}

#[derive(Debug, Serialize)]
struct MutationPayload {
    project: String,
    part: PartSummary,
    action: String,
    applies_changes: bool,
    disclaimer: &'static str,
    request: RevisionRequest,
    counts: QueueCounts,
    requests: Vec<RevisionRequest>,
}

#[derive(Serialize)]
struct CanonicalProposalDigestInput<'a> {
    request_id: &'a str,
    part_id: &'a str,
    proposal_number: i64,
    agent_name: &'a str,
    summary: &'a str,
    rationale: &'a str,
    affected_files: &'a [String],
    fit: &'a Option<FitEvidence>,
    slice: &'a Option<SliceEvidence>,
    cost: &'a Option<CostEvidence>,
}

// ============================================================================
// HTTP Handlers
// ============================================================================

async fn get_revisions(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<RevisionsQuery>, QueryRejection>,
) -> ([(header::HeaderName, &'static str); 1], ApiResult) {
    let reply = tokio::task::spawn_blocking(move || {
        let _actor = require_operator_access(&state, &headers)?;
        let Query(q) = query.map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                "Invalid revisions query parameters.",
            )
        })?;
        let project = Project::open(&state)?;
        let part_filter = match q.part {
            Some(raw) => {
                let id = validate_part_id(&raw).map_err(RevisionStoreError::into_http_failure)?;
                let part = find_catalog_part(&project, &id)?;
                Some(part_summary(part))
            }
            None => None,
        };

        let requests = load_requests_if_present(
            project.root,
            part_filter.as_ref().map(|p| p.id.as_str()),
            None,
        )
        .map_err(RevisionStoreError::into_http_failure)?;
        let counts = QueueCounts::from_requests(&requests);
        ok_json(QueuePayload {
            project: project.name,
            part: part_filter,
            applies_changes: false,
            disclaimer: DECISION_DISCLAIMER,
            counts,
            requests,
        })
    })
    .await
    .unwrap_or_else(|_| {
        Err(err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not load engineering revisions.",
        ))
    });
    ([(header::CACHE_CONTROL, "no-store")], reply)
}

async fn post_revisions(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<RevisionPostBody>, JsonRejection>,
) -> ([(header::HeaderName, &'static str); 1], ApiResult) {
    let reply = tokio::task::spawn_blocking(move || {
        let (actor, role_label) = require_operator_access(&state, &headers)?;
        let Json(req) = body.map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                "Invalid JSON body for engineering revisions.",
            )
        })?;
        let project = Project::open(&state)?;
        let part_id = validate_part_id(&req.part).map_err(RevisionStoreError::into_http_failure)?;
        let part = find_catalog_part(&project, &part_id)?;
        let summary = part_summary(part);

        let action = req.action.trim().to_ascii_lowercase();
        match action.as_str() {
            "request" | "create" | "correct" | "update" | "withdraw" | "approve" | "reject" => {}
            "propose" => {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    "Proposals are supplied by a local agent via the `bomcad-revisions propose` CLI, not operator HTTP.",
                ));
            }
            _ => {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    "Unsupported action. Expected one of: request, correct, withdraw, approve, reject.",
                ));
            }
        }

        let _perm_guard = state.private_perm_guard();
        let _rev_perm_guard = RevisionStorePermGuard::new(project.root);
        let mut conn =
            open_store_rw(project.root).map_err(RevisionStoreError::into_http_failure)?;
        let updated = match action.as_str() {
            "request" | "create" => create_request(&mut conn, part, &actor, role_label, &req)?,
            "correct" | "update" => correct_request(&mut conn, part, &actor, role_label, &req)?,
            "withdraw" => withdraw_request(&mut conn, part, &actor, role_label, &req)?,
            "approve" => approve_request(&mut conn, part, &actor, role_label, &req)?,
            "reject" => reject_request(&mut conn, part, &actor, role_label, &req)?,
            _ => unreachable!(),
        };
        if let Ok(Some(bomcad_dir)) = resolve_bomcad_dir(project.root, false)
            && verify_sqlite_files_confined(&bomcad_dir).is_ok()
        {
            tighten_sqlite_permissions(&bomcad_dir);
        }

        let requests = query_requests(&conn, Some(part.id.as_str()), None)
            .map_err(RevisionStoreError::into_http_failure)?;
        let counts = QueueCounts::from_requests(&requests);
        ok_json(MutationPayload {
            project: project.name,
            part: summary,
            action,
            applies_changes: false,
            disclaimer: DECISION_DISCLAIMER,
            request: updated,
            counts,
            requests,
        })
    })
    .await
    .unwrap_or_else(|_| {
        Err(err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not update engineering revisions.",
        ))
    });
    ([(header::CACHE_CONTROL, "no-store")], reply)
}

// ============================================================================
// Authorization & Catalog Validation
// ============================================================================

/// Enforces `crate::engineering::check_access` PLUS an explicit `engineer` or `admin` role header.
/// Never allows headerless default elevation, non-engineering roles, or `agent` role on HTTP.
fn require_operator_access(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Actor, &'static str), Failure> {
    check_access(state, headers)?;

    let has_explicit_role_header = headers
        .get(HEADER_ROLE)
        .or_else(|| headers.get("x-bomcad-roles"))
        .is_some();
    if !has_explicit_role_header {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Engineering revisions require an explicit engineer or admin role in X-Bomcad-Role.",
        ));
    }

    let actor = extract_actor_for_state(headers, state).map_err(|(s, msg)| err_json(s, msg))?;
    if actor.roles.contains(&Role::Agent) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Agent role cannot access operator revision endpoints; use the local bomcad-revisions CLI.",
        ));
    }
    let role_label = if actor.roles.contains(&Role::Engineer) {
        "engineer"
    } else if actor.roles.contains(&Role::Admin) {
        "admin"
    } else {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Engineering revisions require an engineer or admin role.",
        ));
    };

    Ok((actor, role_label))
}

fn find_catalog_part<'a>(project: &'a Project<'_>, part_id: &str) -> Result<&'a Part, Failure> {
    project
        .catalog
        .parts
        .iter()
        .find(|p| p.id == part_id)
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "Part not found in this project."))
}

fn part_summary(part: &Part) -> PartSummary {
    PartSummary {
        id: part.id.clone(),
        name: if part.name.is_empty() {
            part.id.clone()
        } else {
            part.name.clone()
        },
        kind: part.kind.name().to_string(),
    }
}

// ============================================================================
// Input Validation Helpers
// ============================================================================

pub fn validate_part_id(raw: &str) -> Result<String, RevisionStoreError> {
    let s = raw.trim();
    if s.is_empty()
        || s.len() > MAX_PART_ID_LEN
        || s.contains('/')
        || s.contains('\\')
        || s.contains("..")
        || s.contains('\0')
        || s.chars().any(char::is_control)
    {
        return Err(RevisionStoreError::Validation(
            "Invalid catalog part ID.".into(),
        ));
    }
    Ok(s.to_string())
}

pub fn validate_request_id(raw: Option<&str>) -> Result<String, RevisionStoreError> {
    let s = raw.map(str::trim).unwrap_or("");
    if s.is_empty()
        || s.len() > MAX_REQUEST_ID_LEN
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(RevisionStoreError::Validation(
            "Valid revision request `id` is required.".into(),
        ));
    }
    Ok(s.to_string())
}

fn validate_expected_version(raw: Option<i64>) -> Result<i64, Failure> {
    match raw {
        Some(v) if v >= 1 => Ok(v),
        _ => Err(err_json(
            StatusCode::BAD_REQUEST,
            "Positive `expected_version` is required for compare-and-swap safety.",
        )),
    }
}

pub fn validate_text(
    raw: Option<&str>,
    field: &str,
    required: bool,
    max_len: usize,
) -> Result<String, RevisionStoreError> {
    let s = raw.map(str::trim).unwrap_or("");
    if required && s.is_empty() {
        return Err(RevisionStoreError::Validation(format!(
            "`{field}` must not be empty."
        )));
    }
    if s.chars().count() > max_len {
        return Err(RevisionStoreError::Validation(format!(
            "`{field}` exceeds maximum length of {max_len} characters."
        )));
    }
    if s.contains('\0')
        || s.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(RevisionStoreError::Validation(format!(
            "`{field}` contains disallowed control characters."
        )));
    }
    Ok(s.to_string())
}

fn validate_digest_hex(raw: Option<&str>) -> Result<Option<String>, Failure> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if val.len() != 64 || !val.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Invalid `proposal_digest`: expected 64-character SHA-256 hex string.",
        ));
    }
    Ok(Some(val.to_ascii_lowercase()))
}

// ============================================================================
// Confined `.bomcad/revisions.sqlite` Storage (Fail-Closed on Symlinks)
// ============================================================================

pub fn verify_no_symlink_file(
    path: &Path,
    expected_parent: &Path,
) -> Result<bool, RevisionStoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(RevisionStoreError::Confinement(
                    "Refusing to use symlinked or non-regular file inside .bomcad/.".into(),
                ));
            }
            let canon = fs::canonicalize(path).map_err(|_| {
                RevisionStoreError::Confinement("Could not verify .bomcad/ storage path.".into())
            })?;
            if !canon.starts_with(expected_parent) {
                return Err(RevisionStoreError::Confinement(
                    "Storage path escapes confined .bomcad/ directory.".into(),
                ));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(RevisionStoreError::Confinement(
            "Could not inspect .bomcad/ storage path.".into(),
        )),
    }
}

pub fn resolve_bomcad_dir(
    project_root: &Path,
    create_if_missing: bool,
) -> Result<Option<PathBuf>, RevisionStoreError> {
    let canon_root = fs::canonicalize(project_root).map_err(|_| {
        RevisionStoreError::Confinement("Project workspace root could not be resolved.".into())
    })?;
    let bomcad_dir = canon_root.join(BOMCAD_DIR);

    match fs::symlink_metadata(&bomcad_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(RevisionStoreError::Confinement(
                    "Refusing to use symlinked or invalid .bomcad/ directory.".into(),
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Ok(None);
            }
            fs::create_dir(&bomcad_dir).map_err(|_| {
                RevisionStoreError::Internal("Could not create confined .bomcad/ directory.".into())
            })?;
        }
        Err(_) => {
            return Err(RevisionStoreError::Confinement(
                "Could not inspect .bomcad/ directory.".into(),
            ));
        }
    }

    let post_meta = fs::symlink_metadata(&bomcad_dir).map_err(|_| {
        RevisionStoreError::Confinement("Could not verify .bomcad/ directory.".into())
    })?;
    if post_meta.file_type().is_symlink() || !post_meta.is_dir() {
        return Err(RevisionStoreError::Confinement(
            "Refusing to use symlinked .bomcad/ directory.".into(),
        ));
    }

    let canon_bomcad = fs::canonicalize(&bomcad_dir).map_err(|_| {
        RevisionStoreError::Confinement("Could not canonicalize .bomcad/ directory.".into())
    })?;
    if canon_bomcad != canon_root.join(BOMCAD_DIR) || !canon_bomcad.starts_with(&canon_root) {
        return Err(RevisionStoreError::Confinement(
            ".bomcad/ directory is not confined inside the project root.".into(),
        ));
    }

    // Tighten `.bomcad/` to 0o700 on write paths even when the directory already existed.
    #[cfg(unix)]
    if create_if_missing {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&canon_bomcad, fs::Permissions::from_mode(0o700));
    }

    Ok(Some(canon_bomcad))
}

pub fn verify_sqlite_files_confined(
    bomcad_dir: &Path,
) -> Result<(PathBuf, bool), RevisionStoreError> {
    let db_path = bomcad_dir.join(DB_FILENAME);
    let exists = verify_no_symlink_file(&db_path, bomcad_dir)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = bomcad_dir.join(format!("{DB_FILENAME}{suffix}"));
        let _ = verify_no_symlink_file(&sidecar, bomcad_dir)?;
    }
    Ok((db_path, exists))
}

/// Enforces `0o700` on `bomcad_dir` and `0o600` on `revisions.sqlite` plus any `-wal`, `-shm`,
/// or `-journal` sidecars without ever following symlinks.
pub fn tighten_sqlite_permissions(bomcad_dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(bomcad_dir)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
        {
            let _ = fs::set_permissions(bomcad_dir, fs::Permissions::from_mode(0o700));
        }
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = bomcad_dir.join(format!("{DB_FILENAME}{suffix}"));
            if let Ok(meta) = fs::symlink_metadata(&path)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = bomcad_dir;
    }
}

/// RAII guard that enforces owner-only permissions on `.bomcad/` (`0o700`) and
/// `revisions.sqlite*` (`0o600`) on drop, including early `?` error exits and lazy WAL/SHM files.
pub struct RevisionStorePermGuard {
    project_root: PathBuf,
}

impl RevisionStorePermGuard {
    pub fn new(project_root: &Path) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
        }
    }
}

impl Drop for RevisionStorePermGuard {
    fn drop(&mut self) {
        if let Ok(Some(bomcad_dir)) = resolve_bomcad_dir(&self.project_root, false)
            && verify_sqlite_files_confined(&bomcad_dir).is_ok()
        {
            tighten_sqlite_permissions(&bomcad_dir);
        }
    }
}

fn configure_connection_rw(conn: &Connection) -> Result<(), RevisionStoreError> {
    conn.busy_timeout(Duration::from_secs(5)).map_err(|_| {
        RevisionStoreError::Internal("Could not configure revision database timeout.".into())
    })?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;",
    )
    .map_err(|_| {
        RevisionStoreError::Internal("Could not configure revision database pragmas.".into())
    })?;
    Ok(())
}

fn configure_connection_ro(conn: &Connection) -> Result<(), RevisionStoreError> {
    conn.busy_timeout(Duration::from_secs(5)).map_err(|_| {
        RevisionStoreError::Internal("Could not configure revision database timeout.".into())
    })?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|_| {
            RevisionStoreError::Internal("Could not configure read-only revision database.".into())
        })?;
    Ok(())
}

pub fn init_schema(conn: &Connection) -> Result<(), RevisionStoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS revision_requests (
            id TEXT PRIMARY KEY,
            part_id TEXT NOT NULL,
            part_name TEXT NOT NULL,
            status TEXT NOT NULL CHECK (status IN ('pending', 'proposed', 'approved', 'rejected', 'withdrawn')),
            version INTEGER NOT NULL CHECK (version >= 1),
            prompt TEXT NOT NULL,
            constraints_text TEXT NOT NULL DEFAULT '',
            requested_by TEXT NOT NULL,
            requested_role TEXT NOT NULL,
            proposal_id TEXT,
            proposal_digest TEXT,
            decision_by TEXT,
            decision_role TEXT,
            decision_note TEXT,
            decision_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_revision_requests_part
            ON revision_requests(part_id, updated_at DESC);

        CREATE INDEX IF NOT EXISTS idx_revision_requests_status
            ON revision_requests(status, updated_at DESC);

        CREATE TABLE IF NOT EXISTS revision_proposals (
            id TEXT PRIMARY KEY,
            request_id TEXT NOT NULL REFERENCES revision_requests(id) ON DELETE RESTRICT,
            part_id TEXT NOT NULL,
            proposal_number INTEGER NOT NULL CHECK (proposal_number >= 1),
            agent_name TEXT NOT NULL,
            summary TEXT NOT NULL,
            rationale TEXT NOT NULL DEFAULT '',
            affected_files_json TEXT NOT NULL DEFAULT '[]',
            fit_evidence_json TEXT,
            slice_evidence_json TEXT,
            cost_evidence_json TEXT,
            content_digest TEXT NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE(request_id, proposal_number)
        );

        CREATE INDEX IF NOT EXISTS idx_revision_proposals_req
            ON revision_proposals(request_id, proposal_number DESC);

        CREATE TABLE IF NOT EXISTS revision_events (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            request_id TEXT NOT NULL REFERENCES revision_requests(id) ON DELETE RESTRICT,
            part_id TEXT NOT NULL,
            event_type TEXT NOT NULL CHECK (event_type IN ('requested', 'corrected', 'withdrawn', 'proposed', 'approved', 'rejected')),
            from_status TEXT,
            to_status TEXT NOT NULL,
            request_version INTEGER NOT NULL,
            actor TEXT NOT NULL,
            actor_role TEXT NOT NULL,
            proposal_id TEXT,
            proposal_digest TEXT,
            note TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_revision_events_req
            ON revision_events(request_id, seq ASC);",
    )
    .map_err(|_| {
        RevisionStoreError::Internal("Could not initialize revision queue schema.".into())
    })?;
    Ok(())
}

fn has_revision_schema(conn: &Connection) -> Result<bool, RevisionStoreError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table'
               AND name IN ('revision_requests', 'revision_proposals', 'revision_events')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| {
            RevisionStoreError::Internal("Could not inspect .bomcad/revisions.sqlite.".into())
        })?;
    match count {
        0 => Ok(false),
        3 => Ok(true),
        _ => Err(RevisionStoreError::Integrity(
            "Incomplete schema in .bomcad/revisions.sqlite.".into(),
        )),
    }
}

pub fn open_store_rw(project_root: &Path) -> Result<Connection, RevisionStoreError> {
    let bomcad_dir = resolve_bomcad_dir(project_root, true)?
        .ok_or_else(|| RevisionStoreError::Internal("Missing .bomcad/ directory.".into()))?;
    let (db_path, _existed) = verify_sqlite_files_confined(&bomcad_dir)?;
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| {
        RevisionStoreError::Internal("Could not open confined .bomcad/revisions.sqlite.".into())
    })?;
    tighten_sqlite_permissions(&bomcad_dir);
    configure_connection_rw(&conn)?;
    init_schema(&conn)?;
    // Re-check sidecars created on open/WAL init are not symlinks, then tighten to 0o600.
    let _ = verify_sqlite_files_confined(&bomcad_dir)?;
    tighten_sqlite_permissions(&bomcad_dir);
    Ok(conn)
}

fn sqlite_readonly_immutable_uri(db_path: &Path) -> Option<String> {
    let raw = db_path.to_str()?;
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            '\\' => encoded.push('/'),
            other => encoded.push(other),
        }
    }
    encoded.push_str("?mode=ro&immutable=1");
    Some(encoded)
}

fn wal_sidecar_absent_or_empty(bomcad_dir: &Path) -> bool {
    let wal = bomcad_dir.join(format!("{DB_FILENAME}-wal"));
    match fs::symlink_metadata(&wal) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.is_file() && meta.len() == 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Opens an existing confined `.bomcad/revisions.sqlite` strictly in `SQLITE_OPEN_READ_ONLY`
/// mode without mutating permissions, creating directories, or running DDL/WAL write pragmas.
pub fn open_existing_store_ro(project_root: &Path) -> Result<Option<Connection>, RevisionStoreError> {
    let Some(bomcad_dir) = resolve_bomcad_dir(project_root, false)? else {
        return Ok(None);
    };
    let (db_path, exists) = verify_sqlite_files_confined(&bomcad_dir)?;
    if !exists {
        return Ok(None);
    }
    let primary = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| {
        RevisionStoreError::Internal("Could not open .bomcad/revisions.sqlite.".into())
    })?;
    configure_connection_ro(&primary)?;
    match has_revision_schema(&primary) {
        Ok(true) => Ok(Some(primary)),
        Ok(false) => Ok(None),
        Err(RevisionStoreError::Internal(_)) if wal_sidecar_absent_or_empty(&bomcad_dir) => {
            // Read-only WAL checkouts (e.g. `0o500 .bomcad/` without `-shm`) cannot allocate a
            // shared-memory WAL index file; when no `-wal` sidecar holds uncheckpointed frames,
            // retry strictly read-only with `immutable=1`.
            drop(primary);
            let uri = sqlite_readonly_immutable_uri(&db_path).ok_or_else(|| {
                RevisionStoreError::Internal("Could not open .bomcad/revisions.sqlite.".into())
            })?;
            let ro = Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|_| {
                RevisionStoreError::Internal("Could not open .bomcad/revisions.sqlite.".into())
            })?;
            configure_connection_ro(&ro)?;
            if !has_revision_schema(&ro)? {
                return Ok(None);
            }
            Ok(Some(ro))
        }
        Err(err) => Err(err),
    }
}

pub fn load_requests_if_present(
    project_root: &Path,
    part_id: Option<&str>,
    status: Option<&str>,
) -> Result<Vec<RevisionRequest>, RevisionStoreError> {
    let Some(conn) = open_existing_store_ro(project_root)? else {
        return Ok(Vec::new());
    };
    query_requests(&conn, part_id, status)
}

// ============================================================================
// State Transitions (CAS-guarded inside IMMEDIATE SQLite transactions)
// ============================================================================

fn create_request(
    conn: &mut Connection,
    part: &Part,
    actor: &Actor,
    role_label: &str,
    body: &RevisionPostBody,
) -> Result<RevisionRequest, Failure> {
    let prompt = validate_text(body.prompt.as_deref(), "prompt", true, MAX_PROMPT_LEN)
        .map_err(RevisionStoreError::into_http_failure)?;
    let constraints = validate_text(
        body.constraints.as_deref(),
        "constraints",
        false,
        MAX_CONSTRAINTS_LEN,
    )
    .map_err(RevisionStoreError::into_http_failure)?;
    let now = Utc::now().to_rfc3339();
    let id = format!("REV-{}", Uuid::now_v7().simple());
    let part_name = if part.name.is_empty() {
        part.id.clone()
    } else {
        part.name.clone()
    };

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not start transaction."))?;

    tx.execute(
        "INSERT INTO revision_requests (
            id, part_id, part_name, status, version, prompt, constraints_text,
            requested_by, requested_role, created_at, updated_at
        ) VALUES (?1, ?2, ?3, 'pending', 1, ?4, ?5, ?6, ?7, ?8, ?8)",
        params![
            id,
            part.id,
            part_name,
            prompt,
            constraints,
            actor.id,
            role_label,
            now
        ],
    )
    .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not insert revision request."))?;

    insert_event(
        &tx,
        &id,
        &part.id,
        "requested",
        None,
        "pending",
        1,
        &actor.id,
        role_label,
        None,
        None,
        &prompt,
        &now,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    tx.commit()
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not commit revision request."))?;

    load_single_request(conn, &id)
        .map_err(RevisionStoreError::into_http_failure)?
        .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Created request disappeared."))
}

fn correct_request(
    conn: &mut Connection,
    part: &Part,
    actor: &Actor,
    role_label: &str,
    body: &RevisionPostBody,
) -> Result<RevisionRequest, Failure> {
    let id = validate_request_id(body.id.as_deref()).map_err(RevisionStoreError::into_http_failure)?;
    let expected_version = validate_expected_version(body.expected_version)?;
    let prompt = validate_text(body.prompt.as_deref(), "prompt", true, MAX_PROMPT_LEN)
        .map_err(RevisionStoreError::into_http_failure)?;
    let constraints = validate_text(
        body.constraints.as_deref(),
        "constraints",
        false,
        MAX_CONSTRAINTS_LEN,
    )
    .map_err(RevisionStoreError::into_http_failure)?;
    let note = validate_text(
        body.note.as_deref().or(body.reason.as_deref()),
        "note",
        false,
        MAX_NOTE_LEN,
    )
    .map_err(RevisionStoreError::into_http_failure)?;
    let now = Utc::now().to_rfc3339();

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not start transaction."))?;

    let row = fetch_request_guard(&tx, &id, &part.id)?;
    if row.version != expected_version {
        return Err(version_conflict(expected_version, row.version));
    }
    if !matches!(row.status.as_str(), "pending" | "proposed" | "rejected") {
        return Err(err_json(
            StatusCode::CONFLICT,
            format!(
                "Cannot correct a revision request in '{}' state.",
                row.status
            ),
        ));
    }
    verify_request_proposals_integrity(
        &tx,
        &id,
        &part.id,
        row.proposal_id.as_deref(),
        row.proposal_digest.as_deref(),
        matches!(row.status.as_str(), "proposed" | "rejected"),
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    let next_version = row.version + 1;
    let changed = tx
        .execute(
            "UPDATE revision_requests
             SET status = 'pending',
                 version = ?1,
                 prompt = ?2,
                 constraints_text = ?3,
                 proposal_id = NULL,
                 proposal_digest = NULL,
                 decision_by = NULL,
                 decision_role = NULL,
                 decision_note = NULL,
                 decision_at = NULL,
                 updated_at = ?4
             WHERE id = ?5 AND part_id = ?6 AND version = ?7",
            params![
                next_version,
                prompt,
                constraints,
                now,
                id,
                part.id,
                expected_version
            ],
        )
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not update revision request."))?;
    if changed != 1 {
        return Err(version_conflict(expected_version, row.version));
    }

    let event_note = if note.is_empty() {
        prompt.clone()
    } else {
        note
    };
    insert_event(
        &tx,
        &id,
        &part.id,
        "corrected",
        Some(&row.status),
        "pending",
        next_version,
        &actor.id,
        role_label,
        None,
        None,
        &event_note,
        &now,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    tx.commit()
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not commit revision correction."))?;

    load_single_request(conn, &id)
        .map_err(RevisionStoreError::into_http_failure)?
        .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Updated request disappeared."))
}

fn withdraw_request(
    conn: &mut Connection,
    part: &Part,
    actor: &Actor,
    role_label: &str,
    body: &RevisionPostBody,
) -> Result<RevisionRequest, Failure> {
    let id = validate_request_id(body.id.as_deref()).map_err(RevisionStoreError::into_http_failure)?;
    let expected_version = validate_expected_version(body.expected_version)?;
    let reason = validate_text(
        body.reason.as_deref().or(body.note.as_deref()),
        "reason",
        false,
        MAX_NOTE_LEN,
    )
    .map_err(RevisionStoreError::into_http_failure)?;
    let now = Utc::now().to_rfc3339();

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not start transaction."))?;

    let row = fetch_request_guard(&tx, &id, &part.id)?;
    if row.version != expected_version {
        return Err(version_conflict(expected_version, row.version));
    }
    if !matches!(row.status.as_str(), "pending" | "proposed") {
        return Err(err_json(
            StatusCode::CONFLICT,
            format!(
                "Cannot withdraw a revision request in '{}' state.",
                row.status
            ),
        ));
    }
    // Verify SHA-256 integrity of stored proposals inside the IMMEDIATE transaction BEFORE
    // any UPDATE, audit INSERT, or tx.commit().
    verify_request_proposals_integrity(
        &tx,
        &id,
        &part.id,
        row.proposal_id.as_deref(),
        row.proposal_digest.as_deref(),
        row.status == "proposed",
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    let next_version = row.version + 1;
    let stored_note = (!reason.is_empty()).then_some(reason.as_str());
    let changed = tx
        .execute(
            "UPDATE revision_requests
             SET status = 'withdrawn',
                 version = ?1,
                 decision_by = ?2,
                 decision_role = ?3,
                 decision_note = ?4,
                 decision_at = ?5,
                 updated_at = ?5
             WHERE id = ?6 AND part_id = ?7 AND version = ?8",
            params![
                next_version,
                actor.id,
                role_label,
                stored_note,
                now,
                id,
                part.id,
                expected_version
            ],
        )
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not withdraw revision request."))?;
    if changed != 1 {
        return Err(version_conflict(expected_version, row.version));
    }

    insert_event(
        &tx,
        &id,
        &part.id,
        "withdrawn",
        Some(&row.status),
        "withdrawn",
        next_version,
        &actor.id,
        role_label,
        row.proposal_id.as_deref(),
        row.proposal_digest.as_deref(),
        &reason,
        &now,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    tx.commit()
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not commit withdrawal."))?;

    load_single_request(conn, &id)
        .map_err(RevisionStoreError::into_http_failure)?
        .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Withdrawn request disappeared."))
}

fn approve_request(
    conn: &mut Connection,
    part: &Part,
    actor: &Actor,
    role_label: &str,
    body: &RevisionPostBody,
) -> Result<RevisionRequest, Failure> {
    let id = validate_request_id(body.id.as_deref()).map_err(RevisionStoreError::into_http_failure)?;
    let expected_version = validate_expected_version(body.expected_version)?;
    if body.confirm != Some(true) {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Explicit confirmation (`confirm: true`) is required to record approval.",
        ));
    }
    let note = validate_text(
        body.note.as_deref().or(body.reason.as_deref()),
        "note",
        false,
        MAX_NOTE_LEN,
    )
    .map_err(RevisionStoreError::into_http_failure)?;
    let supplied_proposal_id = body
        .proposal_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let supplied_digest = validate_digest_hex(body.proposal_digest.as_deref())?;
    let now = Utc::now().to_rfc3339();

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not start transaction."))?;

    let row = fetch_request_guard(&tx, &id, &part.id)?;
    if row.version != expected_version {
        return Err(version_conflict(expected_version, row.version));
    }
    if row.status != "proposed" {
        return Err(err_json(
            StatusCode::CONFLICT,
            format!(
                "Only requests with an active proposal can be approved (current status: '{}').",
                row.status
            ),
        ));
    }
    // Verify SHA-256 integrity of active & stored proposals INSIDE the IMMEDIATE transaction
    // BEFORE any UPDATE, audit INSERT, or tx.commit().
    verify_request_proposals_integrity(
        &tx,
        &id,
        &part.id,
        row.proposal_id.as_deref(),
        row.proposal_digest.as_deref(),
        true,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    let (Some(active_proposal_id), Some(active_digest)) =
        (row.proposal_id.as_deref(), row.proposal_digest.as_deref())
    else {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Revision request has no recorded proposal to approve.",
        ));
    };

    if let Some(pid) = supplied_proposal_id
        && pid != active_proposal_id
    {
        return Err(err_json(
            StatusCode::CONFLICT,
            "Proposal changed since review (`proposal_id` mismatch). Refresh and review the latest proposal.",
        ));
    }
    if let Some(dig) = supplied_digest.as_deref()
        && dig != active_digest
    {
        return Err(err_json(
            StatusCode::CONFLICT,
            "Proposal evidence digest changed since review. Refresh and confirm the current proposal.",
        ));
    }

    let next_version = row.version + 1;
    let stored_note = (!note.is_empty()).then_some(note.as_str());
    let changed = tx
        .execute(
            "UPDATE revision_requests
             SET status = 'approved',
                 version = ?1,
                 decision_by = ?2,
                 decision_role = ?3,
                 decision_note = ?4,
                 decision_at = ?5,
                 updated_at = ?5
             WHERE id = ?6 AND part_id = ?7 AND version = ?8 AND status = 'proposed'",
            params![
                next_version,
                actor.id,
                role_label,
                stored_note,
                now,
                id,
                part.id,
                expected_version
            ],
        )
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not record approval."))?;
    if changed != 1 {
        return Err(version_conflict(expected_version, row.version));
    }

    insert_event(
        &tx,
        &id,
        &part.id,
        "approved",
        Some("proposed"),
        "approved",
        next_version,
        &actor.id,
        role_label,
        Some(active_proposal_id),
        Some(active_digest),
        &note,
        &now,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    tx.commit()
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not commit approval."))?;

    load_single_request(conn, &id)
        .map_err(RevisionStoreError::into_http_failure)?
        .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Approved request disappeared."))
}

fn reject_request(
    conn: &mut Connection,
    part: &Part,
    actor: &Actor,
    role_label: &str,
    body: &RevisionPostBody,
) -> Result<RevisionRequest, Failure> {
    let id = validate_request_id(body.id.as_deref()).map_err(RevisionStoreError::into_http_failure)?;
    let expected_version = validate_expected_version(body.expected_version)?;
    let reason = validate_text(
        body.reason.as_deref().or(body.note.as_deref()),
        "reason",
        true,
        MAX_NOTE_LEN,
    )
    .map_err(RevisionStoreError::into_http_failure)?;
    let supplied_proposal_id = body
        .proposal_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let supplied_digest = validate_digest_hex(body.proposal_digest.as_deref())?;
    let now = Utc::now().to_rfc3339();

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not start transaction."))?;

    let row = fetch_request_guard(&tx, &id, &part.id)?;
    if row.version != expected_version {
        return Err(version_conflict(expected_version, row.version));
    }
    if row.status != "proposed" {
        return Err(err_json(
            StatusCode::CONFLICT,
            format!(
                "Only requests with an active proposal can be rejected (current status: '{}').",
                row.status
            ),
        ));
    }
    // Verify SHA-256 integrity of active & stored proposals INSIDE the IMMEDIATE transaction
    // BEFORE any UPDATE, audit INSERT, or tx.commit().
    verify_request_proposals_integrity(
        &tx,
        &id,
        &part.id,
        row.proposal_id.as_deref(),
        row.proposal_digest.as_deref(),
        true,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    if let (Some(pid), Some(active_pid)) = (supplied_proposal_id, row.proposal_id.as_deref())
        && pid != active_pid
    {
        return Err(err_json(
            StatusCode::CONFLICT,
            "Proposal changed since review (`proposal_id` mismatch). Refresh and try again.",
        ));
    }
    if let (Some(dig), Some(active_dig)) = (supplied_digest.as_deref(), row.proposal_digest.as_deref())
        && dig != active_dig
    {
        return Err(err_json(
            StatusCode::CONFLICT,
            "Proposal digest changed since review. Refresh and try again.",
        ));
    }

    let next_version = row.version + 1;
    let changed = tx
        .execute(
            "UPDATE revision_requests
             SET status = 'rejected',
                 version = ?1,
                 decision_by = ?2,
                 decision_role = ?3,
                 decision_note = ?4,
                 decision_at = ?5,
                 updated_at = ?5
             WHERE id = ?6 AND part_id = ?7 AND version = ?8 AND status = 'proposed'",
            params![
                next_version,
                actor.id,
                role_label,
                reason,
                now,
                id,
                part.id,
                expected_version
            ],
        )
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not record rejection."))?;
    if changed != 1 {
        return Err(version_conflict(expected_version, row.version));
    }

    insert_event(
        &tx,
        &id,
        &part.id,
        "rejected",
        Some("proposed"),
        "rejected",
        next_version,
        &actor.id,
        role_label,
        row.proposal_id.as_deref(),
        row.proposal_digest.as_deref(),
        &reason,
        &now,
    )
    .map_err(RevisionStoreError::into_http_failure)?;

    tx.commit()
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not commit rejection."))?;

    load_single_request(conn, &id)
        .map_err(RevisionStoreError::into_http_failure)?
        .ok_or_else(|| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Rejected request disappeared."))
}

struct RequestGuardRow {
    status: String,
    version: i64,
    proposal_id: Option<String>,
    proposal_digest: Option<String>,
}

fn fetch_request_guard(
    conn: &Connection,
    id: &str,
    part_id: &str,
) -> Result<RequestGuardRow, Failure> {
    conn.query_row(
        "SELECT status, version, proposal_id, proposal_digest
         FROM revision_requests
         WHERE id = ?1 AND part_id = ?2",
        params![id, part_id],
        |r| {
            Ok(RequestGuardRow {
                status: r.get(0)?,
                version: r.get(1)?,
                proposal_id: r.get(2)?,
                proposal_digest: r.get(3)?,
            })
        },
    )
    .optional()
    .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "Could not read revision request."))?
    .ok_or_else(|| {
        err_json(
            StatusCode::NOT_FOUND,
            "Revision request not found for this part.",
        )
    })
}

fn version_conflict(expected: i64, current: i64) -> Failure {
    err_json(
        StatusCode::CONFLICT,
        format!(
            "Revision request changed concurrently (expected version {expected}, current version {current}). Refresh and try again."
        ),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn insert_event(
    conn: &Connection,
    request_id: &str,
    part_id: &str,
    event_type: &str,
    from_status: Option<&str>,
    to_status: &str,
    request_version: i64,
    actor: &str,
    actor_role: &str,
    proposal_id: Option<&str>,
    proposal_digest: Option<&str>,
    note: &str,
    created_at: &str,
) -> Result<(), RevisionStoreError> {
    conn.execute(
        "INSERT INTO revision_events (
            request_id, part_id, event_type, from_status, to_status,
            request_version, actor, actor_role, proposal_id, proposal_digest, note, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            request_id,
            part_id,
            event_type,
            from_status,
            to_status,
            request_version,
            actor,
            actor_role,
            proposal_id,
            proposal_digest,
            note,
            created_at
        ],
    )
    .map_err(|_| {
        RevisionStoreError::Internal("Could not append revision history event.".into())
    })?;
    Ok(())
}

// ============================================================================
// Shared Query, Integrity & Digest Helpers
// ============================================================================

fn map_request_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RevisionRequest> {
    Ok(RevisionRequest {
        id: r.get(0)?,
        part_id: r.get(1)?,
        part_name: r.get(2)?,
        status: r.get(3)?,
        version: r.get(4)?,
        prompt: r.get(5)?,
        constraints: r.get(6)?,
        requested_by: r.get(7)?,
        requested_role: r.get(8)?,
        proposal_id: r.get(9)?,
        proposal_digest: r.get(10)?,
        decision_by: r.get(11)?,
        decision_role: r.get(12)?,
        decision_note: r.get(13)?,
        decision_at: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
        latest_proposal: None,
        proposals: Vec::new(),
        history: Vec::new(),
    })
}

pub fn query_requests(
    conn: &Connection,
    part_id: Option<&str>,
    status: Option<&str>,
) -> Result<Vec<RevisionRequest>, RevisionStoreError> {
    let mut rows_out = Vec::new();
    match (part_id, status) {
        (Some(pid), Some(st)) => {
            let mut stmt = conn
                .prepare(
                    "SELECT id, part_id, part_name, status, version, prompt, constraints_text,
                            requested_by, requested_role, proposal_id, proposal_digest,
                            decision_by, decision_role, decision_note, decision_at, created_at, updated_at
                     FROM revision_requests
                     WHERE part_id = ?1 AND status = ?2
                     ORDER BY updated_at DESC, id DESC",
                )
                .map_err(|_| {
                    RevisionStoreError::Internal("Could not query revision requests.".into())
                })?;
            let iter = stmt
                .query_map(params![pid, st], map_request_row)
                .map_err(|_| {
                    RevisionStoreError::Internal("Could not read revision requests.".into())
                })?;
            for item in iter {
                rows_out.push(
                    item.map_err(|_| {
                        RevisionStoreError::Internal("Corrupt revision row.".into())
                    })?,
                );
            }
        }
        (Some(pid), None) => {
            let mut stmt = conn
                .prepare(
                    "SELECT id, part_id, part_name, status, version, prompt, constraints_text,
                            requested_by, requested_role, proposal_id, proposal_digest,
                            decision_by, decision_role, decision_note, decision_at, created_at, updated_at
                     FROM revision_requests
                     WHERE part_id = ?1
                     ORDER BY updated_at DESC, id DESC",
                )
                .map_err(|_| {
                    RevisionStoreError::Internal("Could not query revision requests.".into())
                })?;
            let iter = stmt.query_map(params![pid], map_request_row).map_err(|_| {
                RevisionStoreError::Internal("Could not read revision requests.".into())
            })?;
            for item in iter {
                rows_out.push(
                    item.map_err(|_| {
                        RevisionStoreError::Internal("Corrupt revision row.".into())
                    })?,
                );
            }
        }
        (None, Some(st)) => {
            let mut stmt = conn
                .prepare(
                    "SELECT id, part_id, part_name, status, version, prompt, constraints_text,
                            requested_by, requested_role, proposal_id, proposal_digest,
                            decision_by, decision_role, decision_note, decision_at, created_at, updated_at
                     FROM revision_requests
                     WHERE status = ?1
                     ORDER BY updated_at DESC, id DESC",
                )
                .map_err(|_| {
                    RevisionStoreError::Internal("Could not query revision requests.".into())
                })?;
            let iter = stmt.query_map(params![st], map_request_row).map_err(|_| {
                RevisionStoreError::Internal("Could not read revision requests.".into())
            })?;
            for item in iter {
                rows_out.push(
                    item.map_err(|_| {
                        RevisionStoreError::Internal("Corrupt revision row.".into())
                    })?,
                );
            }
        }
        (None, None) => {
            let mut stmt = conn
                .prepare(
                    "SELECT id, part_id, part_name, status, version, prompt, constraints_text,
                            requested_by, requested_role, proposal_id, proposal_digest,
                            decision_by, decision_role, decision_note, decision_at, created_at, updated_at
                     FROM revision_requests
                     ORDER BY updated_at DESC, id DESC",
                )
                .map_err(|_| {
                    RevisionStoreError::Internal("Could not query revision requests.".into())
                })?;
            let iter = stmt.query_map([], map_request_row).map_err(|_| {
                RevisionStoreError::Internal("Could not read revision requests.".into())
            })?;
            for item in iter {
                rows_out.push(
                    item.map_err(|_| {
                        RevisionStoreError::Internal("Corrupt revision row.".into())
                    })?,
                );
            }
        }
    }

    for req in &mut rows_out {
        hydrate_request(conn, req)?;
    }
    Ok(rows_out)
}

pub fn load_single_request(
    conn: &Connection,
    id: &str,
) -> Result<Option<RevisionRequest>, RevisionStoreError> {
    let maybe = conn
        .query_row(
            "SELECT id, part_id, part_name, status, version, prompt, constraints_text,
                    requested_by, requested_role, proposal_id, proposal_digest,
                    decision_by, decision_role, decision_note, decision_at, created_at, updated_at
             FROM revision_requests
             WHERE id = ?1",
            params![id],
            map_request_row,
        )
        .optional()
        .map_err(|_| RevisionStoreError::Internal("Could not read revision request.".into()))?;

    match maybe {
        Some(mut req) => {
            hydrate_request(conn, &mut req)?;
            Ok(Some(req))
        }
        None => Ok(None),
    }
}

fn load_verified_proposals_for_request(
    conn: &Connection,
    request_id: &str,
) -> Result<Vec<RevisionProposal>, RevisionStoreError> {
    let mut prop_stmt = conn
        .prepare(
            "SELECT id, request_id, part_id, proposal_number, agent_name, summary, rationale,
                    affected_files_json, fit_evidence_json, slice_evidence_json, cost_evidence_json,
                    content_digest, created_at
             FROM revision_proposals
             WHERE request_id = ?1
             ORDER BY proposal_number DESC",
        )
        .map_err(|_| RevisionStoreError::Internal("Could not query revision proposals.".into()))?;

    let prop_rows = prop_stmt
        .query_map(params![request_id], |r| {
            let affected_raw: String = r.get(7)?;
            let fit_raw: Option<String> = r.get(8)?;
            let slice_raw: Option<String> = r.get(9)?;
            let cost_raw: Option<String> = r.get(10)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                affected_raw,
                fit_raw,
                slice_raw,
                cost_raw,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
            ))
        })
        .map_err(|_| RevisionStoreError::Internal("Could not read revision proposals.".into()))?;

    let mut proposals = Vec::new();
    for item in prop_rows {
        let (
            id,
            row_request_id,
            part_id,
            proposal_number,
            agent_name,
            summary,
            rationale,
            affected_raw,
            fit_raw,
            slice_raw,
            cost_raw,
            content_digest,
            created_at,
        ) = item.map_err(|_| RevisionStoreError::Internal("Corrupt proposal row.".into()))?;

        let affected_files: Vec<String> = serde_json::from_str(&affected_raw).map_err(|_| {
            RevisionStoreError::Integrity(format!(
                "Stored proposal '{id}' has corrupt affected_files JSON."
            ))
        })?;
        let fit: Option<FitEvidence> = fit_raw
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| {
                RevisionStoreError::Integrity(format!(
                    "Stored proposal '{id}' has corrupt fit evidence JSON."
                ))
            })?;
        let slice: Option<SliceEvidence> = slice_raw
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| {
                RevisionStoreError::Integrity(format!(
                    "Stored proposal '{id}' has corrupt slice evidence JSON."
                ))
            })?;
        let cost: Option<CostEvidence> = cost_raw
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| {
                RevisionStoreError::Integrity(format!(
                    "Stored proposal '{id}' has corrupt cost evidence JSON."
                ))
            })?;

        let expected_digest = compute_proposal_digest(
            &row_request_id,
            &part_id,
            proposal_number,
            &agent_name,
            &summary,
            &rationale,
            &affected_files,
            &fit,
            &slice,
            &cost,
        );
        if expected_digest != content_digest {
            return Err(RevisionStoreError::Integrity(format!(
                "Stored proposal '{id}' failed SHA-256 integrity verification."
            )));
        }

        proposals.push(RevisionProposal {
            id,
            request_id: row_request_id,
            part_id,
            proposal_number,
            agent_name,
            summary,
            rationale,
            affected_files,
            fit,
            slice,
            cost,
            content_digest,
            created_at,
        });
    }
    Ok(proposals)
}

/// Verifies SHA-256 `content_digest` integrity of every stored proposal for `request_id` and
/// confirms active `(proposal_id, proposal_digest)` metadata matches a verified proposal row.
pub fn verify_request_proposals_integrity(
    conn: &Connection,
    request_id: &str,
    part_id: &str,
    active_proposal_id: Option<&str>,
    active_proposal_digest: Option<&str>,
    require_active: bool,
) -> Result<Vec<RevisionProposal>, RevisionStoreError> {
    let proposals = load_verified_proposals_for_request(conn, request_id)?;
    for p in &proposals {
        if p.part_id != part_id || p.request_id != request_id {
            return Err(RevisionStoreError::Integrity(format!(
                "Stored proposal '{}' metadata mismatch for request '{}'.",
                p.id, request_id
            )));
        }
    }
    match (active_proposal_id, active_proposal_digest) {
        (Some(pid), Some(dig)) => {
            let Some(active) = proposals.iter().find(|p| p.id == pid) else {
                return Err(RevisionStoreError::Integrity(format!(
                    "Active proposal '{pid}' is missing from revision_proposals."
                )));
            };
            if active.content_digest != dig {
                return Err(RevisionStoreError::Integrity(format!(
                    "Active proposal '{pid}' digest does not match request record."
                )));
            }
        }
        (None, None) => {
            if require_active {
                return Err(RevisionStoreError::Integrity(format!(
                    "Revision request '{request_id}' is missing active proposal metadata."
                )));
            }
        }
        _ => {
            return Err(RevisionStoreError::Integrity(format!(
                "Revision request '{request_id}' has inconsistent proposal metadata."
            )));
        }
    }
    Ok(proposals)
}

pub fn hydrate_request(
    conn: &Connection,
    req: &mut RevisionRequest,
) -> Result<(), RevisionStoreError> {
    let proposals = verify_request_proposals_integrity(
        conn,
        &req.id,
        &req.part_id,
        req.proposal_id.as_deref(),
        req.proposal_digest.as_deref(),
        matches!(req.status.as_str(), "proposed" | "approved" | "rejected"),
    )?;

    req.latest_proposal = match req.proposal_id.as_deref() {
        Some(active_id) => proposals.iter().find(|p| p.id == active_id).cloned(),
        None => None,
    };
    req.proposals = proposals;

    let mut ev_stmt = conn
        .prepare(
            "SELECT seq, request_id, part_id, event_type, from_status, to_status,
                    request_version, actor, actor_role, proposal_id, proposal_digest, note, created_at
             FROM revision_events
             WHERE request_id = ?1
             ORDER BY seq ASC",
        )
        .map_err(|_| RevisionStoreError::Internal("Could not query revision history.".into()))?;

    let ev_rows = ev_stmt
        .query_map(params![req.id], |r| {
            Ok(RevisionEvent {
                seq: r.get(0)?,
                request_id: r.get(1)?,
                part_id: r.get(2)?,
                event_type: r.get(3)?,
                from_status: r.get(4)?,
                to_status: r.get(5)?,
                request_version: r.get(6)?,
                actor: r.get(7)?,
                actor_role: r.get(8)?,
                proposal_id: r.get(9)?,
                proposal_digest: r.get(10)?,
                note: r.get(11)?,
                created_at: r.get(12)?,
            })
        })
        .map_err(|_| RevisionStoreError::Internal("Could not read revision history.".into()))?;

    let mut history = Vec::new();
    for item in ev_rows {
        history.push(
            item.map_err(|_| RevisionStoreError::Internal("Corrupt history row.".into()))?,
        );
    }
    req.history = history;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn compute_proposal_digest(
    request_id: &str,
    part_id: &str,
    proposal_number: i64,
    agent_name: &str,
    summary: &str,
    rationale: &str,
    affected_files: &[String],
    fit: &Option<FitEvidence>,
    slice: &Option<SliceEvidence>,
    cost: &Option<CostEvidence>,
) -> String {
    let input = CanonicalProposalDigestInput {
        request_id,
        part_id,
        proposal_number,
        agent_name,
        summary,
        rationale,
        affected_files,
        fit,
        slice,
        cost,
    };
    let bytes = serde_json::to_vec(&input).unwrap_or_default();
    let hash = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for b in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}
