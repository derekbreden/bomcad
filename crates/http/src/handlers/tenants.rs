use std::convert::Infallible;
use std::fs;
use std::time::Duration;

use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderName, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::TenantMembership;
use bomcad_erp_core::{CompanyCode, EventStore, Permission, PlantId, Role};
use bomcad_master::BusinessProfile;
use bomcad_platform_db::{TenantDescriptor, TenantHealthStats};
use bomcad_samples::{
    SampleError, SeedSampleRequest, TenantOverviewParams, compute_tenant_overview,
};
use futures_util::StreamExt;
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::caller::{Session, TenantContext};
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody, PathParams,
    QueryParams, RawBody, SseReply,
};
use crate::handlers::auth::DeletedReply;
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_object_schema, qparam};

pub(crate) const BACKUP_DOWNLOAD_PERMS: &[Permission] = &[
    Permission::Admin,
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
];

#[derive(Debug, Deserialize)]
pub struct CreateTenantRequest {
    pub slug: String,
    #[serde(default)]
    pub business_profile: Option<String>,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

#[derive(Debug, Deserialize)]
pub struct GrantMemberRequest {
    pub user_id: String,
    pub roles: Vec<Role>,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMemberRequest {
    pub roles: Vec<Role>,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

#[derive(Debug, Deserialize)]
pub struct MemberPath {
    pub user_id: String,
}

#[derive(Debug, Serialize)]
pub struct TenantMemberEntry {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub roles: Vec<Role>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
}

fn parse_business_profile_flex(raw: &str) -> Option<BusinessProfile> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ag_farm" | "farm" | "agriculture" => Some(BusinessProfile::AgFarm),
        "local_service" | "service" | "field_service" => Some(BusinessProfile::LocalService),
        "smb_general" | "smb" | "general" => Some(BusinessProfile::SmbGeneral),
        "hardware_d2c" | "hardware" | "d2c" => Some(BusinessProfile::HardwareD2c),
        "cnc_job_shop" | "cnc" | "job_shop" => Some(BusinessProfile::CncJobShop),
        "enterprise_mfg" | "enterprise" | "manufacturing" => Some(BusinessProfile::EnterpriseMfg),
        _ => None,
    }
}

fn default_accounting_basis_label(profile: BusinessProfile) -> &'static str {
    match profile {
        BusinessProfile::AgFarm => "cash",
        BusinessProfile::LocalService
        | BusinessProfile::SmbGeneral
        | BusinessProfile::HardwareD2c
        | BusinessProfile::CncJobShop
        | BusinessProfile::EnterpriseMfg => "accrual",
    }
}

fn default_area_for_profile(profile: BusinessProfile) -> &'static str {
    match profile {
        BusinessProfile::AgFarm | BusinessProfile::LocalService | BusinessProfile::SmbGeneral => {
            "books"
        }
        BusinessProfile::HardwareD2c
        | BusinessProfile::CncJobShop
        | BusinessProfile::EnterpriseMfg => "engineering",
    }
}

fn scrub_health_stats(mut stats: TenantHealthStats) -> TenantHealthStats {
    stats.db_path = None;
    stats
}

pub async fn list_tenants(session: Session) -> ApiResult<Vec<TenantDescriptor>> {
    let tenants = session.list_tenants()?;
    Ok(ApiOk::ok(tenants))
}

pub async fn create_tenant(
    session: Session,
    JsonBody(req): JsonBody<CreateTenantRequest>,
) -> ApiCreatedResult<TenantDescriptor> {
    let descriptor = session.create_tenant(
        &req.slug,
        req.business_profile.as_deref(),
        req.allowed_companies,
        req.allowed_plants,
    )?;
    Ok(ApiCreated::new(descriptor))
}

pub async fn get_tenant(ctx: TenantContext) -> ApiResult<JsonValue> {
    let stats = scrub_health_stats(ctx.db.health_stats()?);
    let profile = stats
        .business_profile
        .as_deref()
        .and_then(parse_business_profile_flex)
        .unwrap_or(BusinessProfile::SmbGeneral);
    let mut val = serde_json::to_value(&stats).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "accounting_basis".to_string(),
            json!(default_accounting_basis_label(profile)),
        );
        obj.insert(
            "default_area".to_string(),
            json!(default_area_for_profile(profile)),
        );
    }
    Ok(ApiOk::ok(val).with_tenant(ctx.tenant()))
}

pub async fn list_members(ctx: TenantContext) -> ApiResult<Vec<TenantMemberEntry>> {
    let rows = ctx.tenant_members()?;
    let members = rows
        .into_iter()
        .map(|row| TenantMemberEntry {
            user_id: row.user.user_id,
            email: row.user.email,
            display_name: row.user.display_name,
            roles: row.membership.roles,
            allowed_companies: row.membership.allowed_companies,
            allowed_plants: row.membership.allowed_plants,
        })
        .collect();
    Ok(ApiOk::ok(members).with_tenant(ctx.tenant()))
}

pub async fn get_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
) -> ApiResult<TenantMemberEntry> {
    let Some(m) = ctx
        .app
        .auth()
        .store()
        .get_membership(&path.user_id, ctx.tenant())?
    else {
        return Err(ApiError::not_found(
            "NOT_FOUND",
            format!("user '{}' is not a member of '{}'", path.user_id, ctx.tenant()),
        ));
    };
    let Some(user) = ctx.app.auth().store().get_user_by_id(&m.user_id)? else {
        return Err(ApiError::not_found(
            "NOT_FOUND",
            format!("user '{}' not found", m.user_id),
        ));
    };
    Ok(ApiOk::ok(TenantMemberEntry {
        user_id: user.user_id,
        email: user.email,
        display_name: user.display_name,
        roles: m.roles,
        allowed_companies: m.allowed_companies,
        allowed_plants: m.allowed_plants,
    })
    .with_tenant(ctx.tenant()))
}

pub async fn grant_member(
    ctx: TenantContext,
    JsonBody(req): JsonBody<GrantMemberRequest>,
) -> ApiCreatedResult<TenantMembership> {
    let membership = ctx.app.auth().grant_membership(
        &req.user_id,
        ctx.tenant(),
        req.roles,
        req.allowed_companies,
        req.allowed_plants,
    )?;
    Ok(ApiCreated::new(membership).with_tenant(ctx.tenant()))
}

pub async fn update_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
    JsonBody(req): JsonBody<UpdateMemberRequest>,
) -> ApiResult<TenantMembership> {
    let membership = ctx.app.auth().grant_membership(
        &path.user_id,
        ctx.tenant(),
        req.roles,
        req.allowed_companies,
        req.allowed_plants,
    )?;
    Ok(ApiOk::ok(membership).with_tenant(ctx.tenant()))
}

pub async fn revoke_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
) -> ApiResult<DeletedReply> {
    let deleted = ctx
        .app
        .auth()
        .revoke_membership(&path.user_id, ctx.tenant())?;
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}

pub async fn download_backup(ctx: TenantContext) -> Result<BinaryReply, ApiError> {
    if !ctx.actor().allowed_companies.is_empty() || !ctx.actor().allowed_plants.is_empty() {
        return Err(ApiError::forbidden(
            "FORBIDDEN",
            "downloading a full tenant backup requires unrestricted Admin or Accountant privileges",
        ));
    }
    let tenant = ctx.tenant().to_string();
    let stage_path = ctx
        .tenant_dir()?
        .join(format!(".backup-{}.tar.gz", Uuid::now_v7()));
    let report = ctx.backup_tenant(&stage_path)?;
    let bytes = fs::read(&stage_path)
        .map_err(|e| ApiError::validation(format!("failed reading tenant backup archive: {e}")))?;
    let _ = fs::remove_file(&stage_path);

    Ok(BinaryReply::new(
        "application/gzip",
        format!("{tenant}-backup.tar.gz"),
        bytes,
    )
    .with_header(CACHE_CONTROL, "no-store")
    .with_header(
        HeaderName::from_static("x-bomcad-sha256"),
        &report.archive_sha256,
    ))
}

pub async fn restore_backup(ctx: TenantContext, body: RawBody) -> ApiResult<JsonValue> {
    if !ctx.actor().allowed_companies.is_empty() || !ctx.actor().allowed_plants.is_empty() {
        return Err(ApiError::forbidden(
            "FORBIDDEN",
            "restoring a full tenant backup requires unrestricted Admin privileges",
        ));
    }
    if body.bytes.is_empty() {
        return Err(ApiError::validation("backup restore request body is empty"));
    }
    let ct_lower = body.content_type().to_ascii_lowercase();
    let archive_bytes: Vec<u8> = if ct_lower.starts_with("multipart/form-data") {
        body.multipart_file_bytes()?
    } else if ct_lower.starts_with("application/json") {
        let payload: JsonValue = serde_json::from_slice(&body.bytes)
            .map_err(|e| ApiError::validation(format!("invalid JSON body: {e}")))?;
        let b64 = payload
            .get("archive_base64")
            .or_else(|| payload.get("backup_base64"))
            .or_else(|| payload.get("file_base64"))
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                ApiError::validation("JSON backup restore requires 'archive_base64' string field")
            })?;
        BASE64
            .decode(b64.trim())
            .map_err(|e| ApiError::validation(format!("invalid archive_base64 payload: {e}")))?
    } else {
        body.bytes.to_vec()
    };

    let report = ctx.restore_tenant_in_place(&archive_bytes)?;
    ctx.publish_event(json!({
        "kind": "tenant.backup_restored",
        "tenant": ctx.tenant(),
        "event_count": report.event_count,
        "last_seq": report.last_seq,
        "actor": ctx.actor().id,
    }));
    let data = serde_json::to_value(report).map_err(|e| ApiError::validation(e.to_string()))?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

fn map_sample_err(err: SampleError) -> ApiError {
    match err {
        SampleError::Validation(msg) => ApiError::validation(msg),
        SampleError::Conflict(msg) => ApiError {
            status: StatusCode::CONFLICT,
            code: "CONFLICT",
            message: msg,
            details: None,
            retryable: false,
        },
        SampleError::Erp(inner) => ApiError::from(inner),
    }
}

pub async fn seed_sample(
    session: Session,
    JsonBody(req): JsonBody<SeedSampleRequest>,
) -> ApiCreatedResult<JsonValue> {
    let (_reused, payload) = session.seed_sample(&req).map_err(map_sample_err)?;
    Ok(ApiCreated::new(payload))
}

pub async fn get_overview(
    ctx: TenantContext,
    QueryParams(params): QueryParams<TenantOverviewParams>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let payload = compute_tenant_overview(ctx.tenant(), &tenant_dir, &ctx.db, ctx.actor(), &params)
        .map_err(map_sample_err)?;
    Ok(ApiOk::ok(payload).with_tenant(ctx.tenant()))
}

pub async fn stream_events(ctx: TenantContext) -> Result<SseReply, ApiError> {
    let tenant = ctx.tenant().to_string();
    let last_seq = ctx.db.latest_seq().unwrap_or(0);
    let rx = ctx.subscribe_events();
    let actor = ctx.actor().clone();

    let init = Event::default().event("connected").data(
        json!({
            "tenant": tenant,
            "last_seq": last_seq,
        })
        .to_string(),
    );
    let initial_stream = stream::once(async move { Ok::<Event, Infallible>(init) });

    let live_stream = stream::unfold((rx, actor), |(mut rx, actor)| async move {
        loop {
            match rx.recv().await {
                Ok(payload) => {
                    if let Some(co) = payload.get("company").and_then(JsonValue::as_str)
                        && !co.trim().is_empty()
                        && !actor.can_access_scope(&CompanyCode::new(co), None)
                    {
                        continue;
                    }
                    let event_name = payload
                        .get("event")
                        .or_else(|| payload.get("kind"))
                        .and_then(JsonValue::as_str)
                        .unwrap_or("tenant_event")
                        .to_string();
                    let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
                    let ev = Event::default().event(event_name).data(data);
                    return Some((Ok::<Event, Infallible>(ev), (rx, actor)));
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    });

    let combined = initial_stream.chain(live_stream);
    let sse = Sse::new(combined).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    );
    Ok(SseReply(sse.into_response()))
}

impl QuerySchema for TenantOverviewParams {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("company", String::schema(reg)),
            qparam("as_of", String::schema(reg)),
            qparam("tax_year", i32::schema(reg)),
            qparam("basis", String::schema(reg)),
        ]
    }
}

impl_object_schema!(SeedSampleRequest, "SeedSampleRequest", {
    "sample": String,
    "slug": Option<String> => opt,
    "legal_name": Option<String> => opt,
    "reuse_existing": bool => opt,
});

impl_object_schema!(UpdateMemberRequest, "UpdateMemberRequest", {
    "roles": Vec<Role>,
    "allowed_companies": Vec<CompanyCode> => opt,
    "allowed_plants": Vec<PlantId> => opt,
});
