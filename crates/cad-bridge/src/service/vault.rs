//! SHA-256 content-addressed tenant file vault and PDM revision lifecycle:
//! upload, list, download, checkout, checkin, undo-checkout, force-unlock,
//! revise, state transitions, revision history, and contains/where-used references.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{CompanyCode, EventEnvelope, EventFilter, EventStore, Permission, Role};
use bomcad_ledger::inventory_service::{
    enforce_read, enforce_write, list_all_master, resolve_company_code,
};
use bomcad_master::BomRecord;
use bomcad_platform_db::{EcoRow, FilePdmFieldsUpdate, TenantDb, TenantFileRow};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    CAD_WRITER_ID, CadBinaryReply, CadCaller, CadOutcome, CadServiceError, CadServiceResult,
    CompanyOnlyQuery, MAX_TENANT_FILE_BYTES, bump_revision_label, decode_base64_flex,
    enforce_pdm_write, ensure_tenant_files_dir, is_cad_model_filename, is_valid_certified_mtr,
    load_tenant_file_row, normalize_pdm_state, read_tenant_file_bytes, sanitize_filename,
    tenant_file_to_meta_json,
};

fn default_octet_stream() -> String {
    "application/octet-stream".to_string()
}

#[derive(Debug, Deserialize)]
pub struct UploadTenantFileRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub filename: String,
    #[serde(default = "default_octet_stream")]
    pub mime_type: String,
    pub content_base64: String,
    #[serde(default)]
    pub linked_entity_kind: Option<String>,
    #[serde(default)]
    pub linked_entity_id: Option<String>,
    #[serde(default)]
    pub doc_number: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub pdm_state: Option<String>,
    #[serde(default)]
    pub supersedes_file_id: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub doc_kind: Option<String>,
    #[serde(default)]
    pub parent_file_ids: Vec<String>,
    #[serde(default)]
    pub child_file_ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListTenantFilesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub linked_entity_kind: Option<String>,
    #[serde(default)]
    pub linked_entity_id: Option<String>,
    #[serde(default)]
    pub pdm_state: Option<String>,
    #[serde(default)]
    pub doc_number: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FileCheckoutRequest {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FileCheckinRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub increment_revision: Option<bool>,
    #[serde(default)]
    pub doc_number: Option<String>,
    #[serde(default)]
    pub supersedes_file_id: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FileReviseRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FileTransitionRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "state", alias = "pdm_state")]
    pub to_state: String,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default, alias = "reason")]
    pub note: Option<String>,
    #[serde(default)]
    pub doc_kind: Option<String>,
    #[serde(default)]
    pub admin_override: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FileForceUnlockRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Uploads a base64-encoded file into the tenant's content-addressed SHA-256 vault,
/// enforcing PDM lifecycle rules (direct release permitted only for QA-certified MTR PDFs).
pub fn upload_file(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: UploadTenantFileRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let filename = sanitize_filename(&req.filename)?;
    let mime_type = if req.mime_type.trim().is_empty() {
        default_octet_stream()
    } else {
        req.mime_type.trim().to_string()
    };

    let is_certified_mtr_upload = is_valid_certified_mtr(
        &filename,
        &mime_type,
        req.doc_kind.as_deref(),
        req.linked_entity_kind.as_deref(),
    );
    let pdm_state = match req.pdm_state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let st = normalize_pdm_state(raw)?;
            if st == "released" {
                let qa_allowed_mtr =
                    is_certified_mtr_upload && caller.actor.has_permission(Permission::ManageQuality);
                if !qa_allowed_mtr {
                    enforce_write(lc, &company, None, Permission::ApproveEco)?;
                    return Err(CadServiceError::BadRequest {
                        code: "PDM_DIRECT_RELEASE_FORBIDDEN",
                        message: "Files cannot be uploaded directly into Released state; start in In Work and release via Pending Approval / ECO".to_string(),
                        details: Some(json!({ "pdm_state": st })),
                    });
                }
            }
            st
        }
        None => "in_work".to_string(),
    };

    let bytes = decode_base64_flex(&req.content_base64)?;
    if bytes.len() > MAX_TENANT_FILE_BYTES {
        return Err(CadServiceError::Validation(format!(
            "file exceeds maximum allowed size of {} bytes",
            MAX_TENANT_FILE_BYTES
        )));
    }
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let files_dir = ensure_tenant_files_dir(caller.host_roots)?;
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        std::fs::write(&blob_path, &bytes)
            .map_err(|e| CadServiceError::Internal(format!("persisting tenant file blob: {e}")))?;
    }
    let storage_rel_path = format!("files/{sha256}");

    let seq = db.next_sequence(&format!("FILE-{}", company.as_str()))?;
    let file_id = format!("FILE-{seq:06}");
    let size_bytes = bytes.len() as u64;
    let now = Utc::now().to_rfc3339();
    let trim_opt = |opt: Option<String>| -> Option<String> {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let row = TenantFileRow {
        file_id: file_id.clone(),
        company: company.clone(),
        filename,
        mime_type,
        sha256: sha256.clone(),
        size_bytes,
        storage_rel_path,
        linked_entity_kind: trim_opt(req.linked_entity_kind),
        linked_entity_id: trim_opt(req.linked_entity_id),
        uploaded_by: caller.actor.id.clone(),
        created_at: now,
        doc_number: trim_opt(req.doc_number),
        revision: trim_opt(req.revision),
        pdm_state,
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: trim_opt(req.supersedes_file_id),
        eco_id: trim_opt(req.eco_id),
    };

    db.insert_tenant_file(&row)?;

    let parent_file_ids: Vec<String> = req
        .parent_file_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != &file_id)
        .collect();
    let child_file_ids: Vec<String> = req
        .child_file_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != &file_id)
        .collect();
    if !parent_file_ids.is_empty() || !child_file_ids.is_empty() {
        let ref_ev = EventEnvelope::new(
            company.clone(),
            None,
            &caller.actor.id,
            CAD_WRITER_ID,
            "file",
            &file_id,
            "pdm.references_linked",
            json!({
                "file_id": file_id,
                "parent_file_ids": parent_file_ids,
                "child_file_ids": child_file_ids,
            }),
        );
        db.append(&[ref_ev])?;
    }

    let event = json!({
        "kind": "files.uploaded",
        "company": company.as_str(),
        "file_id": file_id,
        "sha256": sha256,
        "actor": caller.actor.id,
    });
    Ok(CadOutcome::with_event(
        tenant_file_to_meta_json(caller, &row),
        event,
    ))
}

/// Lists vault files for a company with optional entity, PDM state, and doc-number filters.
pub fn list_files(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    query: &ListTenantFilesQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let kind_filter = query
        .linked_entity_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let id_filter = query
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let state_filter = query
        .pdm_state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_pdm_state(s).unwrap_or_else(|_| s.to_string()));
    let doc_filter = query
        .doc_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let rows = db.list_tenant_files(&company, id_filter)?;
    let files: Vec<Value> = rows
        .into_iter()
        .filter(|r| kind_filter.is_none_or(|k| r.linked_entity_kind.as_deref() == Some(k)))
        .filter(|r| {
            state_filter
                .as_deref()
                .is_none_or(|s| r.pdm_state.eq_ignore_ascii_case(s))
        })
        .filter(|r| doc_filter.is_none_or(|d| r.doc_number.as_deref() == Some(d)))
        .map(|r| tenant_file_to_meta_json(caller, &r))
        .collect();

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "files": files,
    })))
}

/// Reads stored file bytes and headers for download/inline viewing.
pub fn download_file(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadBinaryReply> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let (meta, bytes) = read_tenant_file_bytes(caller.host_roots, db, &company, file_id)?;
    Ok(CadBinaryReply {
        content_type: meta.mime_type,
        filename: Some(meta.filename),
        sha256: meta.sha256,
        cache_control: None,
        bytes,
    })
}

/// Checks out an editable (non-released, non-obsolete) file for exclusive editing by the caller.
pub fn checkout_file(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: FileCheckoutRequest,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let row = load_tenant_file_row(db, &company, file_id)?;
    if row.pdm_state.trim().eq_ignore_ascii_case("released") {
        return Err(CadServiceError::Unprocessable {
            code: "PDM_RELEASED_IMMUTABLE",
            message: format!(
                "Released file '{}' is immutable and cannot be checked out — create a new revision instead",
                file_id
            ),
            details: Some(json!({
                "file_id": file_id,
                "pdm_state": row.pdm_state,
                "revision": row.revision,
            })),
        });
    }
    if row.pdm_state.trim().eq_ignore_ascii_case("obsolete") {
        return Err(CadServiceError::Unprocessable {
            code: "PDM_OBSOLETE_TERMINAL",
            message: format!(
                "Obsolete file '{}' is terminal and cannot be checked out — use Revise to create a new revision",
                file_id
            ),
            details: Some(json!({
                "file_id": file_id,
                "pdm_state": row.pdm_state,
                "revision": row.revision,
            })),
        });
    }
    if let Some(ref holder) = row.checked_out_by
        && holder != caller.user_id
    {
        let holder_label = caller
            .resolve_optional_actor_display_name(holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(CadServiceError::Conflict(format!(
            "File '{}' is already checked out by '{}'",
            file_id, holder_label
        )));
    }

    let now = Utc::now().to_rfc3339();
    let updated = db
        .update_file_pdm_fields(
            file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(Some(caller.user_id.to_string())),
                checked_out_at: Some(Some(now)),
                ..Default::default()
            },
        )?
        .ok_or_else(|| CadServiceError::NotFound(format!("file '{file_id}' not found")))?;

    let checked_out_by_name = caller.resolve_optional_actor_display_name(caller.user_id);
    let event = json!({
        "kind": "files.checked_out",
        "company": company.as_str(),
        "file_id": file_id,
        "checked_out_by": caller.user_id,
        "checked_out_by_name": checked_out_by_name,
    });
    Ok(CadOutcome::with_event(
        json!({ "file": tenant_file_to_meta_json(caller, &updated) }),
        event,
    ))
}

/// Checks in a file, optionally creating a superseding revision when new bytes are uploaded.
pub fn checkin_file(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: FileCheckinRequest,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let row = load_tenant_file_row(db, &company, file_id)?;
    if row.pdm_state.trim().eq_ignore_ascii_case("released") {
        return Err(CadServiceError::Unprocessable {
            code: "PDM_RELEASED_IMMUTABLE",
            message: format!(
                "Released file '{}' is immutable and cannot be checked in or modified in place — create a new revision instead",
                file_id
            ),
            details: Some(json!({
                "file_id": file_id,
                "pdm_state": row.pdm_state,
                "revision": row.revision,
            })),
        });
    }
    if row.pdm_state.trim().eq_ignore_ascii_case("obsolete") {
        return Err(CadServiceError::Unprocessable {
            code: "PDM_OBSOLETE_TERMINAL",
            message: format!(
                "Obsolete file '{}' is terminal and cannot be checked in or modified in place — use Revise to create a new revision",
                file_id
            ),
            details: Some(json!({
                "file_id": file_id,
                "pdm_state": row.pdm_state,
                "revision": row.revision,
            })),
        });
    }
    if let Some(ref holder) = row.checked_out_by
        && holder != caller.user_id
        && !caller.actor.roles.contains(&Role::Admin)
    {
        let holder_label = caller
            .resolve_optional_actor_display_name(holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(CadServiceError::Conflict(format!(
            "File '{}' is checked out by '{}'; only the lock holder or an Admin can check it in",
            file_id, holder_label
        )));
    }

    let next_rev = match req.revision.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => Some(r.to_string()),
        None if req.increment_revision.unwrap_or(false) => {
            Some(bump_revision_label(row.revision.as_deref()))
        }
        None => row.revision.clone(),
    };
    let next_doc_number = req
        .doc_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| row.doc_number.clone());
    let next_eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| row.eco_id.clone());

    if let Some(raw_b64) = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let bytes = decode_base64_flex(raw_b64)?;
        if bytes.len() > MAX_TENANT_FILE_BYTES {
            return Err(CadServiceError::Validation(format!(
                "file exceeds maximum allowed size of {} bytes",
                MAX_TENANT_FILE_BYTES
            )));
        }
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let files_dir = ensure_tenant_files_dir(caller.host_roots)?;
        let blob_path = files_dir.join(&sha256);
        if !blob_path.exists() {
            std::fs::write(&blob_path, &bytes).map_err(|e| {
                CadServiceError::Internal(format!("persisting checked-in file blob: {e}"))
            })?;
        }
        let filename = match req.filename.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => sanitize_filename(name)?,
            None => row.filename.clone(),
        };
        let mime_type = req
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| row.mime_type.clone());
        let seq = db.next_sequence(&format!("FILE-{}", company.as_str()))?;
        let new_file_id = format!("FILE-{seq:06}");
        let now = Utc::now().to_rfc3339();
        let new_row = TenantFileRow {
            file_id: new_file_id.clone(),
            company: company.clone(),
            filename,
            mime_type,
            sha256,
            size_bytes: bytes.len() as u64,
            storage_rel_path: format!("files/{}", hex_from_row_or_bytes(&bytes)),
            linked_entity_kind: row.linked_entity_kind.clone(),
            linked_entity_id: row.linked_entity_id.clone(),
            uploaded_by: caller.actor.id.clone(),
            created_at: now,
            doc_number: next_doc_number,
            revision: next_rev.or_else(|| Some(bump_revision_label(row.revision.as_deref()))),
            pdm_state: "in_work".to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: Some(file_id.to_string()),
            eco_id: next_eco_id,
        };
        db.insert_tenant_file(&new_row)?;
        let _ = db.update_file_pdm_fields(
            file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                ..Default::default()
            },
        )?;

        let event = json!({
            "kind": "files.checked_in",
            "company": company.as_str(),
            "file_id": new_file_id,
            "supersedes_file_id": file_id,
            "note": req.note,
            "actor": caller.user_id,
        });
        return Ok(CadOutcome::with_event(
            json!({
                "file": tenant_file_to_meta_json(caller, &new_row),
                "superseded_file_id": file_id,
            }),
            event,
        ));
    }

    let next_supersedes = req
        .supersedes_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Some(s.to_string()));

    let updated = db
        .update_file_pdm_fields(
            file_id,
            &FilePdmFieldsUpdate {
                doc_number: next_doc_number.map(Some),
                revision: Some(next_rev),
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                supersedes_file_id: next_supersedes,
                eco_id: next_eco_id.map(Some),
                ..Default::default()
            },
        )?
        .ok_or_else(|| CadServiceError::NotFound(format!("file '{file_id}' not found")))?;

    let event = json!({
        "kind": "files.checked_in",
        "company": company.as_str(),
        "file_id": file_id,
        "revision": updated.revision,
        "note": req.note,
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({ "file": tenant_file_to_meta_json(caller, &updated) }),
        event,
    ))
}

fn hex_from_row_or_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Creates a new `in_work` revision superseding an existing released or obsolete file.
pub fn revise_file(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: FileReviseRequest,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let row = load_tenant_file_row(db, &company, file_id)?;
    if !row.pdm_state.eq_ignore_ascii_case("released")
        && !row.pdm_state.eq_ignore_ascii_case("obsolete")
    {
        return Err(CadServiceError::Validation(format!(
            "File '{}' is currently '{}' — only released or obsolete files can be revised into a new revision",
            file_id, row.pdm_state
        )));
    }

    let next_rev = match req.revision.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => r.to_string(),
        None => bump_revision_label(row.revision.as_deref().or(Some("A"))),
    };
    let next_eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| row.eco_id.clone());

    let seq = db.next_sequence(&format!("FILE-{}", company.as_str()))?;
    let new_file_id = format!("FILE-{seq:06}");
    let now = Utc::now().to_rfc3339();

    let new_row = TenantFileRow {
        file_id: new_file_id.clone(),
        company: company.clone(),
        filename: row.filename.clone(),
        mime_type: row.mime_type.clone(),
        sha256: row.sha256.clone(),
        size_bytes: row.size_bytes,
        storage_rel_path: row.storage_rel_path.clone(),
        linked_entity_kind: row.linked_entity_kind.clone(),
        linked_entity_id: row.linked_entity_id.clone(),
        uploaded_by: caller.actor.id.clone(),
        created_at: now,
        doc_number: row.doc_number.clone(),
        revision: Some(next_rev.clone()),
        pdm_state: "in_work".to_string(),
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: Some(file_id.to_string()),
        eco_id: next_eco_id,
    };
    db.insert_tenant_file(&new_row)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        &new_file_id,
        "files.revised",
        json!({
            "file_id": new_file_id,
            "supersedes_file_id": file_id,
            "previous_revision": row.revision,
            "revision": next_rev,
            "pdm_state": "in_work",
            "note": req.note,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "files.revised",
        "company": company.as_str(),
        "file_id": new_row.file_id,
        "supersedes_file_id": file_id,
        "revision": new_row.revision,
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({
            "file": tenant_file_to_meta_json(caller, &new_row),
            "revised_from_file_id": file_id,
        }),
        event,
    ))
}

const CONTROLLED_FILE_EXTS: &[&str] = &[
    ".pdf", ".dxf", ".dwg", ".svg", ".sldprt", ".sldasm", ".slddrw", ".f3d", ".fcstd", ".prt",
    ".asm", ".drw",
];
const CONTROLLED_MIME_MARKERS: &[&str] = &["pdf", "step", "dxf", "dwg"];
const CONTROLLED_DOC_KINDS: &[&str] = &[
    "cad",
    "cad_model",
    "model",
    "drawing",
    "drawing_2d",
    "2d_drawing",
    "engineering",
    "engineering_doc",
    "spec",
    "specification",
    "bom",
    "work_instruction",
];
const ENGINEERING_ENTITY_KINDS: &[&str] = &[
    "item",
    "part",
    "bom",
    "routing",
    "eco",
    "drawing",
    "drawing_2d",
    "cad",
    "cad_model",
    "assembly",
    "engineering",
    "work_instruction",
];

fn is_eco_approved_or_implemented(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "approved" | "implemented"
    )
}

fn is_engineering_entity_kind(kind: &str) -> bool {
    let lower = kind.trim().to_ascii_lowercase();
    ENGINEERING_ENTITY_KINDS.contains(&lower.as_str())
}

fn is_controlled_engineering_file(
    row: &TenantFileRow,
    doc_kind: Option<&str>,
    is_mtr: bool,
) -> bool {
    if is_mtr {
        return false;
    }
    if is_cad_model_filename(&row.filename) {
        return true;
    }
    let lower_name = row.filename.trim().to_ascii_lowercase();
    let lower_mime = row.mime_type.trim().to_ascii_lowercase();
    if CONTROLLED_FILE_EXTS.iter().any(|&ext| lower_name.ends_with(ext))
        || lower_mime.starts_with("model/")
        || CONTROLLED_MIME_MARKERS.iter().any(|&m| lower_mime.contains(m))
    {
        return true;
    }
    if doc_kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|k| CONTROLLED_DOC_KINDS.contains(&k.to_ascii_lowercase().as_str()))
    {
        return true;
    }
    if row.linked_entity_kind.as_deref().is_some_and(is_engineering_entity_kind)
        || row.eco_id.as_deref().is_some_and(|s| !s.trim().is_empty())
        || row.doc_number.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    row.linked_entity_kind.as_deref().map(str::trim).is_none_or(str::is_empty)
        && row.linked_entity_id.as_deref().is_some_and(|s| !s.trim().is_empty())
}

fn find_authorizing_eco(
    db: &TenantDb,
    company: &CompanyCode,
    row: &TenantFileRow,
    requested_eco_id: Option<&str>,
) -> CadServiceResult<Option<String>> {
    let ecos = db.list_ecos(company, None, None)?;
    let file_id = row.file_id.as_str();
    let file_entity_id = row.linked_entity_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let file_entity_kind = row.linked_entity_kind.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let row_eco_id = row.eco_id.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let directly_references_file = |eco: &EcoRow| -> bool {
        eco.after_file_id.as_deref().map(str::trim) == Some(file_id)
            || eco.before_file_id.as_deref().map(str::trim) == Some(file_id)
    };
    let matches_file_scope = |eco: &EcoRow| -> bool {
        directly_references_file(eco)
            || (file_entity_kind.is_none_or(is_engineering_entity_kind)
                && file_entity_id == Some(eco.part_id.trim()))
            || (file_entity_kind.is_some_and(|k| k.eq_ignore_ascii_case("eco"))
                && file_entity_id == Some(eco.eco_id.trim()))
    };

    if let Some(req_eid) = requested_eco_id {
        let matched = ecos.iter().find(|&eco| {
            eco.eco_id.trim() == req_eid
                && is_eco_approved_or_implemented(&eco.status)
                && (matches_file_scope(eco)
                    || (row_eco_id == Some(eco.eco_id.trim())
                        && file_entity_id.is_none_or(|id| {
                            id == eco.part_id.trim() || id == eco.eco_id.trim()
                        })))
        });
        return Ok(matched.map(|eco| eco.eco_id.clone()));
    }

    if let Some(eco) = ecos
        .iter()
        .find(|&eco| is_eco_approved_or_implemented(&eco.status) && directly_references_file(eco))
    {
        return Ok(Some(eco.eco_id.clone()));
    }

    if let Some(eid) = row_eco_id
        && let Some(eco) = ecos.iter().find(|&eco| {
            eco.eco_id.trim() == eid
                && is_eco_approved_or_implemented(&eco.status)
                && (matches_file_scope(eco) || file_entity_id.is_none())
        })
    {
        return Ok(Some(eco.eco_id.clone()));
    }

    Ok(None)
}

/// Transitions a file across PDM lifecycle states (`in_work -> pending_approval -> released -> obsolete`),
/// enforcing immutability of released files, terminal obsolete state, approval permissions,
/// and approved ECO (or audited administrator override) governance before releasing controlled files.
pub fn transition_file(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: FileTransitionRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let target_state = normalize_pdm_state(&req.to_state)?;
    let row = load_tenant_file_row(db, &company, file_id)?;
    let prev_state = row.pdm_state.clone();
    let is_mtr = is_valid_certified_mtr(
        &row.filename,
        &row.mime_type,
        req.doc_kind.as_deref(),
        row.linked_entity_kind.as_deref(),
    );

    if prev_state.eq_ignore_ascii_case("obsolete") {
        return Err(CadServiceError::Unprocessable {
            code: "PDM_OBSOLETE_TERMINAL",
            message: "Obsolete files are terminal — use Revise to create a new revision".into(),
            details: Some(json!({
                "file_id": file_id,
                "previous_state": prev_state,
                "target_state": target_state,
            })),
        });
    }

    if target_state == "released" {
        let qa_allowed_mtr = is_mtr && caller.actor.has_permission(Permission::ManageQuality);
        if !qa_allowed_mtr {
            enforce_write(lc, &company, None, Permission::ApproveEco)?;
        }
    } else if prev_state.eq_ignore_ascii_case("released") && target_state == "obsolete" {
        enforce_write(lc, &company, None, Permission::ApproveEco)?;
    }

    if target_state == "released" && row.checked_out_by.is_some() {
        return Err(CadServiceError::Validation(
            "Check in file before releasing".into(),
        ));
    }
    if prev_state.eq_ignore_ascii_case("in_work") && target_state == "released" && !is_mtr {
        return Err(CadServiceError::Validation(
            "Files must be submitted for review (in_review) before release".into(),
        ));
    }
    if prev_state.eq_ignore_ascii_case("released")
        && target_state != "obsolete"
        && target_state != "released"
    {
        return Err(CadServiceError::Unprocessable {
            code: "PDM_RELEASED_IMMUTABLE",
            message: format!(
                "Released file '{}' cannot transition back to '{}' — create a new revision instead",
                file_id, target_state
            ),
            details: Some(json!({
                "file_id": file_id,
                "previous_state": prev_state,
                "target_state": target_state,
            })),
        });
    }

    if let Some(ref holder) = row.checked_out_by
        && holder != caller.user_id
        && target_state == "pending_approval"
    {
        let holder_label = caller
            .resolve_optional_actor_display_name(holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(CadServiceError::Conflict(format!(
            "File '{}' is checked out by '{}'; check it in before transitioning to '{}'",
            file_id, holder_label, target_state
        )));
    }

    let trimmed_req_eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let trimmed_note = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut authorized_eco_id: Option<String> = None;
    let mut used_admin_override = false;

    if target_state == "released"
        && is_controlled_engineering_file(&row, req.doc_kind.as_deref(), is_mtr)
    {
        if let Some(eco_id) = find_authorizing_eco(db, &company, &row, trimmed_req_eco_id)? {
            authorized_eco_id = Some(eco_id);
        } else if req.admin_override.unwrap_or(false) {
            if !caller.actor.has_permission(Permission::Admin) {
                return Err(CadServiceError::Forbidden(
                    "Administrator permission is required to use admin_override when releasing a controlled file without an approved ECO"
                        .into(),
                ));
            }
            if trimmed_note.is_none() {
                return Err(CadServiceError::Unprocessable {
                    code: "PDM_ECO_REQUIRED_FOR_RELEASE",
                    message: format!(
                        "Administrator override to release controlled file '{}' without an approved ECO requires a non-empty audit note or reason",
                        file_id
                    ),
                    details: Some(json!({
                        "file_id": file_id,
                        "previous_state": prev_state,
                        "target_state": target_state,
                        "admin_override": true,
                        "requires_audit_reason": true,
                    })),
                });
            }
            used_admin_override = true;
        } else {
            return Err(CadServiceError::Unprocessable {
                code: "PDM_ECO_REQUIRED_FOR_RELEASE",
                message: format!(
                    "Releasing controlled engineering file '{}' requires an approved Engineering Change Order (ECO) or an audited Administrator override",
                    file_id
                ),
                details: Some(json!({
                    "file_id": file_id,
                    "previous_state": prev_state,
                    "target_state": target_state,
                    "linked_entity_kind": row.linked_entity_kind,
                    "linked_entity_id": row.linked_entity_id,
                    "eco_id": trimmed_req_eco_id.or(row.eco_id.as_deref()),
                })),
            });
        }
    }

    let clear_lock = target_state == "released" || target_state == "obsolete";
    let eco_patch = if let Some(ref eid) = authorized_eco_id {
        Some(Some(eid.clone()))
    } else if used_admin_override {
        None
    } else {
        trimmed_req_eco_id.map(|s| Some(s.to_string()))
    };

    let updated = db
        .update_file_pdm_fields(
            file_id,
            &FilePdmFieldsUpdate {
                pdm_state: Some(target_state.clone()),
                checked_out_by: if clear_lock { Some(None) } else { None },
                checked_out_at: if clear_lock { Some(None) } else { None },
                eco_id: eco_patch,
                ..Default::default()
            },
        )?
        .ok_or_else(|| CadServiceError::NotFound(format!("file '{file_id}' not found")))?;

    let mut audit_payload = json!({
        "file_id": file_id,
        "previous_state": prev_state,
        "pdm_state": target_state,
        "eco_id": updated.eco_id,
        "note": trimmed_note,
        "admin_override": used_admin_override,
    });
    if used_admin_override {
        audit_payload["override_reason"] = json!(trimmed_note);
        audit_payload["override_by"] = json!(caller.user_id);
        audit_payload["override_by_name"] = json!(caller.display_name);
    }
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "files.transitioned",
        audit_payload,
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "files.transitioned",
        "company": company.as_str(),
        "file_id": file_id,
        "previous_state": prev_state,
        "pdm_state": target_state,
        "eco_id": updated.eco_id,
        "admin_override": used_admin_override,
        "override_reason": if used_admin_override { trimmed_note } else { None },
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({
            "file": tenant_file_to_meta_json(caller, &updated),
            "previous_state": prev_state,
            "pdm_state": updated.pdm_state,
            "admin_override": used_admin_override,
        }),
        event,
    ))
}

/// Lists the revision chain for a vault file.
pub fn get_file_history(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let _ = load_tenant_file_row(db, &company, file_id)?;
    let rows = db.list_file_history(&company, file_id)?;
    let history: Vec<Value> = rows
        .iter()
        .map(|r| tenant_file_to_meta_json(caller, r))
        .collect();

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "history": history,
    })))
}

/// Releases an active check-out lock by the lock holder or an administrator.
pub fn undo_checkout(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: FileCheckoutRequest,
) -> CadServiceResult<CadOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_pdm_write(caller, &company)?;

    let row = load_tenant_file_row(db, &company, file_id)?;
    let Some(holder) = row.checked_out_by.clone() else {
        return Err(CadServiceError::Conflict(format!(
            "File '{}' is not currently checked out",
            file_id
        )));
    };
    if holder != caller.user_id && !caller.actor.has_permission(Permission::Admin) {
        let holder_label = caller
            .resolve_optional_actor_display_name(&holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(CadServiceError::Forbidden(format!(
            "File '{}' is checked out by '{}'; only the lock holder or an Admin can undo check-out",
            file_id, holder_label
        )));
    }

    let updated = db
        .update_file_pdm_fields(
            file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                ..Default::default()
            },
        )?
        .ok_or_else(|| CadServiceError::NotFound(format!("file '{file_id}' not found")))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "pdm.checkout_undone",
        json!({
            "file_id": file_id,
            "previous_holder": holder,
            "undone_by": caller.user_id,
            "revision": updated.revision,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "files.checkout_undone",
        "company": company.as_str(),
        "file_id": file_id,
        "previous_holder": holder,
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({
            "file": tenant_file_to_meta_json(caller, &updated),
            "previous_holder": holder,
            "undone_by": caller.user_id,
        }),
        event,
    ))
}

/// Administratively breaks an active check-out lock with an auditable reason.
pub fn force_unlock(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    req: FileForceUnlockRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::Admin)?;

    let row = load_tenant_file_row(db, &company, file_id)?;
    let Some(previous_holder) = row.checked_out_by.clone() else {
        return Err(CadServiceError::Conflict(format!(
            "File '{}' is not currently checked out",
            file_id
        )));
    };
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Administrative force unlock")
        .to_string();

    let updated = db
        .update_file_pdm_fields(
            file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                ..Default::default()
            },
        )?
        .ok_or_else(|| CadServiceError::NotFound(format!("file '{file_id}' not found")))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "pdm.force_unlocked",
        json!({
            "file_id": file_id,
            "previous_holder": previous_holder,
            "previous_checked_out_at": row.checked_out_at,
            "unlocked_by": caller.user_id,
            "unlocked_by_name": caller.display_name,
            "reason": reason,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "pdm.force_unlocked",
        "company": company.as_str(),
        "file_id": file_id,
        "previous_holder": previous_holder,
        "reason": reason,
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({
            "file": tenant_file_to_meta_json(caller, &updated),
            "previous_holder": previous_holder,
            "unlocked_by": caller.user_id,
            "reason": reason,
        }),
        event,
    ))
}

/// Computes `contains` and `where_used` references for a file from BOM linkages and
/// explicit PDM reference events.
pub fn get_file_references(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let row = load_tenant_file_row(db, &company, file_id)?;
    let all_files = db.list_tenant_files(&company, None)?;
    let file_by_id: BTreeMap<String, &TenantFileRow> = all_files
        .iter()
        .map(|f| (f.file_id.clone(), f))
        .collect();
    let mut files_by_part: BTreeMap<String, Vec<&TenantFileRow>> = BTreeMap::new();
    for f in &all_files {
        if let Some(ref lid) = f.linked_entity_id
            && !lid.trim().is_empty()
        {
            files_by_part.entry(lid.clone()).or_default().push(f);
        }
    }

    let mut explicit_children: BTreeSet<String> = BTreeSet::new();
    let mut explicit_parents: BTreeSet<String> = BTreeSet::new();
    let ref_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("file".to_string()),
        event_type: Some("pdm.references_linked".to_string()),
        ..Default::default()
    })?;
    for ev in &ref_events {
        let ev_fid = ev
            .payload
            .get("file_id")
            .and_then(Value::as_str)
            .unwrap_or(&ev.aggregate_id);
        let parents: Vec<&str> = ev
            .payload
            .get("parent_file_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let children: Vec<&str> = ev
            .payload
            .get("child_file_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if ev_fid == file_id {
            for c in children {
                if c != file_id {
                    explicit_children.insert(c.to_string());
                }
            }
            for p in parents {
                if p != file_id {
                    explicit_parents.insert(p.to_string());
                }
            }
        } else {
            if parents.contains(&file_id) {
                explicit_children.insert(ev_fid.to_string());
            }
            if children.contains(&file_id) {
                explicit_parents.insert(ev_fid.to_string());
            }
        }
    }

    let mut contains: Vec<Value> = Vec::new();
    let mut where_used: Vec<Value> = Vec::new();
    let mut seen_contains: BTreeSet<(Option<String>, String)> = BTreeSet::new();
    let mut seen_where_used: BTreeSet<(Option<String>, String)> = BTreeSet::new();

    if let Some(ref part_id) = row.linked_entity_id
        && !part_id.trim().is_empty()
    {
        let boms = list_all_master::<BomRecord>(db, &company)?;
        let matching_parent_boms: Vec<&BomRecord> = {
            let exact_rev: Vec<&BomRecord> = boms
                .iter()
                .filter(|b| {
                    b.parent_item_id.as_str() == part_id.as_str()
                        && row
                            .revision
                            .as_deref()
                            .is_some_and(|rev| b.revision.as_str().eq_ignore_ascii_case(rev))
                })
                .collect();
            if !exact_rev.is_empty() {
                exact_rev
            } else {
                boms.iter()
                    .filter(|b| b.parent_item_id.as_str() == part_id.as_str())
                    .collect()
            }
        };

        for bom in matching_parent_boms {
            for line in &bom.lines {
                let child_part = line.component_item_id.as_str().to_string();
                if let Some(child_files) = files_by_part.get(&child_part) {
                    for cf in child_files {
                        if cf.file_id == file_id {
                            continue;
                        }
                        if seen_contains.insert((Some(cf.file_id.clone()), child_part.clone())) {
                            contains.push(json!({
                                "source": "bom",
                                "bom_id": bom.id,
                                "bom_revision": bom.revision.as_str(),
                                "part_id": child_part,
                                "qty_per": line.qty_per.to_string(),
                                "unit": line.unit,
                                "file_id": cf.file_id,
                                "filename": cf.filename,
                                "revision": cf.revision,
                                "pdm_state": cf.pdm_state,
                                "url": format!("/api/tenants/{}/files/{}", caller.tenant, cf.file_id),
                            }));
                        }
                    }
                } else if seen_contains.insert((None, child_part.clone())) {
                    contains.push(json!({
                        "source": "bom",
                        "bom_id": bom.id,
                        "bom_revision": bom.revision.as_str(),
                        "part_id": child_part,
                        "qty_per": line.qty_per.to_string(),
                        "unit": line.unit,
                        "file_id": null,
                        "filename": null,
                        "revision": null,
                        "pdm_state": null,
                        "url": null,
                    }));
                }
            }
        }

        for bom in &boms {
            for line in &bom.lines {
                if line.component_item_id.as_str() != part_id.as_str() {
                    continue;
                }
                let parent_part = bom.parent_item_id.as_str().to_string();
                if let Some(parent_files) = files_by_part.get(&parent_part) {
                    for pf in parent_files {
                        if pf.file_id == file_id {
                            continue;
                        }
                        if seen_where_used.insert((Some(pf.file_id.clone()), parent_part.clone())) {
                            where_used.push(json!({
                                "source": "bom",
                                "bom_id": bom.id,
                                "bom_revision": bom.revision.as_str(),
                                "part_id": parent_part,
                                "qty_per": line.qty_per.to_string(),
                                "unit": line.unit,
                                "file_id": pf.file_id,
                                "filename": pf.filename,
                                "revision": pf.revision,
                                "pdm_state": pf.pdm_state,
                                "url": format!("/api/tenants/{}/files/{}", caller.tenant, pf.file_id),
                            }));
                        }
                    }
                } else if seen_where_used.insert((None, parent_part.clone())) {
                    where_used.push(json!({
                        "source": "bom",
                        "bom_id": bom.id,
                        "bom_revision": bom.revision.as_str(),
                        "part_id": parent_part,
                        "qty_per": line.qty_per.to_string(),
                        "unit": line.unit,
                        "file_id": null,
                        "filename": null,
                        "revision": null,
                        "pdm_state": null,
                        "url": null,
                    }));
                }
            }
        }
    }

    for cid in explicit_children {
        if let Some(cf) = file_by_id.get(&cid) {
            let pid = cf.linked_entity_id.clone().unwrap_or_default();
            if seen_contains.insert((Some(cf.file_id.clone()), pid.clone())) {
                contains.push(json!({
                    "source": "explicit_reference",
                    "part_id": cf.linked_entity_id,
                    "file_id": cf.file_id,
                    "filename": cf.filename,
                    "revision": cf.revision,
                    "pdm_state": cf.pdm_state,
                    "url": format!("/api/tenants/{}/files/{}", caller.tenant, cf.file_id),
                }));
            }
        }
    }
    for pid_file in explicit_parents {
        if let Some(pf) = file_by_id.get(&pid_file) {
            let pid = pf.linked_entity_id.clone().unwrap_or_default();
            if seen_where_used.insert((Some(pf.file_id.clone()), pid.clone())) {
                where_used.push(json!({
                    "source": "explicit_reference",
                    "part_id": pf.linked_entity_id,
                    "file_id": pf.file_id,
                    "filename": pf.filename,
                    "revision": pf.revision,
                    "pdm_state": pf.pdm_state,
                    "url": format!("/api/tenants/{}/files/{}", caller.tenant, pf.file_id),
                }));
            }
        }
    }

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "part_id": row.linked_entity_id,
        "contains": contains,
        "where_used": where_used,
    })))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bomcad_erp_core::Actor;

    use super::*;
    use crate::service::CadHostRoots;

    fn test_roots(tmp: &tempfile::TempDir) -> CadHostRoots {
        CadHostRoots {
            tenant_dir: tmp.path().to_path_buf(),
            tenants_dir: tmp.path().to_path_buf(),
            workspace_root: None,
        }
    }

    fn make_actor(id: &str, name: &str, role: Role, company: &CompanyCode) -> Actor {
        Actor {
            id: id.into(),
            display_name: name.into(),
            roles: vec![role],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        }
    }

    fn no_user(_: &str) -> Option<(String, String)> {
        None
    }

    fn make_caller<'a>(
        actor: &'a Actor,
        roots: &'a CadHostRoots,
        names: &'a BTreeMap<String, String>,
    ) -> CadCaller<'a> {
        CadCaller {
            tenant: "test-co",
            user_id: actor.id.as_str(),
            display_name: actor.display_name.as_str(),
            actor,
            is_agent: false,
            host_roots: roots,
            resolve_user: &no_user,
            member_names: names,
        }
    }

    fn transition_req(to_state: &str) -> FileTransitionRequest {
        FileTransitionRequest {
            company: Some("US01".into()),
            to_state: to_state.into(),
            ..Default::default()
        }
    }

    fn assert_eco_required(err: CadServiceError) {
        assert!(
            matches!(
                err,
                CadServiceError::Unprocessable {
                    code: "PDM_ECO_REQUIRED_FOR_RELEASE",
                    ..
                }
            ),
            "expected PDM_ECO_REQUIRED_FOR_RELEASE, got: {err:?}"
        );
    }

    fn seed_eco(
        db: &TenantDb,
        company: &CompanyCode,
        eco_id: &str,
        part_id: &str,
        status: &str,
        before_file_id: Option<&str>,
        after_file_id: Option<&str>,
    ) {
        let now = Utc::now().to_rfc3339();
        db.upsert_eco(&EcoRow {
            eco_id: eco_id.into(),
            company: company.clone(),
            part_id: part_id.into(),
            from_rev: "A".into(),
            to_rev: "B".into(),
            title: format!("Release {part_id}"),
            status: status.into(),
            process_kind: None,
            before_file_id: before_file_id.map(ToOwned::to_owned),
            after_file_id: after_file_id.map(ToOwned::to_owned),
            payload_json: "{}".into(),
            created_at: now.clone(),
            updated_at: now,
        })
        .expect("seed eco");
    }

    fn upload_test_file(
        db: &TenantDb,
        caller: &CadCaller<'_>,
        filename: &str,
        mime_type: &str,
        linked_entity_kind: Option<&str>,
        linked_entity_id: Option<&str>,
        doc_kind: Option<&str>,
    ) -> String {
        let uploaded = upload_file(
            db,
            caller,
            UploadTenantFileRequest {
                company: Some("US01".into()),
                filename: filename.into(),
                mime_type: mime_type.into(),
                content_base64: "SGVsbG8gQ0FE".into(),
                linked_entity_kind: linked_entity_kind.map(ToOwned::to_owned),
                linked_entity_id: linked_entity_id.map(ToOwned::to_owned),
                doc_number: None,
                revision: Some("A".into()),
                pdm_state: None,
                supersedes_file_id: None,
                eco_id: None,
                doc_kind: doc_kind.map(ToOwned::to_owned),
                parent_file_ids: Vec::new(),
                child_file_ids: Vec::new(),
            },
        )
        .expect("upload test file");
        uploaded.data["file_id"].as_str().expect("file_id").to_string()
    }

    #[test]
    fn checkout_and_checkin_reject_obsolete_files_with_terminal_code() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let tmp = tempfile::tempdir().expect("tempdir");
        let roots = test_roots(&tmp);
        let company = CompanyCode::new("US01");
        let eng_actor = make_actor("eng-vault", "Kelly Engineer", Role::Engineer, &company);
        let names = BTreeMap::new();
        let caller = make_caller(&eng_actor, &roots, &names);

        let uploaded = upload_file(
            &db,
            &caller,
            UploadTenantFileRequest {
                company: Some("US01".into()),
                filename: "valve_body.step".into(),
                mime_type: "application/step".into(),
                content_base64: "SGVsbG8gQ0FE".into(),
                linked_entity_kind: Some("item".into()),
                linked_entity_id: Some("VALVE-1".into()),
                doc_number: Some("DWG-100".into()),
                revision: Some("A".into()),
                pdm_state: None,
                supersedes_file_id: None,
                eco_id: None,
                doc_kind: None,
                parent_file_ids: Vec::new(),
                child_file_ids: Vec::new(),
            },
        )
        .expect("upload file");
        let file_id = uploaded.data["file_id"].as_str().expect("file_id").to_string();

        seed_eco(&db, &company, "ECO-VALVE-1", "VALVE-1", "approved", None, Some(&file_id));
        for target in ["pending_approval", "released", "obsolete"] {
            transition_file(&db, &caller, &file_id, transition_req(target))
                .expect("lifecycle transition");
        }

        let co_err = checkout_file(&db, &caller, &file_id, FileCheckoutRequest { company: Some("US01".into()) })
            .expect_err("checkout on obsolete file fails");
        assert!(matches!(co_err, CadServiceError::Unprocessable { code: "PDM_OBSOLETE_TERMINAL", .. }));

        let ci_err = checkin_file(
            &db,
            &caller,
            &file_id,
            FileCheckinRequest { company: Some("US01".into()), note: Some("attempt checkin".into()), ..Default::default() },
        )
        .expect_err("checkin on obsolete file fails");
        assert!(matches!(ci_err, CadServiceError::Unprocessable { code: "PDM_OBSOLETE_TERMINAL", .. }));

        // Case-insensitive obsolete state stored in SQLite is also rejected.
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-OBS-UPPER".into(),
            company,
            filename: "legacy.step".into(),
            mime_type: "application/step".into(),
            sha256: "0".repeat(64),
            size_bytes: 9,
            storage_rel_path: format!("files/{}", "0".repeat(64)),
            linked_entity_kind: Some("item".into()),
            linked_entity_id: Some("VALVE-1".into()),
            uploaded_by: eng_actor.id.clone(),
            created_at: Utc::now().to_rfc3339(),
            doc_number: Some("DWG-099".into()),
            revision: Some("A".into()),
            pdm_state: "OBSOLETE".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .expect("insert uppercase obsolete row");

        let upper_co = checkout_file(&db, &caller, "FILE-OBS-UPPER", FileCheckoutRequest { company: Some("US01".into()) })
            .expect_err("uppercase obsolete checkout fails");
        assert!(matches!(upper_co, CadServiceError::Unprocessable { code: "PDM_OBSOLETE_TERMINAL", .. }));

        let upper_ci = checkin_file(&db, &caller, "FILE-OBS-UPPER", FileCheckinRequest { company: Some("US01".into()), ..Default::default() })
            .expect_err("uppercase obsolete checkin fails");
        assert!(matches!(upper_ci, CadServiceError::Unprocessable { code: "PDM_OBSOLETE_TERMINAL", .. }));

        // Revising an obsolete file into a new in_work revision remains allowed.
        let revised = revise_file(&db, &caller, &file_id, FileReviseRequest { company: Some("US01".into()), ..Default::default() })
            .expect("revise obsolete file succeeds");
        assert_eq!(revised.data["file"]["pdm_state"], "in_work");
        assert_eq!(revised.data["file"]["revision"], "B");
    }

    #[test]
    fn release_controlled_file_blocks_engineer_without_approved_eco() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let tmp = tempfile::tempdir().expect("tempdir");
        let roots = test_roots(&tmp);
        let company = CompanyCode::new("US01");
        let eng_actor = make_actor("eng-solo", "Sam Engineer", Role::Engineer, &company);
        let names = BTreeMap::new();
        let caller = make_caller(&eng_actor, &roots, &names);

        let cad_id = upload_test_file(&db, &caller, "housing.step", "application/step", Some("item"), Some("HSG-100"), None);
        transition_file(&db, &caller, &cad_id, transition_req("pending_approval")).expect("submit cad");

        assert_eco_required(
            transition_file(&db, &caller, &cad_id, transition_req("released"))
                .expect_err("engineer release without eco fails"),
        );

        // Draft or in-review ECO referencing this file does not authorize release.
        seed_eco(&db, &company, "ECO-DRAFT-1", "HSG-100", "in_review", None, Some(&cad_id));
        assert_eco_required(
            transition_file(&db, &caller, &cad_id, FileTransitionRequest { eco_id: Some("ECO-DRAFT-1".into()), ..transition_req("released") })
                .expect_err("unapproved eco fails"),
        );

        // Approved ECO for a different part cannot be reused to release this file.
        seed_eco(&db, &company, "ECO-OTHER-PART", "OTHER-999", "approved", None, None);
        assert_eco_required(
            transition_file(&db, &caller, &cad_id, FileTransitionRequest { eco_id: Some("ECO-OTHER-PART".into()), ..transition_req("released") })
                .expect_err("mismatched part eco fails"),
        );

        // Non-admin cannot invoke admin_override.
        let override_err = transition_file(
            &db,
            &caller,
            &cad_id,
            FileTransitionRequest { admin_override: Some(true), note: Some("Self-override attempt".into()), ..transition_req("released") },
        )
        .expect_err("engineer admin_override fails");
        assert!(matches!(override_err, CadServiceError::Forbidden(_)));

        // 2D drawing PDF without an approved ECO is also blocked.
        let dwg_id = upload_test_file(&db, &caller, "DWG-200.pdf", "application/pdf", Some("item"), Some("HSG-100"), Some("drawing_2d"));
        transition_file(&db, &caller, &dwg_id, transition_req("pending_approval")).expect("submit drawing");
        assert_eco_required(
            transition_file(&db, &caller, &dwg_id, transition_req("released"))
                .expect_err("drawing release without eco fails"),
        );
    }

    #[test]
    fn release_controlled_file_requires_explicit_admin_override_and_audit_reason() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let tmp = tempfile::tempdir().expect("tempdir");
        let roots = test_roots(&tmp);
        let company = CompanyCode::new("US01");
        let admin_actor = make_actor("adm-vault", "Alex Admin", Role::Admin, &company);
        let names = BTreeMap::new();
        let admin_caller = make_caller(&admin_actor, &roots, &names);

        let file_id = upload_test_file(&db, &admin_caller, "spindle.step", "application/step", Some("item"), Some("SPD-01"), None);
        transition_file(&db, &admin_caller, &file_id, transition_req("pending_approval")).expect("submit spindle");

        // Admin without admin_override flag is rejected even when a note is present.
        assert_eco_required(
            transition_file(&db, &admin_caller, &file_id, FileTransitionRequest { note: Some("Looks ready".into()), ..transition_req("released") })
                .expect_err("admin without override flag fails"),
        );

        // Admin with admin_override: true but empty or whitespace audit reason is rejected.
        assert_eco_required(
            transition_file(&db, &admin_caller, &file_id, FileTransitionRequest { admin_override: Some(true), note: Some("   ".into()), ..transition_req("released") })
                .expect_err("admin override without reason fails"),
        );

        // Admin with explicit admin_override and non-empty reason (accepted via reason alias) succeeds.
        let override_req: FileTransitionRequest = serde_json::from_value(json!({
            "company": "US01",
            "to_state": "released",
            "admin_override": true,
            "reason": "Emergency field replacement approved by VP Engineering"
        }))
        .expect("deserialize reason alias");
        let outcome = transition_file(&db, &admin_caller, &file_id, override_req)
            .expect("audited admin override succeeds");
        assert_eq!(outcome.data["pdm_state"], "released");
        assert_eq!(outcome.data["admin_override"], true);

        let audit_events = db
            .query(&EventFilter {
                company: Some(company),
                aggregate_type: Some("file".into()),
                aggregate_id: Some(file_id),
                event_type: Some("files.transitioned".into()),
                ..Default::default()
            })
            .expect("query transition audit events");
        let release_ev = audit_events
            .iter()
            .find(|ev| ev.payload["pdm_state"] == "released")
            .expect("release audit event");
        assert_eq!(release_ev.payload["admin_override"], true);
        assert_eq!(release_ev.payload["override_reason"], "Emergency field replacement approved by VP Engineering");
        assert_eq!(release_ev.payload["override_by"], "adm-vault");
        assert_eq!(release_ev.payload["override_by_name"], "Alex Admin");
    }

    #[test]
    fn release_controlled_file_allows_engineer_with_approved_or_implemented_eco() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let tmp = tempfile::tempdir().expect("tempdir");
        let roots = test_roots(&tmp);
        let company = CompanyCode::new("US01");
        let eng_actor = make_actor("eng-eco", "Morgan Engineer", Role::Engineer, &company);
        let qa_actor = make_actor("qa-mtr", "Quinn Quality", Role::QualityInspector, &company);
        let names = BTreeMap::new();
        let eng_caller = make_caller(&eng_actor, &roots, &names);
        let qa_caller = make_caller(&qa_actor, &roots, &names);

        // 1. CAD file referenced by approved ECO after_file_id succeeds without explicit req.eco_id.
        let cad_id = upload_test_file(&db, &eng_caller, "bracket.step", "application/step", Some("item"), Some("BRK-300"), None);
        seed_eco(&db, &company, "ECO-BRK-300", "BRK-300", "approved", None, Some(&cad_id));
        transition_file(&db, &eng_caller, &cad_id, transition_req("pending_approval")).expect("cad pending_approval");
        let cad_rel = transition_file(&db, &eng_caller, &cad_id, transition_req("released"))
            .expect("approved eco after_file_id release");
        assert_eq!(cad_rel.data["pdm_state"], "released");
        assert_eq!(cad_rel.data["admin_override"], false);
        assert_eq!(cad_rel.data["file"]["eco_id"], "ECO-BRK-300");

        // 2. 2D drawing PDF linked to the same part succeeds when passing matching approved eco_id.
        let dwg_id = upload_test_file(&db, &eng_caller, "DWG-300.pdf", "application/pdf", Some("item"), Some("BRK-300"), Some("drawing_2d"));
        transition_file(&db, &eng_caller, &dwg_id, transition_req("pending_approval")).expect("drawing pending_approval");
        let dwg_rel = transition_file(
            &db,
            &eng_caller,
            &dwg_id,
            FileTransitionRequest { eco_id: Some("ECO-BRK-300".into()), ..transition_req("released") },
        )
        .expect("drawing release via matching approved eco_id");
        assert_eq!(dwg_rel.data["pdm_state"], "released");
        assert_eq!(dwg_rel.data["file"]["eco_id"], "ECO-BRK-300");

        // 3. CAD file referenced by an implemented ECO before_file_id succeeds cleanly.
        let prev_cad_id = upload_test_file(&db, &eng_caller, "flange_rev_a.step", "application/step", Some("item"), Some("FLG-400"), None);
        seed_eco(&db, &company, "ECO-FLG-400", "FLG-400", "implemented", Some(&prev_cad_id), None);
        transition_file(&db, &eng_caller, &prev_cad_id, transition_req("pending_approval")).expect("flange pending_approval");
        let flg_rel = transition_file(&db, &eng_caller, &prev_cad_id, transition_req("released"))
            .expect("implemented eco before_file_id release");
        assert_eq!(flg_rel.data["pdm_state"], "released");

        // 4. QA-certified MTR PDF remains releasable by Quality without an ECO.
        let mtr_id = upload_test_file(&db, &qa_caller, "MTR-HEAT-4140.pdf", "application/pdf", Some("lot"), Some("LOT-4140"), Some("mtr"));
        let mtr_rel = transition_file(
            &db,
            &qa_caller,
            &mtr_id,
            FileTransitionRequest { doc_kind: Some("mtr".into()), ..transition_req("released") },
        )
        .expect("qa certified mtr release");
        assert_eq!(mtr_rel.data["pdm_state"], "released");
    }
}
