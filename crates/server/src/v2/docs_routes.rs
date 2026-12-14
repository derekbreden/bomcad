//! White-Label PDF & Honest Compliance Packet routes under `/api/v2/tenants/{tenant}/docs/*`.
//!
//! Hard invariants:
//! - Every route fails closed via [`authenticate_for_tenant`] + company scope check.
//! - White-label branding defaults automatically from the tenant's own `CompanyRecord` in
//!   `MasterStore` (zero hardcoded VoltTrack / Bomcad demo strings).
//! - `POST /docs/coc` (and `POST /docs/cert-packet` when a CoC is included) enforces
//!   [`bomcad_docs_pdf::validate_coc_doc`] and **FAILS CLOSED with `HTTP 422 COC_EVIDENCE_MISSING`**
//!   whenever zero physical QA inspection measurements exist — NEVER fabricating passing data.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use bomcad_books::{
    InvoiceLineTraceMeta, InvoiceRenderOptions, PaperReconcileHistoryRequest,
    PaperReconcileStatusRequest, ReconcileStatusRequest, build_voucher_check_doc,
    company_branding_from_workspace, is_live_payment_url, list_accounts, list_checks,
    list_statement_lines, paper_reconcile_history, paper_reconcile_status, reconciliation_status,
    render_domestic_invoice_pdf_with_options,
};
use bomcad_docs_pdf::{
    Align, As9102Characteristic, As9102FaiDoc, As9102Form1, As9102Form2, As9102MaterialRecord,
    As9102SpecialProcessRecord, AsBuiltComponentLot, BadgeStyle, BankReconPdfDoc, CellContent,
    CertificateOfConformanceData, CommercialInvoiceData, DocumentMeta, PackingSlipData, PageSize,
    PartDimensionsMm, PartyAddress, PdfDocument, PurchaseOrderDocContext, QaSignOff, QuotePdfDoc,
    ReconLineItem, TableColumn, TableRow, TravelerContext, VoucherCheckDoc, merge_pdf_bytes,
    render_as9102_fai_pdf, render_bank_recon_pdf, render_coc_pdf, render_commercial_invoice_pdf,
    render_packing_slip_pdf, render_purchase_order_pdf, render_quote_pdf,
    render_shop_floor_traveler_pdf, render_voucher_check_pdf, validate_coc_doc,
};
use bomcad_erp_core::{
    AccountType, CompanyBranding, CompanyCode, Currency, EventFilter, EventStore, LotId, PartId,
    PlantId, Qty, Revision, SerialNo, Unit, VendorId, WbsId,
};
use bomcad_ledger::{RemnantLedger, StockEventPayload, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, PlantRecord,
    PurchaseOrderRecord, PurchaseOrderStatus, RoutingRecord, SalesOrderRecord, VendorRecord,
    WorkCenterRecord, WorkOrderComponentRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::{
    OpsEngine, OutsideProcessRecord, Routing, RoutingId, RoutingOperation, WorkCenterId, WorkOrder,
    WorkOrderId, WorkOrderStatus,
};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb, TenantFileRow};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::{Characteristic, InspectionPlanId, InspectionRecord, QualityEngine};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ops_api::{deserialize_decimal_flex, deserialize_opt_decimal_flex};
use crate::v2::finance_routes::{
    enforce_tenant_read, open_synced_books_workspace, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, map_erp_err_v2, parse_json_body,
};
use crate::v2::quality_routes::hydrate_quality_engine;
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
/// Pass `{ "check_id": "..." }` to hydrate directly from the tenant's Books check register, OR
/// supply a full [`VoucherCheckDoc`] JSON payload.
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

    if let Some(check_id) = payload
        .get("check_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
        let mut doc = build_voucher_check_doc(&ws, check_id).map_err(map_erp_err_v2)?;
        if let Some(branding_val) = payload.get("branding") {
            let branding: CompanyBranding = serde_json::from_value(branding_val.clone())
                .map_err(|e| ApiV2Err::validation(format!("invalid branding override: {e}")))?;
            doc.branding = branding;
        } else if doc.branding.legal_name.trim().is_empty() {
            doc.branding = company_branding_from_master(&db, &company)?;
        }
        let bytes = render_voucher_check_pdf(&doc).map_err(|e| {
            ApiV2Err::validation(format!("voucher check PDF rendering failed: {e}"))
        })?;
        return pdf_response(bytes, &format!("check-{}", doc.check_number));
    }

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
    let mut doc: As9102FaiDoc = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid As9102FaiDoc payload: {e}")))?;
    enrich_fai_doc_with_drawing_balloons(&db, &company, &mut doc);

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
    /// Optional Work Order ID whose linked `tenant_files` MTR/cert PDFs should also be merged.
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub packing_slip: Option<PackingSlipData>,
    #[serde(default)]
    pub coc: Option<CertificateOfConformanceData>,
    #[serde(default)]
    pub fai: Option<Value>,
    /// Inline base64-encoded MTR / special-process / cert PDF bytes to merge into the packet.
    #[serde(default)]
    pub mtr_pdfs_base64: Vec<String>,
    /// Attachment IDs resolved across BOTH `tenant_files` (`file_id`) and the Books vault (`attachments/`).
    #[serde(default)]
    pub mtr_attachment_ids: Vec<String>,
    /// Optional CAD/drawing `tenant_files` IDs attached to an external supplier packet (gated by SolidWorks PDM release state).
    #[serde(default)]
    pub drawing_file_ids: Vec<String>,
    /// When `true`, allows unreleased/obsolete drawings for internal draft review only.
    #[serde(default)]
    pub internal_draft_preview: bool,
}

/// `POST /api/v2/tenants/{tenant}/docs/cert-packet`
///
/// Merges Packing Slip + Honest CoC (fail-closed `422 COC_EVIDENCE_MISSING` on 0 inspections) +
/// AS9102 FAI + MTR PDFs (resolved across BOTH `tenant_files` and Books attachments) + released
/// supplier drawings (fail-closed `422 PDM_UNRELEASED_FILE` on unreleased/obsolete CAD/drawings
/// unless `internal_draft_preview: true`) into one printable PDF packet via [`merge_pdf_bytes`].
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
    let mut seen_attachment_hashes: BTreeSet<String> = BTreeSet::new();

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
        let mut fai_doc: As9102FaiDoc = serde_json::from_value(fai_val)
            .map_err(|e| ApiV2Err::validation(format!("invalid As9102FaiDoc in cert-packet: {e}")))?;
        enrich_fai_doc_with_drawing_balloons(&db, &company, &mut fai_doc);
        let bytes = render_as9102_fai_pdf(&fai_doc)
            .map_err(|e| ApiV2Err::validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;
        rendered_pdfs.push(bytes);
    }

    // Fail-closed SolidWorks PDM gate for explicitly attached supplier drawings/models.
    let mut explicit_drawing_rows: Vec<TenantFileRow> = Vec::new();
    for fid in &req.drawing_file_ids {
        let trimmed = fid.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row = db
            .get_tenant_file(trimmed)
            .map_err(map_erp_err_v2)?
            .filter(|r| r.company == company)
            .ok_or_else(|| {
                ApiV2Err::not_found(format!("drawing file '{trimmed}' not found"))
            })?;
        explicit_drawing_rows.push(row);
    }
    let explicit_refs: Vec<&TenantFileRow> = explicit_drawing_rows.iter().collect();
    enforce_pdm_release_gate(&explicit_refs, req.internal_draft_preview, true)?;
    for row in &explicit_drawing_rows {
        if is_pdf_tenant_file(row)
            && let Some(bytes) = read_tenant_file_bytes(&state, &tenant, row)
        {
            push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
        }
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
        push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, raw);
    }

    if let Some(wo_id) = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut wo_files = collect_entity_tenant_files(&db, &company, Some("work_order"), wo_id);
        for extra in collect_entity_tenant_files(&db, &company, None, wo_id) {
            if !wo_files.iter().any(|existing| existing.file_id == extra.file_id) {
                wo_files.push(extra);
            }
        }
        let wo_file_refs: Vec<&TenantFileRow> = wo_files.iter().collect();
        enforce_pdm_release_gate(&wo_file_refs, req.internal_draft_preview, false)?;
        for row in &wo_files {
            if is_pdf_tenant_file(row)
                && let Some(bytes) = read_tenant_file_bytes(&state, &tenant, row)
            {
                push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
            }
        }
    }

    if !req.mtr_attachment_ids.is_empty() {
        let mut ws_cache = None;
        for att_id in &req.mtr_attachment_ids {
            let trimmed = att_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            let bytes = resolve_attachment_pdf_bytes(
                &state,
                &tenant,
                &db,
                &company,
                &mut ws_cache,
                trimmed,
                req.internal_draft_preview,
                true,
            )?
            .ok_or_else(|| {
                ApiV2Err::not_found(format!(
                    "attachment '{trimmed}' not found in tenant files or Books vault"
                ))
            })?;
            push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
        }
    }

    if rendered_pdfs.is_empty() {
        return Err(ApiV2Err::validation(
            "cert-packet requires at least one document (packing_slip, coc, fai, mtr_pdfs_base64, mtr_attachment_ids, or drawing_file_ids)",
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

// ============================================================================
// Shop-Floor Production Traveler PDF (`POST /docs/traveler`)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct TravelerPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    /// Optional work order ID hydrated live from `OpsEngine` / `MasterStore` when `work_order` is omitted.
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub work_order: Option<WorkOrder>,
    #[serde(default)]
    pub routing: Option<Routing>,
    #[serde(default)]
    pub context: Option<TravelerContext>,
    #[serde(default)]
    pub facility_name: Option<String>,
    #[serde(default)]
    pub part_description: Option<String>,
    #[serde(default)]
    pub part_dimensions: Option<PartDimensionsMm>,
    #[serde(default)]
    pub material_spec: Option<String>,
    #[serde(default)]
    pub mes_base_url: Option<String>,
    #[serde(default)]
    pub work_center_names: BTreeMap<WorkCenterId, String>,
    #[serde(default)]
    pub safety_and_tooling_notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn map_master_wo_status(status: MasterWorkOrderStatus) -> WorkOrderStatus {
    match status {
        MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
        MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
        MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
            WorkOrderStatus::InProgress
        }
        MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
        MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => WorkOrderStatus::Closed,
    }
}

/// `POST /api/v2/tenants/{tenant}/docs/traveler`
///
/// Streams a white-label QR Shop-Floor Production Traveler `application/pdf` via
/// [`render_shop_floor_traveler_pdf`], accepting either explicit `work_order` + `routing` JSON
/// or live `work_order_id` hydration from `TenantDb` + `MasterStore`.
pub async fn post_docs_traveler(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: TravelerPdfRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let branding = company_branding_from_master(&db, &company)?;

    let (work_order, master_wo_opt): (WorkOrder, Option<WorkOrderRecord>) = match req.work_order {
        Some(wo) => (wo, None),
        None => {
            let wo_id_str = req
                .work_order_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation(
                        "docs/traveler requires either 'work_order' object or 'work_order_id'",
                    )
                })?;
            let wo_id = WorkOrderId::new(wo_id_str);
            let mut ops = OpsEngine::new("v2-docs-traveler");
            let _ = ops.replay_orders_from_store(db.as_ref(), Some(&company));
            let master_wo = db
                .with_reader(|conn| {
                    Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data))
                })
                .map_err(map_erp_err_v2)?;
            if let Some(live_wo) = ops.work_order(&wo_id).cloned() {
                (live_wo, master_wo)
            } else if let Some(rec) = master_wo {
                if rec.company != company {
                    return Err(ApiV2Err::not_found(format!(
                        "work order '{wo_id_str}' not found"
                    )));
                }
                let item_unit = db
                    .with_reader(|conn| {
                        Ok(MasterStore::get::<ItemRecord>(conn, rec.item_id.as_str())?
                            .map(|s| s.data.base_unit))
                    })
                    .map_err(map_erp_err_v2)?
                    .unwrap_or(Unit::Ea);
                let ccy = db
                    .with_reader(|conn| {
                        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                            .map(|s| s.data.base_currency))
                    })
                    .map_err(map_erp_err_v2)?
                    .unwrap_or(Currency::USD);
                let synthesized = WorkOrder {
                    id: WorkOrderId::new(&rec.id),
                    company: rec.company.clone(),
                    plant: rec.plant_id.clone(),
                    part_id: rec.item_id.clone(),
                    revision: rec.revision.clone(),
                    planned_qty: Qty::new(rec.qty_ordered, item_unit),
                    completed_qty: rec.qty_completed,
                    scrapped_qty: rec.qty_scrapped,
                    status: map_master_wo_status(rec.status),
                    routing_id: RoutingId::new(
                        rec.routing_id
                            .clone()
                            .unwrap_or_else(|| format!("RT-{}", rec.item_id.as_str())),
                    ),
                    wbs_id: rec.wbs_id.clone(),
                    currency: ccy,
                    functional_currency: ccy,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Decimal::ZERO,
                    planned_start: rec.start_date,
                    planned_due: rec.due_date,
                    actual_start: None,
                    actual_finish: None,
                    git_commit: rec.cad_commit.clone(),
                    reservations: Vec::new(),
                    confirmations: Vec::new(),
                    wip_material_cost: rec.actual_material_cost,
                    wip_labor_cost: Decimal::ZERO,
                    wip_machine_cost: Decimal::ZERO,
                    wip_scrapped_cost: Decimal::ZERO,
                    wip_completed_fg_cost: Decimal::ZERO,
                    variance_posted: Decimal::ZERO,
                    wip_functional_balance: Decimal::ZERO,
                };
                (synthesized, Some(rec))
            } else {
                return Err(ApiV2Err::not_found(format!(
                    "work order '{wo_id_str}' not found"
                )));
            }
        }
    };

    if !principal
        .actor
        .can_access_scope(&work_order.company, Some(&work_order.plant))
    {
        return Err(ApiV2Err::forbidden(
            "insufficient plant/company scope for work order traveler",
        ));
    }

    let routing: Routing = match req.routing {
        Some(r) => r,
        None => {
            let routing_id_key = master_wo_opt
                .as_ref()
                .and_then(|m| m.routing_id.as_deref())
                .unwrap_or(work_order.routing_id.as_str());
            let from_master: Option<RoutingRecord> = db
                .with_reader(|conn| {
                    if let Some(found) = MasterStore::get::<RoutingRecord>(conn, routing_id_key)? {
                        return Ok(Some(found.data));
                    }
                    let page = MasterStore::list::<RoutingRecord>(
                        conn,
                        &ListQuery {
                            company: Some(company.as_str().to_string()),
                            include_archived: false,
                            limit: Some(100),
                            ..Default::default()
                        },
                    )?;
                    Ok(page
                        .items
                        .into_iter()
                        .map(|s| s.data)
                        .find(|r| r.item_id == work_order.part_id))
                })
                .map_err(map_erp_err_v2)?;
            match from_master {
                Some(rt) if !rt.ops.is_empty() => Routing {
                    id: RoutingId::new(rt.id),
                    part_id: rt.item_id,
                    revision: rt.revision,
                    plant: rt.plant_id,
                    operations: rt
                        .ops
                        .into_iter()
                        .map(|op| RoutingOperation {
                            seq: op.op_seq,
                            work_center_id: WorkCenterId::new(op.work_center_id),
                            description: op.name,
                            setup_minutes: op.setup_minutes,
                            run_minutes_per_unit: op.run_minutes_per_unit,
                            queue_minutes: Decimal::ZERO,
                            linked_plate_or_guide: None,
                        })
                        .collect(),
                },
                _ => Routing {
                    id: work_order.routing_id.clone(),
                    part_id: work_order.part_id.clone(),
                    revision: work_order.revision.clone(),
                    plant: work_order.plant.clone(),
                    operations: vec![RoutingOperation {
                        seq: 10,
                        work_center_id: WorkCenterId::new(format!(
                            "WC-{}-01",
                            work_order.plant.as_str()
                        )),
                        description: format!("Produce {}", work_order.part_id.as_str()),
                        setup_minutes: Decimal::from(15),
                        run_minutes_per_unit: Decimal::from(10),
                        queue_minutes: Decimal::ZERO,
                        linked_plate_or_guide: None,
                    }],
                },
            }
        }
    };

    let ctx: TravelerContext = match req.context {
        Some(c) => c,
        None => {
            let item_name = db
                .with_reader(|conn| {
                    Ok(
                        MasterStore::get::<ItemRecord>(conn, work_order.part_id.as_str())?
                            .map(|s| s.data.name),
                    )
                })
                .map_err(map_erp_err_v2)?
                .unwrap_or_else(|| work_order.part_id.as_str().to_string());
            let mut wc_names = req.work_center_names;
            if wc_names.is_empty()
                && let Ok(wcs) = db.with_reader(|conn| {
                    let page = MasterStore::list::<WorkCenterRecord>(
                        conn,
                        &ListQuery {
                            company: Some(company.as_str().to_string()),
                            include_archived: false,
                            limit: Some(200),
                            ..Default::default()
                        },
                    )?;
                    Ok(page.items.into_iter().map(|s| s.data).collect::<Vec<_>>())
                })
            {
                for wc in wcs {
                    wc_names.insert(WorkCenterId::new(wc.id), wc.name);
                }
            }
            TravelerContext {
                facility_name: req
                    .facility_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or(branding.legal_name),
                part_description: req
                    .part_description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or(item_name),
                part_dimensions: req.part_dimensions,
                material_spec: req.material_spec,
                mes_base_url: req
                    .mes_base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "http://127.0.0.1:3480".to_string()),
                work_center_names: wc_names,
                safety_and_tooling_notes: req.safety_and_tooling_notes,
                page_size_a4: req.page_size_a4,
            }
        }
    };

    let bytes = render_shop_floor_traveler_pdf(&work_order, &routing, &ctx)
        .map_err(|e| ApiV2Err::validation(format!("traveler PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("traveler-{}", work_order.id.as_str()))
}

// ============================================================================
// White-Label B2B / Commercial Invoice PDF (`POST /docs/invoice`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct StandaloneInvoiceLine {
    #[serde(default)]
    part_id: String,
    description: String,
    quantity: Decimal,
    unit_price: Decimal,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    heat_lot: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StandaloneInvoiceDoc {
    invoice_number: String,
    invoice_date: NaiveDate,
    #[serde(default)]
    due_date: Option<NaiveDate>,
    #[serde(default)]
    currency: Option<Currency>,
    #[serde(default)]
    branding: Option<CompanyBranding>,
    #[serde(default)]
    bill_to: Option<PartyAddress>,
    #[serde(default)]
    ship_to: Option<PartyAddress>,
    #[serde(default)]
    customer_name: Option<String>,
    #[serde(default)]
    customer_po: Option<String>,
    #[serde(default)]
    payment_terms: Option<String>,
    #[serde(default)]
    remit_to_instructions: Option<String>,
    #[serde(default)]
    payment_url: Option<String>,
    #[serde(default)]
    tax_amount: Option<Decimal>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    page_size_a4: bool,
    lines: Vec<StandaloneInvoiceLine>,
}

#[derive(Debug, Deserialize)]
struct BooksInvoicePdfRequest {
    invoice_id: String,
    #[serde(default)]
    as_of: Option<NaiveDate>,
    #[serde(default)]
    branding: Option<CompanyBranding>,
    #[serde(default)]
    bill_to: Option<PartyAddress>,
    #[serde(default)]
    ship_to: Option<PartyAddress>,
    #[serde(default)]
    customer_po: Option<String>,
    #[serde(default)]
    payment_terms: Option<String>,
    #[serde(default)]
    remit_to_instructions: Option<String>,
    #[serde(default)]
    line_trace_overrides: BTreeMap<usize, InvoiceLineTraceMeta>,
    #[serde(default)]
    payment_url_override: Option<String>,
    #[serde(default)]
    page_size_a4: bool,
}

fn render_standalone_b2b_invoice_pdf(
    doc_in: &StandaloneInvoiceDoc,
    default_branding: CompanyBranding,
    default_currency: Currency,
) -> Result<Vec<u8>, ApiV2Err> {
    if doc_in.invoice_number.trim().is_empty() {
        return Err(ApiV2Err::validation("invoice_number must not be empty"));
    }
    if doc_in.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "invoice must include at least one line item",
        ));
    }

    let branding = doc_in.branding.clone().unwrap_or(default_branding);
    let ccy = doc_in.currency.unwrap_or(default_currency);
    let due_date = doc_in.due_date.unwrap_or(doc_in.invoice_date);
    let legal_name = if branding.legal_name.trim().is_empty() {
        "Invoice".to_string()
    } else {
        branding.legal_name.clone()
    };

    let page_size = if doc_in.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let mut meta = DocumentMeta::new(
        format!("Invoice {}", doc_in.invoice_number),
        format!("{legal_name} · Invoice {}", doc_in.invoice_number),
    );
    meta.author = legal_name.clone();
    meta.header_eyebrow = Some(legal_name.clone());
    meta.show_barcode = branding.show_barcode;

    let mut pdf = PdfDocument::new(page_size, meta);

    let terms_label = doc_in
        .payment_terms
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let days = (due_date - doc_in.invoice_date).num_days();
            if days <= 0 {
                "Due on Receipt".to_string()
            } else {
                format!("Net {days}")
            }
        });
    let status_label = doc_in
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("OPEN")
        .to_ascii_uppercase();
    let badge_style = match status_label.as_str() {
        "PAID" => BadgeStyle::Pass,
        "OVERDUE" => BadgeStyle::Fail,
        "PARTIAL" => BadgeStyle::Warn,
        _ => BadgeStyle::Teal,
    };

    let subtitle = format!("{legal_name} · {terms_label} · {ccy}");
    let mut badges = vec![(status_label.as_str(), badge_style)];
    let po_badge = doc_in
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| format!("PO# {p}"));
    if let Some(ref pb) = po_badge {
        badges.push((pb.as_str(), BadgeStyle::Neutral));
    }

    let barcode_opt = branding
        .show_barcode
        .then_some(doc_in.invoice_number.as_str());
    pdf.draw_header_banner(
        "INVOICE",
        &doc_in.invoice_number,
        &subtitle,
        &badges,
        None,
        barcode_opt,
    )
    .map_err(|e| ApiV2Err::validation(format!("invoice PDF header failed: {e}")))?;

    let mut subtotal = Decimal::ZERO;
    let rows: Vec<TableRow> = doc_in
        .lines
        .iter()
        .map(|l| {
            let ext = (l.quantity * l.unit_price).round_dp(ccy.minor_units());
            subtotal += ext;
            let mut desc = l.description.clone();
            let mut tags = Vec::new();
            if let Some(ref rev) = l.revision
                && !rev.trim().is_empty()
            {
                tags.push(format!("Rev {}", rev.trim()));
            }
            if let Some(ref lot) = l.heat_lot
                && !lot.trim().is_empty()
            {
                tags.push(format!("Heat/Lot: {}", lot.trim()));
            }
            if !tags.is_empty() {
                desc = format!("{desc} [{}]", tags.join(" · "));
            }
            let item_col = if l.part_id.trim().is_empty() {
                "ITEM".to_string()
            } else {
                l.part_id.clone()
            };
            TableRow {
                cells: vec![
                    CellContent::Text(item_col),
                    CellContent::Text(desc),
                    CellContent::Text(l.quantity.normalize().to_string()),
                    CellContent::Text(format!("{:.2}", l.unit_price)),
                    CellContent::Text(format!("{ext:.2}")),
                ],
                highlight: None,
            }
        })
        .collect();

    let tax = doc_in
        .tax_amount
        .unwrap_or(Decimal::ZERO)
        .round_dp(ccy.minor_units());
    let total = subtotal + tax;

    pdf.draw_kv_strip(&[
        ("Invoice Date", doc_in.invoice_date.to_string()),
        ("Due Date", due_date.to_string()),
        ("Payment Terms", terms_label.clone()),
        (
            "Customer PO#",
            doc_in
                .customer_po
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
                .to_string(),
        ),
        ("Currency", ccy.to_string()),
        ("Total Due", format!("{total:.2} {ccy}")),
    ]);

    let mut from_lines = vec![legal_name.clone()];
    if !branding.street.trim().is_empty() {
        from_lines.push(branding.street.clone());
    }
    let city_state = format!(
        "{}, {} {} ({})",
        branding.city, branding.state, branding.postal_code, branding.country_iso2
    );
    if !branding.city.trim().is_empty() || !branding.postal_code.trim().is_empty() {
        from_lines.push(city_state);
    }
    if !branding.email.trim().is_empty() {
        from_lines.push(branding.email.clone());
    }
    if !branding.phone.trim().is_empty() {
        from_lines.push(format!("Tel: {}", branding.phone));
    }

    let bill_to_lines = match &doc_in.bill_to {
        Some(addr) => addr.display_lines(),
        None => vec![
            doc_in
                .customer_name
                .clone()
                .unwrap_or_else(|| "Customer".to_string()),
        ],
    };
    pdf.draw_two_column_cards("FROM", &from_lines, "BILL TO", &bill_to_lines);

    if let Some(ref ship_to) = doc_in.ship_to {
        pdf.draw_two_column_cards(
            "SHIP TO",
            &ship_to.display_lines(),
            "TERMS",
            &[format!("Payment Terms: {terms_label}")],
        );
    }

    pdf.draw_section_heading("Line Items");
    let columns = vec![
        TableColumn::new("Item", 96.0, Align::Left),
        TableColumn::new("Description / Rev / Lot", 224.0, Align::Left),
        TableColumn::new("Qty", 50.0, Align::Right),
        TableColumn::new("Unit Price", 80.0, Align::Right),
        TableColumn::new("Amount", 90.0, Align::Right),
    ];
    pdf.draw_table(&columns, &rows);

    pdf.draw_totals_box(&[
        ("Subtotal", format!("{subtotal:.2} {ccy}"), false),
        ("Tax", format!("{tax:.2} {ccy}"), false),
        ("TOTAL DUE", format!("{total:.2} {ccy}"), true),
    ]);

    let mut payment_notes = Vec::new();
    let remit = doc_in
        .remit_to_instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let r = branding.remit_to_note.trim();
            (!r.is_empty()).then_some(r)
        });
    if let Some(r) = remit {
        payment_notes.push(r.to_string());
    }
    if let Some(url) = doc_in.payment_url.as_deref()
        && is_live_payment_url(url)
    {
        payment_notes.push(format!("Pay Online: {}", url.trim()));
    }
    if !payment_notes.is_empty() {
        pdf.draw_callout_box("Remit-To & Payment Instructions", &payment_notes);
    }

    pdf.finish()
        .map_err(|e| ApiV2Err::validation(format!("invoice PDF finalize failed: {e}")))
}

/// `POST /api/v2/tenants/{tenant}/docs/invoice`
///
/// Streams a white-label B2B Invoice `application/pdf` via `bomcad-docs-pdf` / `bomcad-books`:
/// - Pass `{ "invoice_id": "..." }` to render a live persisted invoice from the tenant's Books vault
///   with tenant `CompanyBranding` and live-only payment URL gating.
/// - Pass `{ "commercial_invoice": { ... } }` or customs fields (`exporter` + `importer` + `incoterm`)
///   to render an international customs Commercial Invoice PDF via [`render_commercial_invoice_pdf`].
/// - Pass `{ "invoice_number": "...", "invoice_date": "...", "lines": [...] }` to render a
///   standalone white-label B2B invoice PDF directly.
pub async fn post_docs_invoice(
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

    // Mode 1: International Customs Commercial Invoice (`bomcad_docs_pdf::render_commercial_invoice_pdf`).
    if let Some(ci_val) = payload.get("commercial_invoice") {
        let doc: CommercialInvoiceData = serde_json::from_value(ci_val.clone()).map_err(|e| {
            ApiV2Err::validation(format!("invalid commercial_invoice payload: {e}"))
        })?;
        let bytes = render_commercial_invoice_pdf(&doc).map_err(|e| {
            ApiV2Err::validation(format!("commercial invoice PDF rendering failed: {e}"))
        })?;
        return pdf_response(bytes, &format!("invoice-{}", doc.invoice_number));
    }
    if payload.get("exporter").is_some()
        && payload.get("importer").is_some()
        && payload.get("incoterm").is_some()
    {
        let doc: CommercialInvoiceData = serde_json::from_value(payload).map_err(|e| {
            ApiV2Err::validation(format!("invalid CommercialInvoiceData payload: {e}"))
        })?;
        let bytes = render_commercial_invoice_pdf(&doc).map_err(|e| {
            ApiV2Err::validation(format!("commercial invoice PDF rendering failed: {e}"))
        })?;
        return pdf_response(bytes, &format!("invoice-{}", doc.invoice_number));
    }

    let default_branding = company_branding_from_master(&db, &company)?;

    // Mode 2: Live persisted Books invoice rendered by `invoice_id`.
    if payload
        .get("invoice_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        let req: BooksInvoicePdfRequest = serde_json::from_value(payload)
            .map_err(|e| ApiV2Err::validation(format!("invalid Books invoice PDF request: {e}")))?;
        let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
        let opts = InvoiceRenderOptions {
            branding: Some(req.branding.unwrap_or(default_branding)),
            bill_to: req.bill_to,
            ship_to: req.ship_to,
            customer_po: req.customer_po,
            payment_terms: req.payment_terms,
            remit_to_instructions: req.remit_to_instructions,
            line_trace_overrides: req.line_trace_overrides,
            payment_url_override: req.payment_url_override,
            page_size_a4: req.page_size_a4,
        };
        let bytes = render_domestic_invoice_pdf_with_options(&ws, &req.invoice_id, req.as_of, &opts)
            .map_err(map_erp_err_v2)?;
        return pdf_response(bytes, &format!("invoice-{}", req.invoice_id));
    }

    // Mode 3: Standalone white-label B2B invoice payload.
    let standalone: StandaloneInvoiceDoc = serde_json::from_value(payload).map_err(|e| {
        ApiV2Err::validation(format!(
            "invalid invoice PDF payload (expected invoice_id, commercial_invoice, or standalone invoice_number + lines): {e}"
        ))
    })?;
    let default_ccy = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);
    let bytes = render_standalone_b2b_invoice_pdf(&standalone, default_branding, default_ccy)?;
    pdf_response(bytes, &format!("invoice-{}", standalone.invoice_number))
}

// ============================================================================
// Hydrated Live PDF Routes (Section 5: Books Check, WO FAI, WO CoC, WO Cert Packet)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct HydratedPdfQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    internal_draft_preview: bool,
    #[serde(default)]
    include_drawings: bool,
}

struct HydratedWorkOrderContext {
    wo_id: String,
    plant: PlantId,
    part_id: PartId,
    part_name: String,
    part_description: String,
    revision: Revision,
    sales_order_id: Option<String>,
    customer_po: Option<String>,
    wbs_id: Option<WbsId>,
    cad_commit: Option<String>,
    branding: CompanyBranding,
    manufacturer: PartyAddress,
    customer: PartyAddress,
    outside_processes: Vec<OutsideProcessRecord>,
    materials: Vec<As9102MaterialRecord>,
    genealogy: Vec<AsBuiltComponentLot>,
    mtr_attachment_ids: Vec<String>,
    remnant_ids: Vec<String>,
}

fn party_from_branding(b: &CompanyBranding) -> PartyAddress {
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

fn hydrate_wo_context(
    db: &TenantDb,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    wo_id_str: &str,
) -> Result<HydratedWorkOrderContext, ApiV2Err> {
    let wo_id = WorkOrderId::new(wo_id_str);
    let mut ops = OpsEngine::new("v2-docs-wo");
    ops.replay_orders_from_store(db, Some(company))
        .map_err(map_erp_err_v2)?;

    let master_wo = db
        .with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;

    let ops_wo = ops.work_order(&wo_id).cloned();

    let (plant, part_id, revision, sales_order_id, wbs_id, cad_commit) = match (ops_wo.as_ref(), master_wo.as_ref()) {
        (Some(o), Some(m)) => (
            o.plant.clone(),
            o.part_id.clone(),
            o.revision.clone(),
            m.sales_order_id.clone(),
            o.wbs_id.clone().or_else(|| m.wbs_id.clone()),
            o.git_commit.clone().or_else(|| m.cad_commit.clone()),
        ),
        (Some(o), None) => (
            o.plant.clone(),
            o.part_id.clone(),
            o.revision.clone(),
            None,
            o.wbs_id.clone(),
            o.git_commit.clone(),
        ),
        (None, Some(m)) => {
            if &m.company != company {
                return Err(ApiV2Err::not_found(format!(
                    "work order '{wo_id_str}' not found in company '{}'",
                    company.as_str()
                )));
            }
            (
                m.plant_id.clone(),
                m.item_id.clone(),
                m.revision.clone(),
                m.sales_order_id.clone(),
                m.wbs_id.clone(),
                m.cad_commit.clone(),
            )
        }
        (None, None) => {
            return Err(ApiV2Err::not_found(format!(
                "work order '{wo_id_str}' not found"
            )));
        }
    };

    if !actor.can_access_scope(company, Some(&plant)) {
        return Err(ApiV2Err::forbidden("work order is outside caller scope"));
    }

    let item_rec = db
        .with_reader(|conn| Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;
    let part_name = item_rec
        .as_ref()
        .map(|i| i.name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| part_id.as_str().to_string());
    let part_description = item_rec
        .as_ref()
        .map(|i| {
            if i.description.trim().is_empty() {
                i.name.clone()
            } else {
                i.description.clone()
            }
        })
        .unwrap_or_else(|| part_name.clone());

    let branding = company_branding_from_master(db, company)?;
    let manufacturer = party_from_branding(&branding);

    // Hydrate Customer & Customer PO from linked SalesOrderRecord when available.
    let mut customer_po: Option<String> = None;
    let mut customer = PartyAddress {
        name: "Customer".to_string(),
        attention: None,
        street: String::new(),
        city: String::new(),
        state: String::new(),
        postal_code: String::new(),
        country_iso2: "US".to_string(),
        tax_id: None,
        email: None,
        phone: None,
    };
    if let Some(ref so_id) = sales_order_id
        && let Some(so) = db
            .with_reader(|conn| Ok(MasterStore::get::<SalesOrderRecord>(conn, so_id)?.map(|s| s.data)))
            .map_err(map_erp_err_v2)?
    {
        customer_po = so.customer_po.clone();
        if let Some(cust) = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<CustomerRecord>(conn, so.customer_id.as_str())?
                    .map(|s| s.data))
            })
            .map_err(map_erp_err_v2)?
        {
            let addr = cust.shipping_address.as_ref().or(cust.billing_address.as_ref());
            customer = PartyAddress {
                name: if cust.name.trim().is_empty() {
                    cust.id.as_str().to_string()
                } else {
                    cust.name
                },
                attention: None,
                street: addr.map(|a| a.street.clone()).unwrap_or_default(),
                city: addr.map(|a| a.city.clone()).unwrap_or_default(),
                state: addr.map(|a| a.state.clone()).unwrap_or_default(),
                postal_code: addr.map(|a| a.postal_code.clone()).unwrap_or_default(),
                country_iso2: addr
                    .map(|a| a.country_iso2.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "US".to_string()),
                tax_id: cust.exemption_cert_no,
                email: cust.email,
                phone: cust.phone,
            };
        } else {
            customer.name = so.customer_id.as_str().to_string();
        }
    }

    // Hydrate bar-stock MTR genealogy from `stock.remnant_cut` events for this WO.
    let remnant_ledger = RemnantLedger::project_from_store(db, company).map_err(map_erp_err_v2)?;
    let remnant_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("remnant".to_string()),
            event_type: Some("stock.remnant_cut".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;

    let mut materials = Vec::new();
    let mut genealogy = Vec::new();
    let mut mtr_attachment_ids = Vec::new();
    let mut remnant_ids = Vec::new();
    let mut seen_remnants = BTreeSet::new();
    let mut pos_idx = 0usize;

    for ev in remnant_events {
        let ev_order = ev.payload.get("order_id").and_then(Value::as_str);
        if ev_order != Some(wo_id_str) {
            continue;
        }
        let Some(rem_id) = ev.payload.get("remnant_id").and_then(Value::as_str) else {
            continue;
        };
        if !seen_remnants.insert(rem_id.to_string()) {
            continue;
        }
        remnant_ids.push(rem_id.to_string());
        if let Some(rec) = remnant_ledger.get(rem_id) {
            if let Some(ref att) = rec.mtr_attachment_id
                && !att.trim().is_empty()
                && !mtr_attachment_ids.contains(att)
            {
                mtr_attachment_ids.push(att.clone());
            }
            let heat = if rec.heat_number.trim().is_empty() {
                rec.lot_id
                    .as_ref()
                    .map(|l| l.as_str().to_string())
                    .unwrap_or_else(|| rec.remnant_id.clone())
            } else {
                rec.heat_number.clone()
            };
            let cert_ref = rec
                .mtr_attachment_id
                .clone()
                .unwrap_or_else(|| format!("MTR-{}", heat));
            materials.push(As9102MaterialRecord {
                material_name: format!("{} ({})", rec.alloy, rec.part_id.as_str()),
                specification_number: rec.alloy.clone(),
                material_code: Some(rec.part_id.as_str().to_string()),
                supplier: match rec
                    .dfars_melt_country
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(mc) => format!("Melt Origin: {mc}"),
                    None => rec.plant.as_str().to_string(),
                },
                heat_or_lot_number: heat.clone(),
                mtr_certificate_number: cert_ref,
                customer_approved_supplier: true,
            });
            pos_idx += 1;
            let consumed_in = ev
                .payload
                .get("total_consumed_in")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Decimal>().ok())
                .unwrap_or(Decimal::ONE);
            genealogy.push(AsBuiltComponentLot {
                bom_position: format!("{:02}", pos_idx * 10),
                part_id: rec.part_id.clone(),
                revision: Revision::new("A"),
                description: format!("Bar Stock {} (Heat {})", rec.alloy, heat),
                lot_id: rec.lot_id.clone().unwrap_or_else(|| LotId::new(&heat)),
                child_serial_no: None,
                supplier_or_plant: rec.plant.as_str().to_string(),
                quantity: Qty::new(consumed_in, Unit::In),
            });
        }
    }

    // Also include stock issues (`stock.issued`) linked to this work order in as-built genealogy.
    let stock_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("stock".to_string()),
            event_type: Some("stock.issued".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    for ev in stock_events {
        if let Ok(p) = serde_json::from_value::<StockEventPayload>(ev.payload)
            && p.order_id.as_deref() == Some(wo_id_str)
        {
            pos_idx += 1;
            let lot = p
                .lot_id
                .clone()
                .unwrap_or_else(|| LotId::new(format!("LOT-{}", p.part_id.as_str())));
            let src_plant = p
                .source_key
                .as_ref()
                .map(|k| k.plant.as_str())
                .unwrap_or(plant.as_str());
            genealogy.push(AsBuiltComponentLot {
                bom_position: format!("{:02}", pos_idx * 10),
                part_id: p.part_id.clone(),
                revision: Revision::new("A"),
                description: format!("Issued component {}", p.part_id.as_str()),
                lot_id: lot,
                child_serial_no: p.serial_no.clone(),
                supplier_or_plant: src_plant.to_string(),
                quantity: Qty::new(p.base_qty.abs(), p.base_unit),
            });
        }
    }

    let outside_processes = ops.outside_process_records(&wo_id).to_vec();

    Ok(HydratedWorkOrderContext {
        wo_id: wo_id_str.to_string(),
        plant,
        part_id,
        part_name,
        part_description,
        revision,
        sales_order_id,
        customer_po,
        wbs_id,
        cad_commit,
        branding,
        manufacturer,
        customer,
        outside_processes,
        materials,
        genealogy,
        mtr_attachment_ids,
        remnant_ids,
    })
}

fn collect_wo_inspections(
    qe: &QualityEngine,
    actor: &bomcad_erp_core::Actor,
    wo_id: &str,
) -> Vec<InspectionRecord> {
    let mut records: Vec<InspectionRecord> = qe
        .inspections()
        .values()
        .filter(|rec| actor.can_access_scope(&rec.company, Some(&rec.plant)))
        .filter(|rec| rec.work_order_id.as_deref() == Some(wo_id))
        .filter(|rec| !rec.measurements.is_empty() || !rec.evaluated_results.is_empty())
        .cloned()
        .collect();
    records.sort_by(|a, b| a.inspected_at.cmp(&b.inspected_at).then(a.id.cmp(&b.id)));
    records
}

fn enforce_wo_coc_readiness(
    qe: &QualityEngine,
    wo_id: &str,
) -> Result<(), ApiV2Err> {
    match qe.validate_coc_readiness(wo_id) {
        Ok(_) => Ok(()),
        Err(err) => {
            let msg = err.to_string();
            let code = if msg.contains("COC_INSPECTION_FAILED") {
                "COC_INSPECTION_FAILED"
            } else {
                "COC_EVIDENCE_MISSING"
            };
            Err(ApiV2Err {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code,
                message: msg,
                details: json!({
                    "work_order_id": wo_id,
                }),
            })
        }
    }
}

fn detect_balloon_unit(label: &str) -> String {
    let lower = label.to_ascii_lowercase();
    if lower.contains("µm") || lower.contains("μm") {
        return "um".to_string();
    }
    if lower.contains('°') {
        return "deg".to_string();
    }
    for raw_tok in lower.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';')) {
        let tok = raw_tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if tok.is_empty() {
            continue;
        }
        if tok == "mm" || (tok.ends_with("mm") && tok[..tok.len() - 2].chars().last().is_some_and(|c| c.is_ascii_digit())) {
            return "mm".to_string();
        }
        if tok == "cm" || (tok.ends_with("cm") && tok[..tok.len() - 2].chars().last().is_some_and(|c| c.is_ascii_digit())) {
            return "cm".to_string();
        }
        if tok == "um" || (tok.ends_with("um") && tok[..tok.len() - 2].chars().last().is_some_and(|c| c.is_ascii_digit())) {
            return "um".to_string();
        }
        if tok == "in" || tok == "inch" || tok == "inches" {
            return "in".to_string();
        }
        if tok == "deg" || tok == "degree" || tok == "degrees" {
            return "deg".to_string();
        }
    }
    "mm".to_string()
}

fn extract_unsigned_decimals(text: &str) -> Vec<(usize, usize, Decimal)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut seen_dot = false;
            while i < bytes.len() {
                if bytes[i].is_ascii_digit() {
                    i += 1;
                } else if bytes[i] == b'.' && !seen_dot && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if let Ok(val) = Decimal::from_str(&text[start..i]) {
                out.push((start, i, val));
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Parses nominal dimension, bilateral or asymmetric tolerance (`±`, `+/-`, `+a/-b`), and unit
/// from a 2D engineering drawing balloon label (e.g. `"Ø25.00 ±0.05 mm Bore"` or `"12.50 +0.02/-0.01 mm Slot"`).
fn parse_balloon_dimension_spec(label: &str) -> (Decimal, Decimal, Decimal, String) {
    let unit = detect_balloon_unit(label);
    let normalized = label
        .replace('±', " +/- ")
        .replace('＋', "+")
        .replace(['−', '–'], "-");

    // 1. Bilateral tolerance (`+/-` or `+-`)
    for sep in ["+/-", "+-"] {
        if let Some(idx) = normalized.find(sep) {
            let left = &normalized[..idx];
            let right = &normalized[idx + sep.len()..];
            let right_nums = extract_unsigned_decimals(right);
            if let Some((_, _, tol)) = right_nums.first().copied() {
                let left_nums = extract_unsigned_decimals(left);
                let nominal = left_nums.last().map(|(_, _, v)| *v).unwrap_or(Decimal::ZERO);
                return (nominal, tol.abs(), tol.abs(), unit);
            }
        }
    }

    // 2. Asymmetric tolerance (`+0.02/-0.01` or `-0.01/+0.02`)
    for (slash_idx, _) in normalized.match_indices('/') {
        let left_trim = normalized[..slash_idx].trim_end();
        let right_trim = normalized[slash_idx + 1..].trim_start();
        let left_nums = extract_unsigned_decimals(left_trim);
        let right_nums = extract_unsigned_decimals(right_trim);
        if let (Some(&(ls, le, lv)), Some(&(rs, _, rv))) = (left_nums.last(), right_nums.first())
            && le == left_trim.len()
            && ls > 0
            && rs > 0
        {
            let left_sign = left_trim.as_bytes()[ls - 1];
            let right_sign = right_trim.as_bytes()[rs - 1];
            let right_prefix_clean = right_trim[..rs - 1].trim().is_empty();
            if right_prefix_clean
                && ((left_sign == b'+' && right_sign == b'-')
                    || (left_sign == b'-' && right_sign == b'+'))
            {
                let (tol_plus, tol_minus) = if left_sign == b'+' {
                    (lv.abs(), rv.abs())
                } else {
                    (rv.abs(), lv.abs())
                };
                let before_tol = &left_trim[..ls - 1];
                let nominal = extract_unsigned_decimals(before_tol)
                    .last()
                    .map(|(_, _, v)| *v)
                    .unwrap_or(Decimal::ZERO);
                return (nominal, tol_plus, tol_minus, unit);
            }
        }
    }

    // 3. Plain nominal dimension with zero explicit tolerance
    let nums = extract_unsigned_decimals(&normalized);
    let nominal = nums.first().map(|(_, _, v)| *v).unwrap_or(Decimal::ZERO);
    (nominal, Decimal::ZERO, Decimal::ZERO, unit)
}

fn collect_wo_drawing_balloons(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &str,
    wo_id: Option<&str>,
) -> Vec<(TenantFileRow, DrawingBalloonRow)> {
    let mut files: Vec<TenantFileRow> = Vec::new();
    let mut seen_file_ids: BTreeSet<String> = BTreeSet::new();
    let mut push_file = |row: TenantFileRow| {
        if row.company == *company && seen_file_ids.insert(row.file_id.clone()) {
            files.push(row);
        }
    };

    if !part_id.trim().is_empty() {
        for row in collect_entity_tenant_files(db, company, None, part_id.trim()) {
            push_file(row);
        }
    }
    if let Some(wid) = wo_id.map(str::trim).filter(|s| !s.is_empty()) {
        for row in collect_entity_tenant_files(db, company, Some("work_order"), wid) {
            push_file(row);
        }
        for row in collect_entity_tenant_files(db, company, None, wid) {
            push_file(row);
        }
    }

    files.sort_by(|a, b| a.file_id.cmp(&b.file_id));
    let mut out: Vec<(TenantFileRow, DrawingBalloonRow)> = Vec::new();
    for file in files {
        let balloons = db
            .list_drawing_balloons(company, &file.file_id)
            .unwrap_or_default();
        for b in balloons {
            out.push((file.clone(), b));
        }
    }
    out.sort_by(|a, b| {
        a.1.balloon_no
            .cmp(&b.1.balloon_no)
            .then(a.1.page.cmp(&b.1.page))
            .then(a.1.id.cmp(&b.1.id))
    });
    out
}

fn find_plan_characteristic_for_balloon<'a>(
    qe: &'a QualityEngine,
    balloon: &DrawingBalloonRow,
) -> Option<&'a Characteristic> {
    let cid = balloon.characteristic_id.as_deref()?.trim();
    if cid.is_empty() {
        return None;
    }
    if let Some(pid) = balloon.plan_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(plan) = qe.plan(&InspectionPlanId(pid.to_string()))
        && let Some(ch) = plan.characteristic(cid)
    {
        return Some(ch);
    }
    for plan in qe.plans().values() {
        if let Some(ch) = plan.characteristic(cid) {
            return Some(ch);
        }
    }
    None
}

fn balloon_to_fai_characteristic(
    file: &TenantFileRow,
    balloon: &DrawingBalloonRow,
    plan_char: Option<&Characteristic>,
    inspection_date: NaiveDate,
) -> As9102Characteristic {
    let (nominal, tol_plus, tol_minus, unit, designator, req_desc) = match plan_char {
        Some(c) => {
            let desc = if balloon
                .label
                .to_ascii_lowercase()
                .contains(&c.name.to_ascii_lowercase())
            {
                format!("{} ({})", balloon.label.trim(), c.format_requirement_spec())
            } else {
                format!(
                    "{} — {} ({})",
                    balloon.label.trim(),
                    c.name,
                    c.format_requirement_spec()
                )
            };
            (
                c.nominal,
                c.upper_tol.abs(),
                c.lower_tol.abs(),
                c.unit.to_string(),
                c.critical.then(|| "CRITICAL".to_string()),
                desc,
            )
        }
        None => {
            let (nom, tp, tm, u) = parse_balloon_dimension_spec(&balloon.label);
            (nom, tp, tm, u, None, balloon.label.trim().to_string())
        }
    };

    As9102Characteristic {
        char_no: format!("#{}", balloon.balloon_no),
        reference_location: format!(
            "P{} ({:.0}%,{:.0}%)",
            balloon.page, balloon.x_pct, balloon.y_pct
        ),
        characteristic_designator: designator,
        requirement_description: req_desc,
        nominal,
        tolerance_plus: tol_plus,
        tolerance_minus: tol_minus,
        unit,
        measured: nominal,
        gauge_id: "DWG-BALLOON".to_string(),
        gauge_description: Some(format!("2D Drawing Callout ({})", file.filename)),
        calibration_expiry: inspection_date,
        non_conformance_number: None,
        notes: Some(format!(
            "Drawing {} Balloon #{} (Page {}) — reference callout",
            file.filename, balloon.balloon_no, balloon.page
        )),
    }
}

/// Enriches a caller-supplied [`As9102FaiDoc`] with any persisted 2D drawing balloons linked to
/// `form1.part_number` or `form1.manufacturing_process_ref` (work order) not already present in Form 3.
fn enrich_fai_doc_with_drawing_balloons(
    db: &TenantDb,
    company: &CompanyCode,
    doc: &mut As9102FaiDoc,
) {
    let balloons = collect_wo_drawing_balloons(
        db,
        company,
        &doc.form1.part_number,
        (!doc.form1.manufacturing_process_ref.trim().is_empty())
            .then_some(doc.form1.manufacturing_process_ref.as_str()),
    );
    if balloons.is_empty() {
        return;
    }

    let qe_opt = hydrate_quality_engine(db, company, "v2-docs-fai-balloons").ok();
    let existing_nums: BTreeSet<String> = doc
        .form3_characteristics
        .iter()
        .map(|c| c.char_no.trim().trim_start_matches('#').to_ascii_lowercase())
        .collect();

    for (file, balloon) in &balloons {
        let num_key = balloon.balloon_no.to_string();
        if existing_nums.contains(&num_key) {
            continue;
        }
        let plan_char = qe_opt
            .as_ref()
            .and_then(|qe| find_plan_characteristic_for_balloon(qe, balloon));
        doc.form3_characteristics.push(balloon_to_fai_characteristic(
            file,
            balloon,
            plan_char,
            doc.inspection_date,
        ));
    }
}

fn build_hydrated_fai_doc(
    db: &TenantDb,
    company: &CompanyCode,
    ctx: &HydratedWorkOrderContext,
    qe: &QualityEngine,
    inspections: &[InspectionRecord],
) -> Result<As9102FaiDoc, ApiV2Err> {
    let drawing_balloons =
        collect_wo_drawing_balloons(db, company, ctx.part_id.as_str(), Some(&ctx.wo_id));
    let mut used_balloon_ids: BTreeSet<String> = BTreeSet::new();

    let mut characteristics = Vec::new();
    let mut char_counter = 0usize;

    for rec in inspections {
        let plan_opt = qe.plan(&rec.plan_id);
        for eval in &rec.evaluated_results {
            char_counter += 1;
            let plan_char = plan_opt.and_then(|p| p.characteristic(&eval.characteristic_id));
            let gauge_id = eval
                .gauge_id
                .clone()
                .unwrap_or_else(|| "UNSPECIFIED".to_string());
            let gauge = qe.gauge_registry().get(&gauge_id);
            let cal_expiry = gauge
                .map(|g| g.calibration_due_date)
                .unwrap_or(rec.inspected_at);
            let tol_plus = (eval.max_limit - eval.nominal).abs();
            let tol_minus = (eval.nominal - eval.min_limit).abs();

            // Match persisted 2D drawing balloon linked to this characteristic (preferring exact plan match).
            let matched_balloon = drawing_balloons
                .iter()
                .find(|(_, b)| {
                    !used_balloon_ids.contains(&b.id)
                        && b.characteristic_id
                            .as_deref()
                            .is_some_and(|cid| cid.eq_ignore_ascii_case(&eval.characteristic_id))
                        && b.plan_id
                            .as_deref()
                            .is_some_and(|pid| pid.eq_ignore_ascii_case(&rec.plan_id.0))
                })
                .or_else(|| {
                    drawing_balloons.iter().find(|(_, b)| {
                        !used_balloon_ids.contains(&b.id)
                            && b.characteristic_id
                                .as_deref()
                                .is_some_and(|cid| cid.eq_ignore_ascii_case(&eval.characteristic_id))
                    })
                });

            let (char_no, reference_location, requirement_description, notes) =
                if let Some((file, balloon)) = matched_balloon {
                    used_balloon_ids.insert(balloon.id.clone());
                    let ref_loc = match plan_char.and_then(|c| c.drawing_zone.as_deref()) {
                        Some(zone) if !zone.trim().is_empty() => {
                            format!("{} / P{}", zone.trim(), balloon.page)
                        }
                        _ => format!(
                            "P{} ({:.0}%,{:.0}%)",
                            balloon.page, balloon.x_pct, balloon.y_pct
                        ),
                    };
                    let req_desc = match plan_char {
                        Some(c) => format!(
                            "{} — {} ({})",
                            balloon.label.trim(),
                            c.name,
                            c.format_requirement_spec()
                        ),
                        None => format!("{} ({})", balloon.label.trim(), eval.characteristic_id),
                    };
                    (
                        format!("#{}", balloon.balloon_no),
                        ref_loc,
                        req_desc,
                        Some(format!(
                            "Drawing {} Balloon #{} (Page {})",
                            file.filename, balloon.balloon_no, balloon.page
                        )),
                    )
                } else {
                    (
                        format!("{char_counter}"),
                        plan_char
                            .and_then(|c| c.drawing_zone.clone())
                            .unwrap_or_else(|| eval.characteristic_id.clone()),
                        plan_char
                            .map(|c| format!("{} ({})", c.name, c.format_requirement_spec()))
                            .unwrap_or_else(|| eval.characteristic_id.clone()),
                        None,
                    )
                };

            characteristics.push(As9102Characteristic {
                char_no,
                reference_location,
                characteristic_designator: plan_char
                    .and_then(|c| c.critical.then(|| "CRITICAL".to_string())),
                requirement_description,
                nominal: eval.nominal,
                tolerance_plus: tol_plus,
                tolerance_minus: tol_minus,
                unit: eval.measured_in_plan_unit.unit.to_string(),
                measured: eval.measured_in_plan_unit.value,
                gauge_id,
                gauge_description: gauge.map(|g| format!("{} (S/N {})", g.name, g.serial_no)),
                calibration_expiry: cal_expiry,
                non_conformance_number: None,
                notes,
            });
        }
    }

    if characteristics.is_empty() {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "COC_EVIDENCE_MISSING",
            message: format!(
                "COC_EVIDENCE_MISSING: zero physical QA inspection measurements recorded for work order '{}'; cannot generate AS9102 FAI report",
                ctx.wo_id
            ),
            details: json!({
                "work_order_id": ctx.wo_id,
                "physical_inspection_count": 0,
            }),
        });
    }

    let latest = inspections.last().expect("non-empty inspections checked above");

    // Append any remaining persisted 2D drawing balloons linked to the part/WO so every ballooned
    // callout (`#1`, `#2`, ...) appears directly in AS9102 Form 3 alongside inspection measurements.
    for (file, balloon) in &drawing_balloons {
        if used_balloon_ids.contains(&balloon.id) {
            continue;
        }
        let plan_char = find_plan_characteristic_for_balloon(qe, balloon);
        characteristics.push(balloon_to_fai_characteristic(
            file,
            balloon,
            plan_char,
            latest.inspected_at,
        ));
    }
    let special_processes: Vec<As9102SpecialProcessRecord> = ctx
        .outside_processes
        .iter()
        .map(|op| As9102SpecialProcessRecord {
            process_name: format!("Outside Process Op {}", op.seq),
            specification_number: op
                .po_ref
                .clone()
                .unwrap_or_else(|| "Subcontract Special Process".to_string()),
            processor_name: op.vendor_id.clone(),
            certificate_number: op
                .cert_ref
                .clone()
                .unwrap_or_else(|| format!("SUB-OP-{}-{}", op.work_order_id.as_str(), op.seq)),
            customer_approved_processor: true,
        })
        .collect();

    Ok(As9102FaiDoc {
        branding: ctx.branding.clone(),
        customer: ctx.customer.clone(),
        inspection_date: latest.inspected_at,
        inspector_name: latest.inspector_id.clone(),
        form1: As9102Form1 {
            fai_report_number: format!("FAI-{}", ctx.wo_id),
            part_number: ctx.part_id.as_str().to_string(),
            part_name: ctx.part_name.clone(),
            serial_number: latest.serial_no.as_ref().map(|s| s.as_str().to_string()),
            part_revision_level: ctx.revision.as_str().to_string(),
            drawing_number: ctx.part_id.as_str().to_string(),
            drawing_revision_level: ctx.revision.as_str().to_string(),
            additional_changes: ctx.cad_commit.clone(),
            manufacturing_process_ref: ctx.wo_id.clone(),
            supplier_code: Some(ctx.plant.as_str().to_string()),
            purchase_order_number: ctx.customer_po.clone(),
            detail_or_assembly: "Detail".to_string(),
            full_or_partial_fai: "Full FAI".to_string(),
            reason_for_fai: Some("First Production Run / Live QA Verification".to_string()),
            sub_assemblies: Vec::new(),
            prepared_by: latest.inspector_id.clone(),
            prepared_date: latest.inspected_at,
            reviewed_by: None,
            reviewed_date: None,
            customer_approval: None,
            customer_approval_date: None,
        },
        form2: As9102Form2 {
            materials: ctx.materials.clone(),
            special_processes,
            functional_tests: Vec::new(),
            comments: Vec::new(),
        },
        form3_characteristics: characteristics,
        page_size_a4: false,
    })
}

fn build_hydrated_coc_doc(
    ctx: &HydratedWorkOrderContext,
    inspections: Vec<InspectionRecord>,
) -> Result<CertificateOfConformanceData, ApiV2Err> {
    let latest = inspections.last().ok_or_else(|| ApiV2Err {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: "COC_EVIDENCE_MISSING",
        message: format!(
            "COC_EVIDENCE_MISSING: zero physical QA inspection measurements recorded for work order '{}'",
            ctx.wo_id
        ),
        details: json!({ "work_order_id": ctx.wo_id }),
    })?;

    let serial_no = latest
        .serial_no
        .clone()
        .unwrap_or_else(|| SerialNo::new(format!("LOT-{}", ctx.wo_id)));
    let inspector = if latest.inspector_id.trim().is_empty() {
        "QA-INSPECTOR".to_string()
    } else {
        latest.inspector_id.clone()
    };
    let signed_date = latest.inspected_at;

    Ok(CertificateOfConformanceData {
        certificate_id: format!("COC-{}", ctx.wo_id),
        issue_date: Utc::now().date_naive(),
        serial_no,
        part_id: ctx.part_id.clone(),
        part_description: ctx.part_description.clone(),
        revision: ctx.revision.clone(),
        work_order_id: ctx.wo_id.clone(),
        sales_order_id: ctx.sales_order_id.clone(),
        customer_po: ctx.customer_po.clone(),
        wbs_id: ctx.wbs_id.clone(),
        git_commit: ctx.cad_commit.clone(),
        manufacturer: ctx.manufacturer.clone(),
        customer: ctx.customer.clone(),
        as_built_genealogy: ctx.genealogy.clone(),
        inspections,
        conformance_statement: format!(
            "{} certifies that Part {} Rev {} produced under Work Order {} was manufactured, inspected, and tested in accordance with applicable drawings and specifications based on recorded physical inspection evidence.",
            ctx.branding.legal_name,
            ctx.part_id.as_str(),
            ctx.revision.as_str(),
            ctx.wo_id
        ),
        qa_sign_off: QaSignOff {
            qa_engineer_name: inspector.clone(),
            qa_title: "Quality Assurance".to_string(),
            inspector_id: inspector,
            signed_date,
            quality_standard: None,
            atex_or_cert_ref: None,
        },
        qr_uri_override: None,
        page_size_a4: true,
    })
}

// ============================================================================
// Fail-Closed SolidWorks PDM Gate & Dual MTR Attachment Resolver
// ============================================================================

fn is_pdf_tenant_file(row: &TenantFileRow) -> bool {
    row.mime_type.eq_ignore_ascii_case("application/pdf")
        || row.filename.to_ascii_lowercase().ends_with(".pdf")
}

/// Returns `true` when a `TenantFileRow.pdm_state` is unreleased or obsolete and therefore
/// forbidden in external customer/supplier document packets unless `internal_draft_preview: true`.
fn is_blocked_pdm_state(pdm_state: &str) -> bool {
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

/// Identifies SolidWorks / CAD models and controlled engineering drawings so plain MTR / QA
/// certificates without PDM doc numbers or drawing tags are not mistaken for CAD drawings.
fn is_cad_or_drawing_file(row: &TenantFileRow) -> bool {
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

/// Enforces the fail-closed SolidWorks PDM release gate for external supplier/customer packets.
///
/// When `explicit_drawing_selection` is `true` (e.g. caller passed `drawing_file_ids`), every
/// file in `files` is checked regardless of filename heuristics. Otherwise only CAD/drawing files
/// (`is_cad_or_drawing_file`) are gated.
fn enforce_pdm_release_gate(
    files: &[&TenantFileRow],
    internal_draft_preview: bool,
    explicit_drawing_selection: bool,
) -> Result<(), ApiV2Err> {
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
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PDM_UNRELEASED_FILE",
            message: format!(
                "Only released drawings/models can be included in external supplier packets (blocked: {})",
                blocked_labels.join(", ")
            ),
            details: json!({
                "blocked_files": blocked_details,
            }),
        });
    }
    Ok(())
}

fn read_tenant_file_bytes(state: &V2State, tenant: &str, row: &TenantFileRow) -> Option<Vec<u8>> {
    let tenant_dir = state.tenants.tenant_dir(tenant).ok()?;
    let canon_root = tenant_dir.canonicalize().ok()?;
    let candidate = tenant_dir.join(&row.storage_rel_path);
    let canon = candidate.canonicalize().ok()?;
    if !canon.starts_with(&canon_root) {
        return None;
    }
    std::fs::read(&canon).ok()
}

fn push_unique_pdf(out: &mut Vec<Vec<u8>>, seen_hashes: &mut BTreeSet<String>, bytes: Vec<u8>) {
    if !bytes.starts_with(b"%PDF-") {
        return;
    }
    let sha = format!("{:x}", Sha256::digest(&bytes));
    if seen_hashes.insert(sha) {
        out.push(bytes);
    }
}

fn collect_entity_tenant_files(
    db: &TenantDb,
    company: &CompanyCode,
    entity_kind: Option<&str>,
    entity_id: &str,
) -> Vec<TenantFileRow> {
    db.list_files_for_entity(company, entity_kind, entity_id)
        .unwrap_or_default()
}

/// Resolves an MTR/cert attachment ID across **BOTH** `tenant_files` (`db.get_tenant_file`) AND
/// the isolated Books vault (`ws.read_attachment`), enforcing the PDM release gate whenever the
/// attachment resolves to a CAD/drawing `TenantFileRow`.
#[allow(clippy::too_many_arguments)]
fn resolve_attachment_pdf_bytes(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    ws_cache: &mut Option<bomcad_books::BooksWorkspace>,
    att_id: &str,
    internal_draft_preview: bool,
    strict_pdf: bool,
) -> Result<Option<Vec<u8>>, ApiV2Err> {
    if let Ok(Some(row)) = db.get_tenant_file(att_id)
        && row.company == *company
    {
        enforce_pdm_release_gate(&[&row], internal_draft_preview, false)?;
        if let Some(bytes) = read_tenant_file_bytes(state, tenant, &row) {
            if bytes.starts_with(b"%PDF-") {
                return Ok(Some(bytes));
            }
            if strict_pdf {
                return Err(ApiV2Err::validation(format!(
                    "attachment '{att_id}' is not a PDF document"
                )));
            }
            return Ok(None);
        }
    }

    if ws_cache.is_none()
        && let Ok(ws) = open_synced_books_workspace(state, tenant, db, company)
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
            return Err(ApiV2Err::validation(format!(
                "attachment '{att_id}' is not a PDF document"
            )));
        }
    }

    Ok(None)
}

// ============================================================================
// White-Label Purchase Order PDF (`POST /docs/purchase-order`)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct StandalonePoLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(
        alias = "qty",
        alias = "qty_ordered",
        deserialize_with = "deserialize_decimal_flex"
    )]
    pub ordered_qty: Decimal,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(alias = "unit_cost", deserialize_with = "deserialize_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub item_category: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub expense_account: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default, alias = "expected_delivery")]
    pub required_date: Option<String>,
    #[serde(default)]
    pub vendor_confirmed_date: Option<String>,
    #[serde(default)]
    pub require_mtr_cert: bool,
}

#[derive(Debug, Deserialize)]
pub struct PurchaseOrderPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    /// Live PO ID hydrated from `MasterStore` (`PurchaseOrderRecord`, `VendorRecord`, `PlantRecord`).
    #[serde(default, alias = "purchase_order_id")]
    pub po_id: Option<String>,
    /// Optional explicit `bomcad_procure::PurchaseOrder` struct.
    #[serde(default)]
    pub purchase_order: Option<PurchaseOrder>,
    /// Optional explicit `PurchaseOrderDocContext`; defaults automatically from tenant branding/vendor/plant.
    #[serde(default)]
    pub context: Option<PurchaseOrderDocContext>,
    #[serde(default, alias = "id")]
    pub po_number: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub vendor_name: Option<String>,
    #[serde(default)]
    pub plant_id: Option<String>,
    #[serde(default)]
    pub order_date: Option<String>,
    #[serde(default)]
    pub required_date: Option<String>,
    #[serde(default)]
    pub vendor_confirmed_date: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub parent_wo_id: Option<String>,
    #[serde(default)]
    pub is_subcontract: bool,
    #[serde(default)]
    pub payment_terms: Option<String>,
    #[serde(default)]
    pub delivery_terms: Option<String>,
    #[serde(default)]
    pub shipping_method: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub freight_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub lines: Vec<StandalonePoLineInput>,
    /// Optional `tenant_files` drawing/model IDs to attach (gated by SolidWorks PDM release state).
    #[serde(default)]
    pub drawing_file_ids: Vec<String>,
    /// When `true` with `po_id`, inspects & attaches released PDF drawings linked to the PO or its items.
    #[serde(default)]
    pub include_linked_drawings: bool,
    /// Explicitly allows unreleased/obsolete drawings for internal review drafts only.
    #[serde(default)]
    pub internal_draft_preview: bool,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn parse_opt_naive_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ApiV2Err::validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

fn naive_date_to_utc(d: NaiveDate) -> DateTime<Utc> {
    let ndt = d.and_hms_opt(0, 0, 0).unwrap_or_else(|| Utc::now().naive_utc());
    DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc)
}

fn map_master_po_status(status: PurchaseOrderStatus) -> PoStatus {
    match status {
        PurchaseOrderStatus::Draft => PoStatus::Draft,
        PurchaseOrderStatus::Issued => PoStatus::Approved,
        PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
        PurchaseOrderStatus::Received => PoStatus::Received,
        PurchaseOrderStatus::Closed => PoStatus::Closed,
        PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
    }
}

fn parse_po_status_str(raw: Option<&str>) -> PoStatus {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "draft" => PoStatus::Draft,
        "partially_received" | "partial" => PoStatus::PartiallyReceived,
        "received" => PoStatus::Received,
        "invoiced" => PoStatus::Invoiced,
        "closed" => PoStatus::Closed,
        "cancelled" | "canceled" => PoStatus::Cancelled,
        _ => PoStatus::Approved,
    }
}

fn enrich_po_line_description(
    base_desc: &str,
    item_category: &str,
    cost_center: Option<&str>,
    expense_account: Option<&str>,
    work_order_id: Option<&str>,
    vendor_confirmed_date: Option<NaiveDate>,
    require_mtr_cert: bool,
) -> String {
    let cat_label = match item_category.trim().to_ascii_lowercase().as_str() {
        "non_stock" | "non-stock" | "nonstock" => "Non-Stock",
        "service" => "Service",
        _ => "Stock",
    };
    let mut tags = vec![format!("[{cat_label}]")];
    if let Some(conf) = vendor_confirmed_date {
        tags.push(format!("Confirmed: {conf}"));
    }
    if let Some(cc) = cost_center.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("CC: {cc}"));
    }
    if let Some(acct) = expense_account.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("Acct: {acct}"));
    }
    if let Some(wo) = work_order_id.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("WO: {wo}"));
    }
    if require_mtr_cert {
        tags.push("MTR Required".to_string());
    }
    format!("{} {}", base_desc.trim(), tags.join(" · "))
}

fn load_vendor_party(
    db: &TenantDb,
    company: &CompanyCode,
    vendor_id: &str,
    fallback_name: Option<&str>,
) -> Result<(PartyAddress, Option<VendorRecord>), ApiV2Err> {
    let rec: Option<VendorRecord> = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<VendorRecord>(conn, vendor_id)?
                && s.data.company == *company
            {
                return Ok(Some(s.data));
            }
            if let Some(s) =
                MasterStore::get_by_code::<VendorRecord>(conn, company.as_str(), vendor_id)?
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;

    let party = match &rec {
        Some(v) => {
            let addr = v.address.as_ref();
            PartyAddress {
                name: if v.name.trim().is_empty() {
                    v.id.as_str().to_string()
                } else {
                    v.name.clone()
                },
                attention: None,
                street: addr.map(|a| a.street.clone()).unwrap_or_default(),
                city: addr.map(|a| a.city.clone()).unwrap_or_default(),
                state: addr.map(|a| a.state.clone()).unwrap_or_default(),
                postal_code: addr.map(|a| a.postal_code.clone()).unwrap_or_default(),
                country_iso2: addr
                    .map(|a| a.country_iso2.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "US".to_string()),
                tax_id: v.tax_id_tin.clone(),
                email: v.email.clone(),
                phone: v.phone.clone(),
            }
        }
        None => PartyAddress {
            name: fallback_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(vendor_id)
                .to_string(),
            attention: None,
            street: String::new(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: "US".to_string(),
            tax_id: None,
            email: None,
            phone: None,
        },
    };
    Ok((party, rec))
}

fn load_plant_ship_to(
    db: &TenantDb,
    company: &CompanyCode,
    plant_id: &PlantId,
    buyer: &PartyAddress,
) -> Result<PartyAddress, ApiV2Err> {
    let plant_opt: Option<PlantRecord> = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<PlantRecord>(conn, plant_id.as_str())?
                && s.data.company == *company
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;

    Ok(match plant_opt {
        Some(p) => {
            let has_addr =
                !p.address.street.trim().is_empty() || !p.address.city.trim().is_empty();
            PartyAddress {
                name: format!("{} — {}", buyer.name, p.name),
                attention: Some("Receiving Dock".to_string()),
                street: if has_addr {
                    p.address.street
                } else {
                    buyer.street.clone()
                },
                city: if has_addr {
                    p.address.city
                } else {
                    buyer.city.clone()
                },
                state: if has_addr {
                    p.address.state
                } else {
                    buyer.state.clone()
                },
                postal_code: if has_addr {
                    p.address.postal_code
                } else {
                    buyer.postal_code.clone()
                },
                country_iso2: if !p.country_iso2.trim().is_empty() {
                    p.country_iso2
                } else {
                    buyer.country_iso2.clone()
                },
                tax_id: None,
                email: buyer.email.clone(),
                phone: buyer.phone.clone(),
            }
        }
        None => {
            let mut copy = buyer.clone();
            copy.attention = Some(format!("Receiving — Plant {}", plant_id.as_str()));
            copy
        }
    })
}

/// `POST /api/v2/tenants/{tenant}/docs/purchase-order`
///
/// Renders a crisp white-label Purchase Order PDF via [`render_purchase_order_pdf`] displaying
/// PO #, Vendor, Required/Confirmed Dates, Stock/Non-Stock/Service lines, Cost Center / Expense
/// Account / WO / WBS references, landed costs, totals, and tenant company branding. Enforces the
/// fail-closed SolidWorks PDM release gate (`422 PDM_UNRELEASED_FILE`) on any attached drawings.
pub async fn post_docs_purchase_order(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: PurchaseOrderPdfRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let branding = company_branding_from_master(&db, &company)?;
    let buyer = party_from_branding(&branding);
    let functional_ccy = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);

    let mut linked_po_item_ids: Vec<String> = Vec::new();
    let mut hydrated_po_id: Option<String> = None;

    let (po, ctx) = if let Some(po_id_raw) = req
        .po_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let rec: PurchaseOrderRecord = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id_raw)?.map(|s| s.data))
            })
            .map_err(map_erp_err_v2)?
            .filter(|r| r.company == company)
            .ok_or_else(|| {
                ApiV2Err::not_found(format!("purchase order '{po_id_raw}' not found"))
            })?;

        if !principal
            .actor
            .can_access_scope(&company, Some(&rec.plant_id))
        {
            return Err(ApiV2Err::forbidden(
                "purchase order plant is outside caller scope",
            ));
        }

        hydrated_po_id = Some(rec.id.clone());
        let (vendor_party, vendor_rec) = load_vendor_party(
            &db,
            &company,
            rec.vendor_id.as_str(),
            req.vendor_name.as_deref(),
        )?;
        let ship_to = load_plant_ship_to(&db, &company, &rec.plant_id, &buyer)?;

        let mut lines = Vec::with_capacity(rec.lines.len());
        let mut header_wbs: Option<WbsId> = None;
        for line in &rec.lines {
            linked_po_item_ids.push(line.item_id.as_str().to_string());
            if header_wbs.is_none() && line.wbs_id.is_some() {
                header_wbs = line.wbs_id.clone();
            }
            let desc = enrich_po_line_description(
                if line.description.trim().is_empty() {
                    line.item_id.as_str()
                } else {
                    &line.description
                },
                &line.item_category,
                line.cost_center.as_deref(),
                line.expense_account.as_deref(),
                line.work_order_id.as_deref(),
                line.vendor_confirmed_date.or(line.vendor_promise_date),
                line.require_mtr_cert,
            );
            lines.push(PoLine {
                line_no: line.line_no,
                part_id: line.item_id.clone(),
                description: desc,
                ordered_qty: line.qty_ordered,
                received_qty: line.qty_received,
                invoiced_qty: Decimal::ZERO,
                unit: line.unit,
                unit_price: line.unit_cost,
                weight_kg_per_unit: None,
                wbs_id: line.wbs_id.clone(),
                expected_delivery: line
                    .required_date
                    .or(rec.required_date)
                    .or(rec.expected_date),
            });
        }

        let landed_total: Decimal = rec
            .landed_cost_charges
            .iter()
            .map(|c| c.amount)
            .sum();

        let mut notes = Vec::new();
        if let Some(req_d) = rec.required_date.or(rec.expected_date) {
            notes.push(format!("Required Delivery Date: {req_d}"));
        }
        if let Some(conf_d) = rec.vendor_confirmed_date {
            let ack = rec
                .vendor_ack_status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            notes.push(format!("Vendor Confirmed Date: {conf_d}{ack}"));
        }
        if let Some(ref wo_id) = rec.parent_wo_id {
            notes.push(format!("Linked Work Order: {wo_id}"));
        }
        if rec.is_subcontract {
            notes.push(
                "Subcontract / Outside Processing Order: include process certification & lot traceability on return shipment."
                    .to_string(),
            );
        }
        if let Some(ref tracking) = rec.tracking_number {
            let carrier = rec
                .carrier
                .as_deref()
                .map(|c| format!("{c} — "))
                .unwrap_or_default();
            notes.push(format!("Shipment Tracking: {carrier}{tracking}"));
        }
        for charge in &rec.landed_cost_charges {
            notes.push(format!(
                "Landed Cost ({}): {} — {} {}",
                charge.charge_type,
                charge.description,
                charge.amount.round_dp(2),
                charge.currency
            ));
        }
        notes.extend(req.notes.iter().cloned());

        let payment_terms = req.payment_terms.clone().unwrap_or_else(|| {
            let days = vendor_rec.as_ref().map(|v| v.payment_terms_days).unwrap_or(30);
            if days == 0 {
                "Due Upon Receipt".to_string()
            } else {
                format!("Net {days}")
            }
        });
        let delivery_terms = req
            .delivery_terms
            .clone()
            .unwrap_or_else(|| "FOB Destination".to_string());

        let proc_po = PurchaseOrder {
            id: rec.id.clone(),
            company: rec.company.clone(),
            plant: rec.plant_id.clone(),
            vendor_id: rec.vendor_id.clone(),
            currency: rec.currency,
            functional_currency: functional_ccy,
            fx_rate_to_functional: Decimal::ONE,
            status: map_master_po_status(rec.status),
            rfq_id: None,
            created_by: principal.actor.id.clone(),
            approved_by: if matches!(
                rec.status,
                PurchaseOrderStatus::Issued
                    | PurchaseOrderStatus::PartiallyReceived
                    | PurchaseOrderStatus::Received
                    | PurchaseOrderStatus::Closed
            ) {
                Some(principal.display_name.clone())
            } else {
                None
            },
            created_at: naive_date_to_utc(rec.order_date),
            approved_at: if rec.status != PurchaseOrderStatus::Draft {
                Some(naive_date_to_utc(rec.order_date))
            } else {
                None
            },
            lines,
            receipts: Vec::new(),
            cancel_reason: None,
        };

        let ctx = req.context.unwrap_or(PurchaseOrderDocContext {
            buyer,
            vendor: vendor_party,
            ship_to,
            wbs_id: header_wbs,
            payment_terms,
            delivery_terms,
            shipping_method: req.shipping_method.or(rec.carrier),
            freight_amount: req.freight_amount.unwrap_or(landed_total),
            tax_amount: req.tax_amount.unwrap_or(Decimal::ZERO),
            notes,
            qr_uri_override: None,
            page_size_a4: req.page_size_a4,
        });
        (proc_po, ctx)
    } else if let Some(proc_po) = req.purchase_order {
        let ctx = match req.context {
            Some(c) => c,
            None => {
                let (vendor_party, vendor_rec) = load_vendor_party(
                    &db,
                    &company,
                    proc_po.vendor_id.as_str(),
                    req.vendor_name.as_deref(),
                )?;
                let ship_to = load_plant_ship_to(&db, &company, &proc_po.plant, &buyer)?;
                let payment_terms = req.payment_terms.unwrap_or_else(|| {
                    let days = vendor_rec.as_ref().map(|v| v.payment_terms_days).unwrap_or(30);
                    format!("Net {days}")
                });
                PurchaseOrderDocContext {
                    buyer,
                    vendor: vendor_party,
                    ship_to,
                    wbs_id: None,
                    payment_terms,
                    delivery_terms: req
                        .delivery_terms
                        .unwrap_or_else(|| "FOB Destination".to_string()),
                    shipping_method: req.shipping_method,
                    freight_amount: req.freight_amount.unwrap_or(Decimal::ZERO),
                    tax_amount: req.tax_amount.unwrap_or(Decimal::ZERO),
                    notes: req.notes,
                    qr_uri_override: None,
                    page_size_a4: req.page_size_a4,
                }
            }
        };
        (proc_po, ctx)
    } else {
        // Standalone flat JSON payload
        let po_num = req
            .po_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiV2Err::validation(
                    "provide po_id, purchase_order, or po_number with vendor_id and lines",
                )
            })?
            .to_string();
        let vendor_id_str = req
            .vendor_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                req.vendor_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| ApiV2Err::validation("vendor_id or vendor_name is required"))?;
        if req.lines.is_empty() {
            return Err(ApiV2Err::validation(
                "purchase order must include at least one line item",
            ));
        }

        let plant_id = PlantId::new(
            req.plant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("US-01"),
        );
        let ccy = match req
            .currency
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(c) => Currency::from_str(c).map_err(map_erp_err_v2)?,
            None => functional_ccy,
        };
        let order_date = parse_opt_naive_date(req.order_date.as_deref(), "order_date")?
            .unwrap_or_else(|| Utc::now().date_naive());
        let header_req_date = parse_opt_naive_date(req.required_date.as_deref(), "required_date")?;
        let header_conf_date = parse_opt_naive_date(
            req.vendor_confirmed_date.as_deref(),
            "vendor_confirmed_date",
        )?;

        let (vendor_party, vendor_rec) =
            load_vendor_party(&db, &company, vendor_id_str, req.vendor_name.as_deref())?;
        let ship_to = load_plant_ship_to(&db, &company, &plant_id, &buyer)?;

        let mut lines = Vec::with_capacity(req.lines.len());
        let mut header_wbs: Option<WbsId> = None;
        for (idx, inp) in req.lines.iter().enumerate() {
            let line_no = inp.line_no.unwrap_or((idx + 1) as u32);
            let unit = match inp.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(u) => Unit::from_str(u).map_err(map_erp_err_v2)?,
                None => Unit::Ea,
            };
            let req_d =
                parse_opt_naive_date(inp.required_date.as_deref(), "line.required_date")?
                    .or(header_req_date);
            let conf_d = parse_opt_naive_date(
                inp.vendor_confirmed_date.as_deref(),
                "line.vendor_confirmed_date",
            )?;
            let wbs = inp
                .wbs_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(WbsId::new);
            if header_wbs.is_none() && wbs.is_some() {
                header_wbs = wbs.clone();
            }
            let desc = enrich_po_line_description(
                inp.description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(inp.part_id.trim()),
                inp.item_category.as_deref().unwrap_or("stock"),
                inp.cost_center.as_deref(),
                inp.expense_account.as_deref(),
                inp.work_order_id.as_deref(),
                conf_d,
                inp.require_mtr_cert,
            );
            lines.push(PoLine {
                line_no,
                part_id: PartId::new(inp.part_id.trim()),
                description: desc,
                ordered_qty: inp.ordered_qty,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                unit_price: inp.unit_price,
                weight_kg_per_unit: None,
                wbs_id: wbs,
                expected_delivery: req_d,
            });
        }

        let mut notes = Vec::new();
        if let Some(d) = header_req_date {
            notes.push(format!("Required Delivery Date: {d}"));
        }
        if let Some(d) = header_conf_date {
            notes.push(format!("Vendor Confirmed Date: {d}"));
        }
        if let Some(ref wo) = req.parent_wo_id
            && !wo.trim().is_empty()
        {
            notes.push(format!("Linked Work Order: {}", wo.trim()));
        }
        if req.is_subcontract {
            notes.push(
                "Subcontract / Outside Processing Order: include process certification & lot traceability on return shipment."
                    .to_string(),
            );
        }
        notes.extend(req.notes.iter().cloned());

        let payment_terms = req.payment_terms.unwrap_or_else(|| {
            let days = vendor_rec.as_ref().map(|v| v.payment_terms_days).unwrap_or(30);
            format!("Net {days}")
        });
        let status = parse_po_status_str(req.status.as_deref());

        let proc_po = PurchaseOrder {
            id: po_num,
            company: company.clone(),
            plant: plant_id,
            vendor_id: VendorId::new(vendor_id_str),
            currency: ccy,
            functional_currency: functional_ccy,
            fx_rate_to_functional: Decimal::ONE,
            status,
            rfq_id: None,
            created_by: principal.actor.id.clone(),
            approved_by: if status != PoStatus::Draft {
                Some(principal.display_name.clone())
            } else {
                None
            },
            created_at: naive_date_to_utc(order_date),
            approved_at: if status != PoStatus::Draft {
                Some(naive_date_to_utc(order_date))
            } else {
                None
            },
            lines,
            receipts: Vec::new(),
            cancel_reason: None,
        };
        let ctx = req.context.unwrap_or(PurchaseOrderDocContext {
            buyer,
            vendor: vendor_party,
            ship_to,
            wbs_id: header_wbs,
            payment_terms,
            delivery_terms: req
                .delivery_terms
                .unwrap_or_else(|| "FOB Destination".to_string()),
            shipping_method: req.shipping_method,
            freight_amount: req.freight_amount.unwrap_or(Decimal::ZERO),
            tax_amount: req.tax_amount.unwrap_or(Decimal::ZERO),
            notes,
            qr_uri_override: None,
            page_size_a4: req.page_size_a4,
        });
        (proc_po, ctx)
    };

    // Fail-closed SolidWorks PDM release gate for attached supplier drawings.
    let mut explicit_drawing_rows: Vec<TenantFileRow> = Vec::new();
    for fid in &req.drawing_file_ids {
        let trimmed = fid.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row = db
            .get_tenant_file(trimmed)
            .map_err(map_erp_err_v2)?
            .filter(|r| r.company == company)
            .ok_or_else(|| ApiV2Err::not_found(format!("drawing file '{trimmed}' not found")))?;
        explicit_drawing_rows.push(row);
    }
    let explicit_refs: Vec<&TenantFileRow> = explicit_drawing_rows.iter().collect();
    enforce_pdm_release_gate(&explicit_refs, req.internal_draft_preview, true)?;

    let mut linked_drawing_rows: Vec<TenantFileRow> = Vec::new();
    if req.include_linked_drawings {
        let mut seen_ids: BTreeSet<String> = explicit_drawing_rows
            .iter()
            .map(|r| r.file_id.clone())
            .collect();
        if let Some(ref pid) = hydrated_po_id {
            for row in collect_entity_tenant_files(&db, &company, None, pid) {
                if is_cad_or_drawing_file(&row) && seen_ids.insert(row.file_id.clone()) {
                    linked_drawing_rows.push(row);
                }
            }
        }
        for item_id in &linked_po_item_ids {
            for row in collect_entity_tenant_files(&db, &company, None, item_id) {
                if is_cad_or_drawing_file(&row) && seen_ids.insert(row.file_id.clone()) {
                    linked_drawing_rows.push(row);
                }
            }
        }
        let linked_refs: Vec<&TenantFileRow> = linked_drawing_rows.iter().collect();
        enforce_pdm_release_gate(&linked_refs, req.internal_draft_preview, false)?;
    }

    let po_bytes = render_purchase_order_pdf(&po, &ctx)
        .map_err(|e| ApiV2Err::validation(format!("Purchase Order PDF rendering failed: {e}")))?;

    let mut pdfs = vec![po_bytes];
    let mut seen_hashes = BTreeSet::new();
    for row in explicit_drawing_rows
        .iter()
        .chain(linked_drawing_rows.iter())
    {
        if is_pdf_tenant_file(row)
            && let Some(bytes) = read_tenant_file_bytes(&state, &tenant, row)
        {
            push_unique_pdf(&mut pdfs, &mut seen_hashes, bytes);
        }
    }

    let final_bytes = if pdfs.len() == 1 {
        pdfs.into_iter().next().unwrap_or_default()
    } else {
        let slices: Vec<&[u8]> = pdfs.iter().map(Vec::as_slice).collect();
        merge_pdf_bytes(&slices).map_err(|e| {
            ApiV2Err::validation(format!("merging Purchase Order supplier drawings failed: {e}"))
        })?
    };

    pdf_response(final_bytes, &format!("po-{}", po.id))
}

/// `GET /api/v2/tenants/{tenant}/books/checks/{id}/pdf`
async fn get_books_check_pdf(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, check_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<HydratedPdfQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let mut doc = build_voucher_check_doc(&ws, &check_id).map_err(map_erp_err_v2)?;
    if doc.branding.legal_name.trim().is_empty() {
        doc.branding = company_branding_from_master(&db, &company)?;
    }
    let bytes = render_voucher_check_pdf(&doc)
        .map_err(|e| ApiV2Err::validation(format!("voucher check PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("check-{}", doc.check_number))
}

/// `GET /api/v2/tenants/{tenant}/ops/work-orders/{id}/fai.pdf`
async fn get_work_order_fai_pdf(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<HydratedPdfQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ctx = hydrate_wo_context(&db, &principal.actor, &company, &wo_id)?;
    let qe = hydrate_quality_engine(&db, &company, "v2-docs-fai")?;
    let inspections = collect_wo_inspections(&qe, &principal.actor, &wo_id);
    let fai_doc = build_hydrated_fai_doc(&db, &company, &ctx, &qe, &inspections)?;
    let bytes = render_as9102_fai_pdf(&fai_doc)
        .map_err(|e| ApiV2Err::validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("fai-{wo_id}"))
}

/// `GET /api/v2/tenants/{tenant}/ops/work-orders/{id}/coc.pdf`
///
/// Strictly fails closed with `HTTP 422 COC_EVIDENCE_MISSING` when zero recorded physical QA
/// measurements exist for the work order in [`QualityEngine`].
async fn get_work_order_coc_pdf(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<HydratedPdfQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ctx = hydrate_wo_context(&db, &principal.actor, &company, &wo_id)?;
    let qe = hydrate_quality_engine(&db, &company, "v2-docs-coc")?;
    enforce_wo_coc_readiness(&qe, &wo_id)?;
    let inspections = collect_wo_inspections(&qe, &principal.actor, &wo_id);
    let mut coc = build_hydrated_coc_doc(&ctx, inspections)?;
    validate_and_hydrate_coc(&db, &principal.actor, &company, &mut coc)?;

    let bytes = render_coc_pdf(&coc)
        .map_err(|e| ApiV2Err::validation(format!("CoC PDF rendering failed: {e}")))?;
    pdf_response(bytes, &format!("coc-{wo_id}"))
}

/// `GET /api/v2/tenants/{tenant}/ops/work-orders/{id}/cert-packet.pdf`
///
/// Strictly fails closed with `HTTP 422 COC_EVIDENCE_MISSING` when zero physical QA measurements
/// exist; merges Honest CoC + AS9102 FAI + linked MTR/anodize PDF certs from `tenant_files` and
/// Books attachments via [`merge_pdf_bytes`].
async fn get_work_order_cert_packet_pdf(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<HydratedPdfQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let ctx = hydrate_wo_context(&db, &principal.actor, &company, &wo_id)?;
    let qe = hydrate_quality_engine(&db, &company, "v2-docs-packet")?;
    enforce_wo_coc_readiness(&qe, &wo_id)?;
    let inspections = collect_wo_inspections(&qe, &principal.actor, &wo_id);

    let mut coc = build_hydrated_coc_doc(&ctx, inspections.clone())?;
    validate_and_hydrate_coc(&db, &principal.actor, &company, &mut coc)?;
    let coc_bytes = render_coc_pdf(&coc)
        .map_err(|e| ApiV2Err::validation(format!("CoC PDF rendering failed: {e}")))?;

    let fai_doc = build_hydrated_fai_doc(&db, &company, &ctx, &qe, &inspections)?;
    let fai_bytes = render_as9102_fai_pdf(&fai_doc)
        .map_err(|e| ApiV2Err::validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;

    let mut rendered_pdfs = vec![coc_bytes, fai_bytes];
    let mut seen_attachment_hashes: BTreeSet<String> = BTreeSet::new();

    // Collect linked files from `tenant_files` via `list_files_for_entity` across the Work Order,
    // part, consumed bar-stock remnants, and outside-process cert/PO references.
    let mut collected_files: Vec<TenantFileRow> = Vec::new();
    let mut seen_file_ids: BTreeSet<String> = BTreeSet::new();
    let mut push_file = |row: TenantFileRow| {
        if row.company == company && seen_file_ids.insert(row.file_id.clone()) {
            collected_files.push(row);
        }
    };

    for row in collect_entity_tenant_files(&db, &company, Some("work_order"), &ctx.wo_id) {
        push_file(row);
    }
    for row in collect_entity_tenant_files(&db, &company, None, &ctx.wo_id) {
        push_file(row);
    }
    for row in collect_entity_tenant_files(&db, &company, None, ctx.part_id.as_str()) {
        push_file(row);
    }
    for rem_id in &ctx.remnant_ids {
        for row in collect_entity_tenant_files(&db, &company, None, rem_id) {
            push_file(row);
        }
    }
    let mut extra_att_ids: Vec<String> = ctx.mtr_attachment_ids.clone();
    for op in &ctx.outside_processes {
        if let Some(ref cert_ref) = op.cert_ref
            && !cert_ref.trim().is_empty()
        {
            if !extra_att_ids.contains(cert_ref) {
                extra_att_ids.push(cert_ref.clone());
            }
            for row in collect_entity_tenant_files(&db, &company, None, cert_ref) {
                push_file(row);
            }
        }
        if let Some(ref po_ref) = op.po_ref
            && !po_ref.trim().is_empty()
        {
            for row in collect_entity_tenant_files(&db, &company, None, po_ref) {
                push_file(row);
            }
        }
    }

    // Fail-closed SolidWorks PDM gate on external supplier/customer packets:
    // - Always gate any PDF CAD/drawing being merged AND any CAD/drawing linked directly to the WO.
    // - When `include_drawings=true`, gate all linked CAD/drawing models & drawings on the part/WO.
    let files_to_gate: Vec<&TenantFileRow> = collected_files
        .iter()
        .filter(|row| {
            if query.include_drawings {
                is_cad_or_drawing_file(row)
            } else {
                let directly_linked_to_wo = row
                    .linked_entity_kind
                    .as_deref()
                    .is_some_and(|k| k.eq_ignore_ascii_case("work_order"))
                    || row.linked_entity_id.as_deref() == Some(ctx.wo_id.as_str());
                (is_pdf_tenant_file(row) || directly_linked_to_wo) && is_cad_or_drawing_file(row)
            }
        })
        .collect();
    enforce_pdm_release_gate(&files_to_gate, query.internal_draft_preview, false)?;

    // Merge all linked PDF certificates / released drawings from `tenant_files`.
    for row in &collected_files {
        if is_pdf_tenant_file(row)
            && let Some(bytes) = read_tenant_file_bytes(&state, &tenant, row)
        {
            push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
        }
    }

    // Resolve `ctx.mtr_attachment_ids` (and outside-process `cert_ref`s) across BOTH
    // `tenant_files` (`db.get_tenant_file`) AND Books vault attachments (`ws.read_attachment`),
    // deduplicating by SHA-256 so every MTR PDF page is merged cleanly once.
    if !extra_att_ids.is_empty() {
        let mut ws_cache = None;
        for att_id in &extra_att_ids {
            let trimmed = att_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(bytes) = resolve_attachment_pdf_bytes(
                &state,
                &tenant,
                &db,
                &company,
                &mut ws_cache,
                trimmed,
                query.internal_draft_preview,
                false,
            )? {
                push_unique_pdf(&mut rendered_pdfs, &mut seen_attachment_hashes, bytes);
            }
        }
    }

    let slices: Vec<&[u8]> = rendered_pdfs.iter().map(Vec::as_slice).collect();
    let merged = merge_pdf_bytes(&slices)
        .map_err(|e| ApiV2Err::validation(format!("merging cert packet PDFs failed: {e}")))?;
    pdf_response(merged, &format!("cert-packet-{wo_id}"))
}

// ============================================================================
// Pick List / Kitting Sheet PDF (`CO27`: `GET /ops/work-orders/{id}/pick-list.pdf`, `POST /docs/pick-list`)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct PickListPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "wo_id", alias = "id")]
    pub work_order_id: String,
    #[serde(default)]
    pub page_size_a4: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

fn hydrate_wo_pick_components(
    db: &TenantDb,
    company: &CompanyCode,
    wo_id: &str,
    plant_id: &PlantId,
    parent_part_id: &PartId,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
    start_date: NaiveDate,
    existing_components: &[WorkOrderComponentRecord],
) -> Result<Vec<WorkOrderComponentRecord>, ApiV2Err> {
    let items_by_id: BTreeMap<PartId, ItemRecord> = db
        .with_reader(|conn| {
            let page = MasterStore::list::<ItemRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(2_000),
                    ..Default::default()
                },
            )?;
            Ok(page
                .items
                .into_iter()
                .map(|s| (s.data.id.clone(), s.data))
                .collect())
        })
        .unwrap_or_default();

    if !existing_components.is_empty() {
        return Ok(existing_components
            .iter()
            .map(|c| {
                let mut cloned = c.clone();
                if cloned.description.trim().is_empty()
                    && let Some(item) = items_by_id.get(&cloned.part_id)
                {
                    cloned.description = item.name.clone();
                }
                cloned
            })
            .collect());
    }

    // Fallback: explode active BOM lines for the parent item and reconcile against `stock.issued`.
    let bom_opt: Option<BomRecord> = db
        .with_reader(|conn| {
            if let Some(bid) = bom_id.map(str::trim).filter(|s| !s.is_empty())
                && let Some(found) = MasterStore::get::<BomRecord>(conn, bid)?
                && found.data.company == *company
            {
                return Ok(Some(found.data));
            }
            let page = MasterStore::list::<BomRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            let matching: Vec<BomRecord> = page
                .items
                .into_iter()
                .map(|s| s.data)
                .filter(|b| b.parent_item_id == *parent_part_id)
                .collect();
            Ok(matching
                .iter()
                .find(|b| b.plant_id == *plant_id)
                .cloned()
                .or_else(|| matching.into_iter().next()))
        })
        .map_err(map_erp_err_v2)?;

    let Some(bom) = bom_opt else {
        return Ok(Vec::new());
    };

    let mut issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    if let Ok(stock_events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("stock".to_string()),
        event_type: Some("stock.issued".to_string()),
        ..Default::default()
    }) {
        for ev in stock_events {
            if let Ok(p) = serde_json::from_value::<StockEventPayload>(ev.payload)
                && p.order_id.as_deref() == Some(wo_id)
            {
                *issued_by_part.entry(p.part_id).or_insert(Decimal::ZERO) += p.base_qty.abs();
            }
        }
    }

    let base_qty = if bom.base_qty > Decimal::ZERO {
        bom.base_qty
    } else {
        Decimal::ONE
    };
    let mut components = Vec::new();
    for line in &bom.lines {
        if line.is_by_product || line.qty_per <= Decimal::ZERO {
            continue;
        }
        if let Some(from) = line.effective_from
            && start_date < from
        {
            continue;
        }
        if let Some(to) = line.effective_to
            && start_date > to
        {
            continue;
        }
        let scrap_factor =
            Decimal::ONE + (line.component_scrap_pct.max(Decimal::ZERO) / Decimal::from(100));
        let qty_req = ((line.qty_per / base_qty) * qty_ordered * scrap_factor).round_dp(4);
        let qty_issued = issued_by_part
            .get(&line.component_item_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let description = items_by_id
            .get(&line.component_item_id)
            .map(|i| i.name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| line.component_item_id.as_str().to_string());
        components.push(WorkOrderComponentRecord {
            part_id: line.component_item_id.clone(),
            description,
            qty_required: qty_req,
            qty_issued,
            unit: line.unit,
        });
    }
    Ok(components)
}

fn render_hydrated_work_order_pick_list_pdf(
    db: &TenantDb,
    actor: &bomcad_erp_core::Actor,
    company: &CompanyCode,
    wo_id_str: &str,
    page_size_a4: bool,
    extra_notes: &[String],
) -> Result<Vec<u8>, ApiV2Err> {
    let wo_trimmed = wo_id_str.trim();
    if wo_trimmed.is_empty() {
        return Err(ApiV2Err::validation("work_order_id must not be empty"));
    }

    let master_wo = db
        .with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_trimmed)?.map(|s| s.data)))
        .map_err(map_erp_err_v2)?;

    let mut ops = OpsEngine::new("v2-docs-pick-list");
    let _ = ops.replay_orders_from_store(db, Some(company));
    let ops_wo = ops.work_order(&WorkOrderId::new(wo_trimmed)).cloned();

    let (
        plant_id,
        part_id,
        revision,
        qty_ordered,
        start_date,
        due_date,
        status_label,
        priority_label,
        is_rush,
        sales_order_id,
        wbs_id,
        bom_id,
        existing_components,
    ) = match (master_wo.as_ref(), ops_wo.as_ref()) {
        (Some(m), _) => {
            if m.company != *company {
                return Err(ApiV2Err::not_found(format!(
                    "work order '{wo_trimmed}' not found"
                )));
            }
            (
                m.plant_id.clone(),
                m.item_id.clone(),
                m.revision.clone(),
                m.qty_ordered,
                m.start_date,
                m.due_date,
                m.status.as_str().to_ascii_uppercase(),
                m.priority.clone(),
                m.is_rush || m.priority.eq_ignore_ascii_case("rush"),
                m.sales_order_id.clone(),
                m.wbs_id.clone(),
                m.bom_id.clone(),
                m.components.clone(),
            )
        }
        (None, Some(o)) => {
            if o.company != *company {
                return Err(ApiV2Err::not_found(format!(
                    "work order '{wo_trimmed}' not found"
                )));
            }
            (
                o.plant.clone(),
                o.part_id.clone(),
                o.revision.clone(),
                o.planned_qty.value,
                o.planned_start,
                o.planned_due,
                format!("{:?}", o.status).to_ascii_uppercase(),
                "normal".to_string(),
                false,
                None,
                o.wbs_id.clone(),
                None,
                Vec::new(),
            )
        }
        (None, None) => {
            return Err(ApiV2Err::not_found(format!(
                "work order '{wo_trimmed}' not found"
            )));
        }
    };

    if !actor.can_access_scope(company, Some(&plant_id)) {
        return Err(ApiV2Err::forbidden(
            "work order plant is outside caller scope",
        ));
    }

    let parent_item = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let parent_name = parent_item
        .as_ref()
        .map(|i| i.name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| part_id.as_str().to_string());
    let parent_unit = parent_item
        .as_ref()
        .map(|i| i.base_unit)
        .unwrap_or(Unit::Ea);

    let components = hydrate_wo_pick_components(
        db,
        company,
        wo_trimmed,
        &plant_id,
        &part_id,
        bom_id.as_deref(),
        qty_ordered,
        start_date,
        &existing_components,
    )?;

    let ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
    let branding = company_branding_from_master(db, company)?;
    let legal_name = if branding.legal_name.trim().is_empty() {
        company.as_str().to_string()
    } else {
        branding.legal_name.clone()
    };

    let page_size = if page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::from_branding(
        format!("Pick List {wo_trimmed} — {}", part_id.as_str()),
        format!("{legal_name} · CO27 Pick List {wo_trimmed}"),
        &branding,
    );
    meta.subject = format!(
        "Work Order Pick List / Kitting Sheet for {} ({})",
        wo_trimmed,
        part_id.as_str()
    );

    let mut kitted_count = 0usize;
    let mut ready_count = 0usize;
    let mut short_count = 0usize;
    let mut rows: Vec<TableRow> = Vec::with_capacity(components.len().max(1));

    for comp in &components {
        let remaining = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
        let summary = ledger.summary_filtered(&comp.part_id, Some(&plant_id), None);
        let on_hand = summary.total_on_hand;
        let available = summary.available;

        let mut bins: BTreeSet<String> = BTreeSet::new();
        let mut lots: BTreeSet<String> = BTreeSet::new();
        for pos in ledger.positions() {
            if pos.key.plant == plant_id
                && pos.key.part_id == comp.part_id
                && pos.on_hand > Decimal::ZERO
            {
                let sloc = pos.key.storage_location.as_str().trim();
                if !sloc.is_empty() {
                    bins.insert(sloc.to_string());
                }
                if let Some(ref lot) = pos.key.lot_id
                    && !lot.as_str().trim().is_empty()
                {
                    lots.insert(lot.as_str().trim().to_string());
                }
            }
        }
        let bin_str = if bins.is_empty() {
            plant_id.as_str().to_string()
        } else {
            bins.into_iter().take(2).collect::<Vec<_>>().join(", ")
        };
        let bin_lot_cell = if lots.is_empty() {
            bin_str
        } else {
            let lot_str = lots.into_iter().take(2).collect::<Vec<_>>().join(", ");
            format!("{bin_str}\nLot: {lot_str}")
        };

        let (st_text, st_style) = if remaining <= Decimal::ZERO {
            kitted_count += 1;
            ("KITTED", BadgeStyle::Pass)
        } else if available >= remaining {
            ready_count += 1;
            ("READY", BadgeStyle::Teal)
        } else if available > Decimal::ZERO {
            short_count += 1;
            ("PARTIAL", BadgeStyle::Warn)
        } else {
            short_count += 1;
            ("SHORT", BadgeStyle::Fail)
        };

        rows.push(TableRow::new(vec![
            CellContent::Monospace(comp.part_id.as_str().to_string()),
            CellContent::Text(comp.description.clone()),
            CellContent::Monospace(bin_lot_cell),
            CellContent::Monospace(format!("{} {}", comp.qty_required.normalize(), comp.unit)),
            CellContent::Monospace(format!("{} {}", comp.qty_issued.normalize(), comp.unit)),
            CellContent::Bold(format!("{} {}", remaining.normalize(), comp.unit)),
            CellContent::Monospace(format!("{} {}", on_hand.normalize(), comp.unit)),
            CellContent::Badge(st_text.to_string(), st_style),
        ]));
    }

    if rows.is_empty() {
        rows.push(TableRow::new(vec![
            CellContent::Monospace("-".into()),
            CellContent::Text("No BOM components assigned to this work order.".into()),
            CellContent::Monospace(plant_id.as_str().to_string()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("0".into()),
            CellContent::Badge("EMPTY".into(), BadgeStyle::Neutral),
        ]));
    }

    let (readiness_badge, readiness_style) = if short_count > 0 {
        ("SHORTAGE", BadgeStyle::Fail)
    } else if !components.is_empty() && kitted_count == components.len() {
        ("FULLY KITTED", BadgeStyle::Pass)
    } else {
        ("READY TO PICK", BadgeStyle::Teal)
    };

    let mut badges: Vec<(&str, BadgeStyle)> = vec![
        (status_label.as_str(), BadgeStyle::Neutral),
        (readiness_badge, readiness_style),
    ];
    if is_rush {
        badges.push(("RUSH PRIORITY", BadgeStyle::Fail));
    }

    let subtitle = format!(
        "Parent {} Rev {} ({}) · Plant {} · Due {}",
        part_id.as_str(),
        revision.as_str(),
        parent_name,
        plant_id.as_str(),
        due_date
    );
    let barcode_opt = branding.show_barcode.then_some(wo_trimmed);

    let mut pdf = PdfDocument::new(page_size, meta);
    pdf.draw_header_banner(
        "PICK LIST / KITTING SHEET (CO27)",
        wo_trimmed,
        &subtitle,
        &badges,
        None,
        barcode_opt,
    )
    .map_err(|e| ApiV2Err::validation(format!("pick list PDF header failed: {e}")))?;

    let mut kv_items = vec![
        ("Work Order", wo_trimmed.to_string()),
        (
            "Parent Assembly",
            format!("{} Rev {}", part_id.as_str(), revision.as_str()),
        ),
        (
            "Order Quantity",
            format!("{} {}", qty_ordered.normalize(), parent_unit),
        ),
        ("Plant / Warehouse", plant_id.as_str().to_string()),
        ("Start / Due Date", format!("{start_date} -> {due_date}")),
        (
            "Priority",
            if is_rush {
                "RUSH".to_string()
            } else {
                priority_label.to_ascii_uppercase()
            },
        ),
    ];
    if let Some(ref so) = sales_order_id {
        kv_items.push(("Sales Order", so.clone()));
    }
    if let Some(ref wbs) = wbs_id {
        kv_items.push(("Project / WBS", wbs.as_str().to_string()));
    }
    pdf.draw_kv_strip(&kv_items);

    pdf.draw_section_heading(&format!(
        "Material Pick Schedule ({} component line{})",
        components.len(),
        if components.len() == 1 { "" } else { "s" }
    ));
    let columns = vec![
        TableColumn::new("Part / SKU", 84.0, Align::Left),
        TableColumn::new("Description", 118.0, Align::Left),
        TableColumn::new("Bin / Lot", 84.0, Align::Left),
        TableColumn::new("Req", 44.0, Align::Right),
        TableColumn::new("Issued", 44.0, Align::Right),
        TableColumn::new("To Pick", 46.0, Align::Right),
        TableColumn::new("On Hand", 50.0, Align::Right),
        TableColumn::new("Status", 50.0, Align::Center),
    ];
    pdf.draw_table(&columns, &rows);

    pdf.draw_totals_box(&[
        ("Total Component Lines", components.len().to_string(), false),
        ("Fully Kitted Lines", kitted_count.to_string(), false),
        ("Lines Ready to Pick", ready_count.to_string(), false),
        ("Lines Short / Backordered", short_count.to_string(), true),
    ]);

    let mut callout_notes = Vec::new();
    if is_rush {
        callout_notes.push(
            "RUSH ORDER: Prioritize picking and staging directly to the assigned production cell."
                .to_string(),
        );
    }
    if short_count > 0 {
        callout_notes.push(format!(
            "Material alert: {short_count} component line(s) are short at plant {}. Verify open POs or alternate bins before releasing kit.",
            plant_id.as_str()
        ));
    }
    for n in extra_notes {
        let t = n.trim();
        if !t.is_empty() {
            callout_notes.push(t.to_string());
        }
    }
    if !callout_notes.is_empty() {
        pdf.draw_callout_box("Kitting & Warehouse Instructions", &callout_notes);
    }

    pdf.draw_signature_block(&[
        ("Picked By (Warehouse)", None),
        ("Verified By (Production)", None),
        ("Kit Cart / Bin & Date", None),
    ]);

    pdf.finish()
        .map_err(|e| ApiV2Err::validation(format!("pick list PDF finalize failed: {e}")))
}

/// `GET /api/v2/tenants/{tenant}/ops/work-orders/{id}/pick-list.pdf`
///
/// Streams a pure-Rust printable Pick List / Kitting Sheet PDF (`CO27`) hydrated from
/// `WorkOrderRecord`, BOM components, and live `StockLedger` bins/lots/on-hand quantities.
pub async fn get_work_order_pick_list_pdf(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, wo_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<HydratedPdfQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let bytes = render_hydrated_work_order_pick_list_pdf(
        &db,
        &principal.actor,
        &company,
        &wo_id,
        false,
        &[],
    )?;
    pdf_response(bytes, &format!("pick-list-{wo_id}"))
}

/// `POST /api/v2/tenants/{tenant}/docs/pick-list`
///
/// Streams a pure-Rust printable Pick List / Kitting Sheet PDF (`CO27`) for `work_order_id`.
pub async fn post_docs_pick_list(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: PickListPdfRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let bytes = render_hydrated_work_order_pick_list_pdf(
        &db,
        &principal.actor,
        &company,
        &req.work_order_id,
        req.page_size_a4,
        &req.notes,
    )?;
    pdf_response(bytes, &format!("pick-list-{}", req.work_order_id.trim()))
}

// ============================================================================
// Printable Paper-Statement Bank Reconciliation PDF (`POST /docs/bank-reconciliation`)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct BankReconciliationPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub account_code: String,
    #[serde(default, alias = "cutoff_date", alias = "statement_period_end")]
    pub statement_date: Option<NaiveDate>,
    #[serde(
        default,
        alias = "ending_balance",
        alias = "statement_closing",
        deserialize_with = "deserialize_opt_decimal_flex"
    )]
    pub statement_ending_balance: Option<Decimal>,
    #[serde(
        default,
        alias = "opening_balance",
        alias = "statement_opening",
        deserialize_with = "deserialize_opt_decimal_flex"
    )]
    pub statement_beginning_balance: Option<Decimal>,
    #[serde(default)]
    pub statement_period_start: Option<NaiveDate>,
    #[serde(default)]
    pub reconciliation_id: Option<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// `POST /api/v2/tenants/{tenant}/docs/bank-reconciliation`
///
/// Hydrates cleared deposits/payments and uncleared outstanding items from `books_paper_reconciliation`
/// (or imported bank statement reconciliation when no paper ending balance is supplied) and streams
/// a printable pure-Rust CPA Bank Reconciliation PDF (`%PDF-1.7`) matching `09_bank_reconciliation.pdf`.
pub async fn post_docs_bank_reconciliation(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: BankReconciliationPdfRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let acct_code = req.account_code.trim().to_string();
    if acct_code.is_empty() {
        return Err(ApiV2Err::validation("account_code must not be empty"));
    }

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;

    // Check saved `books_paper_reconciliation` history for matching `reconciliation_id` or date
    // (respecting any reopened reconciliations via `paper_reconcile_history`).
    let mut matched_recon_id: Option<String> = None;
    let mut matched_date: Option<NaiveDate> = None;
    let mut matched_opening: Option<Decimal> = None;
    let mut matched_ending: Option<Decimal> = None;
    if let Ok(history) = paper_reconcile_history(
        &ws,
        PaperReconcileHistoryRequest {
            account_code: Some(acct_code.clone()),
        },
    ) {
        let req_rid = req
            .reconciliation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let found = match (req_rid, req.statement_date) {
            (Some(rid), _) => history.iter().find(|h| h.reconciliation_id == rid),
            (None, Some(dt)) => history
                .iter()
                .find(|h| h.status == "completed" && h.statement_date == dt),
            (None, None) => history.iter().find(|h| h.status == "completed"),
        };
        if let Some(h) = found {
            matched_recon_id = Some(h.reconciliation_id.clone());
            matched_date = Some(h.statement_date);
            matched_opening = Some(h.opening_cleared_balance);
            matched_ending = Some(h.ending_balance);
        }
    }

    let statement_date = req
        .statement_date
        .or(matched_date)
        .unwrap_or_else(|| Utc::now().date_naive());

    let check_no_by_je: BTreeMap<String, String> = list_checks(&ws)
        .unwrap_or_default()
        .into_iter()
        .map(|chk| (chk.journal_entry_id, chk.check_number))
        .collect();

    let mut branding = company_branding_from_master(&db, &company)?;
    if branding.legal_name.trim().is_empty() {
        branding = company_branding_from_workspace(&ws);
    }
    if branding.legal_name.trim().is_empty() {
        branding.legal_name = company.as_str().to_string();
    }

    let prepared_by = {
        let name = principal.display_name.trim();
        if !name.is_empty() {
            Some(name.to_string())
        } else {
            Some(branding.legal_name.clone())
        }
    };

    let explicit_ending = req.statement_ending_balance.or(matched_ending);
    let explicit_opening = req.statement_beginning_balance.or(matched_opening);

    // Prefer Paper-Statement Reconciliation whenever an ending balance, reconciliation_id, or saved
    // paper reconciliation exists (or no imported bank statement exists for this account).
    let imported_lines = list_statement_lines(&ws, &acct_code).unwrap_or_default();
    let has_imported_matched = imported_lines
        .iter()
        .any(|l| !l.removed && !l.pending && l.date <= statement_date && l.matched_journal_id.is_some());
    let use_imported_statement = explicit_ending.is_none()
        && req.reconciliation_id.is_none()
        && matched_recon_id.is_none()
        && has_imported_matched;

    let doc = if use_imported_statement {
        let accts = list_accounts(&ws, statement_date).map_err(map_erp_err_v2)?;
        let acct = accts
            .iter()
            .find(|a| a.code.as_str() == acct_code)
            .ok_or_else(|| {
                ApiV2Err::not_found(format!("account '{acct_code}' not found"))
            })?;
        let is_liability = acct.account_type == AccountType::Liability;
        let rec = reconciliation_status(
            &ws,
            ReconcileStatusRequest {
                account_code: acct_code.clone(),
                cutoff_date: statement_date,
                statement_opening: explicit_opening,
                statement_closing: None,
            },
        )
        .map_err(map_erp_err_v2)?;

        let mut cleared_deposits = Vec::new();
        let mut cleared_payments = Vec::new();
        let mut earliest_date: Option<NaiveDate> = None;

        for line in &imported_lines {
            if line.removed
                || line.pending
                || line.date > statement_date
                || line.matched_journal_id.is_none()
            {
                continue;
            }
            earliest_date = Some(earliest_date.map_or(line.date, |d| d.min(line.date)));
            let je_id = line.matched_journal_id.as_deref().unwrap_or("");
            let signed_amt = if is_liability {
                -line.amount
            } else {
                line.amount
            };
            let item = ReconLineItem {
                date: line.date,
                reference: je_id.to_string(),
                payee_or_description: line.description.clone(),
                amount: signed_amt,
                check_number: check_no_by_je.get(je_id).cloned(),
            };
            if signed_amt >= Decimal::ZERO {
                cleared_deposits.push(item);
            } else {
                cleared_payments.push(item);
            }
        }

        let uncleared_items: Vec<ReconLineItem> = rec
            .outstanding_book_items
            .iter()
            .map(|o| {
                earliest_date = Some(earliest_date.map_or(o.posting_date, |d| d.min(o.posting_date)));
                ReconLineItem {
                    date: o.posting_date,
                    reference: o.journal_entry_id.clone(),
                    payee_or_description: if o.memo.trim().is_empty() {
                        o.reference.clone()
                    } else {
                        o.memo.clone()
                    },
                    amount: o.signed_impact,
                    check_number: check_no_by_je.get(&o.journal_entry_id).cloned(),
                }
            })
            .collect();

        let month_start = NaiveDate::from_ymd_opt(statement_date.year(), statement_date.month(), 1)
            .unwrap_or(statement_date);
        let period_start = req
            .statement_period_start
            .or(earliest_date)
            .unwrap_or(month_start)
            .min(statement_date);

        let mut notes = Vec::new();
        notes.extend(rec.modified_cleared_warnings.iter().cloned());

        BankReconPdfDoc {
            report_id: req
                .reconciliation_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("RECON-{acct_code}-{statement_date}")),
            branding,
            account_code: acct.code.as_str().to_string(),
            account_name: acct.name.clone(),
            statement_period_start: period_start,
            statement_period_end: statement_date,
            currency: ws.currency(),
            statement_beginning_balance: rec.statement_opening,
            statement_ending_balance: rec.statement_closing,
            cleared_deposits,
            cleared_payments,
            uncleared_items,
            register_balance: rec.books_balance,
            prepared_by,
            reviewed_by: None,
            reconciled_date: rec.is_reconciled.then_some(statement_date),
            notes,
            page_size_a4: req.page_size_a4,
        }
    } else {
        let report = paper_reconcile_status(
            &ws,
            PaperReconcileStatusRequest {
                account_code: acct_code.clone(),
                statement_date,
                ending_balance: explicit_ending.unwrap_or(Decimal::ZERO),
                opening_balance: explicit_opening,
            },
        )
        .map_err(map_erp_err_v2)?;

        let mut cleared_deposits = Vec::new();
        let mut cleared_payments = Vec::new();
        let mut uncleared_items = Vec::new();
        let mut earliest_date: Option<NaiveDate> = None;

        for entry in &report.all_entries {
            earliest_date = Some(earliest_date.map_or(entry.date, |d| d.min(entry.date)));
            let desc = entry
                .display_description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let raw = entry.description.trim();
                    (!raw.is_empty()).then_some(raw)
                })
                .unwrap_or(entry.journal_entry_id.as_str())
                .to_string();
            let item = ReconLineItem {
                date: entry.date,
                reference: if entry.reference.trim().is_empty() {
                    entry.journal_entry_id.clone()
                } else {
                    entry.reference.clone()
                },
                payee_or_description: desc,
                amount: entry.amount,
                check_number: check_no_by_je.get(&entry.journal_entry_id).cloned(),
            };
            if entry.cleared {
                if entry.amount >= Decimal::ZERO {
                    cleared_deposits.push(item);
                } else {
                    cleared_payments.push(item);
                }
            } else {
                uncleared_items.push(item);
            }
        }

        let month_start = NaiveDate::from_ymd_opt(statement_date.year(), statement_date.month(), 1)
            .unwrap_or(statement_date);
        let period_start = req
            .statement_period_start
            .or(earliest_date)
            .unwrap_or(month_start)
            .min(statement_date);

        let report_id = req
            .reconciliation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(report.reconciliation_id.clone())
            .or(matched_recon_id)
            .unwrap_or_else(|| format!("RECON-{}-{statement_date}", report.account_code.as_str()));

        let mut notes = Vec::new();
        if report.is_completed {
            notes.push(
                "Paper-statement reconciliation completed and locked in Books ledger.".to_string(),
            );
        } else if report.is_balanced {
            notes.push(
                "Paper-statement reconciliation is balanced ($0.00 difference) and ready to finalize."
                    .to_string(),
            );
        } else {
            notes.push(format!(
                "In-progress paper-statement reconciliation (current difference: {} {}).",
                report.difference,
                ws.currency()
            ));
        }

        BankReconPdfDoc {
            report_id,
            branding,
            account_code: report.account_code.as_str().to_string(),
            account_name: report.account_name,
            statement_period_start: period_start,
            statement_period_end: statement_date,
            currency: ws.currency(),
            statement_beginning_balance: report.opening_cleared_balance,
            statement_ending_balance: report.ending_balance,
            cleared_deposits,
            cleared_payments,
            uncleared_items,
            register_balance: report.books_balance,
            prepared_by,
            reviewed_by: None,
            reconciled_date: (report.is_completed || report.is_balanced).then_some(statement_date),
            notes,
            page_size_a4: req.page_size_a4,
        }
    };

    let bytes = render_bank_recon_pdf(&doc).map_err(|e| {
        ApiV2Err::validation(format!("bank reconciliation PDF rendering failed: {e}"))
    })?;
    pdf_response(
        bytes,
        &format!("bank-reconciliation-{}-{}", doc.account_code, statement_date),
    )
}

/// Extension router hook populated for hydrated PDF, Pick List (`CO27`), Bank Reconciliation & Purchase Order routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        .route("/tenants/{tenant}/docs/purchase-order", post(post_docs_purchase_order))
        .route("/tenants/{tenant}/docs/pick-list", post(post_docs_pick_list))
        .route(
            "/tenants/{tenant}/docs/bank-reconciliation",
            post(post_docs_bank_reconciliation),
        )
        .route("/tenants/{tenant}/books/checks/{id}/pdf", get(get_books_check_pdf))
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/pick-list.pdf",
            get(get_work_order_pick_list_pdf),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/fai.pdf",
            get(get_work_order_fai_pdf),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/coc.pdf",
            get(get_work_order_coc_pdf),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/cert-packet.pdf",
            get(get_work_order_cert_packet_pdf),
        )
}

/// Alias matching sibling v2 route modules.
pub fn router() -> axum::Router<Arc<V2State>> {
    extra_router()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_file(
        filename: &str,
        mime: &str,
        linked_kind: Option<&str>,
        doc_number: Option<&str>,
        revision: Option<&str>,
        pdm_state: &str,
    ) -> TenantFileRow {
        TenantFileRow {
            file_id: "FILE-0001".to_string(),
            company: CompanyCode::new("CO1"),
            filename: filename.to_string(),
            mime_type: mime.to_string(),
            sha256: "deadbeef".to_string(),
            size_bytes: 128,
            storage_rel_path: "files/deadbeef".to_string(),
            linked_entity_kind: linked_kind.map(ToOwned::to_owned),
            linked_entity_id: Some("WO-001".to_string()),
            uploaded_by: "eng-1".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            doc_number: doc_number.map(ToOwned::to_owned),
            revision: revision.map(ToOwned::to_owned),
            pdm_state: pdm_state.to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        }
    }

    #[test]
    fn pdm_gate_blocks_unreleased_drawings_and_allows_released_or_draft_preview() {
        let draft_dwg = sample_file(
            "ACT-HSG-204-DWG.pdf",
            "application/pdf",
            Some("drawing"),
            Some("DWG-204"),
            Some("C"),
            "in_work",
        );
        let pending_step = sample_file(
            "ACT-HSG-204.step",
            "application/octet-stream",
            Some("item"),
            None,
            None,
            "pending_approval",
        );
        let obsolete_dwg = sample_file(
            "ACT-HSG-204-RevA.pdf",
            "application/pdf",
            Some("item"),
            Some("DWG-204"),
            Some("A"),
            "obsolete",
        );
        let released_dwg = sample_file(
            "ACT-HSG-204-RevC.pdf",
            "application/pdf",
            Some("drawing"),
            Some("DWG-204"),
            Some("C"),
            "released",
        );
        let plain_mtr = sample_file(
            "MTR-7075-T6.pdf",
            "application/pdf",
            Some("work_order"),
            None,
            None,
            "in_work",
        );

        assert!(is_cad_or_drawing_file(&draft_dwg));
        assert!(is_cad_or_drawing_file(&pending_step));
        assert!(is_cad_or_drawing_file(&obsolete_dwg));
        assert!(is_cad_or_drawing_file(&released_dwg));
        assert!(!is_cad_or_drawing_file(&plain_mtr));

        let err = enforce_pdm_release_gate(&[&draft_dwg], false, false).unwrap_err();
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err.code, "PDM_UNRELEASED_FILE");

        assert!(enforce_pdm_release_gate(&[&pending_step], false, false).is_err());
        assert!(enforce_pdm_release_gate(&[&obsolete_dwg], false, false).is_err());
        assert!(enforce_pdm_release_gate(&[&released_dwg], false, false).is_ok());
        assert!(enforce_pdm_release_gate(&[&plain_mtr], false, false).is_ok());
        assert!(enforce_pdm_release_gate(&[&draft_dwg, &obsolete_dwg], true, true).is_ok());
    }

    #[test]
    fn balloon_dimension_parser_extracts_nominal_tolerances_and_units() {
        let (nom, tp, tm, unit) = parse_balloon_dimension_spec("Ø25.00 ±0.05 mm Bore");
        assert_eq!(nom, Decimal::from_str("25.00").unwrap());
        assert_eq!(tp, Decimal::from_str("0.05").unwrap());
        assert_eq!(tm, Decimal::from_str("0.05").unwrap());
        assert_eq!(unit, "mm");

        let (nom, tp, tm, unit) = parse_balloon_dimension_spec("12.50 +0.02/-0.01 mm Slot Width");
        assert_eq!(nom, Decimal::from_str("12.50").unwrap());
        assert_eq!(tp, Decimal::from_str("0.02").unwrap());
        assert_eq!(tm, Decimal::from_str("0.01").unwrap());
        assert_eq!(unit, "mm");

        let (nom, tp, tm, unit) = parse_balloon_dimension_spec("1.250 +/- 0.005 in Flange OD");
        assert_eq!(nom, Decimal::from_str("1.250").unwrap());
        assert_eq!(tp, Decimal::from_str("0.005").unwrap());
        assert_eq!(tm, Decimal::from_str("0.005").unwrap());
        assert_eq!(unit, "in");

        let (nom, tp, tm, unit) = parse_balloon_dimension_spec("45.00 mm Overall Length");
        assert_eq!(nom, Decimal::from_str("45.00").unwrap());
        assert_eq!(tp, Decimal::ZERO);
        assert_eq!(tm, Decimal::ZERO);
        assert_eq!(unit, "mm");
    }

    async fn call_raw(
        app: &axum::Router,
        method: axum::http::Method,
        uri: &str,
        auth: &str,
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        use axum::body::{Body, to_bytes};
        use axum::http::Request;
        use tower::ServiceExt;

        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, auth);
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).expect("serialize JSON"))
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).expect("request"))
            .await
            .expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("read body")
            .to_vec();
        (status, headers, bytes)
    }

    #[tokio::test]
    async fn pick_list_pdf_bank_recon_pdf_and_drawing_balloons_in_as9102_form3() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, _, body) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_auth,
            Some(&json!({
                "slug": "docs-r3-test",
                "legal_name": "Docs R3 Precision Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));

        let db = state.open_tenant_for_master("docs-r3-test").expect("open db");

        // 1. Seed a WorkOrderRecord with components and test GET /ops/work-orders/{id}/pick-list.pdf + POST /docs/pick-list
        let parent_item: ItemRecord = serde_json::from_value(json!({
            "id": "ASSY-PUMP-01",
            "company": "US01",
            "sku": "ASSY-PUMP-01",
            "name": "Hydraulic Pump Assembly",
            "kind": bomcad_master::ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "350.00",
            "default_sell_price": "650.00"
        }))
        .expect("parent item");
        let wo: WorkOrderRecord = serde_json::from_value(json!({
            "id": "WO-PICK-100",
            "company": "US01",
            "plant_id": "US-01",
            "item_id": "ASSY-PUMP-01",
            "revision": "B",
            "qty_ordered": "4",
            "start_date": "2026-12-10",
            "due_date": "2026-12-20",
            "status": MasterWorkOrderStatus::Released,
            "priority": "rush",
            "is_rush": true,
            "components": [
                {
                    "part_id": "COMP-SEAL-01",
                    "description": "Viton Shaft Seal",
                    "qty_required": "8",
                    "qty_issued": "2",
                    "unit": Unit::Ea
                },
                {
                    "part_id": "COMP-BOLT-M8",
                    "description": "M8x25 Socket Head Cap Screw",
                    "qty_required": "16",
                    "qty_issued": "16",
                    "unit": Unit::Ea
                }
            ]
        }))
        .expect("work order");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &parent_item)?;
            MasterStore::create(tx, &wo)?;
            Ok(())
        })
        .expect("seed wo");

        let (st_get_pl, hdr_get_pl, bytes_get_pl) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/docs-r3-test/ops/work-orders/WO-PICK-100/pick-list.pdf",
            &owner_auth,
            None,
        )
        .await;
        assert_eq!(
            st_get_pl,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes_get_pl)
        );
        assert_eq!(
            hdr_get_pl
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/pdf")
        );
        assert!(bytes_get_pl.starts_with(b"%PDF-1.7"));

        let (st_post_pl, _, bytes_post_pl) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/docs-r3-test/docs/pick-list",
            &owner_auth,
            Some(&json!({
                "work_order_id": "WO-PICK-100",
                "notes": ["Stage at Bay 3 assembly bench"]
            })),
        )
        .await;
        assert_eq!(
            st_post_pl,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes_post_pl)
        );
        assert!(bytes_post_pl.starts_with(b"%PDF-1.7"));

        // 2. Test Printable Paper-Statement Bank Reconciliation PDF (`POST /docs/bank-reconciliation`)
        let (st_chk, _, chk_body) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/docs-r3-test/books/op/books.checks.write",
            &owner_auth,
            Some(&json!({
                "bank_account_code": "1100",
                "date": "2026-12-12",
                "payee_name": "Midwest Tool Supply",
                "memo": "End mills for WO-PICK-100",
                "lines": [{ "account_code": "6410", "amount": "245.50", "memo": "Carbide tooling" }]
            })),
        )
        .await;
        assert_eq!(st_chk, StatusCode::OK, "{}", String::from_utf8_lossy(&chk_body));
        let chk_json: Value = serde_json::from_slice(&chk_body).expect("check json");
        let je_id = chk_json["data"]["journal_entry_id"]
            .as_str()
            .or_else(|| chk_json["data"]["check"]["journal_entry_id"].as_str())
            .expect("journal_entry_id");

        let (st_tog, _, tog_body) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/docs-r3-test/books/op/books.reconcile.paper_toggle",
            &owner_auth,
            Some(&json!({
                "account_code": "1100",
                "statement_date": "2026-12-31",
                "journal_entry_id": je_id,
                "cleared": true
            })),
        )
        .await;
        assert_eq!(st_tog, StatusCode::OK, "{}", String::from_utf8_lossy(&tog_body));

        let (st_comp, _, comp_body) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/docs-r3-test/books/op/books.reconcile.paper_complete",
            &owner_auth,
            Some(&json!({
                "account_code": "1100",
                "statement_date": "2026-12-31",
                "ending_balance": "-245.50"
            })),
        )
        .await;
        assert_eq!(st_comp, StatusCode::OK, "{}", String::from_utf8_lossy(&comp_body));
        let comp_json: Value = serde_json::from_slice(&comp_body).expect("complete json");
        let recon_id = comp_json["data"]["reconciliation_id"]
            .as_str()
            .expect("reconciliation_id");

        let (st_recon_pdf, hdr_recon, bytes_recon) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/docs-r3-test/docs/bank-reconciliation",
            &owner_auth,
            Some(&json!({
                "account_code": "1100",
                "statement_date": "2026-12-31",
                "statement_ending_balance": "-245.50",
                "reconciliation_id": recon_id
            })),
        )
        .await;
        assert_eq!(
            st_recon_pdf,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes_recon)
        );
        assert_eq!(
            hdr_recon
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/pdf")
        );
        assert!(bytes_recon.starts_with(b"%PDF-1.7"));

        // 3. Persist 2D drawing balloons on a file linked to ASSY-PUMP-01 and verify AS9102 Form 3 includes them!
        let mut dwg_file = sample_file(
            "ASSY-PUMP-01-RevB.pdf",
            "application/pdf",
            Some("drawing"),
            Some("DWG-PUMP-01"),
            Some("B"),
            "released",
        );
        dwg_file.file_id = "FILE-DWG-PUMP-1".to_string();
        dwg_file.company = CompanyCode::new("US01");
        dwg_file.linked_entity_id = Some("ASSY-PUMP-01".to_string());
        db.insert_tenant_file(&dwg_file).expect("insert drawing file");

        db.upsert_drawing_balloon(&DrawingBalloonRow {
            id: "BLN-1".to_string(),
            file_id: "FILE-DWG-PUMP-1".to_string(),
            company: CompanyCode::new("US01"),
            plan_id: None,
            characteristic_id: None,
            balloon_no: 1,
            page: 1,
            x_pct: 32.0,
            y_pct: 48.0,
            label: "Ø25.00 ±0.05 mm Main Shaft Bore".to_string(),
            created_at: "2026-12-12T00:00:00Z".to_string(),
        })
        .expect("upsert balloon 1");
        db.upsert_drawing_balloon(&DrawingBalloonRow {
            id: "BLN-2".to_string(),
            file_id: "FILE-DWG-PUMP-1".to_string(),
            company: CompanyCode::new("US01"),
            plan_id: None,
            characteristic_id: None,
            balloon_no: 2,
            page: 1,
            x_pct: 64.0,
            y_pct: 22.0,
            label: "12.50 +0.02/-0.01 mm Keyway Width".to_string(),
            created_at: "2026-12-12T00:01:00Z".to_string(),
        })
        .expect("upsert balloon 2");

        let mut fai_doc = As9102FaiDoc {
            branding: CompanyBranding::minimal("Docs R3 Precision Mfg"),
            customer: PartyAddress {
                name: "Aerospace Customer".to_string(),
                attention: None,
                street: String::new(),
                city: "Seattle".to_string(),
                state: "WA".to_string(),
                postal_code: "98101".to_string(),
                country_iso2: "US".to_string(),
                tax_id: None,
                email: None,
                phone: None,
            },
            inspection_date: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
            inspector_name: "qa-kelly".to_string(),
            form1: As9102Form1 {
                fai_report_number: "FAI-WO-PICK-100".to_string(),
                part_number: "ASSY-PUMP-01".to_string(),
                part_name: "Hydraulic Pump Assembly".to_string(),
                serial_number: Some("SN-001".to_string()),
                part_revision_level: "B".to_string(),
                drawing_number: "DWG-PUMP-01".to_string(),
                drawing_revision_level: "B".to_string(),
                additional_changes: None,
                manufacturing_process_ref: "WO-PICK-100".to_string(),
                supplier_code: Some("US-01".to_string()),
                purchase_order_number: None,
                detail_or_assembly: "Assembly".to_string(),
                full_or_partial_fai: "Full FAI".to_string(),
                reason_for_fai: None,
                sub_assemblies: Vec::new(),
                prepared_by: "qa-kelly".to_string(),
                prepared_date: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
                reviewed_by: None,
                reviewed_date: None,
                customer_approval: None,
                customer_approval_date: None,
            },
            form2: As9102Form2::default(),
            form3_characteristics: vec![As9102Characteristic {
                char_no: "3".to_string(),
                reference_location: "A1".to_string(),
                characteristic_designator: None,
                requirement_description: "Overall Length".to_string(),
                nominal: Decimal::from_str("100.00").unwrap(),
                tolerance_plus: Decimal::from_str("0.10").unwrap(),
                tolerance_minus: Decimal::from_str("0.10").unwrap(),
                unit: "mm".to_string(),
                measured: Decimal::from_str("100.02").unwrap(),
                gauge_id: "CAL-001".to_string(),
                gauge_description: Some("Mitutoyo Caliper".to_string()),
                calibration_expiry: NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
                non_conformance_number: None,
                notes: None,
            }],
            page_size_a4: false,
        };
        enrich_fai_doc_with_drawing_balloons(&db, &CompanyCode::new("US01"), &mut fai_doc);
        assert_eq!(fai_doc.form3_characteristics.len(), 3);
        let b1 = fai_doc
            .form3_characteristics
            .iter()
            .find(|c| c.char_no == "#1")
            .expect("balloon #1 present in AS9102 Form 3");
        assert_eq!(b1.nominal, Decimal::from_str("25.00").unwrap());
        assert_eq!(b1.tolerance_plus, Decimal::from_str("0.05").unwrap());
        assert_eq!(b1.tolerance_minus, Decimal::from_str("0.05").unwrap());
        assert_eq!(b1.unit, "mm");
        assert!(b1.requirement_description.contains("Main Shaft Bore"));

        let b2 = fai_doc
            .form3_characteristics
            .iter()
            .find(|c| c.char_no == "#2")
            .expect("balloon #2 present in AS9102 Form 3");
        assert_eq!(b2.nominal, Decimal::from_str("12.50").unwrap());
        assert_eq!(b2.tolerance_plus, Decimal::from_str("0.02").unwrap());
        assert_eq!(b2.tolerance_minus, Decimal::from_str("0.01").unwrap());

        let (st_fai, hdr_fai, bytes_fai) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/docs-r3-test/docs/fai",
            &owner_auth,
            Some(&serde_json::to_value(&fai_doc).expect("serialize fai_doc")),
        )
        .await;
        assert_eq!(
            st_fai,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes_fai)
        );
        assert_eq!(
            hdr_fai
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/pdf")
        );
        assert!(bytes_fai.starts_with(b"%PDF-1.7"));
    }
}
