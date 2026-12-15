use axum::http::HeaderValue;
use axum::http::header::SET_COOKIE;
use bomcad_auth::{
    ApiTokenRecord, AuthMethod, AuthMode, MintedSession, format_clear_session_cookie,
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
    pub access_code: Option<String>,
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

#[derive(Debug, Deserialize)]
pub struct UpdateMeRequest {
    pub display_name: String,
}

#[derive(Debug, Serialize)]
pub struct SessionReply {
    pub user: RegisteredUserView,
    pub user_id: String,
    pub tenants: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct LogoutReply {
    pub revoked: bool,
}

#[derive(Debug, Serialize)]
pub struct MembershipView {
    pub user_id: String,
    pub tenant_slug: String,
    pub roles: Vec<Role>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
    pub effective_permissions: Vec<String>,
    pub capabilities: CapabilityMap,
}

#[derive(Debug, Serialize)]
pub struct MeReply {
    pub user: RegisteredUserView,
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub auth_method: AuthMethod,
    pub auth_mode: &'static str,
    pub is_agent: bool,
    pub is_local_owner: bool,
    pub tenants: Vec<String>,
    pub memberships: Vec<MembershipView>,
    pub default_capabilities: CapabilityMap,
}

#[derive(Debug, Serialize)]
pub struct TokensListReply {
    pub tokens: Vec<ApiTokenRecord>,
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

fn format_session_cookie_header(app: &App, raw_token: &str) -> Result<HeaderValue, ApiError> {
    let cookie = format_session_set_cookie(
        raw_token,
        app.auth().session_ttl_secs(),
        app.secure_cookies(),
    );
    HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::internal("failed to format session cookie"))
}

fn build_session_payload(app: &App, session: MintedSession) -> Result<(SessionReply, HeaderValue), ApiError> {
    let header_val = format_session_cookie_header(app, &session.raw_token)?;
    let is_local_owner = matches!(
        app.auth().mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &session.user_id
    );
    let (email, display_name) = match app.auth().store().get_user_by_id(&session.user_id)? {
        Some(u) => (u.email, u.display_name),
        None => (format!("{}@local.bomcad", session.user_id), String::new()),
    };
    let tenants: Vec<String> = app
        .list_tenants_for_user(&session.user_id, is_local_owner, None)?
        .into_iter()
        .map(|t| t.slug)
        .collect();
    let reply = SessionReply {
        user: RegisteredUserView {
            user_id: session.user_id.clone(),
            email,
            display_name,
        },
        user_id: session.user_id,
        tenants,
        expires_at: session.expires_at,
    };
    Ok((reply, header_val))
}

fn session_cookie_reply(app: &App, session: MintedSession) -> ApiResult<SessionReply> {
    let (reply, header_val) = build_session_payload(app, session)?;
    Ok(ApiOk::ok(reply).with_header(SET_COOKIE, header_val))
}

fn resolve_token_expiry(
    expires_at: Option<DateTime<Utc>>,
    expires_in_days: Option<i64>,
) -> Result<Option<DateTime<Utc>>, ApiError> {
    match (expires_at, expires_in_days) {
        (Some(dt), _) => Ok(Some(dt)),
        (None, Some(days)) => {
            if !(1..=365).contains(&days) {
                return Err(ApiError::validation(
                    "expires_in_days must be between 1 and 365",
                ));
            }
            let delta = Duration::try_days(days)
                .ok_or_else(|| ApiError::validation("expires_in_days out of range"))?;
            Ok(Some(Utc::now() + delta))
        }
        (None, None) => Ok(None),
    }
}

pub async fn register(
    ctx: PublicContext,
    JsonBody(req): JsonBody<RegisterRequest>,
) -> ApiCreatedResult<RegisterReply> {
    let service = ctx.app.auth();
    if service.store().hosted_owner().is_some() {
        let code = req.access_code.as_deref().ok_or_else(|| {
            ApiError::forbidden("INVITATION_REQUIRED", "Use the link from your invitation.")
        })?;
        service
            .store()
            .accept_link(&req.email, &req.display_name, &req.password, code)?;
    } else {
        service.register_user(&req.email, &req.display_name, &req.password)?;
    }
    let session = ctx
        .app
        .auth()
        .authenticate_password(&req.email, &req.password)?;
    let (reply, header_val) = build_session_payload(&ctx.app, session)?;
    Ok(ApiCreated::new(RegisterReply {
        user: reply.user,
        tenants: reply.tenants,
        expires_at: reply.expires_at,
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
    if session.auth_method == AuthMethod::SessionCookie && !session.is_agent {
        session.app.auth().store().record_open()?;
    }
    let memberships = session.memberships()?;
    let tenants = session
        .list_tenants()?
        .into_iter()
        .map(|t| t.slug)
        .collect();
    let default_capabilities = session.default_capabilities(&memberships);
    let auth_mode = session.app.auth_mode_label();
    Ok(ApiOk::ok(MeReply {
        user: RegisteredUserView {
            user_id: session.user.user_id.clone(),
            email: session.user.email.clone(),
            display_name: session.user.display_name.clone(),
        },
        user_id: session.user.user_id,
        email: session.user.email,
        display_name: session.user.display_name,
        auth_method: session.auth_method,
        auth_mode,
        is_agent: session.is_agent,
        is_local_owner: session.is_local_owner,
        tenants,
        memberships,
        default_capabilities,
    }))
}

pub async fn update_me(
    mut session: Session,
    JsonBody(req): JsonBody<UpdateMeRequest>,
) -> ApiResult<MeReply> {
    session.user = session
        .app
        .auth()
        .set_display_name(&session.user.user_id, &req.display_name)?;
    me(session).await
}

pub async fn list_tokens(ctx: TenantContext) -> ApiResult<TokensListReply> {
    let tokens = ctx
        .app
        .auth()
        .list_api_tokens(&ctx.principal.user_id, Some(ctx.tenant()))?;
    Ok(ApiOk::ok(TokensListReply { tokens }).with_tenant(ctx.tenant()))
}

pub async fn mint_token(
    ctx: TenantContext,
    JsonBody(req): JsonBody<MintTokenRequest>,
) -> ApiCreatedResult<MintedTokenReply> {
    let expires_at = resolve_token_expiry(req.expires_at, req.expires_in_days)?;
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
