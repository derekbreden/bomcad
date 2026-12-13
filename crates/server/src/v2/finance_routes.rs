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
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::tax_payroll::payroll_tax_filing_summary;
use bomcad_books::{
    AccountingBasis, ActionSignOff, BooksWorkspace, CloseMonthRequest, JournalListRequest,
    PostManualJournalRequest, ReopenMonthRequest, ReverseJournalRequest,
    build_accountant_zip_bytes_extended, build_finance_engine, close_month, compute_1099_summary,
    default_books_accounts, dimension_profit_and_loss, dispatch_json_with_workspace,
    financial_statements, import_cpa_adjusting_entries_csv_with_options, is_read_only_books_op,
    list_journal_entries, post_manual_journal, reopen_month, reverse_journal,
};
use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, Currency, ErpError, EventEnvelope, EventId, EventStore,
    FiscalPeriod, FxTable, Permission, PlantId, Role, SqliteWalServerStore,
};
use bomcad_finance::{
    AccountDef, BalanceSheet, ChartOfAccounts, FinanceEngine, combine_balance_sheets,
};
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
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

/// Builds a confirmed [`ActionSignOff`] representing the verified human [`AuthenticatedPrincipal`].
pub(crate) fn principal_sign_off(principal: &AuthenticatedPrincipal) -> ActionSignOff {
    let role_str = if principal.actor.roles.contains(&Role::Admin) {
        "admin"
    } else if principal.actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else {
        "owner"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(principal.actor.id.clone()),
        display_name: Some(principal.display_name.clone()),
        role: Some(role_str.to_string()),
    }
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
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default, alias = "include_supplemental")]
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

/// `GET /api/v2/tenants/{tenant}/finance/statements?basis=cash|accrual&from=&to=`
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
    let to = parse_optional_date(query.to.as_deref(), "to")?.unwrap_or_else(today_utc);
    let from = parse_optional_date(query.from.as_deref(), "from")?
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let stmts = financial_statements(&ws, from, to, basis).map_err(map_erp_err_v2)?;
    ok_v2(stmts)
}

/// `GET /api/v2/tenants/{tenant}/finance/dimension-pnl?dimension=&basis=&from=&to=`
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
    let to = parse_optional_date(query.to.as_deref(), "to")?.unwrap_or_else(today_utc);
    let from = parse_optional_date(query.from.as_deref(), "from")?
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));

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
        if !obj.contains_key("sign_off") && !obj.contains_key("confirmed") {
            obj.insert(
                "sign_off".to_string(),
                serde_json::to_value(principal_sign_off(&principal)).unwrap_or(Value::Null),
            );
        }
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

/// `GET /api/v2/tenants/{tenant}/finance/1099-summary?year=`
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
    enforce_tenant_read(&principal, &company)?;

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
    enforce_tenant_read(&principal, &company)?;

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

    let is_read = is_read_only_books_op(op_trimmed);
    if is_read {
        enforce_tenant_read(&principal, &company)?;
    } else {
        let perm = if matches!(op_trimmed, "books.period.close" | "books.period.reopen") {
            Permission::ClosePeriod
        } else {
            Permission::PostJournal
        };
        enforce_tenant_write(&principal, &company, None, perm)?;
    }

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;

    if let Some(obj) = params.as_object_mut() {
        // Hard tenant-isolation invariant: never trust caller-supplied `vault_path`.
        obj.remove("vault_path");
        if !is_read && !obj.contains_key("sign_off") && !obj.contains_key("confirmed") {
            obj.insert(
                "sign_off".to_string(),
                serde_json::to_value(principal_sign_off(&principal)).unwrap_or(Value::Null),
            );
        }
    }

    let mut result =
        dispatch_json_with_workspace(&ws, op_trimmed, params).map_err(map_erp_err_v2)?;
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

/// `GET /api/v2/tenants/{tenant}/exports/accountant/download?from=&to=&profile=&extended=`
/// (and alias `GET /api/v2/tenants/{tenant}/finance/cpa-zip`)
///
/// Streams real `application/zip` bytes with `Content-Disposition: attachment` and
/// `X-Bomcad-Sha256` integrity checksum. Auto-resolves `profile` from the tenant's real
/// `business_profile` (`ag_farm` -> Schedule F) when omitted or `"auto"`, preserving the
/// 11-file baseline by default and appending supplemental CPA schedules when `?extended=true`.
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
    enforce_tenant_read(&principal, &company)?;

    let to = parse_optional_date(query.to.as_deref(), "to")?.unwrap_or_else(today_utc);
    let from = parse_optional_date(query.from.as_deref(), "from")?
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
    let profile = query
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let include_supplemental = query.extended.unwrap_or(false);

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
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

/// Extension router hook populated by Wave 2 (`BE-W2-A`) for additional `/finance/*` routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        .route(
            "/tenants/{tenant}/finance/payroll-filing-summary",
            get(get_payroll_filing_summary),
        )
        .route(
            "/tenants/{tenant}/finance/cpa-zip",
            get(download_accountant_zip),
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

        // Default GET /finance/cpa-zip -> auto-resolves `ag_farm` AND preserves exact 11 files (T2)!
        let (st_zip, zip_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/finance/cpa-zip?from=2026-01-01&to=2026-12-31&company=FARM",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_zip, StatusCode::OK);
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes)).expect("valid 11-file zip");
        assert_eq!(archive.len(), 11, "default CPA zip must remain exactly 11 files (T2)");
        let mut manifest_str = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("manifest.json").unwrap(), &mut manifest_str)
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_str).unwrap();
        assert_eq!(manifest["profile"], "ag_farm");

        // Extended GET /exports/accountant/download?extended=true -> 15 files (11 + 4 supplemental)!
        let (st_ext, ext_bytes) = call_raw(
            &app,
            Method::GET,
            "/api/v2/tenants/callahan-farm/exports/accountant/download?from=2026-01-01&to=2026-12-31&company=FARM&extended=true",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_ext, StatusCode::OK);
        let ext_archive = zip::ZipArchive::new(Cursor::new(&ext_bytes)).expect("valid extended zip");
        assert_eq!(ext_archive.len(), 15);

        // Verify ZERO shadow `books_vaults/` directory was ever created!
        let tenant_dir = state.tenants.tenant_dir("callahan-farm").unwrap();
        assert!(!tenant_dir.join("books_vaults").exists());
    }
}
