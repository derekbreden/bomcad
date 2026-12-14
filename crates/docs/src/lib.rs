//! Tenant-scoped white-label PDF document hydration and compliance packet assembly.
//!
//! Hydrates live company branding, ERP master records, stock/WMS bins, quality inspection
//! measurements, ECO workflow sign-offs, and linked PDM vault files into printable PDF artifacts.

pub mod commercial;
pub mod compliance;
pub mod production;
pub mod purchasing_sales;
pub mod quality_eco;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_books::BooksWorkspace;
use bomcad_books::finance_service::{FinanceError, open_books_workspace, resolve_company_code};
use bomcad_docs_pdf::PartyAddress;
use bomcad_erp_core::{
    Actor, Authorizer, CompanyBranding, CompanyCode, ErpError, Permission,
};
use bomcad_master::{BomRecord, CompanyRecord, ItemRecord, ListQuery, MasterStore, PostalAddress};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Callback resolving a user or actor ID into `(display_name, email)` when known to auth.
pub type ActorLookup<'a> = &'a dyn Fn(&str) -> Option<(String, String)>;

/// Verified caller context for tenant-scoped document generation.
#[derive(Clone, Copy)]
pub struct DocsCaller<'a> {
    pub actor: &'a Actor,
    pub display_name: &'a str,
    pub email: &'a str,
    pub resolve_user: ActorLookup<'a>,
}

/// Rendered PDF binary payload with sanitized filename and SHA-256 checksum.
#[derive(Debug, Clone)]
pub struct PdfArtifact {
    pub filename: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

/// Domain errors returned by printable document assembly.
#[derive(Debug, Error)]
pub enum DocsError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{message}")]
    Unprocessable {
        code: &'static str,
        message: String,
        details: Option<Value>,
    },
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<FinanceError> for DocsError {
    fn from(err: FinanceError) -> Self {
        match err {
            FinanceError::Validation(m) => Self::Validation(m),
            FinanceError::NotFound(m) => Self::NotFound(m),
            FinanceError::Forbidden(m) => Self::Forbidden(m),
            FinanceError::Conflict(m) => Self::Validation(m),
            FinanceError::PayerEinMissing(m) => Self::Unprocessable {
                code: "PAYER_EIN_MISSING",
                message: m,
                details: None,
            },
            FinanceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type DocsResult<T> = Result<T, DocsError>;

/// Query parameters accepted by hydrated `GET *.pdf` endpoints.
#[derive(Debug, Default, Deserialize)]
pub struct HydratedPdfQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub internal_draft_preview: bool,
    #[serde(default)]
    pub include_drawings: bool,
    #[serde(default)]
    pub preprinted_stock: Option<bool>,
    #[serde(default)]
    pub stock: Option<String>,
    #[serde(default)]
    pub draw_form_guides: Option<bool>,
    #[serde(default)]
    pub offset_x_mm: Option<f64>,
    #[serde(default)]
    pub offset_y_mm: Option<f64>,
}

pub(crate) fn resolve_and_enforce_read(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    requested_company: Option<&str>,
) -> DocsResult<CompanyCode> {
    let company = resolve_company_code(db, caller.actor, requested_company)?;
    Authorizer::check(caller.actor, Permission::ReadAll, &company, None)?;
    Ok(company)
}

pub(crate) fn pdf_artifact(bytes: Vec<u8>, stem: &str) -> PdfArtifact {
    let safe_stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let filename = if safe_stem.trim_matches('-').is_empty() {
        "document.pdf".to_string()
    } else {
        format!("{}.pdf", safe_stem.trim_matches('-'))
    };
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    PdfArtifact {
        filename,
        sha256,
        bytes,
    }
}

pub(crate) fn company_branding_from_master(
    db: &TenantDb,
    company: &CompanyCode,
) -> DocsResult<CompanyBranding> {
    let rec = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    Ok(match rec {
        Some(c) => CompanyBranding {
            legal_name: if c.legal_name.trim().is_empty() {
                c.company_code.as_str().to_string()
            } else {
                c.legal_name
            },
            street: c.street,
            city: c.city,
            state: c.state,
            postal_code: c.postal_code,
            country_iso2: if c.country_iso2.trim().is_empty() {
                "US".to_string()
            } else {
                c.country_iso2
            },
            phone: c.phone.unwrap_or_default(),
            email: c.email.unwrap_or_default(),
            website: c.website.unwrap_or_default(),
            tax_id: c.tax_id,
            remit_to_note: c.remit_to_note.unwrap_or_default(),
            logo_png_base64: c.logo_base64,
            show_barcode: c.show_barcode,
        },
        None => CompanyBranding::minimal(company.as_str()),
    })
}

pub(crate) fn inject_default_branding(
    payload: &mut Value,
    db: &TenantDb,
    company: &CompanyCode,
) -> DocsResult<()> {
    if let Some(obj) = payload.as_object_mut()
        && !obj.contains_key("branding")
    {
        let branding = company_branding_from_master(db, company)?;
        obj.insert(
            "branding".to_string(),
            serde_json::to_value(branding)
                .map_err(|e| DocsError::Validation(format!("serializing branding: {e}")))?,
        );
    }
    Ok(())
}

pub(crate) fn party_from_branding(b: &CompanyBranding) -> PartyAddress {
    PartyAddress {
        name: b.legal_name.clone(),
        attention: None,
        street: b.street.clone(),
        city: b.city.clone(),
        state: b.state.clone(),
        postal_code: b.postal_code.clone(),
        country_iso2: if b.country_iso2.trim().is_empty() {
            "US".to_string()
        } else {
            b.country_iso2.clone()
        },
        tax_id: (!b.tax_id.trim().is_empty()).then(|| b.tax_id.clone()),
        email: (!b.email.trim().is_empty()).then(|| b.email.clone()),
        phone: (!b.phone.trim().is_empty()).then(|| b.phone.clone()),
    }
}

pub(crate) fn party_from_postal_address(
    name: String,
    attention: Option<String>,
    addr: Option<&PostalAddress>,
    email: Option<String>,
    phone: Option<String>,
    tax_id: Option<String>,
) -> PartyAddress {
    let street = addr.map(|a| a.street.trim().to_string()).unwrap_or_default();
    let street_full = match addr.and_then(|a| a.street2.as_deref()).map(str::trim) {
        Some(s2) if !s2.is_empty() && !street.is_empty() => format!("{street}, {s2}"),
        Some(s2) if !s2.is_empty() => s2.to_string(),
        _ => street,
    };
    let city = addr.map(|a| a.city.trim().to_string()).unwrap_or_default();
    let state = addr.map(|a| a.state.trim().to_string()).unwrap_or_default();
    let postal_code = addr
        .map(|a| a.postal_code.trim().to_string())
        .unwrap_or_default();
    let has_loc = !city.is_empty() || !state.is_empty() || !postal_code.is_empty();
    let country_iso2 = if has_loc {
        addr.map(|a| a.country_iso2.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "US".to_string())
    } else {
        String::new()
    };
    PartyAddress {
        name,
        attention,
        street: street_full,
        city,
        state,
        postal_code,
        country_iso2,
        tax_id,
        email,
        phone,
    }
}

pub(crate) fn is_placeholder_owner(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    norm.is_empty()
        || norm == "local-owner"
        || norm == "local_owner"
        || norm == "local owner"
        || norm == "workspace owner"
        || norm == "workspace-owner"
        || norm == "workspace_owner"
        || norm == "system"
        || norm.starts_with("local-owner@")
        || norm == "owner@local.bomcad"
}

fn is_uuid_like(raw: &str) -> bool {
    let s = raw.trim();
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub(crate) fn resolve_actor_id_label_opt(caller: DocsCaller<'_>, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if is_placeholder_owner(trimmed) {
        return None;
    }
    if let Some((display_name, email)) = (caller.resolve_user)(trimmed) {
        if !is_placeholder_owner(&display_name) {
            return Some(display_name.trim().to_string());
        }
        if !is_placeholder_owner(&email) {
            return Some(email.trim().to_string());
        }
    }
    if is_uuid_like(trimmed) {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) fn resolve_actor_id_label(
    caller: DocsCaller<'_>,
    raw: &str,
    fallback: &str,
) -> String {
    resolve_actor_id_label_opt(caller, raw).unwrap_or_else(|| fallback.to_string())
}

pub(crate) fn resolve_department_display_name(caller: DocsCaller<'_>, department: &str) -> String {
    if !is_placeholder_owner(caller.display_name) {
        return caller.display_name.trim().to_string();
    }
    if !is_placeholder_owner(caller.email) {
        return caller.email.trim().to_string();
    }
    department.to_string()
}

pub(crate) fn resolve_item_revision_fallback(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &str,
    item_opt: Option<&ItemRecord>,
) -> Option<String> {
    if let Some(rev) = item_opt
        .and_then(|i| i.revision.as_ref())
        .map(|r| r.as_str().trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(rev);
    }
    if let Ok(page) = db.with_reader(|conn| {
        MasterStore::list::<BomRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                limit: Some(500),
                ..Default::default()
            },
        )
    }) && let Some(rev) = page
        .items
        .into_iter()
        .filter(|b| b.data.parent_item_id.as_str() == part_id)
        .map(|b| b.data.revision.as_str().trim().to_string())
        .find(|s| !s.is_empty())
    {
        return Some(rev);
    }
    if let Ok(files) = db.list_files(company, None)
        && let Some(rev) = files
            .into_iter()
            .filter(|f| f.linked_entity_id.as_deref() == Some(part_id))
            .filter_map(|f| {
                f.revision
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "-" && *s != "—")
                    .map(ToOwned::to_owned)
            })
            .next()
    {
        return Some(rev);
    }
    None
}

pub(crate) fn decode_base64_standard(input: &str) -> DocsResult<Vec<u8>> {
    let cleaned: String = input.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Err(DocsError::Validation("empty base64 PDF payload".into()));
    }
    BASE64
        .decode(cleaned.as_bytes())
        .map_err(|e| DocsError::Validation(format!("invalid base64 PDF payload: {e}")))
}

pub(crate) fn is_pdf_tenant_file(row: &TenantFileRow) -> bool {
    row.mime_type.eq_ignore_ascii_case("application/pdf")
        || row.filename.to_ascii_lowercase().ends_with(".pdf")
}

/// Returns true when a file's PDM lifecycle state is unreleased or obsolete.
pub fn is_blocked_pdm_state(pdm_state: &str) -> bool {
    let norm = pdm_state.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    matches!(
        norm.as_str(),
        "in_work"
            | "in_review"
            | "pending_approval"
            | "pending"
            | "draft"
            | "obsolete"
            | "superseded"
            | "rejected"
            | "wip"
            | "under_change"
    ) || norm.contains("in_work")
        || norm.contains("pending")
        || norm.contains("obsolete")
}

/// Identifies controlled CAD models and engineering drawings as distinct from QA certificates.
pub fn is_cad_or_drawing_file(row: &TenantFileRow) -> bool {
    let fname = row.filename.trim().to_ascii_lowercase();
    let cad_exts = [
        ".sldprt", ".sldasm", ".slddrw", ".step", ".stp", ".iges", ".igs", ".dwg", ".dxf",
        ".mesh", ".stl", ".3mf", ".glb", ".gltf", ".obj", ".catpart", ".catproduct", ".prt",
        ".asm", ".drw", ".ipt", ".iam", ".idw", ".f3d",
    ];
    if cad_exts.iter().any(|ext| fname.ends_with(ext)) {
        return true;
    }

    if let Some(kind) = row
        .linked_entity_kind
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        && matches!(
            kind.as_str(),
            "drawing"
                | "cad"
                | "cad_model"
                | "cad_drawing"
                | "engineering_drawing"
                | "model"
                | "blueprint"
        )
    {
        return true;
    }

    if row
        .doc_number
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || row.revision.as_deref().is_some_and(|s| !s.trim().is_empty())
        || row.eco_id.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }

    let looks_like_cert = fname.contains("mtr")
        || fname.contains("cert")
        || fname.contains("coc")
        || fname.contains("fai")
        || fname.contains("mill")
        || fname.contains("anodize")
        || fname.contains("plating")
        || fname.contains("rohs")
        || fname.contains("reach");
    if looks_like_cert {
        return false;
    }

    fname.contains("drawing")
        || fname.contains("_dwg")
        || fname.contains("-dwg")
        || fname.contains("drw")
        || fname.contains("blueprint")
}

/// Rejects unreleased or obsolete CAD drawings in external packets unless `internal_draft_preview`
/// is enabled.
pub fn enforce_pdm_release_policy(
    files: &[&TenantFileRow],
    internal_draft_preview: bool,
    explicit_drawing_selection: bool,
) -> DocsResult<()> {
    if internal_draft_preview {
        return Ok(());
    }
    let mut blocked_details = Vec::new();
    let mut blocked_labels = Vec::new();
    for row in files {
        if (explicit_drawing_selection || is_cad_or_drawing_file(row))
            && is_blocked_pdm_state(&row.pdm_state)
        {
            blocked_labels.push(format!("{} ({})", row.filename, row.pdm_state));
            blocked_details.push(json!({
                "file_id": &row.file_id,
                "filename": &row.filename,
                "doc_number": &row.doc_number,
                "revision": &row.revision,
                "pdm_state": &row.pdm_state,
            }));
        }
    }
    if !blocked_details.is_empty() {
        return Err(DocsError::Unprocessable {
            code: "PDM_UNRELEASED_FILE",
            message: format!(
                "Only released drawings/models can be included in external supplier packets (blocked: {})",
                blocked_labels.join(", ")
            ),
            details: Some(json!({
                "blocked_files": blocked_details,
            })),
        });
    }
    Ok(())
}

pub(crate) fn read_tenant_file_bytes(tenant_dir: &Path, row: &TenantFileRow) -> Option<Vec<u8>> {
    let canon_root = tenant_dir.canonicalize().ok()?;
    let candidate = tenant_dir.join(&row.storage_rel_path);
    let canon = candidate.canonicalize().ok()?;
    if !canon.starts_with(&canon_root) {
        return None;
    }
    std::fs::read(&canon).ok()
}

pub(crate) fn push_unique_pdf(
    out: &mut Vec<Vec<u8>>,
    seen_hashes: &mut BTreeSet<String>,
    bytes: Vec<u8>,
) {
    if !bytes.starts_with(b"%PDF-") {
        return;
    }
    let sha = format!("{:x}", Sha256::digest(&bytes));
    if seen_hashes.insert(sha) {
        out.push(bytes);
    }
}

pub(crate) fn collect_entity_tenant_files(
    db: &TenantDb,
    company: &CompanyCode,
    entity_kind: Option<&str>,
    entity_id: &str,
) -> Vec<TenantFileRow> {
    db.list_files_for_entity(company, entity_kind, entity_id)
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_attachment_pdf_bytes(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    company: &CompanyCode,
    ws_cache: &mut Option<BooksWorkspace>,
    att_id: &str,
    internal_draft_preview: bool,
    strict_pdf: bool,
) -> DocsResult<Option<Vec<u8>>> {
    if let Ok(Some(row)) = db.get_tenant_file(att_id)
        && row.company == *company
    {
        enforce_pdm_release_policy(&[&row], internal_draft_preview, false)?;
        if let Some(bytes) = read_tenant_file_bytes(tenant_dir, &row) {
            if bytes.starts_with(b"%PDF-") {
                return Ok(Some(bytes));
            }
            if strict_pdf {
                return Err(DocsError::Validation(format!(
                    "attachment '{att_id}' is not a PDF document"
                )));
            }
            return Ok(None);
        }
    }

    if ws_cache.is_none()
        && let Ok(ws) = open_books_workspace(db, tenant_dir, company)
    {
        *ws_cache = Some(ws);
    }
    if let Some(ws) = ws_cache.as_ref()
        && let Ok((_meta, bytes)) = ws.read_attachment(att_id)
    {
        if bytes.starts_with(b"%PDF-") {
            return Ok(Some(bytes));
        }
        if strict_pdf {
            return Err(DocsError::Validation(format!(
                "attachment '{att_id}' is not a PDF document"
            )));
        }
    }

    Ok(None)
}
