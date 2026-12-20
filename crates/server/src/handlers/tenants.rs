use std::convert::Infallible;
use std::fs;
use std::time::Duration;

use axum::http::header::CACHE_CONTROL;
use axum::http::HeaderName;
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::{
    AVAILABLE_MEMBER_ROLES, GrantMemberInput, GrantMemberOutcome, MemberError, TenantMemberView,
    UpdateMemberInput,
};
use bomcad_books::WorkspaceVerificationReport;
use bomcad_erp_core::{Actor, CompanyCode, Currency, EventStore, Permission, PlantId, Role};
use bomcad_master::BusinessProfile;
use bomcad_platform_db::{TenantHealthStats, validate_tenant_slug};
use bomcad_samples::{
    SampleError, SeedSampleRequest, TenantOverviewParams, compute_tenant_overview,
};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::caller::{Session, TenantContext};
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiOkOrCreated, ApiOkOrCreatedResult, ApiResult,
    BinaryReply, JsonBody, PathParams, QueryParams, RawBody, SseReply,
};
use crate::handlers::auth::DeletedReply;
use crate::schema::{
    QueryParamSpec, QuerySchema, SchemaRegistry, impl_object_schema, qp_i32, qp_str,
};

pub(crate) const BACKUP_DOWNLOAD_PERMS: &[Permission] = &[
    Permission::Admin,
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
];

fn default_currency() -> Currency {
    Currency::USD
}

fn default_fiscal_year_start_month() -> u8 {
    1
}

#[derive(Debug, Deserialize)]
pub struct CreateTenantRequest {
    #[serde(alias = "tenant_id")]
    pub slug: String,
    #[serde(default)]
    pub legal_name: Option<String>,
    #[serde(default)]
    pub company_code: Option<String>,
    #[serde(default, alias = "coa_template", alias = "profile")]
    pub business_profile: Option<String>,
    #[serde(default)]
    pub industry: Option<String>,
    #[serde(default)]
    pub accounting_basis: Option<String>,
    #[serde(default = "default_currency", alias = "functional_currency")]
    pub currency: Currency,
    #[serde(default = "default_fiscal_year_start_month")]
    pub fiscal_year_start_month: u8,
    #[serde(default)]
    pub country_iso2: String,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

#[derive(Debug, Serialize)]
pub struct TenantSummaryView {
    pub slug: String,
    pub legal_name: Option<String>,
    pub business_profile: Option<String>,
    pub accounting_basis: String,
    pub default_area: String,
    pub has_hana_sandbox: bool,
    pub schema_version: u32,
    pub last_seq: u64,
    pub event_count: u64,
    pub companies: Vec<CompanyCode>,
    pub wal_mode: bool,
    pub reader_pool_size: usize,
}

#[derive(Debug, Serialize)]
pub struct TenantsListReply {
    pub tenants: Vec<TenantSummaryView>,
}

#[derive(Debug, Deserialize)]
pub struct MemberPath {
    pub user_id: String,
}

#[derive(Debug, Serialize)]
pub struct MembersListReply {
    pub tenant: String,
    pub members: Vec<TenantMemberView>,
    pub can_manage: bool,
    pub available_roles: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct MemberUpdatedReply {
    pub member: TenantMemberView,
}

fn map_member_err(err: MemberError) -> ApiError {
    match err {
        MemberError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        MemberError::Validation(msg) => ApiError::validation(msg),
        MemberError::Conflict(msg) => ApiError::conflict("CONFLICT", msg),
        MemberError::Erp(inner) => ApiError::from(inner),
    }
}

fn map_sample_err(err: SampleError) -> ApiError {
    match err {
        SampleError::Validation(msg) => ApiError::validation(msg),
        SampleError::Conflict(msg) => ApiError::conflict("CONFLICT", msg),
        SampleError::Erp(inner) => ApiError::from(inner),
    }
}

fn parse_business_profile_flex(raw: &str) -> Option<BusinessProfile> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ag_farm" | "farm" | "agriculture" => Some(BusinessProfile::AgFarm),
        "local_service" | "service" => Some(BusinessProfile::LocalService),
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

struct ParsedCreateTenant {
    slug: String,
    profile: BusinessProfile,
    accounting_basis: &'static str,
    default_area: &'static str,
}

fn parse_create_tenant(req: &CreateTenantRequest) -> Result<ParsedCreateTenant, ApiError> {
    let slug = req.slug.trim().to_string();
    validate_tenant_slug(&slug)?;
    if !(1..=12).contains(&req.fiscal_year_start_month) {
        return Err(ApiError::validation(
            "fiscal_year_start_month must be between 1 and 12",
        ));
    }
    let raw_profile = req
        .business_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| req.industry.as_deref().map(str::trim).filter(|s| !s.is_empty()));
    let profile = match raw_profile {
        Some(raw) => parse_business_profile_flex(raw)
            .ok_or_else(|| ApiError::validation(format!("unsupported business_profile '{raw}'")))?,
        None => BusinessProfile::SmbGeneral,
    };
    let accounting_basis = match req
        .accounting_basis
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) if raw.eq_ignore_ascii_case("cash") => "cash",
        Some(raw) if raw.eq_ignore_ascii_case("accrual") => "accrual",
        Some(other) => {
            return Err(ApiError::validation(format!(
                "invalid accounting_basis '{other}'; expected 'cash' or 'accrual'"
            )));
        }
        None => default_accounting_basis_label(profile),
    };
    Ok(ParsedCreateTenant {
        slug,
        profile,
        accounting_basis,
        default_area: default_area_for_profile(profile),
    })
}

fn decode_backup_archive(body: &RawBody) -> Result<Vec<u8>, ApiError> {
    if body.bytes.is_empty() {
        return Err(ApiError::validation("backup restore request body is empty"));
    }
    let ct_lower = body.content_type().to_ascii_lowercase();
    if ct_lower.starts_with("multipart/form-data") {
        return body.multipart_file_bytes();
    }
    if ct_lower.starts_with("application/json") {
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
        return BASE64
            .decode(b64.trim())
            .map_err(|e| ApiError::validation(format!("invalid archive_base64 payload: {e}")));
    }
    Ok(body.bytes.to_vec())
}

fn build_tenant_sse_reply(
    tenant: String,
    last_seq: u64,
    rx: broadcast::Receiver<JsonValue>,
    actor: Actor,
) -> SseReply {
    let init = Event::default().event("connected").data(
        json!({ "tenant": tenant, "last_seq": last_seq }).to_string(),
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
    let sse = Sse::new(initial_stream.chain(live_stream)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    );
    SseReply(sse.into_response())
}

pub async fn list_tenants(session: Session) -> ApiResult<TenantsListReply> {
    let descriptors = session.list_tenants()?;
    let mut tenants = Vec::with_capacity(descriptors.len());
    for desc in descriptors {
        let Some((stats, legal_name, company_profile, has_hana_sandbox)) =
            session.inspect_authorized_tenant(&desc.slug)
        else {
            continue;
        };
        let business_profile = stats
            .business_profile
            .filter(|s| !s.trim().is_empty())
            .or(company_profile);
        let parsed = business_profile
            .as_deref()
            .and_then(parse_business_profile_flex)
            .unwrap_or(BusinessProfile::SmbGeneral);
        tenants.push(TenantSummaryView {
            slug: desc.slug,
            legal_name,
            business_profile,
            accounting_basis: default_accounting_basis_label(parsed).to_string(),
            default_area: default_area_for_profile(parsed).to_string(),
            has_hana_sandbox,
            schema_version: stats.schema_version,
            last_seq: stats.last_seq,
            event_count: stats.event_count,
            companies: stats.companies,
            wal_mode: stats.wal_mode,
            reader_pool_size: stats.reader_pool_size,
        });
    }
    Ok(ApiOk::ok(TenantsListReply { tenants }))
}

fn check_setup(session: &Session) -> Result<(), ApiError> {
    if let Some(owner) = session.app.auth().store().hosted_owner()
        && (session.user.email != owner || session.app.tenant_count() > 0)
    {
        return Err(ApiError::forbidden(
            "HOSTED_COMPANY",
            "Only the owner can set up the hosted company.",
        ));
    }
    Ok(())
}

pub async fn create_tenant(
    session: Session,
    JsonBody(req): JsonBody<CreateTenantRequest>,
) -> ApiCreatedResult<JsonValue> {
    check_setup(&session)?;
    let parsed = parse_create_tenant(&req)?;
    let (company, coa_accounts_seeded, health) = session.create_tenant(
        &parsed.slug,
        parsed.profile,
        parsed.accounting_basis,
        parsed.default_area,
        req.legal_name.as_deref(),
        req.company_code.as_deref(),
        req.currency,
        req.fiscal_year_start_month,
        &req.country_iso2,
        req.allowed_companies,
        req.allowed_plants,
    )?;
    Ok(ApiCreated::new(json!({
        "slug": parsed.slug,
        "business_profile": parsed.profile.as_str(),
        "coa_template": parsed.profile.as_str(),
        "accounting_basis": parsed.accounting_basis,
        "default_area": parsed.default_area,
        "company": company,
        "coa_accounts_seeded": coa_accounts_seeded,
        "health": health,
    })))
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

pub async fn list_members(ctx: TenantContext) -> ApiResult<MembersListReply> {
    let can_manage = !ctx.is_agent() && ctx.actor().roles.contains(&Role::Admin);
    let members = ctx
        .app
        .auth()
        .list_tenant_member_views(ctx.tenant())
        .map_err(map_member_err)?;
    Ok(ApiOk::ok(MembersListReply {
        tenant: ctx.tenant().to_string(),
        members,
        can_manage,
        available_roles: AVAILABLE_MEMBER_ROLES.to_vec(),
    })
    .with_tenant(ctx.tenant()))
}

pub async fn get_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
) -> ApiResult<TenantMemberView> {
    let entry = ctx
        .app
        .auth()
        .get_tenant_member_view(ctx.tenant(), &path.user_id)
        .map_err(map_member_err)?;
    Ok(ApiOk::ok(entry).with_tenant(ctx.tenant()))
}

pub async fn grant_member(
    ctx: TenantContext,
    JsonBody(req): JsonBody<GrantMemberInput>,
) -> ApiCreatedResult<GrantMemberOutcome> {
    let outcome = ctx
        .app
        .auth()
        .invite_or_grant_member(ctx.tenant(), req)
        .map_err(map_member_err)?;
    ctx.publish_event(json!({
        "kind": "team.member_added",
        "user_id": outcome.member.user_id,
        "email": outcome.member.email,
        "roles": outcome.member.roles,
        "actor": ctx.actor().id,
    }));
    Ok(ApiCreated::new(outcome).with_tenant(ctx.tenant()))
}

pub async fn update_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
    JsonBody(req): JsonBody<UpdateMemberInput>,
) -> ApiResult<MemberUpdatedReply> {
    let member = ctx
        .app
        .auth()
        .update_tenant_member(ctx.tenant(), &path.user_id, req)
        .map_err(map_member_err)?;
    Ok(ApiOk::ok(MemberUpdatedReply { member }).with_tenant(ctx.tenant()))
}

pub async fn revoke_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
) -> ApiResult<DeletedReply> {
    let deleted = ctx
        .app
        .auth()
        .revoke_tenant_member(ctx.tenant(), &path.user_id)
        .map_err(map_member_err)?;
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}

pub async fn download_backup(ctx: TenantContext) -> Result<BinaryReply, ApiError> {
    if !ctx.actor().allowed_companies.is_empty() || !ctx.actor().allowed_plants.is_empty() {
        return Err(ApiError::forbidden(
            "FORBIDDEN",
            "downloading a full tenant backup requires unrestricted Admin or Accountant privileges",
        ));
    }
    let stage_path = ctx
        .tenant_dir()?
        .join(format!(".backup-{}.tar.gz", Uuid::now_v7()));
    let report = ctx.backup_tenant(&stage_path)?;
    let bytes = fs::read(&stage_path)
        .map_err(|e| ApiError::validation(format!("failed reading tenant backup archive: {e}")))?;
    let _ = fs::remove_file(&stage_path);
    Ok(BinaryReply::new(
        "application/gzip",
        format!("{}-backup.tar.gz", ctx.tenant()),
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
    let archive_bytes = decode_backup_archive(&body)?;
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

pub async fn seed_sample(
    session: Session,
    JsonBody(req): JsonBody<SeedSampleRequest>,
) -> ApiOkOrCreatedResult<JsonValue> {
    check_setup(&session)?;
    let (reused, payload) = session.seed_sample(&req).map_err(map_sample_err)?;
    Ok(if reused {
        ApiOkOrCreated::ok(payload)
    } else {
        ApiOkOrCreated::created(payload)
    })
}

#[derive(Debug, Deserialize)]
pub struct VerifyWorkspaceQuery {
    #[serde(default)]
    pub company: Option<String>,
}

pub async fn verify_workspace(
    ctx: TenantContext,
    QueryParams(params): QueryParams<VerifyWorkspaceQuery>,
) -> ApiResult<WorkspaceVerificationReport> {
    let requested = params
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new)
        .or_else(|| ctx.actor().allowed_companies.first().cloned());
    if let Some(ref company) = requested
        && !ctx.actor().can_access_scope(company, None)
    {
        return Err(ApiError::forbidden(
            "FORBIDDEN",
            format!("company '{company}' is outside caller scope"),
        ));
    }
    let report = bomcad_books::verify_tenant_db(&ctx.db, requested.as_ref())?;
    let resolved = CompanyCode::new(&report.company_code);
    if !ctx.actor().can_access_scope(&resolved, None) {
        return Err(ApiError::forbidden(
            "FORBIDDEN",
            format!("company '{resolved}' is outside caller scope"),
        ));
    }
    Ok(ApiOk::ok(report).with_tenant(ctx.tenant()))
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
    let last_seq = ctx.db.latest_seq().unwrap_or(0);
    Ok(build_tenant_sse_reply(
        ctx.tenant().to_string(),
        last_seq,
        ctx.subscribe_events(),
        ctx.actor().clone(),
    ))
}

impl QuerySchema for VerifyWorkspaceQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl QuerySchema for TenantOverviewParams {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "as_of"),
            qp_i32(reg, "tax_year"),
            qp_str(reg, "basis"),
        ]
    }
}

impl_object_schema!(SeedSampleRequest, "SeedSampleRequest", {
    "sample": String,
    "slug": Option<String> => opt,
    "legal_name": Option<String> => opt,
    "reuse_existing": bool => opt,
    "utc_offset_minutes": Option<i32> => opt,
});
