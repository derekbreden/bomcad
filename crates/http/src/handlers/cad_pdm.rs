use axum::http::{HeaderName, StatusCode, header};
use bomcad_cad_bridge::service::redlines::{
    CompareDrawingsQuery, CreateDrawingRedlineRequest, DrawingRedlinesQuery,
    UpdateDrawingRedlineRequest, UpsertDrawingBalloonRequest, compare_drawings, create_redline,
    delete_balloon, delete_redline, list_balloons, list_redlines, patch_redline, upsert_balloon,
};
use bomcad_cad_bridge::service::vault::{
    FileCheckinRequest, FileCheckoutRequest, FileForceUnlockRequest, FileReviseRequest,
    FileTransitionRequest, ListTenantFilesQuery, UploadTenantFileRequest, checkin_file,
    checkout_file, download_file, force_unlock, get_file_history, get_file_references, list_files,
    revise_file, transition_file, undo_checkout, upload_file,
};
use bomcad_cad_bridge::service::{
    CadBinaryReply, CadCaller, CadOutcome, CadServiceError, CompanyOnlyQuery,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody,
    OptionalJsonBody, PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct FileIdPath {
    pub file_id: String,
}

#[derive(Debug, Deserialize)]
pub struct FileBalloonPath {
    pub file_id: String,
    pub balloon_id: String,
}

#[derive(Debug, Deserialize)]
pub struct FileRedlinePath {
    pub file_id: String,
    pub redline_id: String,
}

pub(crate) fn map_cad_err(err: CadServiceError) -> ApiError {
    match err {
        CadServiceError::BadRequest {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::BAD_REQUEST, code, message, details),
        CadServiceError::Validation(msg) => ApiError::validation(msg),
        CadServiceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        CadServiceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        CadServiceError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        CadServiceError::Unprocessable {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::UNPROCESSABLE_ENTITY, code, message, details),
        CadServiceError::Internal(msg) => ApiError::internal(msg),
        CadServiceError::Erp(e) => e.into(),
    }
}

pub(crate) fn emit_cad_outcome(ctx: &TenantContext, outcome: CadOutcome) -> JsonValue {
    if let Some(ev) = outcome.notify_event {
        ctx.publish_event(ev);
    }
    outcome.data
}

pub(crate) fn with_cad_caller<T, F>(ctx: &TenantContext, f: F) -> Result<T, ApiError>
where
    F: FnOnce(&CadCaller<'_>) -> Result<T, CadServiceError>,
{
    let host_roots = ctx.cad_host_roots()?;
    let member_names = ctx.member_display_names();
    let resolve_user = |uid: &str| ctx.resolve_user_display_name(uid);
    let caller = CadCaller {
        tenant: ctx.tenant(),
        user_id: &ctx.principal.user_id,
        display_name: ctx.display_name(),
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
        host_roots: &host_roots,
        resolve_user: &resolve_user,
        member_names: &member_names,
    };
    f(&caller).map_err(map_cad_err)
}

pub(crate) fn into_binary_reply(reply: CadBinaryReply, fallback_name: String) -> BinaryReply {
    let filename = reply.filename.unwrap_or(fallback_name);
    let mut out = BinaryReply::new(reply.content_type, filename, reply.bytes)
        .inline()
        .with_header(HeaderName::from_static("x-bomcad-sha256"), &reply.sha256);
    if let Some(cc) = reply.cache_control {
        out = out.with_header(header::CACHE_CONTROL, &cc);
    }
    out
}

fn qp_str(reg: &mut SchemaRegistry, name: &'static str, required: bool) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required,
        schema: String::schema(reg),
    }
}

impl QuerySchema for CompanyOnlyQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company", false)]
    }
}

impl QuerySchema for ListTenantFilesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company", false),
            qp_str(reg, "linked_entity_kind", false),
            qp_str(reg, "linked_entity_id", false),
            qp_str(reg, "pdm_state", false),
            qp_str(reg, "doc_number", false),
        ]
    }
}

impl QuerySchema for DrawingRedlinesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company", false),
            QueryParamSpec {
                name: "page",
                required: false,
                schema: u32::schema(reg),
            },
            qp_str(reg, "status", false),
            qp_str(reg, "kind", false),
            qp_str(reg, "eco_id", false),
        ]
    }
}

impl QuerySchema for CompareDrawingsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company", false),
            qp_str(reg, "before_file_id", true),
            qp_str(reg, "after_file_id", true),
        ]
    }
}

impl ApiSchema for UploadTenantFileRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UploadTenantFileRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("filename", String::schema(r), true),
                ("mime_type", String::schema(r), false),
                ("content_base64", String::schema(r), true),
                ("linked_entity_kind", String::schema(r), false),
                ("linked_entity_id", String::schema(r), false),
                ("doc_number", String::schema(r), false),
                ("revision", String::schema(r), false),
                ("pdm_state", String::schema(r), false),
                ("supersedes_file_id", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("doc_kind", String::schema(r), false),
                ("parent_file_ids", Vec::<String>::schema(r), false),
                ("child_file_ids", Vec::<String>::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FileCheckoutRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FileCheckoutRequest", |r| {
            object_schema(vec![("company", String::schema(r), false)])
        })
    }
}

impl ApiSchema for FileCheckinRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FileCheckinRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("revision", String::schema(r), false),
                ("increment_revision", bool::schema(r), false),
                ("doc_number", String::schema(r), false),
                ("supersedes_file_id", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("filename", String::schema(r), false),
                ("mime_type", String::schema(r), false),
                ("content_base64", String::schema(r), false),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FileReviseRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FileReviseRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("revision", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FileTransitionRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FileTransitionRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("to_state", String::schema(r), true),
                ("eco_id", String::schema(r), false),
                ("note", String::schema(r), false),
                ("doc_kind", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FileForceUnlockRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FileForceUnlockRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpsertDrawingBalloonRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpsertDrawingBalloonRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("id", String::schema(r), false),
                ("plan_id", String::schema(r), false),
                ("characteristic_id", String::schema(r), false),
                ("balloon_no", u32::schema(r), false),
                ("page", u32::schema(r), false),
                ("x_pct", f64::schema(r), true),
                ("y_pct", f64::schema(r), true),
                ("label", String::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for CreateDrawingRedlineRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateDrawingRedlineRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("kind", String::schema(r), true),
                ("page", u32::schema(r), false),
                ("x", f64::schema(r), true),
                ("y", f64::schema(r), true),
                ("width", f64::schema(r), false),
                ("height", f64::schema(r), false),
                ("points", Vec::<JsonValue>::schema(r), false),
                ("label", String::schema(r), false),
                ("text", String::schema(r), true),
                ("color", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("characteristic_no", u32::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpdateDrawingRedlineRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpdateDrawingRedlineRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("kind", String::schema(r), false),
                ("page", u32::schema(r), false),
                ("x", f64::schema(r), false),
                ("y", f64::schema(r), false),
                ("width", f64::schema(r), false),
                ("height", f64::schema(r), false),
                ("points", Vec::<JsonValue>::schema(r), false),
                ("label", String::schema(r), false),
                ("text", String::schema(r), false),
                ("color", String::schema(r), false),
                ("eco_id", String::schema(r), false),
                ("characteristic_no", u32::schema(r), false),
                ("status", String::schema(r), false),
                ("resolution_note", String::schema(r), false),
            ])
        })
    }
}

pub async fn post_upload_file(
    ctx: TenantContext,
    JsonBody(body): JsonBody<UploadTenantFileRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| upload_file(&ctx.db, caller, body))?;
    Ok(ApiCreated::new(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_list_files(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListTenantFilesQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| list_files(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_download_file(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> Result<BinaryReply, ApiError> {
    let reply = with_cad_caller(&ctx, |caller| {
        download_file(&ctx.db, caller, &path.file_id, &query)
    })?;
    Ok(into_binary_reply(reply, path.file_id))
}

pub async fn post_checkout_file(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<FileCheckoutRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        checkout_file(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_checkin_file(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<FileCheckinRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        checkin_file(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_undo_checkout(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<FileCheckoutRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        undo_checkout(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_force_unlock(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<FileForceUnlockRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        force_unlock(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_revise_file(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<FileReviseRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        revise_file(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiCreated::new(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_transition_file(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    JsonBody(body): JsonBody<FileTransitionRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        transition_file(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_file_history_view(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        get_file_history(&ctx.db, caller, &path.file_id, &query)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_file_references_view(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        get_file_references(&ctx.db, caller, &path.file_id, &query)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_file_balloons(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        list_balloons(&ctx.db, caller, &path.file_id, &query)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_file_balloon(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    JsonBody(body): JsonBody<UpsertDrawingBalloonRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        upsert_balloon(&ctx.db, caller, &path.file_id, body)
    })?;
    Ok(ApiCreated::new(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn delete_file_balloon(
    ctx: TenantContext,
    PathParams(path): PathParams<FileBalloonPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        delete_balloon(&ctx.db, caller, &path.file_id, &path.balloon_id, &query)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_file_redlines(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<DrawingRedlinesQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        list_redlines(&ctx.db, caller, &path.file_id, &query)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn post_file_redline(
    ctx: TenantContext,
    PathParams(path): PathParams<FileIdPath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
    JsonBody(body): JsonBody<CreateDrawingRedlineRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        create_redline(&ctx.db, caller, &path.file_id, &query, body)
    })?;
    Ok(ApiCreated::new(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn patch_file_redline(
    ctx: TenantContext,
    PathParams(path): PathParams<FileRedlinePath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
    JsonBody(body): JsonBody<UpdateDrawingRedlineRequest>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        patch_redline(&ctx.db, caller, &path.file_id, &path.redline_id, &query, body)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn delete_file_redline(
    ctx: TenantContext,
    PathParams(path): PathParams<FileRedlinePath>,
    QueryParams(query): QueryParams<CompanyOnlyQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| {
        delete_redline(&ctx.db, caller, &path.file_id, &path.redline_id, &query)
    })?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}

pub async fn get_compare_drawings(
    ctx: TenantContext,
    QueryParams(query): QueryParams<CompareDrawingsQuery>,
) -> ApiResult<JsonValue> {
    let outcome = with_cad_caller(&ctx, |caller| compare_drawings(&ctx.db, caller, &query))?;
    Ok(ApiOk::ok(emit_cad_outcome(&ctx, outcome)).with_tenant(ctx.tenant()))
}
