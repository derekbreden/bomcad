use axum::http::{HeaderMap, StatusCode};
use bomcad_erp_core::{Actor, Authorizer, CompanyCode, ErpError, Permission, PlantId, Role};

use crate::state::AppState;

pub const HEADER_ACTOR: &str = "x-bomcad-actor";
pub const HEADER_ROLE: &str = "x-bomcad-role";
pub const HEADER_COMPANIES: &str = "x-bomcad-companies";
pub const HEADER_PLANTS: &str = "x-bomcad-plants";

/// Default RBAC identity used when request headers are omitted.
#[derive(Debug, Clone)]
pub struct DefaultActorConfig {
    pub actor_id: String,
    pub display_name: String,
    pub role: Role,
}

impl Default for DefaultActorConfig {
    fn default() -> Self {
        Self {
            actor_id: "local-admin".to_string(),
            display_name: "Local Administrator".to_string(),
            role: Role::Admin,
        }
    }
}

/// Parses a role token (matching `SERVER-API-CONTRACT.md` aliases and canonical `Role` names).
pub fn parse_role(raw: &str) -> Result<Role, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "administrator" => Ok(Role::Admin),
        "engineer" | "eng" => Ok(Role::Engineer),
        "buyer" | "purchasing" | "procurement" => Ok(Role::Buyer),
        "planner" | "mrp" => Ok(Role::Planner),
        "warehouse" | "warehouse_operator" => Ok(Role::WarehouseOperator),
        "shop_floor" | "shop_floor_operator" | "operator" => Ok(Role::ShopFloorOperator),
        "sales" | "sales_rep" => Ok(Role::SalesRep),
        "accountant" | "finance" | "controller" => Ok(Role::Accountant),
        "quality" | "quality_inspector" | "qm" => Ok(Role::QualityInspector),
        "auditor" | "audit" => Ok(Role::Auditor),
        "agent" | "ai" | "mcp_agent" => Ok(Role::Agent),
        other => Err(format!(
            "unknown X-Bomcad-Role '{other}': expected one of admin, engineer, buyer, planner, warehouse, shop_floor, sales, accountant, quality, auditor, agent"
        )),
    }
}

/// Extracts a canonical [`Actor`] from HTTP headers, falling back to `default_cfg`.
pub fn extract_actor(
    headers: &HeaderMap,
    default_cfg: &DefaultActorConfig,
) -> Result<Actor, (StatusCode, String)> {
    let actor_id = match headers.get(HEADER_ACTOR) {
        Some(val) => {
            let s = val
                .to_str()
                .map_err(|_| (StatusCode::BAD_REQUEST, "invalid UTF-8 in X-Bomcad-Actor".into()))?
                .trim();
            if s.is_empty() {
                default_cfg.actor_id.clone()
            } else {
                s.to_string()
            }
        }
        None => default_cfg.actor_id.clone(),
    };

    let roles = match headers
        .get(HEADER_ROLE)
        .or_else(|| headers.get("x-bomcad-roles"))
    {
        Some(val) => {
            let s = val
                .to_str()
                .map_err(|_| (StatusCode::BAD_REQUEST, "invalid UTF-8 in X-Bomcad-Role".into()))?;
            let mut parsed = Vec::new();
            for tok in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                let role = parse_role(tok).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
                parsed.push(role);
            }
            if parsed.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "X-Bomcad-Role header must specify at least one valid role".into(),
                ));
            }
            parsed
        }
        None => vec![default_cfg.role],
    };

    let allowed_companies = match headers.get(HEADER_COMPANIES) {
        Some(val) => {
            let s = val.to_str().map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid UTF-8 in X-Bomcad-Companies".into(),
                )
            })?;
            let parsed: Vec<CompanyCode> = s
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(CompanyCode::new)
                .collect();
            if parsed.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "X-Bomcad-Companies header must specify at least one company code".into(),
                ));
            }
            parsed
        }
        None => Vec::new(),
    };

    let allowed_plants = match headers.get(HEADER_PLANTS) {
        Some(val) => {
            let s = val.to_str().map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid UTF-8 in X-Bomcad-Plants".into(),
                )
            })?;
            let parsed: Vec<PlantId> = s
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(PlantId::new)
                .collect();
            if parsed.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "X-Bomcad-Plants header must specify at least one plant code".into(),
                ));
            }
            parsed
        }
        None => Vec::new(),
    };

    Ok(Actor {
        display_name: actor_id.clone(),
        id: actor_id,
        roles,
        allowed_companies,
        allowed_plants,
    })
}

/// Extracts an [`Actor`] from HTTP headers and derives/enforces company scope from
/// `X-Bomcad-Plants` via [`AppState::resolve_actor_plant_company`] so plant-scoped actors can
/// NEVER fall back to wildcard company access (`allowed_companies == []`).
///
/// - When `X-Bomcad-Plants` is supplied without `X-Bomcad-Companies`, every plant MUST resolve
///   to a known owning company or the request fails closed with HTTP 403.
/// - When both `X-Bomcad-Companies` and `X-Bomcad-Plants` are supplied on a workspace with known
///   companies, every plant must resolve and `allowed_companies` is intersected with the resolved
///   owning companies (failing closed with HTTP 403 if any plant is unknown or the intersection is
///   empty).
pub fn extract_actor_for_state(
    headers: &HeaderMap,
    state: &AppState,
) -> Result<Actor, (StatusCode, String)> {
    let mut actor = extract_actor(headers, &state.inner.default_actor)?;
    if actor.allowed_plants.is_empty() {
        return Ok(actor);
    }

    let mut derived_companies: Vec<CompanyCode> = Vec::new();
    let mut unresolved_plants: Vec<String> = Vec::new();
    for plant in &actor.allowed_plants {
        match state.resolve_actor_plant_company(plant) {
            Some(co) => {
                if !derived_companies.contains(&co) {
                    derived_companies.push(co);
                }
            }
            None => unresolved_plants.push(plant.to_string()),
        }
    }

    if actor.allowed_companies.is_empty() {
        if !unresolved_plants.is_empty() || derived_companies.is_empty() {
            return Err((
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: actor '{}' plant scope [{}] could not be mapped to a known owning company",
                    actor.id,
                    unresolved_plants.join(", ")
                ),
            ));
        }
        actor.allowed_companies = derived_companies;
        return Ok(actor);
    }

    let store = state.store();
    let has_known_companies = !state.inner.snapshot.known_companies(&*store).is_empty();
    if has_known_companies {
        if !unresolved_plants.is_empty() {
            return Err((
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: actor '{}' plant scope [{}] could not be mapped to a known owning company",
                    actor.id,
                    unresolved_plants.join(", ")
                ),
            ));
        }
        actor
            .allowed_companies
            .retain(|co| derived_companies.contains(co));
        if actor.allowed_companies.is_empty() {
            return Err((
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: actor '{}' X-Bomcad-Companies does not overlap with owning companies of X-Bomcad-Plants",
                    actor.id
                ),
            ));
        }
    }

    Ok(actor)
}

/// Checks RBAC via [`bomcad_erp_core::Authorizer`], converting denials cleanly to HTTP 403.
pub fn authorize(
    actor: &Actor,
    perm: Permission,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> Result<(), (StatusCode, String)> {
    Authorizer::check(actor, perm, company, plant).map_err(|e| match e {
        ErpError::Unauthorized { .. } => (StatusCode::FORBIDDEN, e.to_string()),
        other => (StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    })
}

/// Checks that `actor` holds `perm` and can access at least one company in `known_companies`
/// (or `fallback_company` when `known_companies` is empty), returning the authorized subset.
pub fn authorize_any_company(
    actor: &Actor,
    perm: Permission,
    known_companies: &[CompanyCode],
    fallback_company: &CompanyCode,
) -> Result<Vec<CompanyCode>, (StatusCode, String)> {
    if !actor.has_permission(perm) {
        return Err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: perm.to_string(),
                company: fallback_company.to_string(),
            }
            .to_string(),
        ));
    }
    if known_companies.is_empty() {
        authorize(actor, perm, fallback_company, None)?;
        return Ok(vec![fallback_company.clone()]);
    }
    let allowed: Vec<CompanyCode> = known_companies
        .iter()
        .filter(|co| actor.can_access_scope(co, None))
        .cloned()
        .collect();
    if allowed.is_empty() {
        return Err((
            StatusCode::FORBIDDEN,
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: perm.to_string(),
                company: known_companies
                    .first()
                    .unwrap_or(fallback_company)
                    .to_string(),
            }
            .to_string(),
        ));
    }
    Ok(allowed)
}

/// Returns `true` when `actor` has no non-Agent/non-Auditor roles (cannot directly commit OData writes).
pub fn is_agent_or_auditor_only(actor: &Actor) -> bool {
    !actor
        .roles
        .iter()
        .any(|r| !matches!(r, Role::Agent | Role::Auditor))
}

/// Maps an event aggregate domain to the canonical write permission required to post it.
pub fn write_permission_for_aggregate(aggregate_type: &str) -> Permission {
    match aggregate_type.trim().to_ascii_lowercase().as_str() {
        "stock" => Permission::PostStock,
        "journal" | "ap" | "ar" => Permission::PostJournal,
        "period" => Permission::ClosePeriod,
        "po" | "rfq" | "vendor" => Permission::ApprovePo,
        "eco" => Permission::ApproveEco,
        "wo" | "routing" => Permission::ReleaseProduction,
        "invoice" => Permission::PostInvoice,
        "master" => Permission::ManageMasterData,
        _ => Permission::Admin,
    }
}
