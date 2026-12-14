use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};
use bomcad_auth::{
    ApiTokenRecord, AuthMethod, TenantMembership, extract_session_cookie,
    format_clear_session_cookie, format_session_set_cookie,
};
use bomcad_erp_core::{CapabilityMap, CompanyCode, PlantId, Role, capabilities_for_actor};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::caller::{PublicContext, Session, TenantContext};
use crate::envelope::{ApiError, ApiOk, ApiResult, JsonBody, PathParams};

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct LoopbackExchangeRequest {
    pub token: String,
}

#[derive(Debug, Serialize)]
pub struct SessionReply {
    pub user_id: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct LogoutReply {
    pub revoked: bool,
}

#[derive(Debug, Serialize)]
pub struct MembershipView {
    pub tenant_slug: String,
    pub roles: Vec<Role>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
    pub capabilities: CapabilityMap,
}

#[derive(Debug, Serialize)]
pub struct MeReply {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub auth_method: AuthMethod,
    pub is_agent: bool,
    pub is_local_owner: bool,
    pub memberships: Vec<MembershipView>,
}

#[derive(Debug, Deserialize)]
pub struct MintTokenRequest {
    pub label: String,
    #[serde(default)]
    pub is_agent: bool,
    #[serde(default)]
    pub roles: Vec<Role>,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct MintedTokenReply {
    pub token: String,
    pub record: ApiTokenRecord,
}

#[derive(Debug, Serialize)]
pub struct DeletedReply {
    pub deleted: bool,
}

#[derive(Debug, Deserialize)]
pub struct TokenPath {
    pub token_id: String,
}

pub async fn login(ctx: PublicContext, JsonBody(req): JsonBody<LoginRequest>) -> ApiResult<SessionReply> {
    let session = ctx
        .app
        .auth()
        .authenticate_password(&req.email, &req.password)
        .map_err(|_| ApiError::invalid_credentials("invalid email or password"))?;
    let cookie = format_session_set_cookie(
        &session.raw_token,
        ctx.app.auth().session_ttl_secs(),
        ctx.app.secure_cookies(),
    );
    let header_val = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::internal("failed to format session cookie"))?;
    Ok(ApiOk::ok(SessionReply {
        user_id: session.user_id,
        expires_at: session.expires_at,
    })
    .with_header(SET_COOKIE, header_val))
}

pub async fn loopback_exchange(
    ctx: PublicContext,
    JsonBody(req): JsonBody<LoopbackExchangeRequest>,
) -> ApiResult<SessionReply> {
    let session = ctx
        .app
        .auth()
        .exchange_loopback_token(&req.token)
        .map_err(|_| ApiError::invalid_credentials("invalid loopback token"))?;
    let cookie = format_session_set_cookie(
        &session.raw_token,
        ctx.app.auth().session_ttl_secs(),
        ctx.app.secure_cookies(),
    );
    let header_val = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::internal("failed to format session cookie"))?;
    Ok(ApiOk::ok(SessionReply {
        user_id: session.user_id,
        expires_at: session.expires_at,
    })
    .with_header(SET_COOKIE, header_val))
}

pub async fn logout(ctx: PublicContext, headers: HeaderMap) -> ApiResult<LogoutReply> {
    let raw = headers
        .get(COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_session_cookie);
    let revoked = match raw {
        Some(token) => ctx.app.auth().logout_session(token)?,
        None => false,
    };
    let clear = format_clear_session_cookie(ctx.app.secure_cookies());
    let header_val = HeaderValue::from_str(&clear)
        .map_err(|_| ApiError::internal("failed to format clear cookie"))?;
    Ok(ApiOk::ok(LogoutReply { revoked }).with_header(SET_COOKIE, header_val))
}

pub async fn me(session: Session) -> ApiResult<MeReply> {
    let raw_memberships: Vec<TenantMembership> = session
        .app
        .auth()
        .store()
        .list_user_memberships(&session.user.user_id)?;

    let memberships = raw_memberships
        .into_iter()
        .filter(|m| {
            session
                .pinned_tenant
                .as_deref()
                .is_none_or(|pinned| pinned == m.tenant_slug)
        })
        .map(|m| {
            let actor = bomcad_erp_core::Actor {
                id: session.user.user_id.clone(),
                display_name: session.user.display_name.clone(),
                roles: if session.is_agent {
                    vec![Role::Agent]
                } else {
                    m.roles.clone()
                },
                allowed_companies: m.allowed_companies.clone(),
                allowed_plants: m.allowed_plants.clone(),
            };
            let capabilities = capabilities_for_actor(&actor, session.is_agent);
            MembershipView {
                tenant_slug: m.tenant_slug,
                roles: actor.roles,
                allowed_companies: m.allowed_companies,
                allowed_plants: m.allowed_plants,
                capabilities,
            }
        })
        .collect();

    Ok(ApiOk::ok(MeReply {
        user_id: session.user.user_id,
        email: session.user.email,
        display_name: session.user.display_name,
        auth_method: session.auth_method,
        is_agent: session.is_agent,
        is_local_owner: session.is_local_owner,
        memberships,
    }))
}

pub async fn list_tokens(ctx: TenantContext) -> ApiResult<Vec<ApiTokenRecord>> {
    let tokens = ctx
        .app
        .auth()
        .list_api_tokens(&ctx.principal.user_id, Some(ctx.tenant()))?;
    Ok(ApiOk::ok(tokens).with_tenant(ctx.tenant()))
}

pub async fn mint_token(
    ctx: TenantContext,
    JsonBody(req): JsonBody<MintTokenRequest>,
) -> ApiResult<MintedTokenReply> {
    let minted = if req.is_agent {
        ctx.app.auth().mint_agent_token(
            &ctx.principal.user_id,
            ctx.tenant(),
            &req.label,
            req.allowed_companies,
            req.allowed_plants,
            req.expires_at,
        )?
    } else {
        ctx.app.auth().mint_api_token(
            &ctx.principal.user_id,
            ctx.tenant(),
            &req.label,
            req.roles,
            req.allowed_companies,
            req.allowed_plants,
            req.expires_at,
        )?
    };
    Ok(ApiOk::status_created(MintedTokenReply {
        token: minted.raw_token,
        record: minted.record,
    })
    .with_tenant(ctx.tenant()))
}

pub async fn revoke_token(
    ctx: TenantContext,
    PathParams(path): PathParams<TokenPath>,
) -> ApiResult<DeletedReply> {
    let deleted = ctx.app.auth().revoke_api_token(&path.token_id)?;
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}
