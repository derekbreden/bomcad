use axum::http::HeaderValue;
use axum::http::header::SET_COOKIE;
use bomcad_auth::{
    ApiTokenRecord, AuthMethod, MintedSession, format_clear_session_cookie,
    format_session_set_cookie,
};
use bomcad_erp_core::{CapabilityMap, CompanyCode, PlantId, Role};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::caller::{PublicContext, Session, SessionCookie, TenantContext};
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, PathParams,
};
use crate::state::App;

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub display_name: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct RegisteredUserView {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
}

#[derive(Debug, Serialize)]
pub struct RegisterReply {
    pub user: RegisteredUserView,
    pub tenants: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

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
    #[serde(default)]
    pub expires_in_days: Option<i64>,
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

fn session_cookie_reply(app: &App, session: MintedSession) -> ApiResult<SessionReply> {
    let cookie = format_session_set_cookie(
        &session.raw_token,
        app.auth().session_ttl_secs(),
        app.secure_cookies(),
    );
    let header_val = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::internal("failed to format session cookie"))?;
    Ok(ApiOk::ok(SessionReply {
        user_id: session.user_id,
        expires_at: session.expires_at,
    })
    .with_header(SET_COOKIE, header_val))
}

pub async fn register(
    ctx: PublicContext,
    JsonBody(req): JsonBody<RegisterRequest>,
) -> ApiCreatedResult<RegisterReply> {
    let user = ctx
        .app
        .auth()
        .register_user(&req.email, &req.display_name, &req.password)?;
    let session = ctx
        .app
        .auth()
        .authenticate_password(&req.email, &req.password)?;
    let cookie = format_session_set_cookie(
        &session.raw_token,
        ctx.app.auth().session_ttl_secs(),
        ctx.app.secure_cookies(),
    );
    let header_val = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::internal("failed to format session cookie"))?;
    Ok(ApiCreated::new(RegisterReply {
        user: RegisteredUserView {
            user_id: user.user_id,
            email: user.email,
            display_name: user.display_name,
        },
        tenants: Vec::new(),
        expires_at: session.expires_at,
    })
    .with_header(SET_COOKIE, header_val))
}

pub async fn login(
    ctx: PublicContext,
    JsonBody(req): JsonBody<LoginRequest>,
) -> ApiResult<SessionReply> {
    let session = ctx
        .app
        .auth()
        .authenticate_password(&req.email, &req.password)
        .map_err(|_| ApiError::invalid_credentials("invalid email or password"))?;
    session_cookie_reply(&ctx.app, session)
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
    session_cookie_reply(&ctx.app, session)
}

pub async fn logout(ctx: PublicContext, SessionCookie(raw): SessionCookie) -> ApiResult<LogoutReply> {
    let revoked = match raw.as_deref() {
        Some(token) => ctx.app.auth().logout_session(token)?,
        None => false,
    };
    let clear = format_clear_session_cookie(ctx.app.secure_cookies());
    let header_val = HeaderValue::from_str(&clear)
        .map_err(|_| ApiError::internal("failed to format clear cookie"))?;
    Ok(ApiOk::ok(LogoutReply { revoked }).with_header(SET_COOKIE, header_val))
}

pub async fn me(session: Session) -> ApiResult<MeReply> {
    let memberships = session.memberships()?;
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
) -> ApiCreatedResult<MintedTokenReply> {
    let expires_at = match (req.expires_at, req.expires_in_days) {
        (Some(dt), _) => Some(dt),
        (None, Some(days)) => {
            if !(1..=365).contains(&days) {
                return Err(ApiError::validation(
                    "expires_in_days must be between 1 and 365",
                ));
            }
            let delta = Duration::try_days(days)
                .ok_or_else(|| ApiError::validation("expires_in_days out of range"))?;
            Some(Utc::now() + delta)
        }
        (None, None) => None,
    };
    let minted = if req.is_agent {
        ctx.app.auth().mint_agent_token(
            &ctx.principal.user_id,
            ctx.tenant(),
            &req.label,
            req.allowed_companies,
            req.allowed_plants,
            expires_at,
        )?
    } else {
        ctx.app.auth().mint_api_token(
            &ctx.principal.user_id,
            ctx.tenant(),
            &req.label,
            req.roles,
            req.allowed_companies,
            req.allowed_plants,
            expires_at,
        )?
    };
    Ok(ApiCreated::new(MintedTokenReply {
        token: minted.raw_token,
        record: minted.record,
    })
    .with_tenant(ctx.tenant()))
}

pub async fn revoke_token(
    ctx: TenantContext,
    PathParams(path): PathParams<TokenPath>,
) -> ApiResult<DeletedReply> {
    let deleted = ctx
        .app
        .auth()
        .revoke_api_token_for_tenant(&path.token_id, ctx.tenant())?;
    Ok(ApiOk::ok(DeletedReply { deleted }).with_tenant(ctx.tenant()))
}
