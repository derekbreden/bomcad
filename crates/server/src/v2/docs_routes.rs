//! White-Label PDF & Honest Compliance Packet routes under `/api/v2/tenants/{tenant}/docs/*`.
//!
//! Hard invariants:
//! - Every route fails closed via [`authenticate_for_tenant`] + company scope check.
//! - White-label branding defaults automatically from the tenant's own `CompanyRecord` in
//!   `MasterStore` (zero hardcoded VoltTrack / Bomcad demo strings).
//! - `POST /docs/coc` (and `POST /docs/cert-packet` when a CoC is included) enforces
//!   [`bomcad_docs_pdf::validate_coc_doc`] and **FAILS CLOSED with `HTTP 422 COC_EVIDENCE_MISSING`**
//!   whenever zero physical QA inspection measurements exist — NEVER fabricating passing data.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use bomcad_docs_pdf::{
    As9102FaiDoc, CertificateOfConformanceData, PackingSlipData, QuotePdfDoc, VoucherCheckDoc,
    merge_pdf_bytes, render_as9102_fai_pdf, render_coc_pdf, render_packing_slip_pdf,
    render_quote_pdf, render_voucher_check_pdf, validate_coc_doc,
};
use bomcad_erp_core::{CompanyBranding, CompanyCode};
use bomcad_master::{CompanyRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use bomcad_quality::QualityEngine;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::v2::finance_routes::{
    enforce_tenant_read, open_synced_books_workspace, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, parse_json_body,
};
use crate::v2::state::V2State;

// ============================================================================
// Shared PDF Response, White-Label Branding, Honest CoC Gate & Base64 Helpers
// ============================================================================

fn pdf_response(bytes: Vec<u8>, stem: &str) -> ApiV2Result {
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
    let sha = format!("{:x}", Sha256::digest(&bytes));

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("inline; filename=\"{filename}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha_val) = HeaderValue::from_str(&sha) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha_val);
    }

    Ok((StatusCode::OK, resp_headers, bytes).into_response())
}

fn company_branding_from_master(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<CompanyBranding, ApiV2Err> {
    let rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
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

fn inject_default_branding(
    payload: &mut Value,
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    if let Some(obj) = payload.as_object_mut()
        && !obj.contains_key("branding")
    {
        let branding = company_branding_from_master(db, company)?;
        obj.insert(
            "branding".to_string(),
            serde_json::to_value(branding)
                .map_err(|e| ApiV2Err::internal(format!("serializing branding: {e}")))?,
        );
    }
    Ok(())
}

/// Validates a Certificate of Conformance, hydrating ONLY real recorded physical inspections
/// from `TenantDb` if the caller passed an empty `inspections` array, and **failing closed with
/// `HTTP 422 COC_EVIDENCE_MISSING`** if zero physical inspection measurements exist.
fn validate_and_hydrate_coc(
    db: &TenantDb,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    coc: &mut CertificateOfConformanceData,
) -> Result<(), ApiV2Err> {
    if coc.inspections.is_empty() {
        let mut qe = QualityEngine::new("v2-docs-coc");
        if qe.replay_from_store(db, Some(company)).is_ok() {
            let mut real_records: Vec<_> = qe
                .inspections()
                .values()
                .filter(|rec| actor.can_access_scope(&rec.company, Some(&rec.plant)))
                .filter(|rec| !rec.measurements.is_empty())
                .filter(|rec| {
                    let serial_match = rec
                        .serial_no
                        .as_ref()
                        .is_some_and(|s| s == &coc.serial_no);
                    let wo_match = rec
                        .work_order_id
                        .as_ref()
                        .is_some_and(|w| w == &coc.work_order_id);
                    serial_match || wo_match
                })
                .cloned()
                .collect();
            real_records.sort_by(|a, b| a.inspected_at.cmp(&b.inspected_at).then(a.id.cmp(&b.id)));
            coc.inspections = real_records;
        }
    }

    let physical_measurements: usize = coc
        .inspections
        .iter()
        .map(|rec| rec.measurements.len())
        .sum();
    if physical_measurements == 0 {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "COC_EVIDENCE_MISSING",
            message: "COC_EVIDENCE_MISSING: cannot issue Certificate of Conformance without recorded physical QA inspection measurements".to_string(),
            details: json!({
                "certificate_id": coc.certificate_id,
                "serial_no": coc.serial_no.as_str(),
                "work_order_id": coc.work_order_id.as_str(),
                "physical_inspection_count": 0,
            }),
        });
    }

    validate_coc_doc(coc).map_err(|e| {
        let msg = e.to_string();
        let lower = msg.to_ascii_lowercase();
        let code = if lower.contains("physical inspection")
            || lower.contains("inspector_id")
            || lower.contains("honest coc gate")
        {
            "COC_EVIDENCE_MISSING"
        } else {
            "VALIDATION_ERROR"
        };
        ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message: msg,
            details: json!({
                "certificate_id": coc.certificate_id,
            }),
        }
    })
}

/// Pure-Rust RFC 4648 standard base64 decoder (ignores ASCII whitespace; avoids extra crate deps).
fn decode_base64_standard(input: &str) -> Result<Vec<u8>, ApiV2Err> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(ApiV2Err::validation("empty base64 PDF payload"));
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err(ApiV2Err::validation(
            "invalid base64 PDF length (must be multiple of 4)",
        ));
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = (idx + 1) * 4 == cleaned.len();
        let a = val(chunk[0]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        let b = val(chunk[1]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;

        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(ApiV2Err::validation("malformed base64 padding"));
            }
            out.push((a << 2) | (b >> 4));
        } else {
            let c = val(chunk[2]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
            out.push((a << 2) | (b >> 4));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err(ApiV2Err::validation("malformed base64 padding"));
                }
                out.push((b << 4) | (c >> 2));
            } else {
                let d =
                    val(chunk[3]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
    }

    Ok(out)
}

// ============================================================================
// Document Endpoints
// ============================================================================

/// `POST /api/v2/tenants/{tenant}/docs/quote`
///
/// Streams white-label `application/pdf` via [`render_quote_pdf`] (both standard service
/// estimates and mutually exclusive CNC quantity-break matrices).
pub async fn post_docs_quote(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let mut payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    inject_default_branding(&mut payload, &db, &company)?;
    let doc: QuotePdfDoc = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid QuotePdfDoc payload: {e}")))?;

    let bytes = render_quote_pdf(&doc)
        .map_err(|e| ApiV2Err::validation(format!("quote PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("quote-{}", doc.quote_number))
}

/// `POST /api/v2/tenants/{tenant}/docs/check`
///
/// Streams a 3-part US Letter laser voucher check `application/pdf` via [`render_voucher_check_pdf`].
pub async fn post_docs_check(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let mut payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    inject_default_branding(&mut payload, &db, &company)?;
    let doc: VoucherCheckDoc = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid VoucherCheckDoc payload: {e}")))?;

    let bytes = render_voucher_check_pdf(&doc)
        .map_err(|e| ApiV2Err::validation(format!("voucher check PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("check-{}", doc.check_number))
}

/// `POST /api/v2/tenants/{tenant}/docs/fai`
///
/// Streams AS9102 First Article Inspection Forms 1, 2, 3 `application/pdf` via [`render_as9102_fai_pdf`].
pub async fn post_docs_fai(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let mut payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    inject_default_branding(&mut payload, &db, &company)?;
    let doc: As9102FaiDoc = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid As9102FaiDoc payload: {e}")))?;

    let bytes = render_as9102_fai_pdf(&doc)
        .map_err(|e| ApiV2Err::validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("fai-{}", doc.form1.fai_report_number))
}

/// `POST /api/v2/tenants/{tenant}/docs/coc`
///
/// Runs [`validate_coc_doc`] and **FAILS CLOSED with `HTTP 422 COC_EVIDENCE_MISSING`** if zero
/// recorded physical QA inspections exist; streams honest CoC `application/pdf` when valid.
pub async fn post_docs_coc(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let mut doc: CertificateOfConformanceData = serde_json::from_value(payload).map_err(|e| {
        ApiV2Err::validation(format!(
            "invalid CertificateOfConformanceData payload: {e}"
        ))
    })?;
    validate_and_hydrate_coc(&db, &principal.actor, &company, &mut doc)?;

    let bytes = render_coc_pdf(&doc)
        .map_err(|e| ApiV2Err::validation(format!("CoC PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("coc-{}", doc.certificate_id))
}

#[derive(Debug, Deserialize)]
pub struct CertPacketRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub packet_id: Option<String>,
    #[serde(default)]
    pub packing_slip: Option<PackingSlipData>,
    #[serde(default)]
    pub coc: Option<CertificateOfConformanceData>,
    #[serde(default)]
    pub fai: Option<Value>,
    /// Inline base64-encoded MTR / special-process / cert PDF bytes to merge into the packet.
    #[serde(default)]
    pub mtr_pdfs_base64: Vec<String>,
    /// Attachment IDs stored inside the tenant's isolated Books vault (`<vault>/attachments/`).
    #[serde(default)]
    pub mtr_attachment_ids: Vec<String>,
}

/// `POST /api/v2/tenants/{tenant}/docs/cert-packet`
///
/// Merges Packing Slip + Honest CoC (fail-closed `422 COC_EVIDENCE_MISSING` on 0 inspections) +
/// AS9102 FAI + MTR PDFs into one printable customer certification packet via [`merge_pdf_bytes`].
pub async fn post_docs_cert_packet(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CertPacketRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let mut rendered_pdfs: Vec<Vec<u8>> = Vec::new();

    if let Some(ref slip) = req.packing_slip {
        let bytes = render_packing_slip_pdf(slip).map_err(|e| {
            ApiV2Err::validation(format!("packing slip PDF rendering failed: {e}"))
        })?;
        rendered_pdfs.push(bytes);
    }

    if let Some(mut coc) = req.coc {
        validate_and_hydrate_coc(&db, &principal.actor, &company, &mut coc)?;
        let bytes = render_coc_pdf(&coc)
            .map_err(|e| ApiV2Err::validation(format!("CoC PDF rendering failed: {e}")))?;
        rendered_pdfs.push(bytes);
    }

    if let Some(mut fai_val) = req.fai {
        inject_default_branding(&mut fai_val, &db, &company)?;
        let fai_doc: As9102FaiDoc = serde_json::from_value(fai_val)
            .map_err(|e| ApiV2Err::validation(format!("invalid As9102FaiDoc in cert-packet: {e}")))?;
        let bytes = render_as9102_fai_pdf(&fai_doc)
            .map_err(|e| ApiV2Err::validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;
        rendered_pdfs.push(bytes);
    }

    for (idx, b64) in req.mtr_pdfs_base64.iter().enumerate() {
        let raw = decode_base64_standard(b64).map_err(|e| {
            ApiV2Err::validation(format!("mtr_pdfs_base64[{idx}]: {}", e.message))
        })?;
        if !raw.starts_with(b"%PDF-") {
            return Err(ApiV2Err::validation(format!(
                "mtr_pdfs_base64[{idx}] is not a valid PDF document (missing %PDF- header)"
            )));
        }
        rendered_pdfs.push(raw);
    }

    if !req.mtr_attachment_ids.is_empty() {
        let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
        for att_id in &req.mtr_attachment_ids {
            let (_meta, bytes) = ws.read_attachment(att_id).map_err(map_erp_err_v2)?;
            if !bytes.starts_with(b"%PDF-") {
                return Err(ApiV2Err::validation(format!(
                    "attachment '{att_id}' is not a PDF document"
                )));
            }
            rendered_pdfs.push(bytes);
        }
    }

    if rendered_pdfs.is_empty() {
        return Err(ApiV2Err::validation(
            "cert-packet requires at least one document (packing_slip, coc, fai, mtr_pdfs_base64, or mtr_attachment_ids)",
        ));
    }

    let slices: Vec<&[u8]> = rendered_pdfs.iter().map(Vec::as_slice).collect();
    let merged = merge_pdf_bytes(&slices)
        .map_err(|e| ApiV2Err::validation(format!("merging cert packet PDFs failed: {e}")))?;

    let stem = req
        .packet_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|id| format!("cert-packet-{id}"))
        .unwrap_or_else(|| "cert-packet".to_string());
    pdf_response(merged, &stem)
}
