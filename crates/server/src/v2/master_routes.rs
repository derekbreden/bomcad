//! Transactional 21-entity Master Data CRUD, editable industry Chart of Accounts CRUD,
//! and atomic auto-numbering sequence routes under `/api/v2/tenants/{tenant}/master/*`.
//!
//! Security & concurrency guarantees:
//! - Fail-closed authentication (`Cookie` / `Authorization: Bearer`) and per-tenant membership.
//! - Hard RBAC invariant: `Role::Agent` may `GET` (`ReadAll`), and is strictly rejected with
//!   `HTTP 403 FORBIDDEN` on every `POST`, `PUT`, and `DELETE`.
//! - Compare-and-swap optimistic concurrency control (`expected_version` -> `409 CONFLICT` on stale).
//! - Emits a per-tenant SSE notification on every committed master write.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::str::FromStr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, header};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_erp_core::{CompanyCode, Permission};
use bomcad_master::{
    BankConnectionRecord, BomRecord, BusinessProfile, CompanyRecord, CustomerRecord, EntityKind,
    FixedAssetRecord, ItemRecord, ListPage, ListQuery, LoanRecord, MasterEntity, MasterStore,
    PlannedOrderRecord, PlantRecord, PurchaseOrderRecord, PurchaseRequisitionRecord,
    QuoteEstimateRecord, RecurringScheduleRecord, RoutingRecord, SalesOrderRecord,
    SalesOrderStatus, ServiceItemRecord, StoredEntity, TaxProfileRecord, UpsertAccountInput,
    VendorRecord, WarehouseBinRecord, WorkCenterRecord, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

/// Maps all 21 canonical REST URL path slugs to [`bomcad_master::EntityKind`].
pub fn parse_entity_slug(slug: &str) -> Option<EntityKind> {
    match slug.trim().to_ascii_lowercase().as_str() {
        "companies" => Some(EntityKind::Company),
        "plants" => Some(EntityKind::Plant),
        "bins" => Some(EntityKind::WarehouseBin),
        "customers" => Some(EntityKind::Customer),
        "vendors" => Some(EntityKind::Vendor),
        "items" => Some(EntityKind::Item),
        "service-items" => Some(EntityKind::ServiceItem),
        "boms" => Some(EntityKind::Bom),
        "routings" => Some(EntityKind::Routing),
        "work-centers" => Some(EntityKind::WorkCenter),
        "sales-orders" => Some(EntityKind::SalesOrder),
        "quotes" => Some(EntityKind::QuoteEstimate),
        "work-orders" => Some(EntityKind::WorkOrder),
        "purchase-orders" => Some(EntityKind::PurchaseOrder),
        "requisitions" => Some(EntityKind::PurchaseRequisition),
        "planned-orders" => Some(EntityKind::PlannedOrder),
        "fixed-assets" => Some(EntityKind::FixedAsset),
        "loans" => Some(EntityKind::Loan),
        "tax-profiles" => Some(EntityKind::TaxProfile),
        "recurring-schedules" => Some(EntityKind::RecurringSchedule),
        "bank-connections" => Some(EntityKind::BankConnection),
        _ => None,
    }
}

macro_rules! dispatch_master_entity {
    ($kind:expr, $func:ident, $($arg:expr),+ $(,)?) => {
        match $kind {
            EntityKind::Company => $func::<CompanyRecord>($($arg),+),
            EntityKind::Plant => $func::<PlantRecord>($($arg),+),
            EntityKind::WarehouseBin => $func::<WarehouseBinRecord>($($arg),+),
            EntityKind::Customer => $func::<CustomerRecord>($($arg),+),
            EntityKind::Vendor => $func::<VendorRecord>($($arg),+),
            EntityKind::Item => $func::<ItemRecord>($($arg),+),
            EntityKind::ServiceItem => $func::<ServiceItemRecord>($($arg),+),
            EntityKind::Bom => $func::<BomRecord>($($arg),+),
            EntityKind::Routing => $func::<RoutingRecord>($($arg),+),
            EntityKind::WorkCenter => $func::<WorkCenterRecord>($($arg),+),
            EntityKind::SalesOrder => $func::<SalesOrderRecord>($($arg),+),
            EntityKind::QuoteEstimate => $func::<QuoteEstimateRecord>($($arg),+),
            EntityKind::WorkOrder => $func::<WorkOrderRecord>($($arg),+),
            EntityKind::PurchaseOrder => $func::<PurchaseOrderRecord>($($arg),+),
            EntityKind::PurchaseRequisition => $func::<PurchaseRequisitionRecord>($($arg),+),
            EntityKind::PlannedOrder => $func::<PlannedOrderRecord>($($arg),+),
            EntityKind::FixedAsset => $func::<FixedAssetRecord>($($arg),+),
            EntityKind::Loan => $func::<LoanRecord>($($arg),+),
            EntityKind::TaxProfile => $func::<TaxProfileRecord>($($arg),+),
            EntityKind::RecurringSchedule => $func::<RecurringScheduleRecord>($($arg),+),
            EntityKind::BankConnection => $func::<BankConnectionRecord>($($arg),+),
        }
    };
}

#[derive(Debug, Default, Deserialize)]
pub struct MasterListParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct VersionQuery {
    #[serde(default)]
    pub expected_version: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct VersionBody {
    #[serde(default)]
    expected_version: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountsListParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountCompanyParam {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ItemWhereUsedQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApplyTemplateRequest {
    company: String,
    #[serde(alias = "template")]
    business_profile: BusinessProfile,
}

#[derive(Debug, Deserialize)]
struct NextSequenceRequest {
    company: String,
    prefix: String,
    #[serde(default)]
    year: Option<i32>,
}

fn require_master_write_role(principal: &AuthenticatedPrincipal) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }
    if !principal.actor.has_permission(Permission::ManageMasterData) {
        return Err(ApiV2Err::forbidden(
            "insufficient permission: manage_master_data",
        ));
    }
    Ok(())
}

fn parse_if_match_version(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(header::IF_MATCH)?.to_str().ok()?.trim();
    let stripped = raw
        .strip_prefix("W/")
        .unwrap_or(raw)
        .trim_matches('"')
        .trim();
    stripped.parse::<u64>().ok()
}

fn extract_put_version_and_payload(
    headers: &HeaderMap,
    query: &VersionQuery,
    raw_body: Value,
) -> Result<(u64, Value), ApiV2Err> {
    let body_version = raw_body
        .as_object()
        .and_then(|obj| obj.get("expected_version"))
        .and_then(Value::as_u64);

    let expected_version = body_version
        .or(query.expected_version)
        .or_else(|| parse_if_match_version(headers))
        .ok_or_else(|| {
            ApiV2Err::validation(
                "missing required expected_version for optimistic concurrency update",
            )
        })?;

    let payload = match raw_body {
        Value::Object(mut map) => {
            if map.get("data").is_some_and(Value::is_object) {
                map.remove("data").unwrap_or(Value::Null)
            } else {
                map.remove("expected_version");
                Value::Object(map)
            }
        }
        other => other,
    };

    Ok((expected_version, payload))
}

fn extract_optional_version(
    headers: &HeaderMap,
    query: &VersionQuery,
    body: &[u8],
) -> Result<Option<u64>, ApiV2Err> {
    if let Some(v) = query.expected_version {
        return Ok(Some(v));
    }
    if !body.is_empty() {
        let parsed: VersionBody = parse_json_body(body)?;
        if let Some(v) = parsed.expected_version {
            return Ok(Some(v));
        }
    }
    if let Some(v) = parse_if_match_version(headers) {
        return Ok(Some(v));
    }
    Ok(None)
}

fn extract_delete_version(
    headers: &HeaderMap,
    query: &VersionQuery,
    body: &[u8],
) -> Result<u64, ApiV2Err> {
    extract_optional_version(headers, query, body)?.ok_or_else(|| {
        ApiV2Err::validation(
            "missing required expected_version for optimistic concurrency archive/restore",
        )
    })
}

fn create_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    payload: Value,
) -> Result<(Value, String, String, u64), ApiV2Err> {
    let entity: T = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid {} payload: {e}", T::KIND)))?;
    let company = CompanyCode::new(entity.company_code());
    principal
        .authorize(&company, Permission::ManageMasterData)
        .map_err(map_erp_err_v2)?;

    let stored: StoredEntity<T> = db
        .with_writer_tx(|tx| MasterStore::create(tx, &entity))
        .map_err(map_erp_err_v2)?;
    let id = stored.id.clone();
    let company_str = stored.company.as_str().to_string();
    let version = stored.version;
    let json_val = serde_json::to_value(&stored)
        .map_err(|_| ApiV2Err::internal("failed serializing created entity"))?;
    Ok((json_val, id, company_str, version))
}

fn get_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    id: &str,
) -> Result<Value, ApiV2Err> {
    let stored = db
        .with_reader(|conn| MasterStore::get::<T>(conn, id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("{}:{id} not found", T::KIND)))?;

    principal
        .authorize(&stored.company, Permission::ReadAll)
        .map_err(map_erp_err_v2)?;

    serde_json::to_value(&stored)
        .map_err(|_| ApiV2Err::internal("failed serializing master entity"))
}

fn update_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    path_id: &str,
    expected_version: u64,
    payload: Value,
) -> Result<(Value, String, String, u64), ApiV2Err> {
    let entity: T = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid {} payload: {e}", T::KIND)))?;
    if entity.entity_id().trim() != path_id.trim() {
        return Err(ApiV2Err::validation(format!(
            "entity id '{}' in body does not match path id '{}'",
            entity.entity_id(),
            path_id
        )));
    }

    let incoming_company = CompanyCode::new(entity.company_code());
    principal
        .authorize(&incoming_company, Permission::ManageMasterData)
        .map_err(map_erp_err_v2)?;

    let stored: StoredEntity<T> = db
        .with_writer_tx(|tx| {
            if let Some(existing) = MasterStore::get_raw(tx, T::KIND, path_id)? {
                principal.authorize(&existing.company, Permission::ManageMasterData)?;
            }
            MasterStore::update(tx, &entity, expected_version)
        })
        .map_err(map_erp_err_v2)?;

    let id = stored.id.clone();
    let company_str = stored.company.as_str().to_string();
    let version = stored.version;
    let json_val = serde_json::to_value(&stored)
        .map_err(|_| ApiV2Err::internal("failed serializing updated entity"))?;
    Ok((json_val, id, company_str, version))
}

fn list_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    params: &MasterListParams,
) -> Result<Value, ApiV2Err> {
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }

    let requested_company = params
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if let Some(ref co) = requested_company {
        principal
            .authorize(&CompanyCode::new(co), Permission::ReadAll)
            .map_err(map_erp_err_v2)?;
    }

    let multi_company_restricted =
        requested_company.is_none() && principal.actor.allowed_companies.len() > 1;

    if multi_company_restricted {
        let query = ListQuery {
            company: None,
            status: params.status.clone(),
            include_archived: params.include_archived,
            parent_id: params.parent_id.clone(),
            code: params.code.clone(),
            search: params.search.clone(),
            limit: Some(1_000),
            offset: 0,
        };
        let all_page = db
            .with_reader(|conn| MasterStore::list::<T>(conn, &query))
            .map_err(map_erp_err_v2)?;
        let filtered: Vec<StoredEntity<T>> = all_page
            .items
            .into_iter()
            .filter(|item| principal.actor.can_access_scope(&item.company, None))
            .collect();
        let total = filtered.len() as u64;
        let limit = params.limit.unwrap_or(50).min(1_000);
        let offset = params.offset.unwrap_or(0);
        let items: Vec<StoredEntity<T>> = filtered.into_iter().skip(offset).take(limit).collect();
        let page = ListPage {
            items,
            total,
            limit,
            offset,
        };
        return serde_json::to_value(&page)
            .map_err(|_| ApiV2Err::internal("failed serializing entity list"));
    }

    let effective_company = requested_company.or_else(|| {
        if principal.actor.allowed_companies.len() == 1 {
            Some(principal.actor.allowed_companies[0].as_str().to_string())
        } else {
            None
        }
    });

    let query = ListQuery {
        company: effective_company,
        status: params.status.clone(),
        include_archived: params.include_archived,
        parent_id: params.parent_id.clone(),
        code: params.code.clone(),
        search: params.search.clone(),
        limit: params.limit,
        offset: params.offset.unwrap_or(0),
    };
    let page = db
        .with_reader(|conn| MasterStore::list::<T>(conn, &query))
        .map_err(map_erp_err_v2)?;
    serde_json::to_value(&page).map_err(|_| ApiV2Err::internal("failed serializing entity list"))
}

fn publish_master_write(
    state: &V2State,
    tenant: &str,
    action: &str,
    entity_kind: &str,
    id: &str,
    company: &str,
    version: Option<u64>,
    actor: &str,
) {
    state.publish_tenant_event(
        tenant,
        json!({
            "kind": "master.changed",
            "event": "master.changed",
            "tenant": tenant,
            "action": action,
            "entity_kind": entity_kind,
            "id": id,
            "company": company,
            "version": version,
            "actor": actor,
            "occurred_at": Utc::now(),
        }),
    );
}

// ============================================================================
// 21-Entity Transactional CRUD Handlers
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/master/{kind}` — lists master entities with filtering & pagination.
pub async fn list_master_entities(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug)): AxumPath<(String, String)>,
    Query(params): Query<MasterListParams>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let page = dispatch_master_entity!(kind, list_typed, &db, &principal, &params)?;
    ok_v2(page)
}

/// `POST /api/v2/tenants/{tenant}/master/{kind}` — validates and creates a master entity at `version = 1`.
pub async fn create_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug)): AxumPath<(String, String)>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let payload: Value = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let (stored_json, id, company, version) =
        dispatch_master_entity!(kind, create_typed, &db, &principal, payload)?;
    publish_master_write(
        &state,
        &tenant,
        "created",
        kind.as_str(),
        &id,
        &company,
        Some(version),
        &principal.user_id,
    );
    created_v2(stored_json)
}

/// `GET /api/v2/tenants/{tenant}/master/{kind}/{id}` — fetches a single master entity by ID.
pub async fn get_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let stored_json = dispatch_master_entity!(kind, get_typed, &db, &principal, &id)?;
    ok_v2(stored_json)
}

/// `PUT /api/v2/tenants/{tenant}/master/{kind}/{id}` — replaces an entity with CAS `expected_version`.
pub async fn update_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
    Query(version_query): Query<VersionQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let raw_body: Value = parse_json_body(&body)?;
    let (expected_version, payload) =
        extract_put_version_and_payload(&headers, &version_query, raw_body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let (stored_json, entity_id, company, new_version) = dispatch_master_entity!(
        kind,
        update_typed,
        &db,
        &principal,
        &id,
        expected_version,
        payload
    )?;
    publish_master_write(
        &state,
        &tenant,
        "updated",
        kind.as_str(),
        &entity_id,
        &company,
        Some(new_version),
        &principal.user_id,
    );
    ok_v2(stored_json)
}

/// `DELETE /api/v2/tenants/{tenant}/master/{kind}/{id}` — soft-archives an entity with CAS `expected_version`.
pub async fn archive_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
    Query(version_query): Query<VersionQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let expected_version = extract_delete_version(&headers, &version_query, &body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let (new_version, company_str) = db
        .with_writer_tx(|tx| {
            let mut company_str = String::new();
            if let Some(existing) = MasterStore::get_raw(tx, kind, &id)? {
                principal.authorize(&existing.company, Permission::ManageMasterData)?;
                company_str = existing.company.as_str().to_string();
            }
            let ver = MasterStore::archive(tx, kind, &id, expected_version)?;
            Ok((ver, company_str))
        })
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "archived",
        kind.as_str(),
        &id,
        &company_str,
        Some(new_version),
        &principal.user_id,
    );

    ok_v2(json!({
        "entity_kind": kind,
        "id": id,
        "status": "archived",
        "archived": true,
        "version": new_version,
    }))
}

/// `POST /api/v2/tenants/{tenant}/master/{kind}/{id}/restore` — restores a soft-deleted (archived)
/// entity cleanly, enforcing CAS `expected_version` (`409 CONFLICT` on mismatch) whenever supplied.
pub async fn restore_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
    Query(version_query): Query<VersionQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let supplied_version = extract_optional_version(&headers, &version_query, &body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let (new_version, company_str, restored_status) = db
        .with_writer_tx(|tx| {
            let existing = MasterStore::get_raw(tx, kind, &id)?
                .ok_or_else(|| bomcad_erp_core::ErpError::NotFound(format!("{kind}:{id}")))?;
            principal.authorize(&existing.company, Permission::ManageMasterData)?;
            let company_str = existing.company.as_str().to_string();
            let target_version = match supplied_version {
                Some(v) => v,
                None => {
                    if existing.status != "archived" {
                        return Err(bomcad_erp_core::ErpError::Validation(format!(
                            "{kind}:{id} is not archived (current status: '{}')",
                            existing.status
                        )));
                    }
                    existing.version
                }
            };
            let ver = MasterStore::restore(tx, kind, &id, target_version)?;
            let status = MasterStore::get_raw(tx, kind, &id)?
                .map(|r| r.status)
                .unwrap_or_else(|| "active".to_string());
            Ok((ver, company_str, status))
        })
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "restored",
        kind.as_str(),
        &id,
        &company_str,
        Some(new_version),
        &principal.user_id,
    );

    ok_v2(json!({
        "entity_kind": kind,
        "id": id,
        "restored": true,
        "archived": false,
        "status": restored_status,
        "version": new_version,
    }))
}

// ============================================================================
// Chart of Accounts CRUD + Template Application
// ============================================================================

fn resolve_company_for_accounts(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested: Option<&str>,
    permission: Permission,
) -> Result<Option<String>, ApiV2Err> {
    if let Some(co) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        principal
            .authorize(&CompanyCode::new(co), permission)
            .map_err(map_erp_err_v2)?;
        return Ok(Some(co.to_string()));
    }

    if principal.actor.allowed_companies.len() == 1 {
        let co = principal.actor.allowed_companies[0].clone();
        principal
            .authorize(&co, permission)
            .map_err(map_erp_err_v2)?;
        return Ok(Some(co.as_str().to_string()));
    }

    if let Ok(known) = db.known_companies() {
        for co in known {
            if principal.authorize(&co, permission).is_ok() {
                return Ok(Some(co.as_str().to_string()));
            }
        }
    }

    let page = db
        .with_reader(|conn| MasterStore::list::<CompanyRecord>(conn, &ListQuery::default()))
        .map_err(map_erp_err_v2)?;
    for item in page.items {
        if principal.authorize(&item.company, permission).is_ok() {
            return Ok(Some(item.company.as_str().to_string()));
        }
    }

    Ok(None)
}

/// `GET /api/v2/tenants/{tenant}/master/accounts?company=&include_inactive=`
pub async fn list_accounts(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    Query(params): Query<AccountsListParams>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let Some(company) = resolve_company_for_accounts(
        &db,
        &principal,
        params.company.as_deref(),
        Permission::ReadAll,
    )?
    else {
        return ok_v2(json!({
            "company": Value::Null,
            "count": 0,
            "accounts": [],
        }));
    };

    let accounts = db
        .with_reader(|conn| MasterStore::list_accounts(conn, &company, params.include_inactive))
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": company,
        "count": accounts.len(),
        "accounts": accounts,
    }))
}

/// `GET /api/v2/tenants/{tenant}/master/accounts/{code}?company=`
pub async fn get_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    Query(params): Query<AccountCompanyParam>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let company = resolve_company_for_accounts(
        &db,
        &principal,
        params.company.as_deref(),
        Permission::ReadAll,
    )?
    .ok_or_else(|| ApiV2Err::validation("company query parameter is required"))?;

    let account = db
        .with_reader(|conn| MasterStore::get_account(conn, &company, &code))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("account '{code}' not found in company '{company}'"))
        })?;

    ok_v2(account)
}

/// `POST /api/v2/tenants/{tenant}/master/accounts` — creates or updates a COA account.
pub async fn upsert_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;

    let input: UpsertAccountInput = parse_json_body(&body)?;
    principal
        .authorize(&input.company, Permission::ManageMasterData)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let account = db
        .with_writer_tx(|tx| MasterStore::upsert_account(tx, &input))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "account_upserted",
        "account",
        account.code.as_str(),
        account.company.as_str(),
        None,
        &principal.user_id,
    );

    created_v2(account)
}

/// `PUT /api/v2/tenants/{tenant}/master/accounts/{code}` — updates a specific COA account.
pub async fn put_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;

    let input: UpsertAccountInput = parse_json_body(&body)?;
    if input.code.as_str().trim() != code.trim() {
        return Err(ApiV2Err::validation(format!(
            "account code '{}' in body does not match path code '{}'",
            input.code.as_str(),
            code
        )));
    }
    principal
        .authorize(&input.company, Permission::ManageMasterData)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let account = db
        .with_writer_tx(|tx| MasterStore::upsert_account(tx, &input))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "account_upserted",
        "account",
        account.code.as_str(),
        account.company.as_str(),
        None,
        &principal.user_id,
    );

    ok_v2(account)
}

/// `POST /api/v2/tenants/{tenant}/master/accounts/apply-template` — idempotently seeds an industry COA template.
pub async fn apply_coa_template(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;

    let req: ApplyTemplateRequest = parse_json_body(&body)?;
    let company = req.company.trim().to_string();
    if company.is_empty() {
        return Err(ApiV2Err::validation("company must not be empty"));
    }
    principal
        .authorize(&CompanyCode::new(&company), Permission::ManageMasterData)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let accounts = db
        .with_writer_tx(|tx| MasterStore::seed_coa_for_profile(tx, &company, req.business_profile))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "coa_template_applied",
        "account",
        req.business_profile.as_str(),
        &company,
        None,
        &principal.user_id,
    );

    ok_v2(json!({
        "company": company,
        "business_profile": req.business_profile,
        "count": accounts.len(),
        "accounts": accounts,
    }))
}

/// `DELETE /api/v2/tenants/{tenant}/master/accounts/{code}?company=` — deactivates an unused account;
/// strictly blocks deactivation of control accounts holding a non-zero GL balance.
pub async fn deactivate_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    Query(params): Query<AccountCompanyParam>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_for_accounts(
        &db,
        &principal,
        params.company.as_deref(),
        Permission::ManageMasterData,
    )?
    .ok_or_else(|| ApiV2Err::validation("company query parameter is required"))?;

    let trimmed_code = code.trim();
    let balance = db
        .query_gl_balances(&CompanyCode::new(&company), None)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .filter(|row| row.account_code == trimmed_code)
        .fold(Decimal::ZERO, |acc, row| {
            let dr = Decimal::from_str(&row.functional_debit_str).unwrap_or(Decimal::ZERO);
            let cr = Decimal::from_str(&row.functional_credit_str).unwrap_or(Decimal::ZERO);
            acc + (dr - cr)
        });

    let deactivated = db
        .with_writer_tx(|tx| MasterStore::deactivate_account(tx, &company, trimmed_code, balance))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "account_deactivated",
        "account",
        deactivated.code.as_str(),
        deactivated.company.as_str(),
        None,
        &principal.user_id,
    );

    ok_v2(deactivated)
}

// ============================================================================
// Auto-Numbering Sequences
// ============================================================================

/// `POST /api/v2/tenants/{tenant}/master/sequences/next` — atomically allocates the next
/// formatted document number (e.g. `PO-2026-0001`).
pub async fn next_sequence_number(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_master_write_role(&principal)?;

    let req: NextSequenceRequest = parse_json_body(&body)?;
    let company = req.company.trim().to_string();
    let prefix = req.prefix.trim().to_ascii_uppercase();
    if company.is_empty() {
        return Err(ApiV2Err::validation("company must not be empty"));
    }
    if prefix.is_empty() {
        return Err(ApiV2Err::validation("prefix must not be empty"));
    }
    principal
        .authorize(&CompanyCode::new(&company), Permission::ManageMasterData)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let number = db
        .with_writer_tx(|tx| match req.year {
            Some(year) => MasterStore::next_number_for_year(tx, &company, &prefix, year),
            None => MasterStore::next_number(tx, &company, &prefix),
        })
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "sequence_allocated",
        "sequence",
        &number,
        &company,
        None,
        &principal.user_id,
    );

    ok_v2(json!({
        "company": company,
        "prefix": prefix,
        "number": number,
    }))
}

// ============================================================================
// Multi-Level Reverse-BOM Where-Used (SAP CS15)
// ============================================================================

fn list_all_for_company<T: MasterEntity>(
    db: &TenantDb,
    company: &str,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

#[derive(Debug, Clone)]
struct ReverseBomEdge {
    bom_id: String,
    parent_part_id: String,
    parent_rev: String,
    qty_per: Decimal,
    effective_qty_per: Decimal,
    unit: String,
}

/// Computes multi-level reverse-BOM where-used (`CS15`) via cycle-safe BFS up to 16 levels,
/// enriched with parent item metadata and open Work Order / Sales Order impact counts.
pub fn compute_item_where_used(
    db: &TenantDb,
    company: &str,
    part_id: &str,
) -> Result<Value, ApiV2Err> {
    let trimmed_id = part_id.trim();
    if trimmed_id.is_empty() {
        return Err(ApiV2Err::validation("item id must not be empty"));
    }

    let items = list_all_for_company::<ItemRecord>(db, company)?;
    let boms = list_all_for_company::<BomRecord>(db, company)?;
    let work_orders = list_all_for_company::<WorkOrderRecord>(db, company)?;
    let sales_orders = list_all_for_company::<SalesOrderRecord>(db, company)?;

    let item_by_id: BTreeMap<&str, &ItemRecord> = items
        .iter()
        .map(|i| (i.id.as_str(), i))
        .collect();

    // Resolve canonical PartId (allowing either item ID or SKU lookup).
    let root_part_id = if item_by_id.contains_key(trimmed_id) {
        trimmed_id.to_string()
    } else if let Some(by_sku) = items
        .iter()
        .find(|i| i.sku.eq_ignore_ascii_case(trimmed_id))
    {
        by_sku.id.as_str().to_string()
    } else {
        trimmed_id.to_string()
    };

    // Index live open Work Orders and open Sales Orders per parent part ID.
    let mut open_wo_ids_by_part: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for wo in &work_orders {
        if matches!(
            wo.status,
            WorkOrderStatus::Planned
                | WorkOrderStatus::Released
                | WorkOrderStatus::InProgress
                | WorkOrderStatus::OnHold
        ) {
            open_wo_ids_by_part
                .entry(wo.item_id.as_str().to_string())
                .or_default()
                .push(wo.id.clone());
        }
    }
    for ids in open_wo_ids_by_part.values_mut() {
        ids.sort();
        ids.dedup();
    }

    let mut open_so_ids_by_part: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for so in &sales_orders {
        if !matches!(
            so.status,
            SalesOrderStatus::Draft
                | SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
                | SalesOrderStatus::PartiallyShipped
        ) {
            continue;
        }
        let mut seen_parts_in_so: BTreeSet<String> = BTreeSet::new();
        for line in &so.lines {
            if line.qty_ordered > line.qty_shipped
                && seen_parts_in_so.insert(line.item_id.as_str().to_string())
            {
                open_so_ids_by_part
                    .entry(line.item_id.as_str().to_string())
                    .or_default()
                    .push(so.id.clone());
            }
        }
    }
    for ids in open_so_ids_by_part.values_mut() {
        ids.sort();
        ids.dedup();
    }

    // Build reverse adjacency map: child_part_id -> Vec<ReverseBomEdge>.
    let mut parents_by_child: BTreeMap<String, Vec<ReverseBomEdge>> = BTreeMap::new();
    for bom in &boms {
        let base = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &bom.lines {
            if line.is_by_product || line.qty_per <= Decimal::ZERO {
                continue;
            }
            let norm_qty = (line.qty_per / base).round_dp(6);
            let scrap_mult = Decimal::ONE + (line.component_scrap_pct / Decimal::from(100));
            let eff_qty = (norm_qty * scrap_mult).round_dp(6);
            parents_by_child
                .entry(line.component_item_id.as_str().to_string())
                .or_default()
                .push(ReverseBomEdge {
                    bom_id: bom.id.clone(),
                    parent_part_id: bom.parent_item_id.as_str().to_string(),
                    parent_rev: bom.revision.as_str().to_string(),
                    qty_per: norm_qty,
                    effective_qty_per: eff_qty,
                    unit: line.unit.to_string(),
                });
        }
    }
    for edges in parents_by_child.values_mut() {
        edges.sort_by(|a, b| {
            a.parent_part_id
                .cmp(&b.parent_part_id)
                .then_with(|| a.bom_id.cmp(&b.bom_id))
        });
    }

    // Cycle-safe multi-level BFS (max depth 16).
    let mut parents: Vec<Value> = Vec::new();
    let mut visited_edges: BTreeSet<(String, String, u32)> = BTreeSet::new();
    let mut expanded_nodes: BTreeSet<String> = BTreeSet::new();
    expanded_nodes.insert(root_part_id.clone());
    let mut queue: VecDeque<(String, u32, Decimal)> = VecDeque::new();
    queue.push_back((root_part_id.clone(), 0, Decimal::ONE));

    while let Some((cur, depth, cum_qty)) = queue.pop_front() {
        if depth >= 16 {
            continue;
        }
        if let Some(edges) = parents_by_child.get(&cur) {
            for edge in edges {
                if edge.parent_part_id == root_part_id {
                    continue;
                }
                let next_depth = depth + 1;
                let next_cum = (cum_qty * edge.effective_qty_per).round_dp(6);
                if visited_edges.insert((
                    edge.bom_id.clone(),
                    edge.parent_part_id.clone(),
                    next_depth,
                )) {
                    let parent_item = item_by_id.get(edge.parent_part_id.as_str()).copied();
                    let parent_name = parent_item
                        .map(|i| {
                            if !i.name.trim().is_empty() {
                                i.name.clone()
                            } else {
                                i.id.as_str().to_string()
                            }
                        })
                        .unwrap_or_else(|| edge.parent_part_id.clone());
                    let parent_rev = if !edge.parent_rev.trim().is_empty() {
                        edge.parent_rev.clone()
                    } else {
                        parent_item
                            .and_then(|i| i.revision.as_ref().map(|r| r.as_str().to_string()))
                            .unwrap_or_else(|| "A".to_string())
                    };
                    let wo_ids = open_wo_ids_by_part
                        .get(edge.parent_part_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    let so_ids = open_so_ids_by_part
                        .get(edge.parent_part_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    parents.push(json!({
                        "parent_part_id": edge.parent_part_id,
                        "parent_name": parent_name,
                        "parent_rev": parent_rev,
                        "via_child_part_id": cur,
                        "depth": next_depth,
                        "qty_per": edge.qty_per.normalize().to_string(),
                        "effective_qty_per": edge.effective_qty_per.normalize().to_string(),
                        "cumulative_qty_per": next_cum.normalize().to_string(),
                        "unit": edge.unit,
                        "bom_id": edge.bom_id,
                        "open_work_orders": wo_ids.len(),
                        "open_sales_orders": so_ids.len(),
                        "open_work_order_ids": wo_ids,
                        "open_sales_order_ids": so_ids,
                    }));
                }
                if expanded_nodes.insert(edge.parent_part_id.clone()) {
                    queue.push_back((edge.parent_part_id.clone(), next_depth, next_cum));
                }
            }
        }
    }

    Ok(json!({
        "part_id": root_part_id,
        "company": company,
        "total_parents": parents.len(),
        "parents": parents,
    }))
}

/// `GET /api/v2/tenants/{tenant}/master/items/{id}/where-used?company=`
///
/// Multi-level reverse-BOM (`CS15`) where-used explosion with cycle protection and live
/// open Work Order / Sales Order impact counts.
pub async fn get_item_where_used(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, part_id)): AxumPath<(String, String)>,
    Query(params): Query<ItemWhereUsedQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let item_company_hint: Option<String> = if params
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        db.with_reader(|conn| Ok(MasterStore::get::<ItemRecord>(conn, part_id.trim())?.map(|s| s.company.as_str().to_string())))
            .map_err(map_erp_err_v2)?
    } else {
        None
    };

    let requested_co = params.company.as_deref().or(item_company_hint.as_deref());
    let company = resolve_company_for_accounts(&db, &principal, requested_co, Permission::ReadAll)?
        .ok_or_else(|| ApiV2Err::validation("company query parameter is required"))?;

    let payload = compute_item_where_used(&db, &company, &part_id)?;
    ok_v2(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn call_json(
        app: &axum::Router,
        method: Method,
        uri: &str,
        bearer: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        (status, parsed)
    }

    #[tokio::test]
    async fn master_restore_soft_deleted_entity_enforces_occ_and_restores_to_active_list() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "restore-co",
                "company_code": "RST1",
                "legal_name": "Restore Test Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let (st_c, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-co/master/customers",
            &owner_tok,
            Some(&json!({
                "id": "CUST-RST-1",
                "company": "RST1",
                "code": "C-RST-1",
                "name": "Restoreable Customer"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED);

        // Archive at v1 -> v2
        let (st_a, arch) = call_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/restore-co/master/customers/CUST-RST-1?expected_version=1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_a, StatusCode::OK, "{arch}");
        assert_eq!(arch["data"]["archived"], true);
        assert_eq!(arch["data"]["version"], 2);

        // Stale restore at v1 -> 409 CONFLICT
        let (st_stale, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-co/master/customers/CUST-RST-1/restore",
            &owner_tok,
            Some(&json!({ "expected_version": 1 })),
        )
        .await;
        assert_eq!(st_stale, StatusCode::CONFLICT);

        // Valid restore at v2 -> 200 OK, v3, back in active list
        let (st_r, restored) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-co/master/customers/CUST-RST-1/restore",
            &owner_tok,
            Some(&json!({ "expected_version": 2 })),
        )
        .await;
        assert_eq!(st_r, StatusCode::OK, "{restored}");
        assert_eq!(restored["data"]["restored"], true);
        assert_eq!(restored["data"]["archived"], false);
        assert_eq!(restored["data"]["version"], 3);

        let (st_l, list_val) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/restore-co/master/customers?company=RST1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_l, StatusCode::OK);
        assert!(
            list_val["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == "CUST-RST-1" && item["version"] == 3)
        );
    }

    #[tokio::test]
    async fn item_where_used_traverses_multi_level_boms_with_cycle_protection_and_open_orders() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "cs15-co",
                "company_code": "CS15",
                "legal_name": "CS15 Test Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        for (id, name, kind) in [
            ("RAW-BOLT", "M6 Titanium Bolt", "purchased"),
            ("SUB-MOUNT", "Gimbal Mount Subassembly", "manufactured"),
            ("FG-DRONE", "Recon Drone Rev C", "manufactured"),
        ] {
            let (s, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/cs15-co/master/items",
                &owner_tok,
                Some(&json!({
                    "id": id,
                    "company": "CS15",
                    "sku": id,
                    "name": name,
                    "kind": kind,
                    "base_unit": "ea",
                    "standard_unit_cost_6dp": "10.000000",
                    "default_sell_price": "25.00"
                })),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{r}");
        }

        // Multi-level BOM: RAW-BOLT -> SUB-MOUNT (qty 4) -> FG-DRONE (qty 2), plus cycle FG-DRONE -> RAW-BOLT
        for bom in [
            json!({
                "id": "BOM-SUB-MOUNT",
                "company": "CS15",
                "plant_id": "CS15-01",
                "parent_item_id": "SUB-MOUNT",
                "revision": "B",
                "base_qty": "1",
                "lines": [{ "component_item_id": "RAW-BOLT", "qty_per": "4", "unit": "ea" }]
            }),
            json!({
                "id": "BOM-FG-DRONE",
                "company": "CS15",
                "plant_id": "CS15-01",
                "parent_item_id": "FG-DRONE",
                "revision": "C",
                "base_qty": "1",
                "lines": [{ "component_item_id": "SUB-MOUNT", "qty_per": "2", "unit": "ea" }]
            }),
            json!({
                "id": "BOM-CYCLE-GUARD",
                "company": "CS15",
                "plant_id": "CS15-01",
                "parent_item_id": "RAW-BOLT",
                "revision": "A",
                "base_qty": "1",
                "lines": [{ "component_item_id": "FG-DRONE", "qty_per": "1", "unit": "ea" }]
            }),
        ] {
            let (s, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/cs15-co/master/boms",
                &owner_tok,
                Some(&bom),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{r}");
        }

        // Open WO on SUB-MOUNT + open SO on FG-DRONE
        let (s_wo, r_wo) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/cs15-co/master/work-orders",
            &owner_tok,
            Some(&json!({
                "id": "WO-CS15-1",
                "company": "CS15",
                "plant_id": "CS15-01",
                "item_id": "SUB-MOUNT",
                "revision": "B",
                "qty_ordered": "10",
                "start_date": "2026-06-01",
                "due_date": "2026-06-10",
                "status": "released"
            })),
        )
        .await;
        assert_eq!(s_wo, StatusCode::CREATED, "{r_wo}");

        let (s_so, r_so) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/cs15-co/master/sales-orders",
            &owner_tok,
            Some(&json!({
                "id": "SO-CS15-1",
                "company": "CS15",
                "plant_id": "CS15-01",
                "customer_id": "CUST-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "FG-DRONE",
                    "description": "Recon Drone",
                    "qty_ordered": "5",
                    "unit": "ea",
                    "unit_price": "500.00"
                }]
            })),
        )
        .await;
        assert_eq!(s_so, StatusCode::CREATED, "{r_so}");

        let db = state.open_tenant_for_master("cs15-co").expect("tenant db");
        let res = compute_item_where_used(&db, "CS15", "RAW-BOLT").expect("where-used");
        assert_eq!(res["part_id"], "RAW-BOLT");
        assert_eq!(res["company"], "CS15");
        assert_eq!(res["total_parents"], 2);
        let parents = res["parents"].as_array().expect("parents array");
        let sub = parents
            .iter()
            .find(|p| p["parent_part_id"] == "SUB-MOUNT")
            .expect("direct parent SUB-MOUNT");
        assert_eq!(sub["depth"], 1);
        assert_eq!(sub["qty_per"], "4");
        assert_eq!(sub["parent_rev"], "B");
        assert_eq!(sub["bom_id"], "BOM-SUB-MOUNT");
        assert_eq!(sub["open_work_orders"], 1);
        assert_eq!(sub["open_sales_orders"], 0);

        let fg = parents
            .iter()
            .find(|p| p["parent_part_id"] == "FG-DRONE")
            .expect("grandparent FG-DRONE");
        assert_eq!(fg["depth"], 2);
        assert_eq!(fg["qty_per"], "2");
        assert_eq!(fg["cumulative_qty_per"], "8");
        assert_eq!(fg["parent_rev"], "C");
        assert_eq!(fg["open_work_orders"], 0);
        assert_eq!(fg["open_sales_orders"], 1);
    }
}
