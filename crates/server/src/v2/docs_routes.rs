//! White-Label PDF & Honest Compliance Packet routes under `/api/v2/tenants/{tenant}/docs/*`.
//!
//! Hard invariants:
//! - Every route fails closed via [`authenticate_for_tenant`] + company scope check.
//! - White-label branding defaults automatically from the tenant's own `CompanyRecord` in
//!   `MasterStore` (zero hardcoded VoltTrack / Bomcad demo strings).
//! - `POST /docs/coc` (and `POST /docs/cert-packet` when a CoC is included) enforces
//!   [`bomcad_docs_pdf::validate_coc_doc`] and **FAILS CLOSED with `HTTP 422 COC_EVIDENCE_MISSING`**
//!   whenever zero physical QA inspection measurements exist — NEVER fabricating passing data.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use bomcad_books::{
    InvoiceLineTraceMeta, InvoiceRenderOptions, is_live_payment_url,
    render_domestic_invoice_pdf_with_options,
};
use bomcad_docs_pdf::{
    Align, As9102FaiDoc, BadgeStyle, CellContent, CertificateOfConformanceData,
    CommercialInvoiceData, DocumentMeta, PackingSlipData, PageSize, PartDimensionsMm,
    PartyAddress, PdfDocument, QuotePdfDoc, TableColumn, TableRow, TravelerContext,
    VoucherCheckDoc, merge_pdf_bytes, render_as9102_fai_pdf, render_coc_pdf,
    render_commercial_invoice_pdf, render_packing_slip_pdf, render_quote_pdf,
    render_shop_floor_traveler_pdf, render_voucher_check_pdf, validate_coc_doc,
};
use bomcad_erp_core::{CompanyBranding, CompanyCode, Currency, Qty, Unit};
use bomcad_master::{
    CompanyRecord, ItemRecord, ListQuery, MasterStore, RoutingRecord, WorkCenterRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::{
    OpsEngine, Routing, RoutingId, RoutingOperation, WorkCenterId, WorkOrder, WorkOrderId,
    WorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use bomcad_quality::QualityEngine;
use chrono::NaiveDate;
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
