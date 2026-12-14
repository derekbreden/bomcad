use bomcad_auth::TenantMembership;
use bomcad_erp_core::{CompanyCode, PlantId, Role};
use bomcad_platform_db::TenantDescriptor;
use serde::{Deserialize, Serialize};

use crate::caller::{Session, TenantContext};
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, PathParams,
};
use crate::handlers::auth::DeletedReply;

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
