//! Tenant-scoped PDM file vault, drawing balloons/redlines, 3D model conversion,
//! fit/clearance rules, clash scanning, additive print estimation, and stock overlay.

pub mod geometry;
pub mod print_overlay;
pub mod redlines;
pub mod vault;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use bomcad_erp_core::{Actor, CompanyCode, ErpError, Permission, PlantId};
use bomcad_io::LoadOptions;
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerServiceError};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

pub const MAX_TENANT_FILE_BYTES: usize = 50 * 1024 * 1024;
pub const CAD_WRITER_ID: &str = "cad";

pub const PERMS_PDM_WRITE: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::ManageQuality,
    Permission::Admin,
];
pub const PERMS_ENGINEERING_WRITE: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::Admin,
];
pub const PERMS_CAD_WRITE: &[Permission] = &[Permission::WriteDraft];
pub const PERMS_ADMIN_ONLY: &[Permission] = &[Permission::Admin];

/// Confined host-filesystem roots for tenant CAD file and project sync operations.
#[derive(Debug, Clone)]
pub struct CadHostRoots {
    pub tenant_dir: PathBuf,
    pub tenants_dir: PathBuf,
    pub workspace_root: Option<PathBuf>,
}

/// Verified tenant caller context for CAD and PDM service operations.
pub struct CadCaller<'a> {
    pub tenant: &'a str,
    pub user_id: &'a str,
    pub display_name: &'a str,
    pub actor: &'a Actor,
    pub is_agent: bool,
    pub host_roots: &'a CadHostRoots,
    pub resolve_user: &'a dyn Fn(&str) -> Option<(String, String)>,
    pub member_names: &'a BTreeMap<String, String>,
}

impl<'a> CadCaller<'a> {
    pub fn as_ledger_caller(&self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }

    pub fn resolve_actor_display_name(&self, user_id: &str, fallback_name: Option<&str>) -> String {
        resolve_actor_display_name(self.resolve_user, user_id, fallback_name)
    }

    pub fn resolve_optional_actor_display_name(&self, actor_id: &str) -> Option<String> {
        resolve_optional_actor_display_name(
            self.resolve_user,
            Some(self.member_names),
            actor_id,
        )
    }
}

/// Successful CAD/PDM service outcome paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct CadOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl CadOutcome {
    pub fn ok(data: Value) -> Self {
        Self {
            data,
            notify_event: None,
        }
    }

    pub fn with_event(data: Value, event: Value) -> Self {
        Self {
            data,
            notify_event: Some(event),
        }
    }
}

/// Binary file payload returned by PDM download and 3D `.mesh` endpoints.
#[derive(Debug, Clone)]
pub struct CadBinaryReply {
    pub content_type: String,
    pub filename: Option<String>,
    pub sha256: String,
    pub cache_control: Option<String>,
    pub bytes: Vec<u8>,
}

/// Domain errors returned by CAD, PDM, redline, fit, and print workflows.
#[derive(Debug, Error)]
pub enum CadServiceError {
    #[error("{message}")]
    BadRequest {
        code: &'static str,
        message: String,
        details: Option<Value>,
    },
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{message}")]
    Unprocessable {
        code: &'static str,
        message: String,
        details: Option<Value>,
    },
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for CadServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::Conflict(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type CadServiceResult<T> = Result<T, CadServiceError>;

#[derive(Debug, Default, Deserialize)]
pub struct CompanyOnlyQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InlineSolidInput {
    pub name: String,
    #[serde(default)]
    pub color: Option<[f64; 3]>,
    pub positions: Vec<[f32; 3]>,
    #[serde(default)]
    pub normals: Vec<[f32; 3]>,
    #[serde(default)]
    pub indices: Vec<u32>,
    #[serde(default)]
    pub faces: Vec<[u32; 2]>,
}

#[derive(Debug, Deserialize)]
pub struct InlineSceneInput {
    #[serde(default)]
    pub digest: String,
    pub solids: Vec<InlineSolidInput>,
    #[serde(default)]
    pub meta: Value,
}

impl InlineSceneInput {
    pub fn into_scene(self) -> Scene {
        let solids = self
            .solids
            .into_iter()
            .map(|s| {
                let normals = if s.normals.len() == s.positions.len() {
                    s.normals
                } else {
                    vec![[0.0, 0.0, 1.0]; s.positions.len()]
                };
                Solid {
                    name: s.name,
                    color: s.color,
                    positions: s.positions,
                    normals,
                    colors: None,
                    uv: None,
                    indices: s.indices,
                    faces: s.faces,
                    face_sources: None,
                    features: Vec::new(),
                }
            })
            .collect();
        Scene {
            digest: self.digest,
            format: Format::Payload,
            units: Units::Millimetre,
            up: Up::Z,
            solids,
            meta: self.meta,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum SceneOrPath {
    Inline(InlineSceneInput),
    Path(String),
}

pub fn enforce_pdm_write(caller: &CadCaller<'_>, company: &CompanyCode) -> CadServiceResult<()> {
    if caller.is_agent {
        return Err(CadServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    bomcad_erp_core::Authorizer::check_any(caller.actor, PERMS_PDM_WRITE, company, None).map_err(
        |_| {
            CadServiceError::Forbidden(
                "PDM vault operations require Engineering or Quality management permission".into(),
            )
        },
    )
}

pub fn is_uuid_like_str(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Resolves a user ID into a human display name without leaking raw UUIDs.
pub fn resolve_actor_display_name(
    resolve_user: &dyn Fn(&str) -> Option<(String, String)>,
    user_id: &str,
    fallback_name: Option<&str>,
) -> String {
    let trimmed = user_id.trim();
    if !trimmed.is_empty()
        && let Some((display_name, email)) = resolve_user(trimmed)
    {
        let dn = display_name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return dn.to_string();
        }
        let em = email.trim();
        if !em.is_empty() && !em.eq_ignore_ascii_case("local-owner") {
            return em.to_string();
        }
    }
    if let Some(fb) = fallback_name.map(str::trim)
        && !fb.is_empty()
        && !fb.eq_ignore_ascii_case("local-owner")
        && !is_uuid_like_str(fb)
    {
        return fb.to_string();
    }
    if !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("local-owner")
        && !is_uuid_like_str(trimmed)
    {
        return trimmed.to_string();
    }
    "Team Member".to_string()
}

pub fn resolve_optional_actor_display_name(
    resolve_user: &dyn Fn(&str) -> Option<(String, String)>,
    member_names: Option<&BTreeMap<String, String>>,
    actor_id: &str,
) -> Option<String> {
    let trimmed = actor_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(name) = member_names.and_then(|m| m.get(trimmed)) {
        let dn = name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if let Some((display_name, email)) = resolve_user(trimmed) {
        let dn = display_name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
        let em = email.trim();
        if !em.is_empty() && !em.eq_ignore_ascii_case("local-owner") {
            return Some(em.to_string());
        }
    }
    if !trimmed.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

pub fn is_cad_model_filename(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.ends_with(".mesh")
        || lower.ends_with(".glb")
        || lower.ends_with(".gltf")
        || lower.ends_with(".stl")
        || lower.ends_with(".step")
        || lower.ends_with(".stp")
        || lower.ends_with(".3mf")
        || lower.ends_with(".obj")
        || lower.ends_with(".iges")
        || lower.ends_with(".igs")
}

pub fn bump_revision_label(current: Option<&str>) -> String {
    let trimmed = current.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return "A".to_string();
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return (n + 1).to_string();
    }
    if trimmed.len() == 1
        && let Some(ch) = trimmed.chars().next()
        && ch.is_ascii_alphabetic()
    {
        let upper = ch.to_ascii_uppercase();
        if upper == 'Z' {
            return "AA".to_string();
        }
        return (((upper as u8) + 1) as char).to_string();
    }
    if trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
        let mut chars: Vec<u8> = trimmed.to_ascii_uppercase().into_bytes();
        let mut carry = true;
        for b in chars.iter_mut().rev() {
            if carry {
                if *b == b'Z' {
                    *b = b'A';
                } else {
                    *b += 1;
                    carry = false;
                }
            }
        }
        if carry {
            chars.insert(0, b'A');
        }
        if let Ok(s) = String::from_utf8(chars) {
            return s;
        }
    }
    format!("{trimmed}.1")
}

pub fn normalize_pdm_state(raw: &str) -> CadServiceResult<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "in_work" | "in-work" | "work" | "draft" => Ok("in_work".to_string()),
        "pending_approval"
        | "pending-approval"
        | "in_review"
        | "in-review"
        | "under_review"
        | "under-review"
        | "review" => Ok("pending_approval".to_string()),
        "released" | "approved" => Ok("released".to_string()),
        "obsolete" | "archived" => Ok("obsolete".to_string()),
        other => Err(CadServiceError::Validation(format!(
            "invalid PDM lifecycle state '{other}'; expected in_work, pending_approval, released, or obsolete"
        ))),
    }
}

pub fn sanitize_filename(raw: &str) -> CadServiceResult<String> {
    let base = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." {
        return Err(CadServiceError::Validation(
            "filename must not be empty or traverse directories".into(),
        ));
    }
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('.').is_empty() {
        return Err(CadServiceError::Validation("invalid filename".into()));
    }
    Ok(cleaned)
}

pub fn decode_base64_flex(input: &str) -> CadServiceResult<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }

    let stripped = match input.trim().split_once(";base64,") {
        Some((_, rest)) => rest,
        None => input.trim(),
    };
    let mut cleaned: Vec<u8> = stripped
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(CadServiceError::Validation(
            "content_base64 must not be empty".into(),
        ));
    }
    while !cleaned.len().is_multiple_of(4) {
        cleaned.push(b'=');
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == cleaned.len();
        let a = val(chunk[0])
            .ok_or_else(|| CadServiceError::Validation("invalid base64 character".into()))?;
        let b = val(chunk[1])
            .ok_or_else(|| CadServiceError::Validation("invalid base64 character".into()))?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(CadServiceError::Validation(
                    "malformed base64 padding".into(),
                ));
            }
            out.push((a << 2) | (b >> 4));
        } else {
            let c = val(chunk[2])
                .ok_or_else(|| CadServiceError::Validation("invalid base64 character".into()))?;
            out.push((a << 2) | (b >> 4));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err(CadServiceError::Validation(
                        "malformed base64 padding".into(),
                    ));
                }
                out.push((b << 4) | (c >> 2));
            } else {
                let d = val(chunk[3]).ok_or_else(|| {
                    CadServiceError::Validation("invalid base64 character".into())
                })?;
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

pub fn is_valid_certified_mtr(
    filename: &str,
    content_type: &str,
    doc_kind: Option<&str>,
    linked_entity_kind: Option<&str>,
) -> bool {
    if is_cad_model_filename(filename) {
        return false;
    }
    let is_pdf = filename.trim().to_ascii_lowercase().ends_with(".pdf")
        || content_type.trim().to_ascii_lowercase().contains("pdf");
    if !is_pdf {
        return false;
    }
    let linked_kind = linked_entity_kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let valid_linked_entity = matches!(
        linked_kind.as_deref(),
        Some("work_order" | "lot" | "receipt")
    );
    if !valid_linked_entity {
        return false;
    }
    let doc_kind_trimmed = doc_kind.map(str::trim).filter(|s| !s.is_empty());
    let explicit_mtr = doc_kind_trimmed.is_some_and(|k| k.eq_ignore_ascii_case("mtr"));
    let work_order_pdf =
        doc_kind_trimmed.is_none() && linked_kind.as_deref() == Some("work_order");
    explicit_mtr || work_order_pdf
}

pub fn ensure_tenant_files_dir(roots: &CadHostRoots) -> CadServiceResult<PathBuf> {
    let dir = roots.tenant_dir.join("files");
    std::fs::create_dir_all(&dir)
        .map_err(|e| CadServiceError::Internal(format!("creating tenant files dir: {e}")))?;
    dir.canonicalize()
        .map_err(|e| CadServiceError::Internal(format!("canonicalizing tenant files dir: {e}")))
}

pub fn confine_host_path(roots: &CadHostRoots, raw: &str) -> CadServiceResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CadServiceError::Validation("host path must not be empty".into()));
    }
    let mut allowed: Vec<PathBuf> = Vec::new();
    if let Ok(td) = roots.tenant_dir.canonicalize() {
        allowed.push(td);
    }
    if let Some(ref ws) = roots.workspace_root
        && let Ok(c) = ws.canonicalize()
    {
        allowed.push(c);
    }
    if allowed.is_empty() {
        return Err(CadServiceError::Forbidden(
            "no allowed filesystem roots configured for host path access".into(),
        ));
    }

    let req_path = Path::new(trimmed);
    let candidate = if req_path.is_absolute() {
        req_path.to_path_buf()
    } else if let Some(ref ws) = roots.workspace_root {
        ws.join(req_path)
    } else {
        roots.tenant_dir.join(req_path)
    };
    let resolved = candidate.canonicalize().map_err(|_| {
        CadServiceError::NotFound(format!("path '{trimmed}' not found within allowed roots"))
    })?;

    if !allowed.iter().any(|root| resolved.starts_with(root)) {
        return Err(CadServiceError::Forbidden(
            "host path escapes allowed workspace or tenant roots".into(),
        ));
    }

    let canon_tenant_dir = roots.tenant_dir.canonicalize().ok();
    if let Ok(canon_tenants_dir) = roots.tenants_dir.canonicalize()
        && resolved.starts_with(&canon_tenants_dir)
    {
        let within_own_tenant = canon_tenant_dir
            .as_ref()
            .is_some_and(|td| resolved.starts_with(td));
        if !within_own_tenant {
            return Err(CadServiceError::Forbidden(
                "host path cannot access another tenant's isolated vault".into(),
            ));
        }
    }

    Ok(resolved)
}

pub fn load_tenant_file_row(
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> CadServiceResult<TenantFileRow> {
    let row_opt = db
        .get_tenant_file(file_id)?
        .filter(|r| r.company == *company);
    row_opt.ok_or_else(|| CadServiceError::NotFound(format!("file '{file_id}' not found")))
}

pub fn read_tenant_file_bytes(
    roots: &CadHostRoots,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> CadServiceResult<(TenantFileRow, Vec<u8>)> {
    let row = load_tenant_file_row(db, company, file_id)?;
    let files_root = ensure_tenant_files_dir(roots)?;
    if row.storage_rel_path.contains("..")
        || row.storage_rel_path.starts_with('/')
        || row.storage_rel_path.starts_with('\\')
    {
        return Err(CadServiceError::Forbidden("invalid stored file path".into()));
    }
    let tenant_root = roots
        .tenant_dir
        .canonicalize()
        .map_err(|e| CadServiceError::Internal(format!("canonicalizing tenant dir: {e}")))?;
    let full = tenant_root.join(&row.storage_rel_path);
    let canon = full.canonicalize().map_err(|_| {
        CadServiceError::NotFound(format!("stored content for file '{file_id}' not found"))
    })?;
    if !canon.starts_with(&files_root) {
        return Err(CadServiceError::Forbidden(
            "file path escapes tenant files vault".into(),
        ));
    }
    let bytes = std::fs::read(&canon)
        .map_err(|e| CadServiceError::Internal(format!("reading tenant file '{file_id}': {e}")))?;
    Ok((row, bytes))
}

/// Scrubs OS temporary staging paths from CAD decode errors while preserving the full cause chain.
pub fn sanitize_cad_error(raw: &str, display_name: &str, temp_path: Option<&Path>) -> String {
    let clean_name = Path::new(display_name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("bomcad-"))
        .unwrap_or("CAD model");

    let mut out = raw.to_string();

    if let Some(tp) = temp_path {
        let mut exact_paths = vec![tp.to_string_lossy().into_owned()];
        if let Ok(canon) = tp.canonicalize() {
            let c = canon.to_string_lossy().into_owned();
            if !exact_paths.contains(&c) {
                exact_paths.push(c);
            }
        }
        exact_paths.sort_by(|a, b| b.len().cmp(&a.len()));
        for exact in &exact_paths {
            if exact.is_empty() {
                continue;
            }
            let leading = format!("{exact}: ");
            if let Some(stripped) = out.strip_prefix(&leading)
                && !stripped.trim().is_empty()
            {
                out = stripped.to_string();
            }
            if out.contains(exact.as_str()) {
                out = out.replace(exact.as_str(), clean_name);
            }
        }
    }

    let mut prefixes: Vec<String> = vec![
        "/private/var/folders/".to_string(),
        "/var/folders/".to_string(),
        "/private/tmp/".to_string(),
        "/tmp/".to_string(),
    ];
    let tmp_dir = std::env::temp_dir().to_string_lossy().into_owned();
    if !tmp_dir.is_empty() {
        let trimmed = tmp_dir.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() {
            prefixes.push(format!("{trimmed}/"));
            if tmp_dir.contains('\\') {
                prefixes.push(format!("{trimmed}\\"));
            }
        }
        prefixes.push(tmp_dir);
    }
    prefixes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    prefixes.dedup();

    for prefix in &prefixes {
        if prefix.is_empty() || clean_name.contains(prefix.as_str()) {
            continue;
        }
        loop {
            let Some(start) = out.find(prefix.as_str()) else {
                break;
            };
            let rest = &out[start..];
            let end_rel = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ':' | '"' | '\'' | ')' | ']' | ',' | ';')
                })
                .unwrap_or(rest.len());
            out.replace_range(start..start + end_rel, clean_name);
        }
    }

    let duplicate_prefix = format!("{clean_name}: ");
    while let Some(stripped) = out.strip_prefix(&duplicate_prefix) {
        if stripped.trim().is_empty() {
            break;
        }
        out = stripped.to_string();
    }

    out.trim().to_string()
}

pub fn load_scene_from_bytes(bytes: &[u8], filename: &str) -> CadServiceResult<Scene> {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".stl") {
        return bomcad_io::decode(bytes, Format::Stl, &LoadOptions::default(), Some(Path::new(filename)))
            .map_err(|error| CadServiceError::Validation(format!("failed decoding CAD model '{filename}': {error:#}")));
    }
    let suffix = if lower.ends_with(".gcode.3mf") {
        ".3mf"
    } else if let Some(dot) = lower.rfind('.') {
        &lower[dot..]
    } else {
        ".mesh"
    };
    let mut tmp = tempfile::Builder::new()
        .prefix("bomcad-cad-")
        .suffix(suffix)
        .tempfile()
        .map_err(|e| CadServiceError::Internal(format!("creating staging CAD file: {e}")))?;
    tmp.write_all(bytes)
        .map_err(|e| CadServiceError::Internal(format!("writing staging CAD file: {e}")))?;
    tmp.flush()
        .map_err(|e| CadServiceError::Internal(format!("flushing staging CAD file: {e}")))?;
    bomcad_io::load(tmp.path(), &LoadOptions::default()).map_err(|e| {
        let detail = sanitize_cad_error(&format!("{e:#}"), filename, Some(tmp.path()));
        CadServiceError::Validation(format!("failed decoding CAD model '{filename}': {detail}"))
    })
}

pub fn resolve_scene(
    roots: &CadHostRoots,
    inline: Option<InlineSceneInput>,
    path_str: Option<&str>,
    label: &str,
) -> CadServiceResult<Scene> {
    if let Some(scene) = inline {
        return Ok(scene.into_scene());
    }
    let raw_path = path_str
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CadServiceError::Validation(format!(
                "supply either inline '{label}' Scene JSON or '{label}_path'"
            ))
        })?;
    let path = confine_host_path(roots, raw_path)?;
    if !path.is_file() {
        return Err(CadServiceError::NotFound(format!(
            "CAD file for '{label}' not found"
        )));
    }
    bomcad_io::load(&path, &LoadOptions::default()).map_err(|e| {
        let file_label = path.file_name().and_then(|n| n.to_str()).unwrap_or(label);
        let detail = sanitize_cad_error(&format!("{e:#}"), file_label, None);
        CadServiceError::Validation(format!("failed loading CAD file for '{label}': {detail}"))
    })
}

pub fn resolve_scene_with_file_id(
    roots: &CadHostRoots,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: Option<&str>,
    inline: Option<InlineSceneInput>,
    path_str: Option<&str>,
    label: &str,
) -> CadServiceResult<Scene> {
    if let Some(scene) = inline {
        return Ok(scene.into_scene());
    }
    if let Some(fid) = file_id.map(str::trim).filter(|s| !s.is_empty()) {
        let (meta, bytes) = read_tenant_file_bytes(roots, db, company, fid)?;
        return load_scene_from_bytes(&bytes, &meta.filename);
    }
    resolve_scene(roots, None, path_str, label)
}

pub fn tenant_file_to_meta_json(caller: &CadCaller<'_>, row: &TenantFileRow) -> Value {
    let checked_out_by_name = row
        .checked_out_by
        .as_deref()
        .and_then(|id| caller.resolve_optional_actor_display_name(id));
    json!({
        "file_id": row.file_id,
        "company": row.company.as_str(),
        "sha256": row.sha256,
        "filename": row.filename,
        "mime_type": row.mime_type,
        "size_bytes": row.size_bytes,
        "url": format!("/api/tenants/{}/files/{}", caller.tenant, row.file_id),
        "linked_entity_kind": row.linked_entity_kind,
        "linked_entity_id": row.linked_entity_id,
        "uploaded_by": row.uploaded_by,
        "uploaded_at": row.created_at,
        "doc_number": row.doc_number,
        "revision": row.revision,
        "pdm_state": row.pdm_state,
        "checked_out_by": row.checked_out_by,
        "checked_out_by_name": checked_out_by_name,
        "checked_out_at": row.checked_out_at,
        "supersedes_file_id": row.supersedes_file_id,
        "eco_id": row.eco_id,
    })
}

pub(crate) fn resolve_default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> CadServiceResult<PlantId> {
    if let Some(p) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PlantId::new(p));
    }
    Ok(bomcad_ledger::inventory_service::default_plant_for_company(db, company)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stl_solid_identifies_the_vault_file() {
        let triangle = b"solid sheet\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid sheet\n";
        let model = load_scene_from_bytes(triangle, "Carriage-A.STL").unwrap();
        assert_eq!(model.solids[0].name, "Carriage-A");
    }

    #[test]
    fn sanitize_cad_error_strips_os_temp_paths_and_preserves_cause() {
        let raw = "/var/folders/ab/cd/T/bomcad-cad-1234.step: STEP geometry converter assets were not found on disk; set BOMCAD_STEP_DIR (staged at /private/tmp/bomcad-cad-1234.step and /private/var/folders/xy/z/T/bomcad-cad-9.step)";
        let clean = sanitize_cad_error(
            raw,
            "valve_body.step",
            Some(Path::new("/var/folders/ab/cd/T/bomcad-cad-1234.step")),
        );
        assert!(!clean.contains("/var/folders/"), "var/folders leaked: {clean}");
        assert!(
            !clean.contains("/private/var/folders/"),
            "private var/folders leaked: {clean}"
        );
        assert!(!clean.contains("/private/tmp/"), "private/tmp leaked: {clean}");
        assert!(!clean.contains("/tmp/"), "tmp leaked: {clean}");
        assert!(!clean.contains("bomcad-cad-"), "temp prefix leaked: {clean}");
        assert!(
            clean.contains("BOMCAD_STEP_DIR"),
            "actionable cause missing: {clean}"
        );
        assert!(
            clean.contains("valve_body.step"),
            "clean filename missing: {clean}"
        );
    }

    #[test]
    fn load_scene_from_bytes_omits_os_temp_paths_on_invalid_cad_files() {
        for (bytes, filename) in [
            (b"not a valid step payload".as_slice(), "housing.step"),
            (b"unsupported format".as_slice(), "drawing.dwg"),
        ] {
            let err = load_scene_from_bytes(bytes, filename).expect_err("invalid CAD should fail");
            let msg = err.to_string();
            assert!(!msg.contains("/var/folders/"), "var/folders leaked: {msg}");
            assert!(
                !msg.contains("/private/var/folders/"),
                "private var/folders leaked: {msg}"
            );
            assert!(!msg.contains("/private/tmp/"), "private/tmp leaked: {msg}");
            assert!(!msg.contains("/tmp/"), "tmp leaked: {msg}");
            assert!(!msg.contains("bomcad-cad-"), "temp filename leaked: {msg}");
            assert!(msg.contains(filename), "filename missing: {msg}");
        }
    }

    #[test]
    fn resolve_default_plant_orders_by_plant_id_ascending() {
        use bomcad_master::{MasterStore, PlantRecord, PostalAddress};

        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            for (id, name) in [("P100", "Primary Plant"), ("P200", "Secondary Plant")] {
                let rec = PlantRecord {
                    plant_id: PlantId::new(id),
                    company: company.clone(),
                    name: name.to_string(),
                    address: PostalAddress::default(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "US".to_string(),
                };
                MasterStore::create(tx, &rec)?;
            }
            tx.execute(
                "UPDATE master_entities SET updated_at = '2099-01-01T00:00:00Z' \
                 WHERE entity_kind = 'plant' AND id = 'P200'",
                [],
            )?;
            Ok(())
        })
        .expect("seed plants");

        let resolved = resolve_default_plant(&db, &company, None).expect("default plant");
        assert_eq!(resolved, PlantId::new("P100"));
    }
}
