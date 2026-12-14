use std::collections::BTreeSet;
use std::convert::Infallible;
use std::fs;
use std::time::Duration;

use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderName, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_auth::{AuthMode, generate_random_token, normalize_email};
use bomcad_erp_core::{CompanyCode, Currency, EventStore, Permission, PlantId, Role};
use bomcad_master::BusinessProfile;
use bomcad_platform_db::{TenantHealthStats, validate_tenant_slug};
use bomcad_samples::{
    SampleError, SeedSampleRequest, TenantOverviewParams, compute_tenant_overview,
};
use chrono::Utc;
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
pub struct GrantMemberRequest {
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMemberRequest {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub allowed_companies: Option<Vec<CompanyCode>>,
    #[serde(default)]
    pub allowed_plants: Option<Vec<PlantId>>,
    #[serde(default)]
    pub is_active: Option<bool>,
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
    pub is_active: bool,
    pub created_at: String,
    pub role: &'static str,
    pub roles: Vec<Role>,
    pub role_labels: Vec<&'static str>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
    pub is_local_owner: bool,
}

#[derive(Debug, Serialize)]
pub struct MembersListReply {
    pub tenant: String,
    pub members: Vec<TenantMemberEntry>,
    pub can_manage: bool,
    pub available_roles: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct MemberCreatedReply {
    pub member: TenantMemberEntry,
    pub created_user: bool,
    pub temporary_password_generated: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberUpdatedReply {
    pub member: TenantMemberEntry,
}

fn parse_member_role(raw: &str) -> Result<Role, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "administrator" => Ok(Role::Admin),
        "engineer" | "engineering" => Ok(Role::Engineer),
        "buyer" | "procurement" => Ok(Role::Buyer),
        "planner" | "planning" => Ok(Role::Planner),
        "warehouse" | "warehouse_operator" | "receiving" => Ok(Role::WarehouseOperator),
        "operator" | "manufacturing" | "shop_floor_operator" | "production" => {
            Ok(Role::ShopFloorOperator)
        }
        "sales" | "sales_rep" => Ok(Role::SalesRep),
        "accountant" | "finance" | "controller" => Ok(Role::Accountant),
        "quality" | "qa" | "quality_inspector" => Ok(Role::QualityInspector),
        "viewer" | "auditor" | "read_only" => Ok(Role::Auditor),
        "agent" => Ok(Role::Agent),
        other => Err(ApiError::validation(format!(
            "unsupported team role '{other}'"
        ))),
    }
}

fn parse_member_roles(single: Option<&str>, many: &[String]) -> Result<Vec<Role>, ApiError> {
    let mut parsed = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in single.into_iter().chain(many.iter().map(String::as_str)) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let role = parse_member_role(trimmed)?;
        if seen.insert(role) {
            parsed.push(role);
        }
    }
    if parsed.is_empty() {
        return Err(ApiError::validation(
            "Please select at least one role for this team member",
        ));
    }
    Ok(parsed)
}

fn format_friendly_role(role: Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Engineer => "engineer",
        Role::QualityInspector => "quality",
        Role::Planner => "planner",
        Role::Buyer => "buyer",
        Role::Accountant => "accountant",
        Role::SalesRep => "sales_rep",
        Role::ShopFloorOperator => "operator",
        Role::WarehouseOperator => "warehouse_operator",
        Role::Auditor => "viewer",
        Role::Agent => "agent",
    }
}

struct MemberEntryInput {
    user_id: String,
    email: String,
    display_name: String,
    is_active: bool,
    created_at: String,
    roles: Vec<Role>,
    allowed_companies: Vec<CompanyCode>,
    allowed_plants: Vec<PlantId>,
    is_local_owner: bool,
}

fn build_member_entry(input: MemberEntryInput) -> TenantMemberEntry {
    let role = input
        .roles
        .first()
        .copied()
        .map(format_friendly_role)
        .unwrap_or("viewer");
    let role_labels = input
        .roles
        .iter()
        .copied()
        .map(format_friendly_role)
        .collect();
    TenantMemberEntry {
        user_id: input.user_id,
        email: input.email,
        display_name: input.display_name,
        is_active: input.is_active,
        created_at: input.created_at,
        role,
        roles: input.roles,
        role_labels,
        allowed_companies: input.allowed_companies,
        allowed_plants: input.allowed_plants,
        is_local_owner: input.is_local_owner,
    }
}

fn load_tenant_member_entries(ctx: &TenantContext) -> Result<Vec<TenantMemberEntry>, ApiError> {
    let rows = ctx.tenant_members()?;
    let mut members = Vec::with_capacity(rows.len() + 1);
    let mut seen = BTreeSet::new();
    for row in rows {
        let is_local_owner = matches!(
            ctx.app.auth().mode(),
            AuthMode::LocalSingleOwner { owner_user_id, .. }
                if owner_user_id == &row.user.user_id
        );
        seen.insert(row.user.user_id.clone());
        members.push(build_member_entry(MemberEntryInput {
            user_id: row.user.user_id,
            email: row.user.email,
            display_name: row.user.display_name,
            is_active: row.user.is_active,
            created_at: row.user.created_at.to_rfc3339(),
            roles: row.membership.roles,
            allowed_companies: row.membership.allowed_companies,
            allowed_plants: row.membership.allowed_plants,
            is_local_owner,
        }));
    }
    if let AuthMode::LocalSingleOwner {
        owner_user_id,
        owner_display_name,
        ..
    } = ctx.app.auth().mode()
        && !seen.contains(owner_user_id)
    {
        let user_opt = ctx.app.auth().store().get_user_by_id(owner_user_id)?;
        let (email, display_name, is_active, created_at) = match user_opt {
            Some(u) => (u.email, u.display_name, u.is_active, u.created_at.to_rfc3339()),
            None => (
                format!("{owner_user_id}@local.bomcad"),
                owner_display_name.clone(),
                true,
                Utc::now().to_rfc3339(),
            ),
        };
        members.insert(
            0,
            build_member_entry(MemberEntryInput {
                user_id: owner_user_id.clone(),
                email,
                display_name,
                is_active,
                created_at,
                roles: vec![Role::Admin],
                allowed_companies: Vec::new(),
                allowed_plants: Vec::new(),
                is_local_owner: true,
            }),
        );
    }
    Ok(members)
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
        let parsed_profile = business_profile
            .as_deref()
            .and_then(parse_business_profile_flex)
            .unwrap_or(BusinessProfile::SmbGeneral);
        tenants.push(TenantSummaryView {
            slug: desc.slug,
            legal_name,
            business_profile,
            accounting_basis: default_accounting_basis_label(parsed_profile).to_string(),
            default_area: default_area_for_profile(parsed_profile).to_string(),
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

pub async fn create_tenant(
    session: Session,
    JsonBody(req): JsonBody<CreateTenantRequest>,
) -> ApiCreatedResult<JsonValue> {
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
        Some(raw) => parse_business_profile_flex(raw).ok_or_else(|| {
            ApiError::validation(format!("unsupported business_profile '{raw}'"))
        })?,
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
    let default_area = default_area_for_profile(profile);

    let (company, coa_accounts_seeded, health) = session.create_tenant(
        &slug,
        profile,
        accounting_basis,
        default_area,
        req.legal_name.as_deref(),
        req.company_code.as_deref(),
        req.currency,
        req.fiscal_year_start_month,
        &req.country_iso2,
        req.allowed_companies,
        req.allowed_plants,
    )?;

    Ok(ApiCreated::new(json!({
        "slug": slug,
        "business_profile": profile.as_str(),
        "coa_template": profile.as_str(),
        "accounting_basis": accounting_basis,
        "default_area": default_area,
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
    let members = load_tenant_member_entries(&ctx)?;
    Ok(ApiOk::ok(MembersListReply {
        tenant: ctx.tenant().to_string(),
        members,
        can_manage,
        available_roles: vec![
            "admin",
            "engineer",
            "quality",
            "manufacturing",
            "planner",
            "buyer",
            "accountant",
            "sales_rep",
            "operator",
            "warehouse_operator",
            "viewer",
        ],
    })
    .with_tenant(ctx.tenant()))
}

pub async fn get_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
) -> ApiResult<TenantMemberEntry> {
    let members = load_tenant_member_entries(&ctx)?;
    let entry = members
        .into_iter()
        .find(|m| m.user_id == path.user_id)
        .ok_or_else(|| {
            ApiError::not_found(
                "NOT_FOUND",
                format!("user '{}' is not a member of '{}'", path.user_id, ctx.tenant()),
            )
        })?;
    Ok(ApiOk::ok(entry).with_tenant(ctx.tenant()))
}

pub async fn grant_member(
    ctx: TenantContext,
    JsonBody(req): JsonBody<GrantMemberRequest>,
) -> ApiCreatedResult<MemberCreatedReply> {
    let roles = parse_member_roles(req.role.as_deref(), &req.roles)?;
    let mut created_user = false;
    let mut temporary_password_generated = false;

    let user = if let Some(uid) = req
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ctx.app
            .auth()
            .store()
            .get_user_by_id(uid)?
            .ok_or_else(|| ApiError::not_found("NOT_FOUND", format!("user '{uid}' not found")))?
    } else if let Some(raw_email) = req.email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let normalized_email = normalize_email(raw_email)?;
        match ctx.app.auth().store().get_user_by_email(&normalized_email)? {
            Some(existing) => existing,
            None => {
                let display_name = req
                    .display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| {
                        normalized_email
                            .split('@')
                            .next()
                            .unwrap_or("Team Member")
                            .to_string()
                    });
                let password = match req
                    .password
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(pw) => pw.to_string(),
                    None => {
                        temporary_password_generated = true;
                        generate_random_token("invite_")
                    }
                };
                created_user = true;
                ctx.app
                    .auth()
                    .register_user(&normalized_email, &display_name, &password)?
            }
        }
    } else {
        return Err(ApiError::validation(
            "granting membership requires either user_id or email",
        ));
    };

    let membership = ctx.app.auth().grant_membership(
        &user.user_id,
        ctx.tenant(),
        roles,
        req.allowed_companies,
        req.allowed_plants,
    )?;

    let is_local_owner = matches!(
        ctx.app.auth().mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user.user_id
    );
    let member = build_member_entry(MemberEntryInput {
        user_id: user.user_id,
        email: user.email,
        display_name: user.display_name,
        is_active: user.is_active,
        created_at: user.created_at.to_rfc3339(),
        roles: membership.roles,
        allowed_companies: membership.allowed_companies,
        allowed_plants: membership.allowed_plants,
        is_local_owner,
    });
    ctx.publish_event(json!({
        "kind": "team.member_added",
        "user_id": member.user_id,
        "email": member.email,
        "roles": member.roles,
        "actor": ctx.actor().id,
    }));
    Ok(ApiCreated::new(MemberCreatedReply {
        member,
        created_user,
        temporary_password_generated,
    })
    .with_tenant(ctx.tenant()))
}

pub async fn update_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
    JsonBody(req): JsonBody<UpdateMemberRequest>,
) -> ApiResult<MemberUpdatedReply> {
    let user = ctx
        .app
        .auth()
        .store()
        .get_user_by_id(&path.user_id)?
        .ok_or_else(|| {
            ApiError::not_found("NOT_FOUND", format!("Team member '{}' not found", path.user_id))
        })?;
    let is_local_owner = matches!(
        ctx.app.auth().mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &path.user_id
    );
    let existing = ctx
        .app
        .auth()
        .store()
        .get_membership(&path.user_id, ctx.tenant())?;
    if existing.is_none() && !is_local_owner {
        return Err(ApiError::not_found(
            "NOT_FOUND",
            format!(
                "Team member '{}' is not a member of workspace '{}'",
                path.user_id,
                ctx.tenant()
            ),
        ));
    }
    let current_roles = existing
        .as_ref()
        .map(|m| m.roles.clone())
        .unwrap_or_else(|| vec![Role::Admin]);
    let next_roles = if req.role.is_some() || !req.roles.is_empty() {
        parse_member_roles(req.role.as_deref(), &req.roles)?
    } else {
        current_roles.clone()
    };
    let currently_admin = current_roles.contains(&Role::Admin) || is_local_owner;
    let next_is_admin = next_roles.contains(&Role::Admin);
    let next_is_active = req.is_active.unwrap_or(user.is_active);
    if is_local_owner && (!next_is_admin || !next_is_active) {
        return Err(ApiError::conflict(
            "CONFLICT",
            "Cannot remove Admin access from the local workspace owner",
        ));
    }
    if currently_admin && (!next_is_admin || !next_is_active) {
        let all = load_tenant_member_entries(&ctx)?;
        let other_admins = all
            .iter()
            .filter(|m| m.user_id != path.user_id && m.is_active && m.roles.contains(&Role::Admin))
            .count();
        if other_admins == 0 {
            return Err(ApiError::conflict(
                "CONFLICT",
                "Cannot demote or deactivate the last active workspace administrator",
            ));
        }
    }
    let allowed_companies = req
        .allowed_companies
        .unwrap_or_else(|| existing.as_ref().map(|m| m.allowed_companies.clone()).unwrap_or_default());
    let allowed_plants = req
        .allowed_plants
        .unwrap_or_else(|| existing.as_ref().map(|m| m.allowed_plants.clone()).unwrap_or_default());
    let membership = ctx.app.auth().grant_membership(
        &path.user_id,
        ctx.tenant(),
        next_roles,
        allowed_companies,
        allowed_plants,
    )?;
    let member = build_member_entry(MemberEntryInput {
        user_id: user.user_id,
        email: user.email,
        display_name: user.display_name,
        is_active: next_is_active,
        created_at: user.created_at.to_rfc3339(),
        roles: membership.roles,
        allowed_companies: membership.allowed_companies,
        allowed_plants: membership.allowed_plants,
        is_local_owner,
    });
    Ok(ApiOk::ok(MemberUpdatedReply { member }).with_tenant(ctx.tenant()))
}

pub async fn revoke_member(
    ctx: TenantContext,
    PathParams(path): PathParams<MemberPath>,
) -> ApiResult<DeletedReply> {
    let is_local_owner = matches!(
        ctx.app.auth().mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &path.user_id
    );
    if is_local_owner {
        return Err(ApiError::conflict(
            "CONFLICT",
            "Cannot remove the local workspace owner",
        ));
    }
    let all = load_tenant_member_entries(&ctx)?;
    let target_is_admin = all
        .iter()
        .find(|m| m.user_id == path.user_id)
        .is_some_and(|m| m.roles.contains(&Role::Admin));
    if target_is_admin {
        let other_admins = all
            .iter()
            .filter(|m| m.user_id != path.user_id && m.is_active && m.roles.contains(&Role::Admin))
            .count();
        if other_admins == 0 {
            return Err(ApiError::conflict(
                "CONFLICT",
                "Cannot remove the last active workspace administrator",
            ));
        }
    }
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
    "role": Option<String> => opt,
    "roles": Vec<String> => opt,
    "allowed_companies": Option<Vec<CompanyCode>> => opt,
    "allowed_plants": Option<Vec<PlantId>> => opt,
    "is_active": Option<bool> => opt,
});
