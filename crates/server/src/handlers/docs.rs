use axum::http::{HeaderName, StatusCode};
use bomcad_docs::commercial::{
    BankReconciliationPdfRequest, BatchVoucherCheckPdfRequest, render_bank_reconciliation,
    render_books_check_by_id, render_check, render_checks_batch, render_invoice, render_quote,
};
use bomcad_docs::compliance::{
    CertPacketRequest, render_cert_packet, render_coc, render_fai, render_work_order_cert_packet,
    render_work_order_coc, render_work_order_fai,
};
use bomcad_docs::production::{
    PickListPdfRequest, TravelerPdfRequest, render_pick_list, render_traveler,
    render_work_order_pick_list,
};
use bomcad_docs::purchasing_sales::{
    PurchaseOrderPdfRequest, render_purchase_order, render_sales_order_acknowledgement,
};
use bomcad_docs::quality_eco::{render_capa_8d, render_eco_packet, render_ncr_report};
use bomcad_docs::{DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{ApiError, BinaryReply, JsonBody, PathParams, QueryParams};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct DocumentIdPath {
    pub id: String,
}

fn map_docs_err(err: DocsError) -> ApiError {
    match err {
        DocsError::Validation(msg) => ApiError::validation(msg),
        DocsError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        DocsError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        DocsError::Unprocessable {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::UNPROCESSABLE_ENTITY, code, message, details),
        DocsError::Erp(e) => e.into(),
    }
}

fn pdf_reply(artifact: PdfArtifact) -> BinaryReply {
    BinaryReply::new("application/pdf", artifact.filename, artifact.bytes)
        .inline()
        .with_header(HeaderName::from_static("x-bomcad-sha256"), &artifact.sha256)
}

fn with_docs_caller<F>(ctx: &TenantContext, f: F) -> Result<BinaryReply, ApiError>
where
    F: FnOnce(DocsCaller<'_>) -> DocsResult<PdfArtifact>,
{
    let lookup = |user_id: &str| ctx.resolve_user_display_name(user_id);
    let caller = DocsCaller {
        actor: ctx.actor(),
        display_name: ctx.display_name(),
        email: ctx.email(),
        resolve_user: &lookup,
    };
    let artifact = f(caller).map_err(map_docs_err)?;
    Ok(pdf_reply(artifact))
}

fn qp_str(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: String::schema(reg),
    }
}

fn qp_bool(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: bool::schema(reg),
    }
}

fn qp_f64(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: f64::schema(reg),
    }
}

impl QuerySchema for HydratedPdfQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_bool(reg, "internal_draft_preview"),
            qp_bool(reg, "include_drawings"),
            qp_bool(reg, "preprinted_stock"),
            qp_str(reg, "stock"),
            qp_bool(reg, "draw_form_guides"),
            qp_f64(reg, "offset_x_mm"),
            qp_f64(reg, "offset_y_mm"),
        ]
    }
}

impl ApiSchema for BatchVoucherCheckPdfRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BatchVoucherCheckPdfRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("check_ids", Vec::<String>::schema(r), false),
                ("checks", Vec::<JsonValue>::schema(r), false),
                ("branding", JsonValue::schema(r), false),
                ("preprinted_stock", bool::schema(r), false),
                ("draw_form_guides", bool::schema(r), false),
                ("offset_x_mm", f64::schema(r), false),
                ("offset_y_mm", f64::schema(r), false),
                ("bank_address_lines", Vec::<String>::schema(r), false),
                ("account_names", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for BankReconciliationPdfRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BankReconciliationPdfRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("account_code", String::schema(r), true),
                ("statement_date", String::schema(r), false),
                ("statement_ending_balance", JsonValue::schema(r), false),
                ("statement_beginning_balance", JsonValue::schema(r), false),
                ("statement_period_start", String::schema(r), false),
                ("reconciliation_id", String::schema(r), false),
                ("page_size_a4", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CertPacketRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CertPacketRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("packet_id", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("packing_slip", JsonValue::schema(r), false),
                ("coc", JsonValue::schema(r), false),
                ("fai", JsonValue::schema(r), false),
                ("mtr_pdfs_base64", Vec::<String>::schema(r), false),
                ("mtr_attachment_ids", Vec::<String>::schema(r), false),
                ("drawing_file_ids", Vec::<String>::schema(r), false),
                ("internal_draft_preview", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for TravelerPdfRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("TravelerPdfRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), false),
                ("work_order", JsonValue::schema(r), false),
                ("routing", JsonValue::schema(r), false),
                ("context", JsonValue::schema(r), false),
                ("facility_name", String::schema(r), false),
                ("part_description", String::schema(r), false),
                ("part_dimensions", JsonValue::schema(r), false),
                ("material_spec", String::schema(r), false),
                ("mes_base_url", String::schema(r), false),
                ("work_center_names", JsonValue::schema(r), false),
                ("safety_and_tooling_notes", Vec::<String>::schema(r), false),
                ("page_size_a4", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PickListPdfRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PickListPdfRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("work_order_id", String::schema(r), true),
                ("page_size_a4", bool::schema(r), false),
                ("notes", Vec::<String>::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PurchaseOrderPdfRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PurchaseOrderPdfRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("po_id", String::schema(r), false),
                ("purchase_order", JsonValue::schema(r), false),
                ("context", JsonValue::schema(r), false),
                ("po_number", String::schema(r), false),
                ("vendor_id", String::schema(r), false),
                ("vendor_name", String::schema(r), false),
                ("plant_id", String::schema(r), false),
                ("order_date", String::schema(r), false),
                ("required_date", String::schema(r), false),
                ("vendor_confirmed_date", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("status", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), false),
                ("include_linked_drawings", bool::schema(r), false),
                ("drawing_file_ids", Vec::<String>::schema(r), false),
                ("internal_draft_preview", bool::schema(r), false),
            ])
        })
    }
}

pub async fn post_quote(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| render_quote(&ctx.db, caller, body))
}

pub async fn post_invoice(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_invoice(&ctx.db, &tenant_dir, caller, body)
    })
}

pub async fn post_traveler(
    ctx: TenantContext,
    JsonBody(body): JsonBody<TravelerPdfRequest>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| render_traveler(&ctx.db, caller, body))
}

pub async fn post_check(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_check(&ctx.db, &tenant_dir, caller, body)
    })
}

pub async fn post_checks_batch(
    ctx: TenantContext,
    JsonBody(body): JsonBody<BatchVoucherCheckPdfRequest>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_checks_batch(&ctx.db, &tenant_dir, caller, body)
    })
}

pub async fn post_fai(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| render_fai(&ctx.db, caller, body))
}

pub async fn post_coc(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| render_coc(&ctx.db, caller, body))
}

pub async fn post_cert_packet(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CertPacketRequest>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_cert_packet(&ctx.db, &tenant_dir, caller, body)
    })
}

pub async fn post_purchase_order(
    ctx: TenantContext,
    JsonBody(body): JsonBody<PurchaseOrderPdfRequest>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_purchase_order(&ctx.db, &tenant_dir, caller, body)
    })
}

pub async fn post_pick_list(
    ctx: TenantContext,
    JsonBody(body): JsonBody<PickListPdfRequest>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| render_pick_list(&ctx.db, caller, body))
}

pub async fn post_bank_reconciliation(
    ctx: TenantContext,
    JsonBody(body): JsonBody<BankReconciliationPdfRequest>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_bank_reconciliation(&ctx.db, &tenant_dir, caller, body)
    })
}

pub async fn get_books_check_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_books_check_by_id(&ctx.db, &tenant_dir, caller, &path.id, &query)
    })
}

pub async fn get_work_order_pick_list_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_work_order_pick_list(&ctx.db, caller, &path.id, &query)
    })
}

pub async fn get_work_order_fai_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_work_order_fai(&ctx.db, caller, &path.id, &query)
    })
}

pub async fn get_work_order_coc_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_work_order_coc(&ctx.db, caller, &path.id, &query)
    })
}

pub async fn get_work_order_cert_packet_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    with_docs_caller(&ctx, |caller| {
        render_work_order_cert_packet(&ctx.db, &tenant_dir, caller, &path.id, &query)
    })
}

pub async fn get_sales_order_acknowledgement_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_sales_order_acknowledgement(&ctx.db, caller, &path.id, &query)
    })
}

pub async fn get_eco_packet_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_eco_packet(&ctx.db, caller, &path.id, &query)
    })
}

pub async fn get_ncr_report_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_ncr_report(&ctx.db, caller, &path.id, &query)
    })
}

pub async fn get_capa_8d_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<DocumentIdPath>,
    QueryParams(query): QueryParams<HydratedPdfQuery>,
) -> Result<BinaryReply, ApiError> {
    with_docs_caller(&ctx, |caller| {
        render_capa_8d(&ctx.db, caller, &path.id, &query)
    })
}
