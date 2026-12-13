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
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use bomcad_books::{
    InvoiceLineTraceMeta, InvoiceRenderOptions, build_voucher_check_doc, is_live_payment_url,
    render_domestic_invoice_pdf_with_options,
};
use bomcad_docs_pdf::{
    Align, As9102Characteristic, As9102FaiDoc, As9102Form1, As9102Form2, As9102MaterialRecord,
    As9102SpecialProcessRecord, AsBuiltComponentLot, BadgeStyle, CellContent,
    CertificateOfConformanceData, CommercialInvoiceData, DocumentMeta, PackingSlipData, PageSize,
    PartDimensionsMm, PartyAddress, PdfDocument, QaSignOff, QuotePdfDoc, TableColumn, TableRow,
    TravelerContext, VoucherCheckDoc, merge_pdf_bytes, render_as9102_fai_pdf, render_coc_pdf,
    render_commercial_invoice_pdf, render_packing_slip_pdf, render_quote_pdf,
    render_shop_floor_traveler_pdf, render_voucher_check_pdf, validate_coc_doc,
};
use bomcad_erp_core::{
    CompanyBranding, CompanyCode, Currency, EventFilter, EventStore, LotId, PartId, PlantId, Qty,
    Revision, SerialNo, Unit, WbsId,
};
use bomcad_ledger::{RemnantLedger, StockEventPayload};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, RoutingRecord,
    SalesOrderRecord, WorkCenterRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::{
    OpsEngine, OutsideProcessRecord, Routing, RoutingId, RoutingOperation, WorkCenterId, WorkOrder,
    WorkOrderId, WorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use bomcad_quality::{InspectionRecord, QualityEngine};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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
struct HydratedPdfQuery {
    #[serde(default)]
    company: Option<String>,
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

fn build_hydrated_fai_doc(
    ctx: &HydratedWorkOrderContext,
    qe: &QualityEngine,
    inspections: &[InspectionRecord],
) -> Result<As9102FaiDoc, ApiV2Err> {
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
            characteristics.push(As9102Characteristic {
                char_no: format!("{char_counter}"),
                reference_location: plan_char
                    .and_then(|c| c.drawing_zone.clone())
                    .unwrap_or_else(|| eval.characteristic_id.clone()),
                characteristic_designator: plan_char
                    .and_then(|c| c.critical.then(|| "CRITICAL".to_string())),
                requirement_description: plan_char
                    .map(|c| format!("{} ({})", c.name, c.format_requirement_spec()))
                    .unwrap_or_else(|| eval.characteristic_id.clone()),
                nominal: eval.nominal,
                tolerance_plus: tol_plus,
                tolerance_minus: tol_minus,
                unit: eval.measured_in_plan_unit.unit.to_string(),
                measured: eval.measured_in_plan_unit.value,
                gauge_id,
                gauge_description: gauge.map(|g| format!("{} (S/N {})", g.name, g.serial_no)),
                calibration_expiry: cal_expiry,
                non_conformance_number: None,
                notes: None,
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

fn load_linked_tenant_pdf_certs(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    linked_ids: &[String],
) -> Vec<Vec<u8>> {
    if linked_ids.is_empty() {
        return Vec::new();
    }
    let Ok(tenant_dir) = state.tenants.tenant_dir(tenant) else {
        return Vec::new();
    };
    let Ok(canon_root) = tenant_dir.canonicalize() else {
        return Vec::new();
    };
    let rel_paths: Vec<String> = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT storage_rel_path, mime_type, filename, linked_entity_id
                 FROM tenant_files
                 WHERE company = ?1
                 ORDER BY created_at ASC",
            )?;
            let mut out = Vec::new();
            let rows = stmt.query_map([company.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows.flatten() {
                let (rel, mime, fname, lid_opt) = row;
                let is_pdf = mime.eq_ignore_ascii_case("application/pdf")
                    || fname.to_ascii_lowercase().ends_with(".pdf");
                if is_pdf
                    && let Some(lid) = lid_opt
                    && linked_ids.iter().any(|x| x == &lid)
                {
                    out.push(rel);
                }
            }
            Ok(out)
        })
        .unwrap_or_default();

    let mut pdfs = Vec::new();
    for rel in rel_paths {
        let candidate = tenant_dir.join(&rel);
        if let Ok(canon) = candidate.canonicalize()
            && canon.starts_with(&canon_root)
            && let Ok(bytes) = std::fs::read(&canon)
            && bytes.starts_with(b"%PDF-")
        {
            pdfs.push(bytes);
        }
    }
    pdfs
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
    let fai_doc = build_hydrated_fai_doc(&ctx, &qe, &inspections)?;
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

    let fai_doc = build_hydrated_fai_doc(&ctx, &qe, &inspections)?;
    let fai_bytes = render_as9102_fai_pdf(&fai_doc)
        .map_err(|e| ApiV2Err::validation(format!("AS9102 FAI PDF rendering failed: {e}")))?;

    let mut rendered_pdfs = vec![coc_bytes, fai_bytes];

    // Merge attached MTR / anodize / special-process PDF certificates from `tenant_files`.
    let mut linked_ids = vec![ctx.wo_id.clone(), ctx.part_id.as_str().to_string()];
    linked_ids.extend(ctx.remnant_ids.iter().cloned());
    rendered_pdfs.extend(load_linked_tenant_pdf_certs(
        &state,
        &tenant,
        &db,
        &company,
        &linked_ids,
    ));

    // Also merge any Books vault MTR attachments linked to consumed bar-stock remnants.
    if !ctx.mtr_attachment_ids.is_empty()
        && let Ok(ws) = open_synced_books_workspace(&state, &tenant, &db, &company)
    {
        for att_id in &ctx.mtr_attachment_ids {
            if let Ok((_meta, bytes)) = ws.read_attachment(att_id)
                && bytes.starts_with(b"%PDF-")
            {
                rendered_pdfs.push(bytes);
            }
        }
    }

    let slices: Vec<&[u8]> = rendered_pdfs.iter().map(Vec::as_slice).collect();
    let merged = merge_pdf_bytes(&slices)
        .map_err(|e| ApiV2Err::validation(format!("merging cert packet PDFs failed: {e}")))?;
    pdf_response(merged, &format!("cert-packet-{wo_id}"))
}

/// Extension router hook populated by Wave 2 (`BE-W2-C`) for hydrated PDF routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        .route("/tenants/{tenant}/books/checks/{id}/pdf", get(get_books_check_pdf))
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
