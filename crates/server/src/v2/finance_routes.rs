//! Wave 2 Finance, Books Op-Bridge, and CPA Accountant Export routes under
//! `/api/v2/tenants/{tenant}/{finance,books,exports}/*`.
//!
//! Security & consistency guarantees:
//! - Every route fails closed via [`authenticate_for_tenant`] (ignoring `X-Bomcad-*` headers).
//! - All mutating routes strictly reject `principal.is_agent` with `HTTP 403 FORBIDDEN` and
//!   enforce RBAC (`Permission::PostJournal`, `Permission::ClosePeriod`).
//! - Every Books workspace mounts directly onto the single canonical per-tenant [`TenantDb`]
//!   (`workspace.sqlite`) via [`BooksWorkspace::open_on_tenant_db`] with zero shadow
//!   `server.sqlite` and zero `O(N)` event copying.
//! - Host filesystem paths are never accepted from callers and never leaked in responses.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::tax_payroll::payroll_tax_filing_summary;
use bomcad_books::{
    AccountingBasis, ActionSignOff, BooksWorkspace, ChecksBatchRequest, CloseMonthRequest,
    JournalListRequest, PostManualJournalRequest, ReopenMonthRequest, ReverseJournalRequest,
    build_1099_iris_export_with_branding, build_accountant_zip_bytes_extended,
    build_finance_engine, build_schedule_f_report, checks_batch, close_month,
    compute_1099_summary, decode_base64_payload, decode_safe_tar_gz_backup, default_books_accounts,
    dimension_profit_and_loss, dispatch_json_with_workspace, financial_statements,
    import_cpa_adjusting_entries_csv_with_options, is_read_only_books_op, list_journal_entries,
    owner_dashboard, post_manual_journal, reopen_month, reverse_journal,
};
use bomcad_erp_core::{
    AccountCode, AccountType, Authorizer, CompanyCode, Currency, ErpError, EventEnvelope, EventId,
    EventStore, FiscalPeriod, FxTable, Permission, PlantId, Role, SqliteWalServerStore,
};
use bomcad_finance::{
    AccountDef, BalanceSheet, ChartOfAccounts, FinanceEngine, combine_balance_sheets,
};
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rusqlite::{Connection, OpenFlags};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

// ============================================================================
// Shared Tenant / Company / Books-Vault Bridge Helpers (pub(crate))
// ============================================================================

/// Enforces `Permission::ReadAll` for `principal` on `company`.
pub(crate) fn enforce_tenant_read(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    principal
        .authorize(company, Permission::ReadAll)
        .map_err(map_erp_err_v2)
}

/// Enforces non-agent human RBAC (`!principal.is_agent` + `permission` + company/plant scope).
pub(crate) fn enforce_tenant_write(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permission: Permission,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    principal
        .authorize_plant(company, plant, permission)
        .map_err(map_erp_err_v2)
}

/// Enforces non-agent human RBAC requiring ANY of `permissions` on `company`/`plant`.
pub(crate) fn enforce_tenant_write_any(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permissions: &[Permission],
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    Authorizer::check_any(&principal.actor, permissions, company, plant).map_err(map_erp_err_v2)
}

/// Enforces statutory financial export authorization (`Permission::ExportFinancials` + non-agent).
/// Authorizes `Accountant`, `Admin`, and `Auditor`; blocks `SalesRep`, `WarehouseOperator`,
/// `ShopFloorOperator`, and `Role::Agent` with `HTTP 403 FORBIDDEN`.
pub(crate) fn enforce_export_financials(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens cannot access statutory tax, payroll, or CPA financial exports",
        ));
    }
    principal
        .authorize(company, Permission::ExportFinancials)
        .map_err(map_erp_err_v2)
}

/// Resolves the target [`CompanyCode`] for a tenant request from (in order):
/// explicit parameter -> first accessible `MasterStore` `CompanyRecord` ->
/// first accessible company in `TenantDb` -> principal's first allowed company -> `"US01"`.
pub(crate) fn resolve_company_code(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested: Option<&str>,
) -> Result<CompanyCode, ApiV2Err> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(raw));
    }

    if let Ok(companies) = db.with_reader(|conn| {
        let page = MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(50),
                ..Default::default()
            },
        )?;
        Ok(page
            .items
            .into_iter()
            .map(|item| item.data.company_code)
            .collect::<Vec<_>>())
    }) {
        if let Some(co) = companies
            .into_iter()
            .find(|c| principal.actor.can_access_scope(c, None))
        {
            return Ok(co);
        }
    }

    if let Ok(known) = db.known_companies() {
        if let Some(co) = known
            .into_iter()
            .find(|c| principal.actor.can_access_scope(c, None))
        {
            return Ok(co);
        }
    }

    if let Some(first) = principal.actor.allowed_companies.first() {
        return Ok(first.clone());
    }

    Ok(CompanyCode::new("US01"))
}

/// Builds a confirmed [`ActionSignOff`] representing the authenticated human [`AuthenticatedPrincipal`].
pub(crate) fn principal_sign_off(principal: &AuthenticatedPrincipal) -> ActionSignOff {
    let role_str = if principal.is_agent
        || principal.actor.roles.is_empty()
        || principal.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        "agent"
    } else if principal.actor.roles.contains(&Role::Admin) {
        "admin"
    } else if principal.actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else if principal.actor.roles.contains(&Role::Buyer) {
        "buyer"
    } else if principal.actor.roles.contains(&Role::SalesRep) {
        "sales"
    } else if principal.actor.roles.contains(&Role::Planner) {
        "planner"
    } else if principal.actor.roles.contains(&Role::WarehouseOperator) {
        "warehouse"
    } else if principal.actor.roles.contains(&Role::ShopFloorOperator) {
        "shop_floor"
    } else if principal.actor.roles.contains(&Role::Auditor) {
        "auditor"
    } else if principal.actor.roles.contains(&Role::Engineer) {
        "engineer"
    } else if principal.actor.roles.contains(&Role::QualityInspector) {
        "quality_inspector"
    } else {
        "agent"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(principal.actor.id.clone()),
        display_name: Some(principal.display_name.clone()),
        role: Some(role_str.to_string()),
    }
}

fn bound_sign_off_for_payload(
    principal: &AuthenticatedPrincipal,
    obj: &serde_json::Map<String, Value>,
) -> ActionSignOff {
    let mut sign_off = principal_sign_off(principal);
    if let Some(explicit) = obj
        .get("confirmed")
        .and_then(Value::as_bool)
        .or_else(|| {
            obj.get("sign_off")
                .and_then(|s| s.get("confirmed"))
                .and_then(Value::as_bool)
        })
    {
        sign_off.confirmed = explicit;
    }
    sign_off
}

/// Mounts a [`BooksWorkspace`] directly onto the canonical per-tenant [`TenantDb`]
/// (`workspace.sqlite`) with zero shadow `server.sqlite` and zero `O(N)` event replay.
///
/// Signature preserved for Wave 2 parallel-caller compatibility (R10).
pub(crate) fn open_synced_books_workspace(
    state: &V2State,
    tenant_slug: &str,
    _db: &TenantDb,
    company: &CompanyCode,
) -> Result<BooksWorkspace, ApiV2Err> {
    let tenant_db = state
        .open_tenant_for_master(tenant_slug)
        .map_err(map_erp_err_v2)?;
    let tenant_dir = state
        .tenants
        .tenant_dir(tenant_slug)
        .map_err(map_erp_err_v2)?;
    let attachments_dir = tenant_dir.join("attachments");

    let company_profile: Option<BusinessProfile> = tenant_db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.business_profile))
        })
        .map_err(map_erp_err_v2)?;
    let tenant_profile = company_profile.or_else(|| {
        tenant_db
            .health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    });

    BooksWorkspace::open_on_tenant_db(tenant_db, company.clone(), attachments_dir, tenant_profile)
        .map_err(map_erp_err_v2)
}

/// O(1) compatibility shim (R10): [`BooksWorkspace`] writes directly into [`TenantDb`], so all
/// events and CQRS projections are already committed atomically with zero secondary sync.
pub(crate) fn sync_books_events_to_tenant_db(
    _ws: &BooksWorkspace,
    _db: &TenantDb,
) -> Result<usize, ApiV2Err> {
    Ok(0)
}

fn parse_optional_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ApiV2Err::validation(format!("invalid date '{s}' for '{field}'; expected YYYY-MM-DD"))
            }),
    }
}

fn parse_basis(raw: Option<&str>) -> Result<AccountingBasis, ApiV2Err> {
    match raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("accrual")
        .to_ascii_lowercase()
        .as_str()
    {
        "cash" => Ok(AccountingBasis::Cash),
        "accrual" => Ok(AccountingBasis::Accrual),
        other => Err(ApiV2Err::validation(format!(
            "invalid accounting basis '{other}'; expected 'cash' or 'accrual'"
        ))),
    }
}

fn parse_period_path(raw: &str) -> Result<(i32, u8), ApiV2Err> {
    let trimmed = raw.trim();
    let Some((y_str, m_str)) = trimmed.split_once('-') else {
        return Err(ApiV2Err::validation(format!(
            "invalid fiscal period '{trimmed}'; expected YYYY-MM"
        )));
    };
    let year = y_str.parse::<i32>().map_err(|_| {
        ApiV2Err::validation(format!(
            "invalid fiscal year in period '{trimmed}'; expected YYYY-MM"
        ))
    })?;
    let month = m_str.parse::<u8>().map_err(|_| {
        ApiV2Err::validation(format!(
            "invalid fiscal month in period '{trimmed}'; expected YYYY-MM"
        ))
    })?;
    let _ = FiscalPeriod::new(year, month).map_err(map_erp_err_v2)?;
    Ok((year, month))
}

fn today_utc() -> NaiveDate {
    Utc::now().date_naive()
}

fn resolve_date_range(
    from_raw: Option<&str>,
    to_raw: Option<&str>,
    tax_year: Option<i32>,
) -> Result<(NaiveDate, NaiveDate), ApiV2Err> {
    let explicit_from = parse_optional_date(from_raw, "from")?;
    let explicit_to = parse_optional_date(to_raw, "to")?;
    if let Some(yr) = tax_year {
        let jan1 = NaiveDate::from_ymd_opt(yr, 1, 1)
            .ok_or_else(|| ApiV2Err::validation(format!("invalid tax_year '{yr}'")))?;
        let dec31 = NaiveDate::from_ymd_opt(yr, 12, 31)
            .ok_or_else(|| ApiV2Err::validation(format!("invalid tax_year '{yr}'")))?;
        let from = explicit_from.unwrap_or(jan1);
        let to = explicit_to.unwrap_or(dec31);
        return Ok((from, to));
    }
    let to = explicit_to.unwrap_or_else(today_utc);
    let from = explicit_from.unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
    Ok((from, to))
}

fn de_opt_i32_query<'de, D>(deserializer: D) -> Result<Option<i32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Int(i32),
        Str(String),
    }
    match Option::<Raw>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Raw::Int(v)) => Ok(Some(v)),
        Some(Raw::Str(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<i32>()
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
    }
}

// ============================================================================
// Query / Request DTOs
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct TrialBalanceQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct StatementsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub basis: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default, alias = "year", deserialize_with = "de_opt_i32_query")]
    pub tax_year: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DimensionPnlQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub dimension: Option<String>,
    #[serde(default)]
    pub dimension_key: Option<String>,
    #[serde(default)]
    pub dimension_type: Option<String>,
    #[serde(default)]
    pub basis: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default, alias = "year", deserialize_with = "de_opt_i32_query")]
    pub tax_year: Option<i32>,
}

fn de_opt_usize_query<'de, D>(deserializer: D) -> Result<Option<usize>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<usize>()
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
    }
}

fn de_opt_bool_query<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        None => Ok(None),
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "" => Ok(None),
            "true" | "1" | "yes" => Ok(Some(true)),
            "false" | "0" | "no" => Ok(Some(false)),
            other => Err(serde::de::Error::custom(format!(
                "invalid boolean '{other}'"
            ))),
        },
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct FinanceJournalQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default, deserialize_with = "de_opt_bool_query")]
    pub include_reversed: Option<bool>,
    #[serde(default)]
    pub order: Option<String>,
    #[serde(default, deserialize_with = "de_opt_usize_query")]
    pub limit: Option<usize>,
    #[serde(default, deserialize_with = "de_opt_usize_query")]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Summary1099Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub tax_year: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountantDownloadQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default, alias = "year", deserialize_with = "de_opt_i32_query")]
    pub tax_year: Option<i32>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(
        default,
        alias = "include_supplemental",
        alias = "include_extended",
        deserialize_with = "de_opt_bool_query"
    )]
    pub extended: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PayrollFilingSummaryQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub tax_year: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReverseJournalBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "reversal_date")]
    pub date: Option<String>,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct ClosePeriodBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub require_bank_reconciliation: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ReopenPeriodBody {
    #[serde(default)]
    pub company: Option<String>,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct ImportCpaAdjustmentsBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "csv")]
    pub csv_text: String,
    #[serde(default)]
    pub period_13: bool,
}

// ============================================================================
// Finance Endpoints
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/finance/trial-balance`
pub async fn get_trial_balance(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TrialBalanceQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), "as_of")?.unwrap_or_else(today_utc);
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let engine = build_finance_engine(&ws).map_err(map_erp_err_v2)?;
    let tb = engine
        .trial_balance(ws.store(), ws.company(), as_of)
        .map_err(map_erp_err_v2)?;
    ok_v2(tb)
}

/// `GET /api/v2/tenants/{tenant}/finance/statements?basis=cash|accrual&from=&to=&tax_year=`
pub async fn get_financial_statements(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<StatementsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let basis = parse_basis(query.basis.as_deref())?;
    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let stmts = financial_statements(&ws, from, to, basis).map_err(map_erp_err_v2)?;
    ok_v2(stmts)
}

/// `GET /api/v2/tenants/{tenant}/finance/schedule-f?basis=cash|accrual&from=&to=&tax_year=`
pub async fn get_schedule_f(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<StatementsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let basis = parse_basis(query.basis.as_deref().or(Some("cash")))?;
    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let report = build_schedule_f_report(&ws, from, to, basis).map_err(map_erp_err_v2)?;
    ok_v2(report)
}

/// `GET /api/v2/tenants/{tenant}/finance/dimension-pnl?dimension=&basis=&from=&to=&tax_year=`
pub async fn get_dimension_pnl(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<DimensionPnlQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let dim_key = query
        .dimension
        .as_deref()
        .or(query.dimension_key.as_deref())
        .or(query.dimension_type.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::validation("missing required query parameter 'dimension' (e.g. 'enterprise')")
        })?;
    let basis = parse_basis(query.basis.as_deref())?;
    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let report = dimension_profit_and_loss(&ws, from, to, basis, dim_key).map_err(map_erp_err_v2)?;
    ok_v2(report)
}

/// `GET /api/v2/tenants/{tenant}/finance/journal?account=&from=&to=&q=&include_reversed=&order=&limit=&offset=&company=`
pub async fn get_finance_journal(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<FinanceJournalQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let from = parse_optional_date(query.from.as_deref(), "from")?;
    let to = parse_optional_date(query.to.as_deref(), "to")?;
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let resp = list_journal_entries(
        &ws,
        JournalListRequest {
            account: query.account,
            from,
            to,
            q: query.q,
            include_reversed: query.include_reversed,
            order: query.order,
            limit: query.limit,
            offset: query.offset,
        },
    )
    .map_err(map_erp_err_v2)?;
    ok_v2(resp)
}

/// `POST /api/v2/tenants/{tenant}/finance/journal`
pub async fn post_journal(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent || !principal.actor.has_permission(Permission::PostJournal) {
        return Err(ApiV2Err::forbidden(
            "Posting manual journal entries requires human PostJournal permission",
        ));
    }
    let mut payload: Value = parse_json_body(&body)?;
    let requested_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, requested_co.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    if let Some(obj) = payload.as_object_mut() {
        let sign_off = bound_sign_off_for_payload(&principal, obj);
        obj.insert(
            "sign_off".to_string(),
            serde_json::to_value(sign_off).unwrap_or(Value::Null),
        );
        if !obj.contains_key("entry_id") && !obj.contains_key("journal_id") {
            let seq = db.next_sequence("JE").map_err(map_erp_err_v2)?;
            obj.insert("entry_id".to_string(), Value::String(format!("JE-{seq:06}")));
        }
    }

    let req: PostManualJournalRequest = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid journal payload: {e}")))?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let posted = post_manual_journal(&ws, req).map_err(map_erp_err_v2)?;
    sync_books_events_to_tenant_db(&ws, &db)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "finance.journal_posted",
            "company": company.as_str(),
            "entry_id": posted.entry.id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(posted)
}

/// `POST /api/v2/tenants/{tenant}/finance/journal/{id}/reverse`
pub async fn post_reverse_journal(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, entry_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req_body: ReverseJournalBody = if body.is_empty() {
        ReverseJournalBody::default()
    } else {
        parse_json_body(&body)?
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_body.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    let date = parse_optional_date(req_body.date.as_deref(), "date")?.unwrap_or_else(today_utc);
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let reversed = reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: entry_id.clone(),
            date,
            reason: req_body.reason,
            sign_off: principal_sign_off(&principal),
        },
    )
    .map_err(map_erp_err_v2)?;
    sync_books_events_to_tenant_db(&ws, &db)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "finance.journal_reversed",
            "company": company.as_str(),
            "original_entry_id": entry_id,
            "reversal_entry_id": reversed.entry.id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(reversed)
}

/// `POST /api/v2/tenants/{tenant}/finance/periods/{period}/close`
pub async fn post_close_period(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, period)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let (year, month) = parse_period_path(&period)?;
    let req_body: ClosePeriodBody = if body.is_empty() {
        ClosePeriodBody::default()
    } else {
        parse_json_body(&body)?
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_body.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ClosePeriod)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let report = close_month(
        &ws,
        CloseMonthRequest {
            year,
            month,
            require_bank_reconciliation: req_body.require_bank_reconciliation.unwrap_or(false),
            sign_off: principal_sign_off(&principal),
        },
    )
    .map_err(map_erp_err_v2)?;
    sync_books_events_to_tenant_db(&ws, &db)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "finance.period_closed",
            "company": company.as_str(),
            "period": report.period,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(report)
}

/// `POST /api/v2/tenants/{tenant}/finance/periods/{period}/reopen`
pub async fn post_reopen_period(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, period)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let (year, month) = parse_period_path(&period)?;
    let req_body: ReopenPeriodBody = parse_json_body(&body)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_body.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ClosePeriod)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let report = reopen_month(
        &ws,
        ReopenMonthRequest {
            year,
            month,
            reason: req_body.reason,
            sign_off: principal_sign_off(&principal),
        },
    )
    .map_err(map_erp_err_v2)?;
    sync_books_events_to_tenant_db(&ws, &db)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "finance.period_reopened",
            "company": company.as_str(),
            "period": report.period,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(report)
}

/// `GET /api/v2/tenants/{tenant}/finance/1099-summary?year=` (and `/finance/1099`)
pub async fn get_1099_summary(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<Summary1099Query>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_export_financials(&principal, &company)?;

    let tax_year = query
        .year
        .or(query.tax_year)
        .unwrap_or_else(|| today_utc().year());
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let summary = compute_1099_summary(&ws, tax_year).map_err(map_erp_err_v2)?;
    ok_v2(summary)
}

/// `GET /api/v2/tenants/{tenant}/finance/payroll-filing-summary?year=&company=`
pub async fn get_payroll_filing_summary(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<PayrollFilingSummaryQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_export_financials(&principal, &company)?;

    let tax_year = query
        .year
        .or(query.tax_year)
        .unwrap_or_else(|| today_utc().year());
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let summary = payroll_tax_filing_summary(&ws, tax_year).map_err(map_erp_err_v2)?;

    let mut payload = serde_json::to_value(&summary).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("year".to_string(), json!(tax_year));
        obj.insert("company".to_string(), json!(company.as_str()));
        obj.insert(
            "form_941".to_string(),
            json!({
                "batch_count": summary.form_941_batch_count,
            }),
        );
        obj.insert(
            "form_943".to_string(),
            json!({
                "batch_count": summary.form_943_batch_count,
                "h2a_exempt_wages": summary.total_h2a_exempt_wages.to_string(),
            }),
        );
        obj.insert(
            "totals".to_string(),
            json!({
                "batch_count": summary.batch_count,
                "gross_wages": summary.total_gross_wages.to_string(),
                "fica_subject_wages": summary.total_fica_subject_wages.to_string(),
                "h2a_exempt_wages": summary.total_h2a_exempt_wages.to_string(),
                "employer_taxes": summary.total_employer_taxes.to_string(),
                "employee_withholdings": summary.total_employee_withholdings.to_string(),
                "net_pay": summary.total_net_pay.to_string(),
            }),
        );
    }
    ok_v2(payload)
}

// ============================================================================
// Authenticated Tenant-Isolated Books Op Bridge
// ============================================================================

fn is_blocked_host_path_books_op(op: &str) -> bool {
    matches!(
        op,
        "books.vault.create"
            | "books.vault.export"
            | "books.vault.restore"
            | "books.export.accountant"
    )
}

fn scrub_vault_paths(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
        for key in ["vault_path", "sqlite_path", "attachments_dir"] {
            if obj.contains_key(key) {
                obj.insert(key.to_string(), Value::String("[tenant-isolated]".to_string()));
            }
        }
        if let Some(nested) = obj.get_mut("vault") {
            scrub_vault_paths(nested);
        }
    }
}

/// `POST /api/v2/tenants/{tenant}/books/op/{op}`
///
/// Fail-closed authenticated bridge executing any `books.*` command directly against the
/// tenant's canonical [`TenantDb`]-backed [`BooksWorkspace`] (zero shadow `server.sqlite`).
pub async fn post_books_op(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, op)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let op_trimmed = op.trim();
    if !op_trimmed.starts_with("books.") {
        return Err(ApiV2Err::not_found(format!(
            "unknown Books operation '{op_trimmed}'"
        )));
    }
    if is_blocked_host_path_books_op(op_trimmed) {
        return Err(ApiV2Err::forbidden(format!(
            "operation '{op_trimmed}' is disabled over tenant HTTP; use tenant backup/export download routes"
        )));
    }

    let is_extra_read_op = matches!(
        op_trimmed,
        "books.reports.schedule_f"
            | "books.overview"
            | "books.checks.batch"
            | "books.checks.pdf_batch"
    );
    let is_sensitive_export_op = matches!(
        op_trimmed,
        "books.1099.summary"
            | "books.1099.iris_export"
            | "books.payroll.list"
            | "books.payroll.filing_summary"
            | "books.export.accountant_zip"
    );
    let is_read = is_read_only_books_op(op_trimmed) || is_extra_read_op;
    let write_perms: Option<&[Permission]> = if is_sensitive_export_op || is_read {
        None
    } else if matches!(
        op_trimmed,
        "books.period.close"
            | "books.period.reopen"
            | "books.periods.lock_year"
            | "books.period.lock_year"
    ) {
        Some(&[Permission::ClosePeriod])
    } else if matches!(
        op_trimmed,
        "books.invoices.credit" | "books.invoice.credit"
    ) {
        Some(&[
            Permission::PostJournal,
            Permission::ManageFinanceMaster,
            Permission::Admin,
        ])
    } else if matches!(
        op_trimmed,
        "books.invoices.create"
            | "books.invoice.create"
            | "books.invoices.send"
            | "books.invoice.send"
            | "books.payments.link"
            | "books.service.batch_invoice"
    ) {
        Some(&[Permission::PostInvoice, Permission::PostJournal])
    } else if matches!(
        op_trimmed,
        "books.estimates.create"
            | "books.service.customers.upsert"
            | "books.service.routes.upsert"
    ) {
        Some(&[
            Permission::WriteSales,
            Permission::PostInvoice,
            Permission::PostJournal,
        ])
    } else if matches!(
        op_trimmed,
        "books.accounts.create"
            | "books.accounts.rename"
            | "books.accounts.update"
            | "books.accounts.deactivate"
            | "books.company.branding.set"
            | "books.company.branding.update"
            | "books.tax.profile.upsert"
            | "books.assets.register"
            | "books.loans.register"
            | "books.vendors.tax_profile.upsert"
            | "books.statements.rules.upsert"
            | "books.ag.enterprise_acres.set"
            | "books.ag.crop_share.lease.upsert"
            | "books.ag.grain.contract.upsert"
    ) {
        Some(&[Permission::ManageFinanceMaster, Permission::PostJournal])
    } else {
        Some(&[Permission::PostJournal])
    };

    if is_sensitive_export_op {
        if principal.is_agent || !principal.actor.has_permission(Permission::ExportFinancials) {
            return Err(ApiV2Err::forbidden(
                "Sensitive financial exports require human ExportFinancials permission",
            ));
        }
    } else if is_read {
        if !principal.actor.has_permission(Permission::ReadAll) {
            return Err(ApiV2Err::forbidden("Read access requires ReadAll permission"));
        }
    } else if let Some(perms) = write_perms
        && (principal.is_agent || !perms.iter().any(|p| principal.actor.has_permission(*p)))
    {
        return Err(ApiV2Err::forbidden(format!(
            "Operation '{op_trimmed}' requires authorized human permissions"
        )));
    }

    let mut params: Value = if body.is_empty() {
        json!({})
    } else {
        parse_json_body(&body)?
    };
    if !params.is_object() {
        return Err(ApiV2Err::validation("request body must be a JSON object"));
    }

    let requested_co = params
        .get("company")
        .or_else(|| params.get("company_code"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, requested_co.as_deref())?;

    if is_sensitive_export_op {
        enforce_export_financials(&principal, &company)?;
    } else if is_read {
        enforce_tenant_read(&principal, &company)?;
    } else if let Some(perms) = write_perms {
        if perms.len() == 1 {
            enforce_tenant_write(&principal, &company, None, perms[0])?;
        } else {
            enforce_tenant_write_any(&principal, &company, None, perms)?;
        }
    }

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;

    let param_tax_year = params
        .get("tax_year")
        .or_else(|| params.get("year"))
        .and_then(|v| {
            v.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i32>().ok()))
        });

    // Dedicated handlers for new read ops & tax-year aware Books views.
    if op_trimmed == "books.reports.schedule_f" {
        let basis_raw = params.get("basis").and_then(Value::as_str).or(Some("cash"));
        let basis = parse_basis(basis_raw)?;
        let (from, to) = resolve_date_range(
            params.get("from").and_then(Value::as_str),
            params.get("to").and_then(Value::as_str),
            param_tax_year,
        )?;
        let report = build_schedule_f_report(&ws, from, to, basis).map_err(map_erp_err_v2)?;
        return ok_v2(report);
    }

    if op_trimmed == "books.overview" {
        let default_basis = if ws.business_profile() == Some(BusinessProfile::AgFarm) {
            "cash"
        } else {
            "accrual"
        };
        let basis = parse_basis(
            params
                .get("basis")
                .and_then(Value::as_str)
                .or(Some(default_basis)),
        )?;
        let (from, to) = resolve_date_range(
            params.get("from").and_then(Value::as_str),
            params.get("to").and_then(Value::as_str),
            param_tax_year,
        )?;
        let as_of = parse_optional_date(params.get("as_of").and_then(Value::as_str), "as_of")?
            .unwrap_or(to);
        let dash = owner_dashboard(&ws, as_of).map_err(map_erp_err_v2)?;
        let stmts = financial_statements(&ws, from, to, basis).map_err(map_erp_err_v2)?;
        let mut out = serde_json::to_value(&dash).unwrap_or_else(|_| json!({}));
        if let Some(obj) = out.as_object_mut() {
            obj.insert("tax_year".to_string(), json!(to.year()));
            obj.insert("from".to_string(), json!(from.to_string()));
            obj.insert("to".to_string(), json!(to.to_string()));
            obj.insert("basis".to_string(), json!(basis));
            obj.insert(
                "statements".to_string(),
                serde_json::to_value(&stmts).unwrap_or(Value::Null),
            );
            if let Some(ref sf) = stmts.schedule_f {
                obj.insert(
                    "schedule_f".to_string(),
                    serde_json::to_value(sf).unwrap_or(Value::Null),
                );
            }
        }
        scrub_vault_paths(&mut out);
        return ok_v2(out);
    }

    if matches!(op_trimmed, "books.checks.batch" | "books.checks.pdf_batch") {
        let mut req: ChecksBatchRequest = serde_json::from_value(params)
            .map_err(|e| ApiV2Err::validation(format!("invalid batch check request: {e}")))?;
        if op_trimmed == "books.checks.pdf_batch" {
            req.include_pdf = true;
        }
        let resp = checks_batch(&ws, req).map_err(map_erp_err_v2)?;
        return ok_v2(resp);
    }

    if let Some(obj) = params.as_object_mut() {
        // Hard tenant-isolation invariant: never trust caller-supplied `vault_path`.
        obj.remove("vault_path");
        if let Some(yr) = param_tax_year {
            let (from, to) = resolve_date_range(
                obj.get("from").and_then(Value::as_str),
                obj.get("to").and_then(Value::as_str),
                Some(yr),
            )?;
            if matches!(
                op_trimmed,
                "books.reports.statements"
                    | "books.reports.dimension_pnl"
                    | "books.export.accountant_zip"
            ) {
                obj.entry("from".to_string())
                    .or_insert_with(|| Value::String(from.to_string()));
                obj.entry("to".to_string())
                    .or_insert_with(|| Value::String(to.to_string()));
            }
            if op_trimmed == "books.dashboard" && !obj.contains_key("as_of") {
                let today = today_utc();
                let target_as_of = if yr == today.year() { today } else { to };
                obj.insert("as_of".to_string(), Value::String(target_as_of.to_string()));
            }
        }
        if op_trimmed == "books.export.accountant_zip"
            && !obj.contains_key("extended")
            && !obj.contains_key("include_supplemental")
            && !obj.contains_key("include_extended")
            && ws.business_profile() == Some(BusinessProfile::AgFarm)
        {
            obj.insert("extended".to_string(), Value::Bool(true));
        }
        if !is_read {
            let sign_off = bound_sign_off_for_payload(&principal, obj);
            obj.insert(
                "sign_off".to_string(),
                serde_json::to_value(sign_off).unwrap_or(Value::Null),
            );
        }
    }

    let dispatch_op = match op_trimmed {
        "books.invoice.create" => "books.invoices.create",
        "books.invoice.credit" => "books.invoices.credit",
        other => other,
    };

    let mut result =
        dispatch_json_with_workspace(&ws, dispatch_op, params).map_err(map_erp_err_v2)?;
    scrub_vault_paths(&mut result);

    if !is_read {
        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": op_trimmed,
                "company": company.as_str(),
                "synced_events": 0,
                "actor": principal.actor.id,
            }),
        );
    }

    ok_v2(result)
}

// ============================================================================
// CPA Accountant Package Download & Adjusting Entry Round-Trip
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/exports/accountant/download?from=&to=&tax_year=&profile=&extended=`
/// (and alias `GET /api/v2/tenants/{tenant}/finance/cpa-zip`)
///
/// Streams real `application/zip` bytes with `Content-Disposition: attachment` and
/// `X-Bomcad-Sha256` integrity checksum. Requires `Permission::ExportFinancials` (human only).
/// Auto-resolves `profile` from the tenant's real `business_profile` (`ag_farm` -> Schedule F),
/// expands `tax_year=YYYY` to `YYYY-01-01..YYYY-12-31`, and defaults `extended=true` on `ag_farm`
/// (bundling all 19 farm CPA schedules unless explicitly passed `extended=false`).
pub async fn download_accountant_zip(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<AccountantDownloadQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_export_financials(&principal, &company)?;

    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;
    let profile = query
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let is_ag_farm_export = matches!(
        profile.to_ascii_lowercase().as_str(),
        "ag_farm" | "farm" | "schedule_f"
    ) || (profile.eq_ignore_ascii_case("auto")
        && ws.business_profile() == Some(BusinessProfile::AgFarm));
    let include_supplemental = query.extended.unwrap_or(is_ag_farm_export);
    let artifact =
        build_accountant_zip_bytes_extended(&ws, from, to, profile, include_supplemental)
            .map_err(map_erp_err_v2)?;

    let safe_filename: String = artifact
        .filename
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let filename = if safe_filename.is_empty() {
        "accountant-package.zip".to_string()
    } else {
        safe_filename
    };

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha) = HeaderValue::from_str(&artifact.sha256) {
        resp_headers.insert(header::HeaderName::from_static("x-bomcad-sha256"), sha);
    }

    Ok((StatusCode::OK, resp_headers, artifact.zip_bytes).into_response())
}

/// `POST /api/v2/tenants/{tenant}/exports/accountant/adjustments`
///
/// Imports CPA adjusting journal entries from CSV (`text/csv` raw body or JSON `{ "csv_text": "...", "period_13": false }`).
pub async fn post_cpa_adjustments(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if body.is_empty() {
        return Err(ApiV2Err::validation("request body must not be empty"));
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (requested_co, csv_text, period_13) = if content_type.starts_with("text/csv")
        || content_type.starts_with("text/plain")
    {
        let text = std::str::from_utf8(&body)
            .map_err(|_| ApiV2Err::validation("CPA adjustments CSV must be valid UTF-8"))?
            .to_string();
        (None, text, false)
    } else {
        let req: ImportCpaAdjustmentsBody = parse_json_body(&body)?;
        (req.company, req.csv_text, req.period_13)
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, requested_co.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let imported = import_cpa_adjusting_entries_csv_with_options(
        &ws,
        &csv_text,
        period_13,
        principal_sign_off(&principal),
    )
    .map_err(map_erp_err_v2)?;
    sync_books_events_to_tenant_db(&ws, &db)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "finance.cpa_adjustments_imported",
            "company": company.as_str(),
            "posted_count": imported.posted_count,
            "entry_ids": imported.entry_ids,
            "actor": principal.actor.id,
        }),
    );

    created_v2(imported)
}

// ============================================================================
// Multi-LLC Combined Balance Sheet Consolidation (Read-Only Attached Tenants)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct ConsolidationFxRateInput {
    pub from: Currency,
    pub to: Currency,
    pub rate: String,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FinanceConsolidationRequest {
    /// Authorized tenant slugs to consolidate (defaults to `[tenant]` if omitted or empty).
    #[serde(default, alias = "tenants")]
    pub tenant_slugs: Vec<String>,
    /// Optional explicit company codes to consolidate within a single tenant (multi-company consolidation).
    #[serde(default)]
    pub companies: Vec<String>,
    /// As-of date (`YYYY-MM-DD`, defaults to today UTC).
    #[serde(default)]
    pub as_of: Option<String>,
    /// Target reporting currency (defaults to primary tenant's functional currency).
    #[serde(default)]
    pub reporting_currency: Option<Currency>,
    /// Optional explicit FX rates for multi-currency entity translation.
    #[serde(default)]
    pub fx_rates: Vec<ConsolidationFxRateInput>,
    /// Optional company code overrides keyed by tenant slug.
    #[serde(default)]
    pub company_overrides: BTreeMap<String, String>,
}

fn parse_account_type_label(raw: &str) -> Option<AccountType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "asset" => Some(AccountType::Asset),
        "contra_asset" | "contraasset" => Some(AccountType::ContraAsset),
        "liability" => Some(AccountType::Liability),
        "clearing" => Some(AccountType::Clearing),
        "equity" => Some(AccountType::Equity),
        "revenue" | "income" => Some(AccountType::Revenue),
        "expense" => Some(AccountType::Expense),
        _ => None,
    }
}

/// `POST /api/v2/tenants/{tenant}/finance/consolidation`
///
/// Computes a multi-LLC / multi-company [`bomcad_finance::CombinedBalanceSheet`] across authorized
/// tenant vaults directly over `TenantDb` using [`bomcad_platform_db::TenantRegistry::read_only_attached_query`]
/// (`ATTACH DATABASE ... mode=ro` + `PRAGMA query_only = ON`) with automatic matched intercompany
/// AR/AP (`1250`/`2300`) elimination. Fails closed with `403 FORBIDDEN` if the caller lacks access
/// to any requested slug or company.
pub async fn post_finance_consolidation(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let primary_principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FinanceConsolidationRequest = if body.is_empty() {
        FinanceConsolidationRequest {
            tenant_slugs: Vec::new(),
            companies: Vec::new(),
            as_of: None,
            reporting_currency: None,
            fx_rates: Vec::new(),
            company_overrides: BTreeMap::new(),
        }
    } else {
        parse_json_body(&body)?
    };

    let as_of = parse_optional_date(req.as_of.as_deref(), "as_of")?.unwrap_or_else(today_utc);

    let mut ordered_slugs: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if req.tenant_slugs.is_empty() {
        ordered_slugs.push(tenant.clone());
        seen.insert(tenant.clone());
    } else {
        for raw_slug in &req.tenant_slugs {
            let trimmed = raw_slug.trim().to_string();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.clone()) {
                ordered_slugs.push(trimmed);
            }
        }
        if ordered_slugs.is_empty() {
            ordered_slugs.push(tenant.clone());
        }
    }

    // Fail-closed authorization for EVERY requested tenant slug & company before attaching.
    let mut targets: Vec<(String, CompanyCode)> = Vec::new();
    let mut primary_currency = Currency::USD;
    if ordered_slugs.len() == 1 && !req.companies.is_empty() {
        let slug = &ordered_slugs[0];
        let p = if slug == &tenant {
            primary_principal
        } else {
            authenticate_for_tenant(&state, &headers, slug)?
        };
        let db = state.open_tenant_for_master(slug).map_err(map_erp_err_v2)?;
        let mut seen_cos: BTreeSet<String> = BTreeSet::new();
        for (idx, raw_co) in req.companies.iter().enumerate() {
            let trimmed = raw_co.trim();
            if trimmed.is_empty() || !seen_cos.insert(trimmed.to_string()) {
                continue;
            }
            let co = CompanyCode::new(trimmed);
            enforce_tenant_read(&p, &co)?;
            if idx == 0
                && let Ok(Some(rec)) = db.with_reader(|conn| {
                    Ok(MasterStore::get::<CompanyRecord>(conn, co.as_str())?.map(|s| s.data))
                })
            {
                primary_currency = rec.base_currency;
            }
            targets.push((slug.clone(), co));
        }
    }
    if targets.is_empty() {
        for (idx, slug) in ordered_slugs.iter().enumerate() {
            let p = authenticate_for_tenant(&state, &headers, slug)?;
            let db = state.open_tenant_for_master(slug).map_err(map_erp_err_v2)?;
            let requested_co = req.company_overrides.get(slug).map(String::as_str);
            let co = resolve_company_code(&db, &p, requested_co)?;
            enforce_tenant_read(&p, &co)?;
            if idx == 0
                && let Ok(Some(rec)) = db.with_reader(|conn| {
                    Ok(MasterStore::get::<CompanyRecord>(conn, co.as_str())?.map(|s| s.data))
                })
            {
                primary_currency = rec.base_currency;
            }
            targets.push((slug.clone(), co));
        }
    }

    let reporting_currency = req.reporting_currency.unwrap_or(primary_currency);
    let mut fx = FxTable::new();
    for item in &req.fx_rates {
        let rate_dec = item.rate.trim().parse::<Decimal>().map_err(|_| {
            ApiV2Err::validation(format!(
                "invalid FX rate '{}' for {}->{}",
                item.rate, item.from, item.to
            ))
        })?;
        let eff_date =
            parse_optional_date(item.as_of.as_deref(), "fx_rates.as_of")?.unwrap_or(as_of);
        fx.add_rate(item.from, item.to, rate_dec, eff_date, "request")
            .map_err(map_erp_err_v2)?;
    }

    let slug_refs: Vec<&str> = ordered_slugs.iter().map(String::as_str).collect();
    let entity_sheets: Vec<BalanceSheet> = state
        .tenants
        .read_only_attached_query(&slug_refs, |conn, attached| {
            let alias_by_slug: BTreeMap<String, String> = attached.iter().cloned().collect();
            let mut sheets = Vec::with_capacity(targets.len());
            for (slug, company) in &targets {
                let Some(alias) = alias_by_slug.get(slug) else {
                    continue;
                };

                let mut coa = ChartOfAccounts::standard();
                // Include canonical Books small-business accounts (2050, 2230, 2400, 2510, 1820, etc.)
                for acct in default_books_accounts().into_values() {
                    coa.register(AccountDef::new(acct.code, acct.name, acct.account_type));
                }

                let has_master_accounts: bool = conn
                    .query_row(
                        &format!(
                            "SELECT EXISTS(SELECT 1 FROM {alias}.sqlite_master WHERE type = 'table' AND name = 'master_accounts')"
                        ),
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|v| v != 0)
                    .unwrap_or(false);
                if has_master_accounts {
                    let mut stmt = conn.prepare(&format!(
                        "SELECT code, name, account_type FROM {alias}.master_accounts WHERE company = ?1"
                    ))?;
                    let rows = stmt.query_map([company.as_str()], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })?;
                    for row in rows {
                        let (code, name, acct_type_str) = row?;
                        if let Some(at) = parse_account_type_label(&acct_type_str) {
                            coa.register(AccountDef::new(AccountCode::from(code.as_str()), name, at));
                        }
                    }
                }

                // Also register any custom accounts created via `books.accounts.create` events in TenantDb.
                if let Ok(mut acct_ev_stmt) = conn.prepare(&format!(
                    "SELECT payload_json FROM {alias}.events \
                     WHERE company = ?1 AND event_type = 'books.account_created' \
                     ORDER BY seq ASC"
                )) && let Ok(acct_rows) =
                    acct_ev_stmt.query_map([company.as_str()], |r| r.get::<_, String>(0))
                {
                    for payload_str in acct_rows.flatten() {
                        if let Ok(v) = serde_json::from_str::<Value>(&payload_str)
                            && let (Some(code), Some(name), Some(at_str)) = (
                                v.get("code").and_then(Value::as_str),
                                v.get("name").and_then(Value::as_str),
                                v.get("account_type").and_then(Value::as_str),
                            )
                            && let Some(at) = parse_account_type_label(at_str)
                        {
                            coa.register(AccountDef::new(
                                AccountCode::from(code),
                                name.to_string(),
                                at,
                            ));
                        }
                    }
                }

                let mut ev_stmt = conn.prepare(&format!(
                    "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, \
                            actor_id, writer_id, aggregate_type, aggregate_id, correlation_id, \
                            causation_id, reverses, git_commit, event_type, payload_json \
                     FROM {alias}.events \
                     WHERE company = ?1 AND event_type IN ('journal.posted', 'journal.reversed') \
                     ORDER BY occurred_at ASC, event_id ASC, seq ASC"
                ))?;
                let ev_rows = ev_stmt.query_map([company.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, u32>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, Option<String>>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, String>(16)?,
                    ))
                })?;

                let mut envelopes = Vec::new();
                for row_res in ev_rows {
                    let (
                        seq,
                        id_str,
                        schema_version,
                        occ_str,
                        rec_str,
                        co_str,
                        plant_opt,
                        actor_id,
                        writer_id,
                        aggregate_type,
                        aggregate_id,
                        correlation_id,
                        causation_str,
                        reverses_str,
                        git_commit,
                        event_type,
                        payload_str,
                    ) = row_res?;
                    let id = Uuid::parse_str(&id_str)
                        .map(EventId)
                        .map_err(|e| ErpError::Storage(format!("invalid event UUID: {e}")))?;
                    let occurred_at = DateTime::parse_from_rfc3339(&occ_str)
                        .map(|dt| dt.with_timezone(&Utc))
                        .map_err(|e| ErpError::Storage(format!("invalid occurred_at: {e}")))?;
                    let recorded_at = DateTime::parse_from_rfc3339(&rec_str)
                        .map(|dt| dt.with_timezone(&Utc))
                        .map_err(|e| ErpError::Storage(format!("invalid recorded_at: {e}")))?;
                    let causation_id = causation_str
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok())
                        .map(EventId);
                    let reverses = reverses_str
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok())
                        .map(EventId);
                    let payload: Value = serde_json::from_str(&payload_str)?;
                    envelopes.push(EventEnvelope {
                        id,
                        seq: Some(seq as u64),
                        schema_version,
                        occurred_at,
                        recorded_at,
                        company: CompanyCode(co_str),
                        plant: plant_opt.map(PlantId),
                        actor_id,
                        writer_id,
                        aggregate_type,
                        aggregate_id,
                        correlation_id,
                        causation_id,
                        reverses,
                        git_commit,
                        event_type,
                        payload,
                    });
                }

                let mem_store = SqliteWalServerStore::open_in_memory()?;
                if !envelopes.is_empty() {
                    mem_store.append(&envelopes)?;
                }

                let engine = FinanceEngine::with_coa("v2-consolidation", coa);
                let mut bs = engine.balance_sheet(&mem_store, company, as_of)?;
                // Preserve entity currency from `proj_companies` when entity has zero posted journals.
                if envelopes.is_empty() {
                    let ccy_opt: Option<String> = conn
                        .query_row(
                            &format!(
                                "SELECT currency FROM {alias}.proj_companies WHERE company_code = ?1"
                            ),
                            [company.as_str()],
                            |r| r.get(0),
                        )
                        .ok();
                    if let Some(ccy_str) = ccy_opt
                        && let Ok(ccy) = Currency::new(&ccy_str)
                    {
                        bs.functional_currency = ccy;
                    }
                }
                sheets.push(bs);
            }
            Ok(sheets)
        })
        .map_err(map_erp_err_v2)?;

    let combined = combine_balance_sheets(&entity_sheets, as_of, reporting_currency, &fx)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "tenant_slugs": ordered_slugs,
        "companies": targets.iter().map(|(_, co)| co.as_str()).collect::<Vec<_>>(),
        "combined_balance_sheet": combined,
    }))
}

// ============================================================================
// Tenant Backup Restore (Admin/Owner Only, Fail-Closed Integrity Verification)
// ============================================================================

const MAX_BACKUP_RESTORE_BODY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Default, Deserialize)]
pub struct Finance1099IrisRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "year")]
    pub tax_year: Option<i32>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default, alias = "preview_only")]
    pub preview: bool,
}

/// `POST /api/v2/tenants/{tenant}/finance/1099-iris`
///
/// Generates IRS 1099-IRIS CSV/XML hydrated with company branding Payer address & EIN,
/// failing closed (`422 PAYER_EIN_MISSING`) if Payer EIN is blank unless `preview: true`.
pub async fn post_finance_1099_iris(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: Finance1099IrisRequest = if body.is_empty() {
        Finance1099IrisRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_export_financials(&principal, &company)?;

    let tax_year = req.tax_year.unwrap_or_else(|| today_utc().year());
    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let exported = build_1099_iris_export_with_branding(&ws, tax_year, req.preview)
        .map_err(map_erp_err_v2)?;
    let fmt = req
        .format
        .as_deref()
        .unwrap_or("csv")
        .trim()
        .to_ascii_lowercase();
    let content = match fmt.as_str() {
        "xml" => exported.xml_content.clone(),
        "csv" | "" => exported.csv_content.clone(),
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported 1099-IRIS format '{other}'; expected 'csv' or 'xml'"
            )));
        }
    };
    ok_v2(json!({
        "format": if fmt.is_empty() { "csv" } else { fmt.as_str() },
        "tax_year": exported.tax_year,
        "payer_legal_name": exported.payer_legal_name,
        "payer_tin": exported.payer_tin,
        "payer_address_line1": exported.payer_address_line1,
        "payer_city": exported.payer_city,
        "payer_state": exported.payer_state,
        "payer_postal_code": exported.payer_postal_code,
        "nec_count": exported.nec_count,
        "misc_count": exported.misc_count,
        "total_1099_nec": exported.total_1099_nec.to_string(),
        "total_1099_misc_rent": exported.total_1099_misc_rent.to_string(),
        "missing_w9_vendor_ids": exported.missing_w9_vendor_ids,
        "rows": exported.rows,
        "content": content,
        "csv_content": exported.csv_content,
        "xml_content": exported.xml_content,
    }))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_multipart_boundary(content_type: &str) -> Option<String> {
    for param in content_type.split(';').skip(1) {
        let trimmed = param.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim().eq_ignore_ascii_case("boundary")
        {
            let cleaned = v.trim().trim_matches('"').trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn extract_multipart_archive_bytes(content_type: &str, body: &[u8]) -> Result<Vec<u8>, ApiV2Err> {
    let boundary = extract_multipart_boundary(content_type).ok_or_else(|| {
        ApiV2Err::validation("multipart/form-data upload missing boundary parameter")
    })?;
    let delim = format!("--{boundary}");
    let delim_bytes = delim.as_bytes();

    let mut pos = find_subslice(body, delim_bytes)
        .ok_or_else(|| ApiV2Err::validation("malformed multipart/form-data backup payload"))?;
    let mut fallback_part: Option<Vec<u8>> = None;

    while pos + delim_bytes.len() <= body.len() {
        pos += delim_bytes.len();
        if body[pos..].starts_with(b"--") {
            break;
        }
        if body[pos..].starts_with(b"\r\n") {
            pos += 2;
        } else if body[pos..].starts_with(b"\n") {
            pos += 1;
        }

        let next_pos = find_subslice(&body[pos..], delim_bytes)
            .map(|off| pos + off)
            .ok_or_else(|| {
                ApiV2Err::validation("unterminated multipart/form-data backup boundary")
            })?;
        let part = &body[pos..next_pos];
        pos = next_pos;

        let (hdr_bytes, mut data) = if let Some(split) = find_subslice(part, b"\r\n\r\n") {
            (&part[..split], &part[split + 4..])
        } else if let Some(split) = find_subslice(part, b"\n\n") {
            (&part[..split], &part[split + 2..])
        } else {
            continue;
        };

        if let Some(stripped) = data.strip_suffix(b"\r\n") {
            data = stripped;
        } else if let Some(stripped) = data.strip_suffix(b"\n") {
            data = stripped;
        }
        if data.is_empty() {
            continue;
        }

        let hdr_str = String::from_utf8_lossy(hdr_bytes).to_ascii_lowercase();
        let is_file_field = hdr_str.contains("filename=")
            || hdr_str.contains("name=\"file\"")
            || hdr_str.contains("name=\"backup\"")
            || hdr_str.contains("name=\"archive\"");
        if is_file_field {
            return Ok(data.to_vec());
        }
        if fallback_part.is_none() {
            fallback_part = Some(data.to_vec());
        }
    }

    fallback_part.ok_or_else(|| {
        ApiV2Err::validation("multipart/form-data upload contained no backup archive file")
    })
}

fn set_owner_only_file_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn set_owner_only_dir_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// `POST /api/v2/tenants/{tenant}/backups/restore` (Admin/Owner only)
///
/// Accepts a `.tar.gz` tenant backup upload (`multipart/form-data`, raw gzip bytes, or JSON
/// `{ "archive_base64": "..." }`), validates all archive entries (rejecting path traversal `..`
/// and symlinks), verifies `workspace.sqlite` magic header + `PRAGMA integrity_check == ok` on a
/// staging copy, creates a safety pre-restore backup snapshot, atomically restores the SQLite
/// database & allowed attachments, and invalidates the tenant connection pool.
pub async fn post_restore_tenant_backup(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent
        || !principal.actor.roles.contains(&Role::Admin)
        || !principal.actor.allowed_companies.is_empty()
        || !principal.actor.allowed_plants.is_empty()
    {
        return Err(ApiV2Err::forbidden(
            "restoring a full tenant backup requires unrestricted workspace Owner/Admin privileges",
        ));
    }

    if body.is_empty() {
        return Err(ApiV2Err::validation("backup restore request body is empty"));
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let ct_lower = content_type.to_ascii_lowercase();

    let archive_bytes: Vec<u8> = if ct_lower.starts_with("multipart/form-data") {
        extract_multipart_archive_bytes(&content_type, &body)?
    } else if ct_lower.starts_with("application/json") {
        let payload: Value = parse_json_body(&body)?;
        let b64 = payload
            .get("archive_base64")
            .or_else(|| payload.get("backup_base64"))
            .or_else(|| payload.get("file_base64"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiV2Err::validation(
                    "JSON backup restore requires 'archive_base64' string field",
                )
            })?;
        decode_base64_payload(b64).map_err(map_erp_err_v2)?
    } else {
        body.to_vec()
    };

    // 1. Validate archive safety (no `..`, no symlinks, valid SQLite 3 header, valid manifest SHA-256).
    let extracted = decode_safe_tar_gz_backup(&archive_bytes).map_err(map_erp_err_v2)?;
    let sqlite_bytes = extracted.get("workspace.sqlite").ok_or_else(|| {
        ApiV2Err::validation("backup archive is missing required 'workspace.sqlite'")
    })?;

    // Ensure the target tenant exists before staging and snapshotting.
    let _existing = state.tenants.open_tenant(&tenant).map_err(map_erp_err_v2)?;
    drop(_existing);

    let tenant_dir = state.tenants.tenant_dir(&tenant).map_err(map_erp_err_v2)?;
    let canon_tenant_dir = fs::canonicalize(&tenant_dir)
        .map_err(|e| ApiV2Err::internal(format!("resolving tenant directory failed: {e}")))?;
    let db_path = state
        .tenants
        .tenant_db_path(&tenant)
        .map_err(map_erp_err_v2)?;

    let nonce = Uuid::now_v7();
    let staging_path = canon_tenant_dir.join(format!(".restore-staging-{nonce}.sqlite"));

    // 2. Write staging copy and run strict SQLite `PRAGMA integrity_check == ok` + schema check.
    let staging_check: Result<(), ApiV2Err> = (|| {
        fs::write(&staging_path, sqlite_bytes)
            .map_err(|e| ApiV2Err::internal(format!("writing staging SQLite copy failed: {e}")))?;
        set_owner_only_file_perms(&staging_path);

        let conn = Connection::open_with_flags(&staging_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| {
                ApiV2Err::validation(format!(
                    "backup workspace.sqlite could not be opened by SQLite: {e}"
                ))
            })?;
        let mut stmt = conn.prepare("PRAGMA integrity_check").map_err(|e| {
            ApiV2Err::validation(format!("PRAGMA integrity_check failed to prepare: {e}"))
        })?;
        let rows: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| ApiV2Err::validation(format!("PRAGMA integrity_check failed: {e}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| ApiV2Err::validation(format!("PRAGMA integrity_check read error: {e}")))?;
        if rows.len() != 1 || !rows[0].eq_ignore_ascii_case("ok") {
            return Err(ApiV2Err::validation(format!(
                "backup workspace.sqlite failed PRAGMA integrity_check: {}",
                rows.join("; ")
            )));
        }

        let has_events: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'events')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| ApiV2Err::validation(format!("checking workspace schema failed: {e}")))?;
        if has_events == 0 {
            return Err(ApiV2Err::validation(
                "backup workspace.sqlite is not a valid Bomcad workspace database (missing events table)",
            ));
        }
        Ok(())
    })();

    if let Err(err) = staging_check {
        let _ = fs::remove_file(&staging_path);
        return Err(err);
    }

    // 3. Take a safety pre-restore snapshot of the current tenant before replacing anything.
    let pre_restore_dir = canon_tenant_dir.join(".pre-restore-backups");
    if let Err(e) = fs::create_dir_all(&pre_restore_dir) {
        let _ = fs::remove_file(&staging_path);
        return Err(ApiV2Err::internal(format!(
            "creating pre-restore backup directory failed: {e}"
        )));
    }
    set_owner_only_dir_perms(&pre_restore_dir);
    let snapshot_filename = format!(
        "pre-restore-{}-{}.tar.gz",
        Utc::now().format("%Y%m%dT%H%M%SZ"),
        &nonce.to_string()[..8]
    );
    let snapshot_path = pre_restore_dir.join(&snapshot_filename);
    let snapshot_report = match state.tenants.backup_tenant(&tenant, &snapshot_path) {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_file(&staging_path);
            return Err(map_erp_err_v2(e));
        }
    };

    // 4. Invalidate cached tenant SQLite pool, purge stale WAL/SHM sidecars, and atomically swap DB!
    if let Err(e) = state.tenants.evict_cached(&tenant) {
        let _ = fs::remove_file(&staging_path);
        return Err(map_erp_err_v2(e));
    }

    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = Path::new(&format!("{}{suffix}", db_path.display())).to_path_buf();
        if sidecar.exists() {
            let _ = fs::remove_file(&sidecar);
        }
    }

    if let Err(e) = fs::rename(&staging_path, &db_path) {
        let _ = fs::remove_file(&staging_path);
        return Err(ApiV2Err::internal(format!(
            "atomic restore rename into workspace.sqlite failed: {e}"
        )));
    }
    set_owner_only_file_perms(&db_path);

    // 5. Restore allowed extra assets (`attachments/**`, `files/**`) safely within tenant_dir.
    let mut restored_extra_files = 0usize;
    for (rel, data) in &extracted {
        if !(rel.starts_with("attachments/") || rel.starts_with("files/")) {
            continue;
        }
        let target_path = canon_tenant_dir.join(rel);
        if let Some(parent) = target_path.parent() {
            let _ = fs::create_dir_all(parent);
            if let Ok(canon_parent) = fs::canonicalize(parent)
                && canon_parent.starts_with(&canon_tenant_dir)
            {
                let is_symlink = fs::symlink_metadata(&target_path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false);
                if !is_symlink && fs::write(&target_path, data).is_ok() {
                    set_owner_only_file_perms(&target_path);
                    restored_extra_files += 1;
                }
            }
        }
    }

    // 6. Re-open tenant pool on the restored database, ensure master schema, and verify health stats.
    let restored_db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    restored_db
        .with_writer_tx(|tx| MasterStore::init_schema(tx))
        .map_err(map_erp_err_v2)?;
    let stats = restored_db.health_stats().map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "tenant.backup_restored",
            "tenant": tenant,
            "event_count": stats.event_count,
            "last_seq": stats.last_seq,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "tenant": tenant,
        "restored": true,
        "integrity_check": "ok",
        "event_count": stats.event_count,
        "last_seq": stats.last_seq,
        "companies": stats.companies,
        "business_profile": stats.business_profile,
        "restored_attachments": restored_extra_files,
        "pre_restore_snapshot": {
            "filename": snapshot_filename,
            "sha256": snapshot_report.archive_sha256,
            "bytes": snapshot_report.archive_bytes,
        },
    }))
}

/// Extension router hook populated by Wave 2 (`BE-W2-A`) and Round 3 (`R3-1A`) for additional
/// `/finance/*` and `/backups/restore` routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        .route(
            "/tenants/{tenant}/finance/schedule-f",
            get(get_schedule_f),
        )
        .route(
            "/tenants/{tenant}/finance/1099",
            get(get_1099_summary),
        )
        .route(
            "/tenants/{tenant}/finance/payroll-filing-summary",
            get(get_payroll_filing_summary),
        )
        .route(
            "/tenants/{tenant}/finance/cpa-zip",
            get(download_accountant_zip),
        )
        .route(
            "/tenants/{tenant}/finance/1099-iris",
            post(post_finance_1099_iris),
        )
        .route(
            "/tenants/{tenant}/backups/restore",
            post(post_restore_tenant_backup)
                .layer(DefaultBodyLimit::max(MAX_BACKUP_RESTORE_BODY_BYTES)),
        )
        .route(
            "/tenants/{tenant}/backup/restore",
            post(post_restore_tenant_backup)
                .layer(DefaultBodyLimit::max(MAX_BACKUP_RESTORE_BODY_BYTES)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn call_raw(
        app: &axum::Router,
        method: Method,
        uri: &str,
        bearer: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Vec<u8>) {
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
        (status, bytes.to_vec())
    }

    #[tokio::test]
    async fn finance_unified_tenant_db_auto_schedule_f_cpa_zip_and_payroll_filing_summary() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "callahan-farm",
                "company_code": "FARM",
                "legal_name": "Callahan Creek Grain & Cattle LLC",
                "business_profile": "ag_farm"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Import Form 943 payroll batch with H-2A exempt wages via books/op bridge directly on TenantDb.
        let (st_pr, pr_bytes) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/callahan-farm/books/op/books.payroll.import",
            &owner_tok,
            Some(&json!({
                "company": "FARM",
                "batch_id": "PR-943-2026-01",
                "pay_period_start": "2026-05-01",
                "pay_period_end": "2026-05-15",
                "posting_date": "2026-05-15",
                "bank_account": "1100",
                "payroll_form": "943",
                "is_agricultural_form_943": true,
                "lines": [
                    {
                        "cost_center": "CROPS",
                        "gross_wages": "4000.00",
                        "employer_taxes": "153.00",
                        "employee_withholdings": "500.00",
                        "net_pay": "3500.00",
                        "is_h2a_exempt": true,
                        "h2a_exempt_wages": "2000.00"
                    }
                ]
            })),
        )
        .await;
        let pr_json: Value = serde_json::from_slice(&pr_bytes).unwrap();
        assert_eq!(st_pr, StatusCode::OK, "payroll={pr_json}");

        // GET /finance/payroll-filing-summary?year=2026
        let (st_fs, fs_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/finance/payroll-filing-summary?year=2026&company=FARM",
            &owner_tok,
            None,
        )
        .await;
        let fs_json: Value = serde_json::from_slice(&fs_bytes).unwrap();
        assert_eq!(st_fs, StatusCode::OK, "filing={fs_json}");
        assert_eq!(fs_json["data"]["year"], 2026);
        assert_eq!(fs_json["data"]["form_943_batch_count"], 1);
        assert_eq!(fs_json["data"]["total_h2a_exempt_wages"], "2000.00");

        // Default GET /finance/cpa-zip on `ag_farm` -> auto-resolves `ag_farm` AND defaults
        // `extended=true` (all 19 farm CPA schedules, supporting `tax_year=2026`)!
        let (st_zip, zip_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/finance/cpa-zip?tax_year=2026&company=FARM",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_zip, StatusCode::OK);
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes)).expect("valid 19-file ag_farm zip");
        assert_eq!(archive.len(), 19, "ag_farm default CPA zip must include all 19 schedules");
        let mut manifest_str = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("manifest.json").unwrap(), &mut manifest_str)
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_str).unwrap();
        assert_eq!(manifest["profile"], "ag_farm");
        assert_eq!(manifest["from"], "2026-01-01");
        assert_eq!(manifest["to"], "2026-12-31");

        // Explicit `extended=false` (or `include_extended=false`) returns the 11-file baseline!
        let (st_base, base_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/exports/accountant/download?from=2026-01-01&to=2026-12-31&company=FARM&extended=false",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_base, StatusCode::OK);
        let base_archive = zip::ZipArchive::new(Cursor::new(&base_bytes)).expect("valid 11-file zip");
        assert_eq!(base_archive.len(), 11);

        // `include_extended=true` alias also returns all 19 schedules!
        let (st_ext, ext_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/exports/accountant/download?tax_year=2026&company=FARM&include_extended=true",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_ext, StatusCode::OK);
        let ext_archive = zip::ZipArchive::new(Cursor::new(&ext_bytes)).expect("valid extended zip");
        assert_eq!(ext_archive.len(), 19);

        // GET /finance/schedule-f?tax_year=2026 returns structured IRS Schedule F Part I & Part II!
        let (st_sf, sf_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/finance/schedule-f?tax_year=2026&company=FARM",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_sf, StatusCode::OK);
        let sf_json: Value = serde_json::from_slice(&sf_bytes).unwrap();
        assert!(sf_json["data"]["part_i_income"].is_array());
        assert!(sf_json["data"]["part_ii_expenses"].is_array());

        // Verify ZERO shadow `books_vaults/` directory was ever created!
        let tenant_dir = state.tenants.tenant_dir("callahan-farm").unwrap();
        assert!(!tenant_dir.join("books_vaults").exists());
    }

    fn make_raw_tar_gz(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        use std::io::Write as _;
        let mut tar = Vec::new();
        for &(name, typeflag, data) in entries {
            let mut hdr = [0u8; 512];
            let name_bytes = name.as_bytes();
            hdr[..name_bytes.len().min(100)].copy_from_slice(&name_bytes[..name_bytes.len().min(100)]);
            hdr[100..108].copy_from_slice(b"0000600\0");
            hdr[108..116].copy_from_slice(b"0000000\0");
            hdr[116..124].copy_from_slice(b"0000000\0");
            let size_oct = format!("{:011o}\0", data.len());
            hdr[124..136].copy_from_slice(size_oct.as_bytes());
            hdr[136..148].copy_from_slice(b"00000000000\0");
            hdr[148..156].fill(b' ');
            hdr[156] = typeflag;
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            let chk: u32 = hdr.iter().map(|&b| b as u32).sum();
            let chk_str = format!("{chk:06o}\0 ");
            hdr[148..156].copy_from_slice(chk_str.as_bytes());
            tar.extend_from_slice(&hdr);
            tar.extend_from_slice(data);
            let rem = data.len() % 512;
            if rem != 0 {
                tar.resize(tar.len() + (512 - rem), 0);
            }
        }
        tar.resize(tar.len() + 1024, 0);
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&tar).unwrap();
        enc.finish().unwrap()
    }

    #[tokio::test]
    async fn tenant_backup_restore_enforces_safety_integrity_and_atomic_pool_swap() {
        let state = Arc::new(V2State::open_in_temp(3481).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "restore-farm",
                "company_code": "RF01",
                "legal_name": "Restore Farm LLC",
                "business_profile": "ag_farm"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // 1. Download clean baseline `.tar.gz` backup.
        let (st_bak, backup_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/restore-farm/backup",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_bak, StatusCode::OK);
        assert!(!backup_bytes.is_empty());

        // 2. Post a journal entry AFTER backup.
        let (st_je, _) = call_raw(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-farm/finance/journal",
            &owner_tok,
            Some(&json!({
                "company": "RF01",
                "entry_id": "JE-POST-BACKUP",
                "date": "2026-06-15",
                "memo": "Post-backup test entry",
                "lines": [
                    { "account": "1100", "debit": "500.00", "memo": "Cash" },
                    { "account": "3000", "credit": "500.00", "memo": "Equity" }
                ]
            })),
        )
        .await;
        assert_eq!(st_je, StatusCode::CREATED);

        // 3. Reject path traversal (`..`), symlink (`b'2'`), and non-SQLite `workspace.sqlite` (`422`)!
        let bad_traversal = make_raw_tar_gz(&[("../evil.txt", b'0', b"nope")]);
        let bad_symlink = make_raw_tar_gz(&[("workspace.sqlite", b'2', b"/etc/passwd")]);
        let bad_sqlite = make_raw_tar_gz(&[("workspace.sqlite", b'0', b"NOT_SQLITE_BYTES_AT_ALL")]);
        for bad in [bad_traversal, bad_symlink, bad_sqlite] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v2/tenants/restore-farm/backups/restore")
                        .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                        .header(header::CONTENT_TYPE, "application/gzip")
                        .body(Body::from(bad))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }

        // 4. Restore valid backup via `multipart/form-data` -> rolls back `JE-POST-BACKUP`!
        let boundary = "----BomcadBackupBoundary77";
        let mut mp = Vec::new();
        mp.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"restore-farm.tar.gz\"\r\nContent-Type: application/gzip\r\n\r\n"
            )
            .as_bytes(),
        );
        mp.extend_from_slice(&backup_bytes);
        mp.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/restore-farm/backups/restore")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(mp))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let res_bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let res_json: Value = serde_json::from_slice(&res_bytes).unwrap();
        assert_eq!(res_json["data"]["restored"], true);
        assert_eq!(res_json["data"]["integrity_check"], "ok");
        assert!(
            res_json["data"]["pre_restore_snapshot"]["filename"]
                .as_str()
                .is_some_and(|s| s.starts_with("pre-restore-") && s.ends_with(".tar.gz"))
        );

        // Verify post-backup JE is gone after pool reload!
        let (st_list, list_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/restore-farm/finance/journal?company=RF01",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK);
        let list_json: Value = serde_json::from_slice(&list_bytes).unwrap();
        let has_post_backup = list_json["data"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "JE-POST-BACKUP");
        assert!(!has_post_backup, "restored backup must not contain post-backup journal");
    }

    #[tokio::test]
    async fn finance_rbac_enforces_export_financials_and_allows_sales_rep_invoice_creation() {
        use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};

        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3483).expect("v2 state"),
        );
        let app = v2_router(Arc::clone(&state));

        let admin = state
            .auth
            .register_user("admin@rbac.example", "Admin", "AdminPass!2026")
            .unwrap();
        let accountant = state
            .auth
            .register_user("cpa@rbac.example", "Accountant", "AcctPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("auditor@rbac.example", "Auditor", "AuditPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sales@rbac.example", "SalesRep", "SalesPass!2026")
            .unwrap();
        let shop = state
            .auth
            .register_user("shop@rbac.example", "ShopOp", "ShopPass!2026")
            .unwrap();
        let warehouse = state
            .auth
            .register_user("wh@rbac.example", "WhOp", "WhPass!2026")
            .unwrap();

        let admin_sess = state
            .auth
            .authenticate_password("admin@rbac.example", "AdminPass!2026")
            .unwrap();
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);

        // Create tenant as Admin.
        let create_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants")
                    .header(header::COOKIE, &admin_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "slug": "rbac-farm",
                            "company_code": "RF26",
                            "legal_name": "RBAC Farm LLC",
                            "industry": "farm"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::CREATED);

        for (uid, role) in [
            (&accountant.user_id, Role::Accountant),
            (&auditor.user_id, Role::Auditor),
            (&sales.user_id, Role::SalesRep),
            (&shop.user_id, Role::ShopFloorOperator),
            (&warehouse.user_id, Role::WarehouseOperator),
        ] {
            state
                .auth
                .grant_membership(uid, "rbac-farm", vec![role], vec![], vec![])
                .unwrap();
        }
        let agent_tok = state
            .auth
            .mint_agent_token(
                &admin.user_id,
                "rbac-farm",
                "readonly-agent",
                vec![],
                vec![],
                None,
            )
            .unwrap()
            .raw_token;

        let login_cookie = |email: &str, pw: &str| {
            let sess = state.auth.authenticate_password(email, pw).unwrap();
            format!("{SESSION_COOKIE_NAME}={}", sess.raw_token)
        };
        let acct_cookie = login_cookie("cpa@rbac.example", "AcctPass!2026");
        let audit_cookie = login_cookie("auditor@rbac.example", "AuditPass!2026");
        let sales_cookie = login_cookie("sales@rbac.example", "SalesPass!2026");
        let shop_cookie = login_cookie("shop@rbac.example", "ShopPass!2026");
        let wh_cookie = login_cookie("wh@rbac.example", "WhPass!2026");

        // 1. SalesRep CAN create invoices via books.invoice.create without 403!
        let sales_inv = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/rbac-farm/books/op/books.invoice.create")
                    .header(header::COOKIE, &sales_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "company": "RF26",
                            "invoice_id": "INV-SALES-1",
                            "customer_id": "CUST-01",
                            "customer_name": "ADM Grain",
                            "date": "2026-06-01",
                            "due_date": "2026-07-01",
                            "lines": [
                                {
                                    "description": "Corn bushels",
                                    "revenue_account": "4120",
                                    "quantity": "100",
                                    "unit_price": "5.00"
                                }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sales_inv.status(), StatusCode::OK);

        // 2. Statutory exports (1099, cpa-zip, payroll-filing-summary) MUST return 403 for
        //    SalesRep, ShopFloorOperator, WarehouseOperator, and Agent, and 200 for Admin/Accountant/Auditor!
        let protected_urls = [
            "/api/v2/tenants/rbac-farm/finance/1099?year=2026&company=RF26",
            "/api/v2/tenants/rbac-farm/finance/cpa-zip?tax_year=2026&company=RF26",
            "/api/v2/tenants/rbac-farm/finance/payroll-filing-summary?year=2026&company=RF26",
        ];
        for url in protected_urls {
            for denied_cookie in [&sales_cookie, &shop_cookie, &wh_cookie] {
                let r = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(Method::GET)
                            .uri(url)
                            .header(header::COOKIE, denied_cookie)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(r.status(), StatusCode::FORBIDDEN, "expected 403 for {url}");
            }
            let r_agent = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(url)
                        .header(header::AUTHORIZATION, format!("Bearer {agent_tok}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_agent.status(), StatusCode::FORBIDDEN, "agent must get 403 for {url}");

            for allowed_cookie in [&admin_cookie, &acct_cookie, &audit_cookie] {
                let r = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(Method::GET)
                            .uri(url)
                            .header(header::COOKIE, allowed_cookie)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(r.status(), StatusCode::OK, "expected 200 for {url}");
            }
        }
    }

    #[test]
    fn principal_sign_off_maps_each_role_without_admin_elevation() {
        let company = CompanyCode::new("US01");
        let make_principal = |role: Role, is_agent: bool| AuthenticatedPrincipal {
            user_id: format!("u-{role:?}"),
            email: format!("{role:?}@example.com"),
            display_name: format!("User {role:?}"),
            tenant_slug: "signoff-co".to_string(),
            actor: bomcad_erp_core::Actor {
                id: format!("u-{role:?}"),
                display_name: format!("User {role:?}"),
                roles: vec![role],
                allowed_companies: vec![company.clone()],
                allowed_plants: vec![],
            },
            is_agent,
            auth_method: if is_agent {
                bomcad_auth::AuthMethod::AgentToken
            } else {
                bomcad_auth::AuthMethod::SessionCookie
            },
        };

        let cases = [
            (Role::Admin, false, "admin", Some(Role::Admin)),
            (Role::Accountant, false, "accountant", Some(Role::Accountant)),
            (Role::Buyer, false, "buyer", Some(Role::Buyer)),
            (Role::SalesRep, false, "sales", Some(Role::SalesRep)),
            (Role::Planner, false, "planner", Some(Role::Planner)),
            (Role::WarehouseOperator, false, "warehouse", Some(Role::WarehouseOperator)),
            (Role::ShopFloorOperator, false, "shop_floor", Some(Role::ShopFloorOperator)),
            (Role::Auditor, false, "auditor", Some(Role::Auditor)),
            (Role::Engineer, false, "engineer", None),
            (Role::QualityInspector, false, "quality_inspector", None),
            (Role::Agent, true, "agent", None),
        ];

        for (role, is_agent, expected_str, expected_books_role) in cases {
            let p = make_principal(role, is_agent);
            let so = principal_sign_off(&p);
            assert_eq!(so.role.as_deref(), Some(expected_str), "role {role:?}");
            let confirmed = so.require_confirmed(&company, "books.test");
            match expected_books_role {
                Some(exp_role) => {
                    let resolved = confirmed.expect("supported books role");
                    assert_eq!(resolved.roles, vec![exp_role], "resolved role for {role:?}");
                }
                None => {
                    assert!(
                        confirmed.is_err(),
                        "non-books or agent role {role:?} should fail closed in Books"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn books_invoices_credit_enforces_finance_sod_and_blocks_sales_rep() {
        use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};

        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3484).expect("v2 state"),
        );
        let app = v2_router(Arc::clone(&state));

        let _admin = state
            .auth
            .register_user("admin@sod.example", "Admin", "AdminPass!2026")
            .unwrap();
        let accountant = state
            .auth
            .register_user("cpa@sod.example", "Accountant", "AcctPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sales@sod.example", "SalesRep", "SalesPass!2026")
            .unwrap();

        let login_cookie = |email: &str, pw: &str| {
            let sess = state.auth.authenticate_password(email, pw).unwrap();
            format!("{SESSION_COOKIE_NAME}={}", sess.raw_token)
        };
        let admin_cookie = login_cookie("admin@sod.example", "AdminPass!2026");

        let create_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants")
                    .header(header::COOKIE, &admin_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "slug": "sod-ar-co",
                            "company_code": "SD26",
                            "legal_name": "SoD AR Co LLC",
                            "industry": "farm"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::CREATED);

        state
            .auth
            .grant_membership(&accountant.user_id, "sod-ar-co", vec![Role::Accountant], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&sales.user_id, "sod-ar-co", vec![Role::SalesRep], vec![], vec![])
            .unwrap();

        let acct_cookie = login_cookie("cpa@sod.example", "AcctPass!2026");
        let sales_cookie = login_cookie("sales@sod.example", "SalesPass!2026");

        // SalesRep retains invoice creation access.
        let sales_inv = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/sod-ar-co/books/op/books.invoices.create")
                    .header(header::COOKIE, &sales_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "company": "SD26",
                            "invoice_id": "INV-SOD-1",
                            "customer_id": "CUST-01",
                            "customer_name": "ADM Grain",
                            "date": "2026-06-01",
                            "due_date": "2026-07-01",
                            "lines": [
                                {
                                    "description": "Corn bushels",
                                    "revenue_account": "4120",
                                    "quantity": "100",
                                    "unit_price": "5.00"
                                }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sales_inv.status(), StatusCode::OK);

        // SalesRep receives 403 on both standalone and applied AR credit notes.
        for (op, apply_to) in [
            ("books.invoices.credit", None),
            ("books.invoices.credit", Some("INV-SOD-1")),
            ("books.invoice.credit", None),
        ] {
            let mut body = json!({
                "company": "SD26",
                "credit_id": "CM-SALES-DENIED",
                "date": "2026-06-02",
                "customer_id": "CUST-01",
                "customer_name": "ADM Grain",
                "amount": "50.00",
                "revenue_account": "4120",
                "description": "Sales rep credit attempt"
            });
            if let Some(inv_id) = apply_to {
                body["apply_to_invoice_id"] = json!(inv_id);
            }
            let denied = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(format!("/api/v2/tenants/sod-ar-co/books/op/{op}"))
                        .header(header::COOKIE, &sales_cookie)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(serde_json::to_vec(&body).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                denied.status(),
                StatusCode::FORBIDDEN,
                "SalesRep should be denied on {op} (apply_to={apply_to:?})"
            );
        }

        // Accountant and Admin succeed on books.invoices.credit.
        for (cookie, credit_id, amount) in [
            (&acct_cookie, "CM-ACCT-1", "50.00"),
            (&admin_cookie, "CM-ADMIN-1", "25.00"),
        ] {
            let ok = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v2/tenants/sod-ar-co/books/op/books.invoices.credit")
                        .header(header::COOKIE, cookie)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&json!({
                                "company": "SD26",
                                "credit_id": credit_id,
                                "date": "2026-06-02",
                                "customer_id": "CUST-01",
                                "customer_name": "ADM Grain",
                                "amount": amount,
                                "revenue_account": "4120",
                                "apply_to_invoice_id": "INV-SOD-1",
                                "description": format!("Authorized AR credit {credit_id}")
                            }))
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                ok.status(),
                StatusCode::OK,
                "expected 200 OK for authorized credit note {credit_id}"
            );
        }
    }
}
