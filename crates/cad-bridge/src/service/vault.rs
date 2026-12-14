//! SHA-256 content-addressed tenant file vault and PDM revision lifecycle:
//! upload, list, download, checkout, checkin, undo-checkout, force-unlock,
//! revise, state transitions, revision history, and contains/where-used references.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{EventEnvelope, EventFilter, EventStore, Permission, Role};
use bomcad_ledger::inventory_service::{
    enforce_read, enforce_write, list_all_master, resolve_company_code,
};
use bomcad_master::BomRecord;
use bomcad_platform_db::{FilePdmFieldsUpdate, TenantDb, TenantFileRow};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    CAD_WRITER_ID, CadBinaryReply, CadCaller, CadOutcome, CadServiceError, CadServiceResult,
    CompanyOnlyQuery, MAX_TENANT_FILE_BYTES, bump_revision_label, decode_base64_flex,
    enforce_pdm_write, ensure_tenant_files_dir, is_valid_certified_mtr, load_tenant_file_row,
    normalize_pdm_state, read_tenant_file_bytes, sanitize_filename, tenant_file_to_meta_json,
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

#[derive(Debug, Deserialize)]
pub struct FileTransitionRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "state", alias = "pdm_state")]
    pub to_state: String,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub doc_kind: Option<String>,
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

/// Transitions a file across PDM lifecycle states (`in_work -> pending_approval -> released -> obsolete`),
/// enforcing immutability of released files, terminal obsolete state, and approval permissions.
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

    let clear_lock = target_state == "released" || target_state == "obsolete";
    let eco_patch = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Some(s.to_string()));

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

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        CAD_WRITER_ID,
        "file",
        file_id,
        "files.transitioned",
        json!({
            "file_id": file_id,
            "previous_state": prev_state,
            "pdm_state": target_state,
            "eco_id": updated.eco_id,
            "note": req.note,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "files.transitioned",
        "company": company.as_str(),
        "file_id": file_id,
        "previous_state": prev_state,
        "pdm_state": target_state,
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({
            "file": tenant_file_to_meta_json(caller, &updated),
            "previous_state": prev_state,
            "pdm_state": updated.pdm_state,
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

    use bomcad_erp_core::{Actor, CompanyCode, Role};

    use super::*;
    use crate::service::CadHostRoots;

    #[test]
    fn checkout_and_checkin_reject_obsolete_files_with_terminal_code() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let tmp = tempfile::tempdir().expect("tempdir");
        let roots = CadHostRoots {
            tenant_dir: tmp.path().to_path_buf(),
            tenants_dir: tmp.path().to_path_buf(),
            workspace_root: None,
        };
        let company = CompanyCode::new("US01");
        let eng_actor = Actor {
            id: "eng-vault".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let caller = CadCaller {
            tenant: "test-co",
            user_id: eng_actor.id.as_str(),
            display_name: eng_actor.display_name.as_str(),
            actor: &eng_actor,
            is_agent: false,
            host_roots: &roots,
            resolve_user: &resolver,
            member_names: &names,
        };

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
        let file_id = uploaded.data["file_id"]
            .as_str()
            .expect("file_id")
            .to_string();

        for target in ["pending_approval", "released", "obsolete"] {
            transition_file(
                &db,
                &caller,
                &file_id,
                FileTransitionRequest {
                    company: Some("US01".into()),
                    to_state: target.into(),
                    eco_id: None,
                    note: None,
                    doc_kind: None,
                },
            )
            .expect("lifecycle transition");
        }

        let co_err = checkout_file(
            &db,
            &caller,
            &file_id,
            FileCheckoutRequest {
                company: Some("US01".into()),
            },
        )
        .expect_err("checkout on obsolete file fails");
        assert!(
            matches!(
                co_err,
                CadServiceError::Unprocessable {
                    code: "PDM_OBSOLETE_TERMINAL",
                    ..
                }
            ),
            "unexpected checkout error: {co_err:?}"
        );

        let ci_err = checkin_file(
            &db,
            &caller,
            &file_id,
            FileCheckinRequest {
                company: Some("US01".into()),
                note: Some("attempt checkin".into()),
                ..Default::default()
            },
        )
        .expect_err("checkin on obsolete file fails");
        assert!(
            matches!(
                ci_err,
                CadServiceError::Unprocessable {
                    code: "PDM_OBSOLETE_TERMINAL",
                    ..
                }
            ),
            "unexpected checkin error: {ci_err:?}"
        );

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

        let upper_co = checkout_file(
            &db,
            &caller,
            "FILE-OBS-UPPER",
            FileCheckoutRequest {
                company: Some("US01".into()),
            },
        )
        .expect_err("uppercase obsolete checkout fails");
        assert!(matches!(
            upper_co,
            CadServiceError::Unprocessable {
                code: "PDM_OBSOLETE_TERMINAL",
                ..
            }
        ));

        let upper_ci = checkin_file(
            &db,
            &caller,
            "FILE-OBS-UPPER",
            FileCheckinRequest {
                company: Some("US01".into()),
                ..Default::default()
            },
        )
        .expect_err("uppercase obsolete checkin fails");
        assert!(matches!(
            upper_ci,
            CadServiceError::Unprocessable {
                code: "PDM_OBSOLETE_TERMINAL",
                ..
            }
        ));

        // Revising an obsolete file into a new in_work revision remains allowed.
        let revised = revise_file(
            &db,
            &caller,
            &file_id,
            FileReviseRequest {
                company: Some("US01".into()),
                ..Default::default()
            },
        )
        .expect("revise obsolete file succeeds");
        assert_eq!(revised.data["file"]["pdm_state"], "in_work");
        assert_eq!(revised.data["file"]["revision"], "B");
    }
}
