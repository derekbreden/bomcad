use axum::http::{HeaderMap, StatusCode};
use bomcad_erp_core::{Actor, Authorizer, CompanyCode, ErpError, Permission, PlantId, Role};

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

    let roles = match headers.get(HEADER_ROLE) {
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
                vec![default_cfg.role]
            } else {
                parsed
            }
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
            s.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(CompanyCode::new)
                .collect()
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
            s.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(PlantId::new)
                .collect()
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
