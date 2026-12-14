//! Fail-closed `/api/v2/auth/*` authentication, session, loopback-exchange, and scoped token routes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::routing::{get, put};
use bomcad_auth::{
    AuthMode, format_clear_session_cookie, format_session_set_cookie, generate_random_token,
    normalize_email,
};
use bomcad_erp_core::{Actor, CompanyCode, ErpError, PlantId, Role, capabilities_for_actor};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, authenticate_user, authorized_tenant_slugs,
    created_v2, json_v2_with_headers, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

#[derive(Debug, Deserialize)]
struct RegisterRequest {
    email: String,
    display_name: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct LoopbackExchangeRequest {
    #[serde(alias = "loopback_secret")]
    token: String,
}

#[derive(Debug, Deserialize)]
struct CreateTokenRequest {
    #[serde(alias = "tenant_id")]
    tenant_slug: String,
    #[serde(alias = "name")]
    label: String,
    #[serde(default)]
    is_agent: bool,
    #[serde(default)]
    roles: Vec<Role>,
    #[serde(default)]
    allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    allowed_plants: Vec<PlantId>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    expires_in_days: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ListTokensQuery {
    #[serde(default, alias = "tenant_slug")]
    pub tenant: Option<String>,
}

/// `POST /api/v2/auth/register` — registers a new Argon2id-hashed user account and immediately
/// sets an `HttpOnly; SameSite=Lax` session cookie so first-time onboarding completes in one step.
pub async fn auth_register(State(state): State<Arc<V2State>>, body: Bytes) -> ApiV2Result {
    let req: RegisterRequest = parse_json_body(&body)?;
    let user = state
        .auth
        .register_user(&req.email, &req.display_name, &req.password)
        .map_err(map_erp_err_v2)?;

    let session = state
        .auth
        .authenticate_password(&req.email, &req.password)
        .map_err(map_erp_err_v2)?;

    let set_cookie = format_session_set_cookie(
        &session.raw_token,
        state.auth.session_ttl_secs(),
        state.secure_cookies,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&set_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding session cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::CREATED,
        headers,
        json!({
            "user": user,
            "tenants": [],
            "expires_at": session.expires_at,
        }),
    )
}

/// `POST /api/v2/auth/login` — verifies email + Argon2id password and sets `HttpOnly; SameSite=Lax` cookie.
pub async fn auth_login(State(state): State<Arc<V2State>>, body: Bytes) -> ApiV2Result {
    let req: LoginRequest = parse_json_body(&body)?;
    let session = state
        .auth
        .authenticate_password(&req.email, &req.password)
        .map_err(|err| match err {
            ErpError::Unauthorized { .. } => ApiV2Err::unauthorized("invalid email or password"),
            other => map_erp_err_v2(other),
        })?;

    let user = state
        .auth
        .store()
        .get_user_by_id(&session.user_id)
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::internal("authenticated user record missing"))?;
    let tenants = state
        .auth
        .list_user_tenants(&session.user_id)
        .map_err(map_erp_err_v2)?;

    let set_cookie = format_session_set_cookie(
        &session.raw_token,
        state.auth.session_ttl_secs(),
        state.secure_cookies,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&set_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding session cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::OK,
        headers,
        json!({
            "user": user,
            "tenants": tenants,
            "expires_at": session.expires_at,
        }),
    )
}

/// `POST /api/v2/auth/loopback-exchange` — exchanges the per-launch single-owner loopback token
/// for an `HttpOnly; SameSite=Lax` session cookie. Fails closed in `MultiUser` mode.
pub async fn auth_loopback_exchange(
    State(state): State<Arc<V2State>>,
    body: Bytes,
) -> ApiV2Result {
    let req: LoopbackExchangeRequest = parse_json_body(&body)?;
    let session = state
        .auth
        .exchange_loopback_token(&req.token)
        .map_err(|err| match err {
            ErpError::Unauthorized { .. } => {
                ApiV2Err::unauthorized("invalid loopback token or loopback mode disabled")
            }
            other => map_erp_err_v2(other),
        })?;

    let user = state
        .auth
        .store()
        .get_user_by_id(&session.user_id)
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::internal("local owner user record missing"))?;

    let mut tenants_set: BTreeSet<String> = state
        .auth
        .list_user_tenants(&session.user_id)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .collect();
    if let Ok(local_tenants) = state.tenants.list_tenants() {
        for t in local_tenants {
            tenants_set.insert(t.slug);
        }
    }
    let tenants: Vec<String> = tenants_set.into_iter().collect();

    let set_cookie = format_session_set_cookie(
        &session.raw_token,
        state.auth.session_ttl_secs(),
        state.secure_cookies,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&set_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding session cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::OK,
        headers,
        json!({
            "user": user,
            "tenants": tenants,
            "expires_at": session.expires_at,
            "auth_mode": state.auth_mode_label(),
        }),
    )
}

/// `POST /api/v2/auth/logout` — revokes the active session token and clears the session cookie.
pub async fn auth_logout(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if let Some(raw_session) = auth_user.raw_session_token.as_deref() {
        let _ = state
            .auth
            .logout_session(raw_session)
            .map_err(map_erp_err_v2)?;
    }

    let clear_cookie = format_clear_session_cookie(state.secure_cookies);
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_cookie)
            .map_err(|_| ApiV2Err::internal("failed encoding clear cookie header"))?,
    );

    json_v2_with_headers(
        StatusCode::OK,
        resp_headers,
        json!({
            "logged_out": true,
        }),
    )
}

/// `GET /api/v2/auth/me` — returns the authenticated user, ONLY their authorized tenant slugs,
/// and per-tenant server-computed `roles`, `effective_permissions`, and `capabilities`.
pub async fn auth_me(State(state): State<Arc<V2State>>, headers: HeaderMap) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    let tenants = authorized_tenant_slugs(&state, &auth_user)?;
    let tenant_set: BTreeSet<&str> = tenants.iter().map(String::as_str).collect();

    let explicit_by_tenant: BTreeMap<String, _> = state
        .auth
        .store()
        .list_user_memberships(&auth_user.user.user_id)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .filter(|m| tenant_set.contains(m.tenant_slug.as_str()))
        .map(|m| (m.tenant_slug.clone(), m))
        .collect();

    let is_local_single_owner = matches!(state.auth.mode(), AuthMode::LocalSingleOwner { .. });
    let mut memberships = Vec::with_capacity(tenants.len());
    let mut first_caps = None;

    for slug in &tenants {
        let (tenant_actor, is_agent) = match authenticate_for_tenant(&state, &headers, slug) {
            Ok(principal) => (principal.actor, principal.is_agent),
            Err(_) => {
                if let Some(m) = explicit_by_tenant.get(slug) {
                    (
                        Actor {
                            id: auth_user.user.user_id.clone(),
                            display_name: auth_user.user.display_name.clone(),
                            roles: m.roles.clone(),
                            allowed_companies: m.allowed_companies.clone(),
                            allowed_plants: m.allowed_plants.clone(),
                        },
                        auth_user.is_agent,
                    )
                } else if is_local_single_owner && auth_user.is_local_owner && !auth_user.is_agent {
                    let mut admin_actor = Actor::system_admin(&auth_user.user.user_id);
                    admin_actor.display_name = auth_user.user.display_name.clone();
                    (admin_actor, false)
                } else {
                    continue;
                }
            }
        };

        let mut effective_permissions: Vec<String> = tenant_actor
            .effective_permissions()
            .iter()
            .map(ToString::to_string)
            .collect();
        effective_permissions.sort();
        let capabilities = capabilities_for_actor(&tenant_actor, is_agent);
        if first_caps.is_none() {
            first_caps = Some(capabilities.clone());
        }

        memberships.push(json!({
            "user_id": auth_user.user.user_id,
            "tenant_slug": slug,
            "roles": tenant_actor.roles,
            "allowed_companies": tenant_actor.allowed_companies,
            "allowed_plants": tenant_actor.allowed_plants,
            "effective_permissions": effective_permissions,
            "capabilities": capabilities,
        }));
    }

    let default_capabilities = if is_local_single_owner
        && auth_user.is_local_owner
        && !auth_user.is_agent
    {
        let mut admin_actor = Actor::system_admin(&auth_user.user.user_id);
        admin_actor.display_name = auth_user.user.display_name.clone();
        capabilities_for_actor(&admin_actor, false)
    } else if auth_user.is_agent {
        let agent_actor = Actor {
            id: auth_user.user.user_id.clone(),
            display_name: auth_user.user.display_name.clone(),
            roles: vec![Role::Agent],
            allowed_companies: vec![],
            allowed_plants: vec![],
        };
        capabilities_for_actor(&agent_actor, true)
    } else if let Some(caps) = first_caps {
        caps
    } else {
        let empty_actor = Actor {
            id: auth_user.user.user_id.clone(),
            display_name: auth_user.user.display_name.clone(),
            roles: vec![],
            allowed_companies: vec![],
            allowed_plants: vec![],
        };
        capabilities_for_actor(&empty_actor, false)
    };

    let auth_mode_str = if is_local_single_owner {
        "local_single_owner"
    } else {
        "multi_user"
    };

    ok_v2(json!({
        "user": auth_user.user,
        "user_id": auth_user.user.user_id,
        "email": auth_user.user.email,
        "display_name": auth_user.user.display_name,
        "auth_method": auth_user.auth_method,
        "auth_mode": auth_mode_str,
        "is_agent": auth_user.is_agent,
        "tenants": tenants,
        "memberships": memberships,
        "default_capabilities": default_capabilities,
    }))
}

/// `POST /api/v2/auth/tokens` — mints a scoped API (`bct_...`) or Agent (`bca_...`) token.
///
/// Requires `Role::Admin` (or local owner) on the target tenant. When `is_agent: true`,
/// strictly forces `Role::Agent` regardless of any requested roles.
pub async fn auth_create_token(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    // Authenticate caller first so anonymous requests always fail closed with 401.
    let caller = authenticate_user(&state, &headers)?;
    if caller.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot mint new tokens"));
    }

    let req: CreateTokenRequest = parse_json_body(&body)?;
    let principal = authenticate_for_tenant(&state, &headers, &req.tenant_slug)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot mint new tokens"));
    }
    if !principal.actor.roles.contains(&Role::Admin) {
        return Err(ApiV2Err::forbidden(
            "minting API or agent tokens requires Admin role on the target tenant",
        ));
    }

    let expires_at = match (req.expires_at, req.expires_in_days) {
        (Some(dt), _) => Some(dt),
        (None, Some(days)) => {
            if !(1..=365).contains(&days) {
                return Err(ApiV2Err::validation(
                    "expires_in_days must be between 1 and 365",
                ));
            }
            let delta = Duration::try_days(days)
                .ok_or_else(|| ApiV2Err::validation("expires_in_days out of range"))?;
            Some(Utc::now() + delta)
        }
        (None, None) => None,
    };

    let minted = if req.is_agent {
        // Hard security invariant: agent tokens ALWAYS force Role::Agent and `bca_` prefix.
        state
            .auth
            .mint_agent_token(
                &principal.user_id,
                &principal.tenant_slug,
                &req.label,
                req.allowed_companies,
                req.allowed_plants,
                expires_at,
            )
            .map_err(map_erp_err_v2)?
    } else {
        if req.roles.is_empty() {
            return Err(ApiV2Err::validation(
                "roles must specify at least one role for non-agent API tokens",
            ));
        }
        state
            .auth
            .mint_api_token(
                &principal.user_id,
                &principal.tenant_slug,
                &req.label,
                req.roles,
                req.allowed_companies,
                req.allowed_plants,
                expires_at,
            )
            .map_err(map_erp_err_v2)?
    };

    created_v2(json!({
        "token": minted.raw_token,
        "raw_token": minted.raw_token,
        "record": minted.record,
    }))
}

/// `GET /api/v2/auth/tokens` — lists caller's API/agent token metadata (never returns secrets).
pub async fn auth_list_tokens(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    Query(query): Query<ListTokensQuery>,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if auth_user.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot enumerate API tokens"));
    }

    let requested_tenant = query
        .tenant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let effective_tenant = match (&auth_user.pinned_tenant, requested_tenant) {
        (Some(pinned), Some(req)) if pinned != req => {
            return Err(ApiV2Err::forbidden(
                "scoped token cannot list tokens for another tenant",
            ));
        }
        (Some(pinned), _) => Some(pinned.as_str()),
        (None, req) => req,
    };

    let tokens = state
        .auth
        .list_api_tokens(&auth_user.user.user_id, effective_tenant)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "tokens": tokens,
    }))
}

/// `DELETE /api/v2/auth/tokens/{token_id}` — permanently revokes a caller-owned API/agent token.
pub async fn auth_revoke_token(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(token_id): AxumPath<String>,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if auth_user.is_agent {
        return Err(ApiV2Err::forbidden("agent tokens cannot revoke API tokens"));
    }

    let owned_tokens = state
        .auth
        .list_api_tokens(&auth_user.user.user_id, auth_user.pinned_tenant.as_deref())
        .map_err(map_erp_err_v2)?;
    if !owned_tokens.iter().any(|t| t.token_id == token_id) {
        return Err(ApiV2Err::not_found(format!("token '{token_id}' not found")));
    }

    let revoked = state
        .auth
        .revoke_api_token(&token_id)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "token_id": token_id,
        "revoked": revoked,
    }))
}

// ============================================================================
// Team & CCB Roles Administration (`/api/v2/tenants/{tenant}/members`)
// ============================================================================

/// Mounts Admin-only tenant team membership CRUD routes under `/tenants/{tenant}/members`.
///
/// Coordinator mounts this router via `.merge(auth_routes::members_router())` in `v2/mod.rs`.
pub fn members_router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/members",
            get(list_tenant_members).post(add_tenant_member),
        )
        .route(
            "/tenants/{tenant}/members/{user_id}",
            put(update_tenant_member).delete(delete_tenant_member),
        )
}

#[derive(Debug, Clone)]
pub(crate) struct TenantMemberView {
    pub(crate) user_id: String,
    pub(crate) email: String,
    pub(crate) display_name: String,
    pub(crate) is_active: bool,
    pub(crate) created_at: String,
    pub(crate) roles: Vec<Role>,
    pub(crate) allowed_companies: Vec<CompanyCode>,
    pub(crate) allowed_plants: Vec<PlantId>,
    pub(crate) is_local_owner: bool,
}

pub(crate) fn parse_member_role(raw: &str) -> Result<Role, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "administrator" | "owner" => Ok(Role::Admin),
        "engineer" | "engineering" => Ok(Role::Engineer),
        "quality" | "quality_inspector" | "qa" => Ok(Role::QualityInspector),
        "manufacturing" | "mfg" | "planner" => Ok(Role::Planner),
        "buyer" | "purchasing" | "procurement" => Ok(Role::Buyer),
        "accountant" | "finance" => Ok(Role::Accountant),
        "sales_rep" | "sales" => Ok(Role::SalesRep),
        "operator" | "shop_floor_operator" | "shop_floor" => Ok(Role::ShopFloorOperator),
        "warehouse" | "warehouse_operator" => Ok(Role::WarehouseOperator),
        "viewer" | "auditor" | "read_only" => Ok(Role::Auditor),
        "agent" => Err(ApiV2Err::validation(
            "Human team memberships cannot use the agent role; create a scoped agent token instead",
        )),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported role '{other}'. Choose one of: admin, engineer, quality, manufacturing, planner, buyer, accountant, sales_rep, operator, warehouse_operator, or viewer."
        ))),
    }
}

fn parse_member_roles(
    single: Option<&str>,
    many: &[String],
) -> Result<Vec<Role>, ApiV2Err> {
    let mut parsed = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(r) = single.map(str::trim).filter(|s| !s.is_empty()) {
        let role = parse_member_role(r)?;
        if seen.insert(role) {
            parsed.push(role);
        }
    }
    for raw in many {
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
        return Err(ApiV2Err::validation(
            "Please select at least one role for this team member",
        ));
    }
    Ok(parsed)
}

pub(crate) fn format_friendly_role(role: Role) -> &'static str {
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

fn serialize_member(m: &TenantMemberView) -> Value {
    let primary_role = m
        .roles
        .first()
        .copied()
        .map(format_friendly_role)
        .unwrap_or("viewer");
    let friendly_roles: Vec<&'static str> = m.roles.iter().copied().map(format_friendly_role).collect();
    json!({
        "user_id": m.user_id,
        "email": m.email,
        "display_name": m.display_name,
        "is_active": m.is_active,
        "created_at": m.created_at,
        "role": primary_role,
        "roles": m.roles,
        "role_labels": friendly_roles,
        "allowed_companies": m.allowed_companies,
        "allowed_plants": m.allowed_plants,
        "is_local_owner": m.is_local_owner,
    })
}

fn require_tenant_admin(
    state: &V2State,
    headers: &HeaderMap,
    tenant: &str,
) -> Result<bomcad_auth::AuthenticatedPrincipal, ApiV2Err> {
    let principal = authenticate_for_tenant(state, headers, tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "Agent tokens cannot manage workspace team members",
        ));
    }
    if !principal.actor.roles.contains(&Role::Admin) {
        return Err(ApiV2Err::forbidden(
            "Managing team members requires an Admin role on this workspace",
        ));
    }
    Ok(principal)
}

pub(crate) fn load_tenant_members_view(
    state: &V2State,
    tenant: &str,
) -> Result<Vec<TenantMemberView>, ApiV2Err> {
    let mut members = Vec::new();
    let mut seen_ids = BTreeSet::new();

    if let Some(db_path) = state.auth.store().path() {
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| ApiV2Err::internal(format!("opening auth database: {e}")))?;
        let _ = conn.busy_timeout(StdDuration::from_secs(5));
        let mut stmt = conn
            .prepare(
                "SELECT u.user_id, u.email, u.display_name, u.is_active, u.created_at, \
                        m.roles_json, m.allowed_companies_json, m.allowed_plants_json \
                 FROM memberships m \
                 INNER JOIN users u ON u.user_id = m.user_id \
                 WHERE m.tenant_slug = ?1 \
                 ORDER BY u.display_name ASC, u.email ASC",
            )
            .map_err(|e| ApiV2Err::internal(format!("querying workspace members: {e}")))?;
        let rows = stmt
            .query_map(params![tenant], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ))
            })
            .map_err(|e| ApiV2Err::internal(format!("reading workspace members: {e}")))?;
        for row in rows {
            let (user_id, email, display_name, is_active, created_at, roles_json, cos_json, plants_json) =
                row.map_err(|e| ApiV2Err::internal(format!("decoding member row: {e}")))?;
            let roles: Vec<Role> = serde_json::from_str(&roles_json).unwrap_or_default();
            let allowed_companies: Vec<CompanyCode> =
                serde_json::from_str(&cos_json).unwrap_or_default();
            let allowed_plants: Vec<PlantId> =
                serde_json::from_str(&plants_json).unwrap_or_default();
            let is_local_owner = matches!(
                state.auth.mode(),
                AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user_id
            );
            seen_ids.insert(user_id.clone());
            members.push(TenantMemberView {
                user_id,
                email,
                display_name,
                is_active,
                created_at,
                roles,
                allowed_companies,
                allowed_plants,
                is_local_owner,
            });
        }
    }

    if let AuthMode::LocalSingleOwner {
        owner_user_id,
        owner_display_name,
        ..
    } = state.auth.mode()
        && !seen_ids.contains(owner_user_id)
    {
        let user_opt = state
            .auth
            .store()
            .get_user_by_id(owner_user_id)
            .map_err(map_erp_err_v2)?;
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
            TenantMemberView {
                user_id: owner_user_id.clone(),
                email,
                display_name,
                is_active,
                created_at,
                roles: vec![Role::Admin],
                allowed_companies: Vec::new(),
                allowed_plants: Vec::new(),
                is_local_owner: true,
            },
        );
    }

    Ok(members)
}

#[derive(Debug, Deserialize)]
struct AddTenantMemberBody {
    email: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    allowed_plants: Vec<PlantId>,
}

#[derive(Debug, Deserialize)]
struct UpdateTenantMemberBody {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    allowed_companies: Option<Vec<CompanyCode>>,
    #[serde(default)]
    allowed_plants: Option<Vec<PlantId>>,
    #[serde(default)]
    is_active: Option<bool>,
}

pub(crate) fn count_active_tenant_members(
    state: &V2State,
    tenant: &str,
) -> Result<usize, ApiV2Err> {
    let members = load_tenant_members_view(state, tenant)?;
    Ok(members.into_iter().filter(|m| m.is_active).count())
}

/// `GET /api/v2/tenants/{tenant}/members` — lists workspace team members and their RBAC / CCB roles.
///
/// Readable by any authenticated workspace member (including Engineers, QA, Planners) so reviewer
/// rosters and `@mention` pickers work without Admin privileges; mutations (`POST`/`PUT`/`DELETE`)
/// remain strictly Admin-only.
pub async fn list_tenant_members(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let can_manage = !principal.is_agent && principal.actor.roles.contains(&Role::Admin);
    let members = load_tenant_members_view(&state, &tenant)?;
    let serialized: Vec<Value> = members.iter().map(serialize_member).collect();
    ok_v2(json!({
        "tenant": tenant,
        "members": serialized,
        "can_manage": can_manage,
        "available_roles": [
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
            "viewer"
        ],
    }))
}

/// `POST /api/v2/tenants/{tenant}/members` — adds or invites a team member with an assigned role.
pub async fn add_tenant_member(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = require_tenant_admin(&state, &headers, &tenant)?;
    let req: AddTenantMemberBody = parse_json_body(&body)?;
    let normalized_email = normalize_email(&req.email).map_err(map_erp_err_v2)?;
    let roles = parse_member_roles(req.role.as_deref(), &req.roles)?;

    let mut created_user = false;
    let mut temporary_password_generated = false;

    let user = match state
        .auth
        .store()
        .get_user_by_email(&normalized_email)
        .map_err(map_erp_err_v2)?
    {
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
            state
                .auth
                .register_user(&normalized_email, &display_name, &password)
                .map_err(map_erp_err_v2)?
        }
    };

    let membership = state
        .auth
        .grant_membership(
            &user.user_id,
            &tenant,
            roles,
            req.allowed_companies,
            req.allowed_plants,
        )
        .map_err(map_erp_err_v2)?;

    let view = TenantMemberView {
        user_id: user.user_id.clone(),
        email: user.email.clone(),
        display_name: user.display_name.clone(),
        is_active: user.is_active,
        created_at: user.created_at.to_rfc3339(),
        roles: membership.roles,
        allowed_companies: membership.allowed_companies,
        allowed_plants: membership.allowed_plants,
        is_local_owner: false,
    };

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "team.member_added",
            "user_id": view.user_id,
            "email": view.email,
            "roles": view.roles,
            "actor": principal.user_id,
        }),
    );

    created_v2(json!({
        "member": serialize_member(&view),
        "created_user": created_user,
        "temporary_password_generated": temporary_password_generated,
    }))
}

/// `PUT /api/v2/tenants/{tenant}/members/{user_id}` — updates a team member's role(s) or scope.
pub async fn update_tenant_member(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = require_tenant_admin(&state, &headers, &tenant)?;
    let req: UpdateTenantMemberBody = parse_json_body(&body)?;

    let user = state
        .auth
        .store()
        .get_user_by_id(&user_id)
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("Team member '{user_id}' not found")))?;

    let is_local_owner = matches!(
        state.auth.mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user_id
    );
    let existing_membership = state
        .auth
        .store()
        .get_membership(&user_id, &tenant)
        .map_err(map_erp_err_v2)?;

    if existing_membership.is_none() && !is_local_owner {
        return Err(ApiV2Err::not_found(format!(
            "Team member '{user_id}' is not a member of workspace '{tenant}'"
        )));
    }

    let current_roles = existing_membership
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
        return Err(ApiV2Err::conflict(
            "Cannot remove Admin access from the local workspace owner",
        ));
    }
    if currently_admin && (!next_is_admin || !next_is_active) {
        let all_members = load_tenant_members_view(&state, &tenant)?;
        let other_active_admins = all_members
            .iter()
            .filter(|m| m.user_id != user_id && m.is_active && m.roles.contains(&Role::Admin))
            .count();
        if other_active_admins == 0 {
            return Err(ApiV2Err::conflict(
                "Cannot demote or deactivate the last remaining Admin on this workspace",
            ));
        }
    }

    let next_companies = req.allowed_companies.unwrap_or_else(|| {
        existing_membership
            .as_ref()
            .map(|m| m.allowed_companies.clone())
            .unwrap_or_default()
    });
    let next_plants = req.allowed_plants.unwrap_or_else(|| {
        existing_membership
            .as_ref()
            .map(|m| m.allowed_plants.clone())
            .unwrap_or_default()
    });

    let membership = state
        .auth
        .grant_membership(&user_id, &tenant, next_roles, next_companies, next_plants)
        .map_err(map_erp_err_v2)?;

    if let Some(active) = req.is_active {
        let _ = state
            .auth
            .store()
            .set_user_active(&user_id, active)
            .map_err(map_erp_err_v2)?;
    }

    let view = TenantMemberView {
        user_id: user.user_id,
        email: user.email,
        display_name: user.display_name,
        is_active: next_is_active,
        created_at: user.created_at.to_rfc3339(),
        roles: membership.roles,
        allowed_companies: membership.allowed_companies,
        allowed_plants: membership.allowed_plants,
        is_local_owner,
    };

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "team.member_updated",
            "user_id": view.user_id,
            "roles": view.roles,
            "is_active": view.is_active,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "member": serialize_member(&view),
    }))
}

/// `DELETE /api/v2/tenants/{tenant}/members/{user_id}` — removes a user's membership from the workspace.
pub async fn delete_tenant_member(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> ApiV2Result {
    let principal = require_tenant_admin(&state, &headers, &tenant)?;

    if matches!(
        state.auth.mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &user_id
    ) {
        return Err(ApiV2Err::conflict(
            "Cannot remove the local workspace owner",
        ));
    }

    let existing = state
        .auth
        .store()
        .get_membership(&user_id, &tenant)
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Team member '{user_id}' is not a member of workspace '{tenant}'"
            ))
        })?;

    if existing.roles.contains(&Role::Admin) {
        let all_members = load_tenant_members_view(&state, &tenant)?;
        let other_active_admins = all_members
            .iter()
            .filter(|m| m.user_id != user_id && m.is_active && m.roles.contains(&Role::Admin))
            .count();
        if other_active_admins == 0 {
            return Err(ApiV2Err::conflict(
                "Cannot remove the last remaining Admin from this workspace",
            ));
        }
    }

    let removed = state
        .auth
        .revoke_membership(&user_id, &tenant)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "team.member_removed",
            "user_id": user_id,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "removed": removed,
        "tenant": tenant,
        "user_id": user_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};
    use serde_json::Value;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    #[tokio::test]
    async fn register_sets_session_cookie_atomically_and_allows_subsequent_login() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let app = v2_router(state);

        let reg_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/auth/register")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "email": "founder@sunpulse.example",
                    "display_name": "Dana Founder",
                    "password": "StrongPassword!2026"
                }))
                .unwrap(),
            ))
            .unwrap();
        let reg_resp = app.clone().oneshot(reg_req).await.unwrap();
        assert_eq!(reg_resp.status(), StatusCode::CREATED);
        let set_cookie = reg_resp
            .headers()
            .get(header::SET_COOKIE)
            .expect("register must set session cookie")
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Lax"));
        let cookie_pair = set_cookie.split(';').next().unwrap().trim().to_string();
        assert!(cookie_pair.starts_with(&format!("{SESSION_COOKIE_NAME}=")));

        let reg_bytes = to_bytes(reg_resp.into_body(), usize::MAX).await.unwrap();
        let reg_json: Value = serde_json::from_slice(&reg_bytes).unwrap();
        assert_eq!(reg_json["ok"], true);
        assert_eq!(reg_json["data"]["user"]["email"], "founder@sunpulse.example");
        assert_eq!(reg_json["data"]["tenants"], json!([]));
        assert!(reg_json["data"]["expires_at"].is_string());

        // Returned cookie authenticates GET /api/v2/auth/me immediately without a separate login call.
        let me_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v2/auth/me")
            .header(header::COOKIE, &cookie_pair)
            .body(Body::empty())
            .unwrap();
        let me_resp = app.clone().oneshot(me_req).await.unwrap();
        assert_eq!(me_resp.status(), StatusCode::OK);

        // Calling /auth/login right afterward still succeeds cleanly.
        let login_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "email": "founder@sunpulse.example",
                    "password": "StrongPassword!2026"
                }))
                .unwrap(),
            ))
            .unwrap();
        let login_resp = app.oneshot(login_req).await.unwrap();
        assert_eq!(login_resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn authenticated_engineer_can_read_members_roster_but_cannot_mutate() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@kelly.example", "Alex Admin", "AdminPass!2026")
            .expect("register admin");
        let eng = state
            .auth
            .register_user("kelly@kelly.example", "Kelly Engineer", "EngPass!2026")
            .expect("register engineer");
        let _outsider = state
            .auth
            .register_user("other@other.example", "Outsider", "OtherPass!2026")
            .expect("register outsider");

        state
            .auth
            .grant_membership(&admin.user_id, "kelly-org", vec![Role::Admin], vec![], vec![])
            .expect("admin membership");
        state
            .auth
            .grant_membership(&eng.user_id, "kelly-org", vec![Role::Engineer], vec![], vec![])
            .expect("eng membership");

        let admin_sess = state
            .auth
            .authenticate_password("admin@kelly.example", "AdminPass!2026")
            .expect("admin login");
        let eng_sess = state
            .auth
            .authenticate_password("kelly@kelly.example", "EngPass!2026")
            .expect("eng login");
        let outsider_sess = state
            .auth
            .authenticate_password("other@other.example", "OtherPass!2026")
            .expect("outsider login");

        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);
        let eng_cookie = format!("{SESSION_COOKIE_NAME}={}", eng_sess.raw_token);
        let outsider_cookie = format!("{SESSION_COOKIE_NAME}={}", outsider_sess.raw_token);
        let app = v2_router(state);

        // Engineer gets 200 OK with can_manage=false and full member roster (no secrets).
        let eng_get = Request::builder()
            .method(Method::GET)
            .uri("/api/v2/tenants/kelly-org/members")
            .header(header::COOKIE, &eng_cookie)
            .body(Body::empty())
            .unwrap();
        let eng_resp = app.clone().oneshot(eng_get).await.unwrap();
        assert_eq!(eng_resp.status(), StatusCode::OK);
        let eng_bytes = to_bytes(eng_resp.into_body(), usize::MAX).await.unwrap();
        let eng_json: Value = serde_json::from_slice(&eng_bytes).unwrap();
        assert_eq!(eng_json["ok"], true);
        assert_eq!(eng_json["data"]["can_manage"], false);
        let members = eng_json["data"]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        let dumped = eng_json.to_string();
        assert!(!dumped.contains("password_hash"));
        assert!(!dumped.contains("AdminPass"));

        // Admin gets 200 OK with can_manage=true.
        let admin_get = Request::builder()
            .method(Method::GET)
            .uri("/api/v2/tenants/kelly-org/members")
            .header(header::COOKIE, &admin_cookie)
            .body(Body::empty())
            .unwrap();
        let admin_resp = app.clone().oneshot(admin_get).await.unwrap();
        assert_eq!(admin_resp.status(), StatusCode::OK);
        let admin_bytes = to_bytes(admin_resp.into_body(), usize::MAX).await.unwrap();
        let admin_json: Value = serde_json::from_slice(&admin_bytes).unwrap();
        assert_eq!(admin_json["data"]["can_manage"], true);

        // Non-member gets 403 FORBIDDEN.
        let out_get = Request::builder()
            .method(Method::GET)
            .uri("/api/v2/tenants/kelly-org/members")
            .header(header::COOKIE, &outsider_cookie)
            .body(Body::empty())
            .unwrap();
        let out_resp = app.clone().oneshot(out_get).await.unwrap();
        assert_eq!(out_resp.status(), StatusCode::FORBIDDEN);

        // Engineer mutations remain strictly Admin-only (403 FORBIDDEN).
        let eng_post = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/tenants/kelly-org/members")
            .header(header::COOKIE, &eng_cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "email": "qa@kelly.example",
                    "role": "quality"
                }))
                .unwrap(),
            ))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(eng_post).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        let eng_put = Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/v2/tenants/kelly-org/members/{}", admin.user_id))
            .header(header::COOKIE, &eng_cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({ "role": "viewer" })).unwrap(),
            ))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(eng_put).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        let eng_del = Request::builder()
            .method(Method::DELETE)
            .uri(format!("/api/v2/tenants/kelly-org/members/{}", admin.user_id))
            .header(header::COOKIE, &eng_cookie)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(eng_del).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn auth_me_emits_server_computed_capabilities_and_synthesizes_local_owner_memberships() {
        // 1. MultiUser mode: planner membership emits exact roles, sorted effective_permissions, & capabilities.
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3481).expect("v2 state"),
        );
        let planner = state
            .auth
            .register_user("planner@plant.example", "Pat Planner", "PlannerPass!2026")
            .unwrap();
        state
            .auth
            .grant_membership(
                &planner.user_id,
                "alpha-plant",
                vec![Role::Planner],
                vec![],
                vec![],
            )
            .unwrap();
        let planner_sess = state
            .auth
            .authenticate_password("planner@plant.example", "PlannerPass!2026")
            .unwrap();
        let planner_cookie = format!("{SESSION_COOKIE_NAME}={}", planner_sess.raw_token);
        let app = v2_router(Arc::clone(&state));

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/auth/me")
                    .header(header::COOKIE, &planner_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["data"]["auth_mode"], "multi_user");
        let memberships = body["data"]["memberships"].as_array().unwrap();
        assert_eq!(memberships.len(), 1);
        assert_eq!(memberships[0]["tenant_slug"], "alpha-plant");
        assert_eq!(memberships[0]["roles"], json!(["planner"]));
        let perms: Vec<&str> = memberships[0]["effective_permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let mut sorted = perms.clone();
        sorted.sort();
        assert_eq!(perms, sorted);
        assert!(perms.contains(&"edit_planning_params"));
        assert_eq!(memberships[0]["capabilities"]["can_edit_planning_params"], true);
        assert_eq!(memberships[0]["capabilities"]["can_export_financials"], false);
        assert_eq!(memberships[0]["capabilities"]["can_download_backup"], false);
        assert_eq!(body["data"]["default_capabilities"]["can_edit_planning_params"], true);

        // 2. LocalSingleOwner mode: synthesizes implicit Admin memberships with full capabilities
        //    for all existing tenants in the platform DB even when explicit memberships are empty!
        let local_state = Arc::new(
            V2State::open_in_temp_with_mode(None, 3482).expect("local v2 state"),
        );
        local_state
            .tenants
            .create_tenant("solo-farm", Some("ag_farm"))
            .expect("create solo tenant");
        let loopback = local_state
            .loopback_token()
            .expect("local loopback token")
            .to_string();
        let local_app = v2_router(Arc::clone(&local_state));
        let local_resp = local_app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/auth/me")
                    .header(header::AUTHORIZATION, format!("Bearer {loopback}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(local_resp.status(), StatusCode::OK);
        let local_body: Value =
            serde_json::from_slice(&to_bytes(local_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(local_body["data"]["auth_mode"], "local_single_owner");
        assert_eq!(local_body["data"]["default_capabilities"]["is_admin"], true);
        assert_eq!(local_body["data"]["default_capabilities"]["can_export_financials"], true);
        assert_eq!(local_body["data"]["default_capabilities"]["can_restore_backup"], true);
        let local_memberships = local_body["data"]["memberships"].as_array().unwrap();
        assert!(
            local_memberships
                .iter()
                .any(|m| m["tenant_slug"] == "solo-farm"
                    && m["roles"] == json!(["admin"])
                    && m["capabilities"]["is_admin"] == true),
            "LocalSingleOwner must synthesize Admin membership with full capabilities: {local_body}"
        );
    }
}
