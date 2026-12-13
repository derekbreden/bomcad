//! Transactional 21-entity Master Data CRUD, editable industry Chart of Accounts CRUD,
//! and atomic auto-numbering sequence routes under `/api/v2/tenants/{tenant}/master/*`.
//!
//! Security & concurrency guarantees:
//! - Fail-closed authentication (`Cookie` / `Authorization: Bearer`) and per-tenant membership.
//! - Hard RBAC invariant: `Role::Agent` may `GET` (`ReadAll`), and is strictly rejected with
//!   `HTTP 403 FORBIDDEN` on every `POST`, `PUT`, and `DELETE`.
//! - Compare-and-swap optimistic concurrency control (`expected_version` -> `409 CONFLICT` on stale).
//! - Emits a per-tenant SSE notification on every committed master write.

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
    ServiceItemRecord, StoredEntity, TaxProfileRecord, UpsertAccountInput, VendorRecord,
    WarehouseBinRecord, WorkCenterRecord, WorkOrderRecord,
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

fn extract_delete_version(
    headers: &HeaderMap,
    query: &VersionQuery,
    body: &[u8],
) -> Result<u64, ApiV2Err> {
    if let Some(v) = query.expected_version {
        return Ok(v);
    }
    if !body.is_empty() {
        let parsed: VersionBody = parse_json_body(body)?;
        if let Some(v) = parsed.expected_version {
            return Ok(v);
        }
    }
    if let Some(v) = parse_if_match_version(headers) {
        return Ok(v);
    }
    Err(ApiV2Err::validation(
        "missing required expected_version for optimistic concurrency archive/restore",
    ))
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
        "version": new_version,
    }))
}

/// `POST /api/v2/tenants/{tenant}/master/{kind}/{id}/restore` — restores an archived entity with CAS `expected_version`.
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
            let ver = MasterStore::restore(tx, kind, &id, expected_version)?;
            Ok((ver, company_str))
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
