//! Tenant-scoped Finance, Books op-bridge, consolidation, and accountant export service.
//!
//! All financial reads and writes open the company's books in its workspace's [`TenantDb`]
//! through [`open_books_workspace`].

pub mod consolidation;
pub mod ops_bridge;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, FiscalPeriod, Permission, PlantId, Role,
};
use bomcad_master::{BusinessProfile, CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::accounts::build_finance_engine;
use crate::assets_loans::compute_1099_summary;
use crate::export_zip::{
    AccountantZipArtifact, build_1099_iris_export_with_branding,
    build_accountant_zip_bytes_extended, import_cpa_adjusting_entries_csv_with_options,
};
use crate::reports::{
    CloseMonthRequest, JournalListRequest, PostManualJournalV2Request, ReopenMonthRequest,
    ReverseJournalRequest, build_schedule_f_report, close_month, dimension_profit_and_loss,
    financial_statements, list_journal_entries, post_manual_journal, reopen_month, reverse_journal,
    workspace_fiscal_year_start_month,
};
use crate::tax_payroll::payroll_tax_filing_summary;
use crate::types::{AccountingBasis, ActionSignOff};
use crate::workspace::BooksWorkspace;

pub use consolidation::{
    ConsolidationFxRateInput, FinanceConsolidationRequest, combine_entity_balance_sheets,
    parse_fx_table, read_attached_entity_balance_sheets,
};
pub use ops_bridge::execute_books_op;

/// Permissions accepted for posting or reversing journal entries and importing CPA adjustments.
pub const PERMS_POST_JOURNAL: &[Permission] = &[Permission::PostJournal];

/// Permissions accepted for closing or reopening fiscal periods.
pub const PERMS_CLOSE_PERIOD: &[Permission] = &[Permission::ClosePeriod];

/// Permissions accepted for reading company financial statements, general ledger, and bank data.
pub const PERMS_READ_FINANCIALS: &[Permission] = &[Permission::ReadFinancials];

/// Permissions accepted for statutory tax, payroll, and accountant archive exports.
pub const PERMS_EXPORT_FINANCIALS: &[Permission] = &[Permission::ExportFinancials];

/// Domain errors returned by the finance service.
#[derive(Debug, Error)]
pub enum FinanceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    PayerEinMissing(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type FinanceResult<T> = Result<T, FinanceError>;

/// Verified caller identity passed from the HTTP or CLI boundary.
#[derive(Debug, Clone, Copy)]
pub struct FinanceCaller<'a> {
    pub actor: &'a Actor,
    pub display_name: &'a str,
    pub is_agent: bool,
}

/// Service result pairing the JSON response payload with an optional SSE broadcast event.
#[derive(Debug, Clone)]
pub struct FinanceOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl FinanceOutcome {
    pub fn read(data: Value) -> Self {
        Self {
            data,
            notify_event: None,
        }
    }

    pub fn write(data: Value, notify_event: Value) -> Self {
        Self {
            data,
            notify_event: Some(notify_event),
        }
    }
}

/// Binary accountant archive download ready for streaming over HTTP.
#[derive(Debug, Clone)]
pub struct AccountantZipDownload {
    pub filename: String,
    pub sha256: String,
    pub zip_bytes: Vec<u8>,
}

// ============================================================================
// Query and request payloads
// ============================================================================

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
    #[serde(default, deserialize_with = "de_opt_i32_query")]
    pub year: Option<i32>,
    #[serde(default, deserialize_with = "de_opt_i32_query")]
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
    #[serde(default, deserialize_with = "de_opt_i32_query")]
    pub year: Option<i32>,
    #[serde(default, deserialize_with = "de_opt_i32_query")]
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
    #[serde(default)]
    pub bank_reconciliation_waiver_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReopenPeriodBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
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

// ============================================================================
// Shared RBAC, tenant company, workspace, and date helpers
// ============================================================================

pub(crate) fn map_books_err(err: ErpError) -> FinanceError {
    match err {
        ErpError::Validation(msg) => {
            if msg.contains("PAYER_EIN_MISSING") {
                FinanceError::PayerEinMissing(msg)
            } else if msg.to_ascii_lowercase().contains("already exists") {
                FinanceError::Conflict(msg)
            } else {
                FinanceError::Validation(msg)
            }
        }
        other => FinanceError::Erp(other),
    }
}

pub(crate) fn enforce_read(caller: FinanceCaller<'_>, company: &CompanyCode) -> FinanceResult<()> {
    Authorizer::check(caller.actor, Permission::ReadAll, company, None).map_err(FinanceError::Erp)
}

pub(crate) fn enforce_read_financials(
    caller: FinanceCaller<'_>,
    company: &CompanyCode,
) -> FinanceResult<()> {
    Authorizer::check(caller.actor, Permission::ReadFinancials, company, None)
        .map_err(FinanceError::Erp)
}

pub(crate) fn enforce_write(
    caller: FinanceCaller<'_>,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permission: Permission,
) -> FinanceResult<()> {
    if caller.is_agent {
        return Err(FinanceError::Forbidden(
            "agent tokens are read-only on finance write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    Authorizer::check(caller.actor, permission, company, plant).map_err(FinanceError::Erp)
}

pub(crate) fn enforce_write_any(
    caller: FinanceCaller<'_>,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permissions: &[Permission],
) -> FinanceResult<()> {
    if caller.is_agent {
        return Err(FinanceError::Forbidden(
            "agent tokens are read-only on finance write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    Authorizer::check_any(caller.actor, permissions, company, plant).map_err(FinanceError::Erp)
}

pub(crate) fn enforce_export_financials(
    caller: FinanceCaller<'_>,
    company: &CompanyCode,
) -> FinanceResult<()> {
    if caller.is_agent {
        return Err(FinanceError::Forbidden(
            "agent tokens cannot access statutory tax, payroll, or accountant exports".into(),
        ));
    }
    Authorizer::check(caller.actor, Permission::ExportFinancials, company, None)
        .map_err(FinanceError::Erp)
}

/// Resolves the target company code from an explicit value, master companies, known tenant
/// companies, the actor's allowed companies, or `"US01"`.
pub fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> FinanceResult<CompanyCode> {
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
    }) && let Some(co) = companies
        .into_iter()
        .find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Ok(known) = db.known_companies()
        && let Some(co) = known
            .into_iter()
            .find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }

    Ok(CompanyCode::new("US01"))
}

/// Resolves the base currency configured on a company master record, defaulting to `USD`.
pub fn company_base_currency(db: &TenantDb, company: &CompanyCode) -> Currency {
    db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data.base_currency))
    })
    .ok()
    .flatten()
    .unwrap_or(Currency::USD)
}

/// Mounts a [`BooksWorkspace`] directly onto the tenant's canonical [`TenantDb`].
pub fn open_books_workspace(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    company: &CompanyCode,
) -> FinanceResult<BooksWorkspace> {
    db.with_writer_tx(|tx| MasterStore::init_schema(tx))?;
    let attachments_dir = tenant_dir.join("attachments");

    let company_profile: Option<BusinessProfile> = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
            .map(|s| s.data.business_profile))
    })?;
    let tenant_profile = company_profile.or_else(|| {
        db.health_stats()
            .ok()
            .and_then(|s| s.business_profile)
            .and_then(|raw| raw.parse::<BusinessProfile>().ok())
    });

    BooksWorkspace::open_on_tenant_db(
        Arc::clone(db),
        company.clone(),
        attachments_dir,
        tenant_profile,
    )
    .map_err(map_books_err)
}

/// Builds a confirmed [`ActionSignOff`] representing the verified caller.
pub fn caller_sign_off(caller: FinanceCaller<'_>) -> ActionSignOff {
    let role_str = if caller.is_agent
        || caller.actor.roles.is_empty()
        || caller.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        "agent"
    } else if caller.actor.roles.contains(&Role::Admin) {
        "admin"
    } else if caller.actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else if caller.actor.roles.contains(&Role::Buyer) {
        "buyer"
    } else if caller.actor.roles.contains(&Role::SalesRep) {
        "sales"
    } else if caller.actor.roles.contains(&Role::Cashier) {
        "cashier"
    } else if caller.actor.roles.contains(&Role::Planner) {
        "planner"
    } else if caller.actor.roles.contains(&Role::WarehouseOperator) {
        "warehouse"
    } else if caller.actor.roles.contains(&Role::ShopFloorOperator) {
        "shop_floor"
    } else if caller.actor.roles.contains(&Role::Auditor) {
        "auditor"
    } else if caller.actor.roles.contains(&Role::Engineer) {
        "engineer"
    } else if caller.actor.roles.contains(&Role::QualityInspector) {
        "quality_inspector"
    } else {
        "agent"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(caller.actor.id.clone()),
        display_name: Some(caller.display_name.to_string()),
        role: Some(role_str.to_string()),
    }
}

pub(crate) fn bound_sign_off_for_payload(
    caller: FinanceCaller<'_>,
    obj: &serde_json::Map<String, Value>,
) -> ActionSignOff {
    let mut sign_off = caller_sign_off(caller);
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

pub(crate) fn today_utc() -> NaiveDate {
    Utc::now().date_naive()
}

pub fn parse_optional_date(raw: Option<&str>, field: &str) -> FinanceResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                FinanceError::Validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

pub(crate) fn parse_basis(raw: Option<&str>) -> FinanceResult<AccountingBasis> {
    match raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("accrual")
        .to_ascii_lowercase()
        .as_str()
    {
        "cash" => Ok(AccountingBasis::Cash),
        "accrual" => Ok(AccountingBasis::Accrual),
        other => Err(FinanceError::Validation(format!(
            "invalid accounting basis '{other}'; expected 'cash' or 'accrual'"
        ))),
    }
}

pub(crate) fn parse_period_path(raw: &str) -> FinanceResult<(i32, u8)> {
    let trimmed = raw.trim();
    let Some((y_str, m_str)) = trimmed.split_once('-') else {
        return Err(FinanceError::Validation(format!(
            "invalid fiscal period '{trimmed}'; expected YYYY-MM"
        )));
    };
    let year = y_str.parse::<i32>().map_err(|_| {
        FinanceError::Validation(format!(
            "invalid fiscal year in period '{trimmed}'; expected YYYY-MM"
        ))
    })?;
    let month = m_str.parse::<u8>().map_err(|_| {
        FinanceError::Validation(format!(
            "invalid fiscal month in period '{trimmed}'; expected YYYY-MM"
        ))
    })?;
    let _ = FiscalPeriod::new(year, month)?;
    Ok((year, month))
}

pub(crate) fn resolve_date_range(
    from_raw: Option<&str>,
    to_raw: Option<&str>,
    tax_year: Option<i32>,
) -> FinanceResult<(NaiveDate, NaiveDate)> {
    let explicit_from = parse_optional_date(from_raw, "from")?;
    let explicit_to = parse_optional_date(to_raw, "to")?;
    if let Some(yr) = tax_year {
        let jan1 = NaiveDate::from_ymd_opt(yr, 1, 1)
            .ok_or_else(|| FinanceError::Validation(format!("invalid tax_year '{yr}'")))?;
        let dec31 = NaiveDate::from_ymd_opt(yr, 12, 31)
            .ok_or_else(|| FinanceError::Validation(format!("invalid tax_year '{yr}'")))?;
        let from = explicit_from.unwrap_or(jan1);
        let to = explicit_to.unwrap_or(dec31);
        return Ok((from, to));
    }
    let to = explicit_to.unwrap_or_else(today_utc);
    let from =
        explicit_from.unwrap_or_else(|| NaiveDate::from_ymd_opt(to.year(), 1, 1).unwrap_or(to));
    Ok((from, to))
}

fn to_json<T: serde::Serialize>(value: T) -> FinanceResult<Value> {
    serde_json::to_value(value).map_err(|e| FinanceError::Validation(e.to_string()))
}

// ============================================================================
// Finance and statutory export operations
// ============================================================================

pub fn get_trial_balance(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &TrialBalanceQuery,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read_financials(caller, &company)?;
    let as_of = parse_optional_date(query.as_of.as_deref(), "as_of")?.unwrap_or_else(today_utc);
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let engine = build_finance_engine(&ws).map_err(map_books_err)?;
    let fy_start_month = workspace_fiscal_year_start_month(&ws);
    let tb = engine
        .trial_balance_with_fy_start(ws.store(), ws.company(), as_of, fy_start_month)
        .map_err(map_books_err)?;
    to_json(tb)
}

pub fn get_financial_statements(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &StatementsQuery,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read_financials(caller, &company)?;
    let basis = parse_basis(query.basis.as_deref())?;
    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let stmts = financial_statements(&ws, from, to, basis).map_err(map_books_err)?;
    to_json(stmts)
}

pub fn get_schedule_f(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &StatementsQuery,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read_financials(caller, &company)?;
    let basis = parse_basis(query.basis.as_deref().or(Some("cash")))?;
    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let report = build_schedule_f_report(&ws, from, to, basis).map_err(map_books_err)?;
    to_json(report)
}

pub fn get_dimension_pnl(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &DimensionPnlQuery,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read_financials(caller, &company)?;
    let dim_key = query
        .dimension
        .as_deref()
        .or(query.dimension_key.as_deref())
        .or(query.dimension_type.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            FinanceError::Validation(
                "missing required query parameter 'dimension' (e.g. 'enterprise')".into(),
            )
        })?;
    let basis = parse_basis(query.basis.as_deref())?;
    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let report = dimension_profit_and_loss(&ws, from, to, basis, dim_key).map_err(map_books_err)?;
    to_json(report)
}

pub fn get_finance_journal(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &FinanceJournalQuery,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read_financials(caller, &company)?;
    let from = parse_optional_date(query.from.as_deref(), "from")?;
    let to = parse_optional_date(query.to.as_deref(), "to")?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let resp = list_journal_entries(
        &ws,
        JournalListRequest {
            account: query.account.clone(),
            from,
            to,
            q: query.q.clone(),
            include_reversed: query.include_reversed,
            order: query.order.clone(),
            limit: query.limit,
            offset: query.offset,
        },
    )
    .map_err(map_books_err)?;
    to_json(resp)
}

pub fn post_journal(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    mut payload: Value,
) -> FinanceResult<FinanceOutcome> {
    if caller.is_agent || !caller.actor.has_permission(Permission::PostJournal) {
        return Err(FinanceError::Forbidden(
            "Posting manual journal entries requires human PostJournal permission".into(),
        ));
    }
    let requested_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(db, caller.actor, requested_co.as_deref())?;
    enforce_write(caller, &company, None, Permission::PostJournal)?;

    if let Some(obj) = payload.as_object_mut() {
        let sign_off = bound_sign_off_for_payload(caller, obj);
        obj.insert(
            "sign_off".to_string(),
            serde_json::to_value(sign_off).unwrap_or(Value::Null),
        );
        let period_is_13 = obj.get("period").is_some_and(|v| {
            v.as_u64() == Some(13)
                || v.as_str().is_some_and(|s| {
                    let t = s.trim();
                    t == "13" || t.ends_with("-13")
                })
                || v.as_object()
                    .and_then(|o| o.get("period"))
                    .and_then(Value::as_u64)
                    == Some(13)
        });
        let mut period_13_adj = obj
            .get("period_13_adjustment")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if period_is_13 && !period_13_adj {
            period_13_adj = true;
            obj.insert("period_13_adjustment".to_string(), Value::Bool(true));
        }
        let explicit_adjusting = obj
            .get("is_adjusting_entry")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_source = obj
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let effective_source = raw_source.unwrap_or_else(|| {
            if explicit_adjusting || period_13_adj {
                "cpa_adjustment".to_string()
            } else {
                "manual".to_string()
            }
        });
        let is_adjusting =
            explicit_adjusting || period_13_adj || effective_source == "cpa_adjustment";

        if !obj.contains_key("entry_id") && !obj.contains_key("journal_id") {
            let seq = db.next_sequence("JE")?;
            obj.insert("entry_id".to_string(), Value::String(format!("JE-{seq:06}")));
        }
        if let Some(lines) = obj.get_mut("lines").and_then(Value::as_array_mut) {
            for line in lines {
                let Some(line_obj) = line.as_object_mut() else {
                    continue;
                };
                let dims = line_obj
                    .entry("dimensions".to_string())
                    .or_insert_with(|| json!({}));
                if dims.is_null() {
                    *dims = json!({});
                }
                let Some(dims_obj) = dims.as_object_mut() else {
                    continue;
                };
                let custom = dims_obj
                    .entry("custom".to_string())
                    .or_insert_with(|| json!({}));
                if custom.is_null() {
                    *custom = json!({});
                }
                let Some(custom_obj) = custom.as_object_mut() else {
                    continue;
                };
                custom_obj
                    .entry("source".to_string())
                    .or_insert_with(|| Value::String(effective_source.clone()));
                if is_adjusting {
                    custom_obj
                        .entry("is_adjusting_entry".to_string())
                        .or_insert_with(|| Value::String("true".to_string()));
                }
            }
        }
    }

    let req: PostManualJournalV2Request = serde_json::from_value(payload)
        .map_err(|e| FinanceError::Validation(format!("invalid journal payload: {e}")))?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let posted = post_manual_journal(&ws, req).map_err(map_books_err)?;
    let event = json!({
        "kind": "finance.journal_posted",
        "company": company.as_str(),
        "entry_id": posted.entry.id,
        "actor": caller.actor.id,
    });
    Ok(FinanceOutcome::write(to_json(posted)?, event))
}

pub fn post_reverse_journal(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    entry_id: &str,
    req_body: ReverseJournalBody,
) -> FinanceResult<FinanceOutcome> {
    let company = resolve_company_code(db, caller.actor, req_body.company.as_deref())?;
    enforce_write(caller, &company, None, Permission::PostJournal)?;
    let date = parse_optional_date(req_body.date.as_deref(), "date")?.unwrap_or_else(today_utc);
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let reversed = reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: entry_id.to_string(),
            date,
            reason: req_body.reason,
            sign_off: caller_sign_off(caller),
        },
    )
    .map_err(map_books_err)?;
    let event = json!({
        "kind": "finance.journal_reversed",
        "company": company.as_str(),
        "original_entry_id": entry_id,
        "reversal_entry_id": reversed.entry.id,
        "actor": caller.actor.id,
    });
    Ok(FinanceOutcome::write(to_json(reversed)?, event))
}

pub fn post_close_period(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    period: &str,
    req_body: ClosePeriodBody,
) -> FinanceResult<FinanceOutcome> {
    let (year, month) = parse_period_path(period)?;
    let company = resolve_company_code(db, caller.actor, req_body.company.as_deref())?;
    enforce_write(caller, &company, None, Permission::ClosePeriod)?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let report = close_month(
        &ws,
        CloseMonthRequest {
            year,
            month,
            require_bank_reconciliation: req_body.require_bank_reconciliation.unwrap_or(true),
            bank_reconciliation_waiver_reason: req_body.bank_reconciliation_waiver_reason,
            sign_off: caller_sign_off(caller),
        },
    )
    .map_err(map_books_err)?;
    let event = json!({
        "kind": "finance.period_closed",
        "company": company.as_str(),
        "period": report.period,
        "actor": caller.actor.id,
    });
    Ok(FinanceOutcome::write(to_json(report)?, event))
}

pub fn post_reopen_period(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    period: &str,
    req_body: ReopenPeriodBody,
) -> FinanceResult<FinanceOutcome> {
    let (year, month) = parse_period_path(period)?;
    if req_body.reason.trim().is_empty() {
        return Err(FinanceError::Validation(
            "reopening a fiscal period requires a non-empty 'reason'".into(),
        ));
    }
    let company = resolve_company_code(db, caller.actor, req_body.company.as_deref())?;
    enforce_write(caller, &company, None, Permission::ClosePeriod)?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let report = reopen_month(
        &ws,
        ReopenMonthRequest {
            year,
            month,
            reason: req_body.reason,
            sign_off: caller_sign_off(caller),
        },
    )
    .map_err(map_books_err)?;
    let event = json!({
        "kind": "finance.period_reopened",
        "company": company.as_str(),
        "period": report.period,
        "actor": caller.actor.id,
    });
    Ok(FinanceOutcome::write(to_json(report)?, event))
}

pub fn get_1099_summary(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &Summary1099Query,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_export_financials(caller, &company)?;
    let tax_year = query
        .year
        .or(query.tax_year)
        .unwrap_or_else(|| today_utc().year());
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let summary = compute_1099_summary(&ws, tax_year).map_err(map_books_err)?;
    to_json(summary)
}

pub fn get_payroll_filing_summary(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &PayrollFilingSummaryQuery,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_export_financials(caller, &company)?;
    let tax_year = query
        .year
        .or(query.tax_year)
        .unwrap_or_else(|| today_utc().year());
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let summary = payroll_tax_filing_summary(&ws, tax_year).map_err(map_books_err)?;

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
    Ok(payload)
}

pub fn post_1099_iris(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    req: Finance1099IrisRequest,
) -> FinanceResult<Value> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_export_financials(caller, &company)?;

    let tax_year = req.tax_year.unwrap_or_else(|| today_utc().year());
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let exported =
        build_1099_iris_export_with_branding(&ws, tax_year, req.preview).map_err(map_books_err)?;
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
            return Err(FinanceError::Validation(format!(
                "unsupported 1099-IRIS format '{other}'; expected 'csv' or 'xml'"
            )));
        }
    };
    Ok(json!({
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

pub fn build_accountant_zip_download(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    query: &AccountantDownloadQuery,
) -> FinanceResult<AccountantZipDownload> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_export_financials(caller, &company)?;

    let (from, to) = resolve_date_range(query.from.as_deref(), query.to.as_deref(), query.tax_year)?;
    let profile = query
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");

    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let is_ag_farm_export = matches!(
        profile.to_ascii_lowercase().as_str(),
        "ag_farm" | "farm" | "schedule_f"
    ) || (profile.eq_ignore_ascii_case("auto")
        && ws.business_profile() == Some(BusinessProfile::AgFarm));
    let include_supplemental = query.extended.unwrap_or(is_ag_farm_export);
    let artifact: AccountantZipArtifact =
        build_accountant_zip_bytes_extended(&ws, from, to, profile, include_supplemental)
            .map_err(map_books_err)?;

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

    Ok(AccountantZipDownload {
        filename,
        sha256: artifact.sha256,
        zip_bytes: artifact.zip_bytes,
    })
}

pub fn import_cpa_adjustments(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: FinanceCaller<'_>,
    content_type: &str,
    raw_body: &[u8],
) -> FinanceResult<FinanceOutcome> {
    if raw_body.is_empty() {
        return Err(FinanceError::Validation(
            "request body must not be empty".into(),
        ));
    }

    let ct_lower = content_type.to_ascii_lowercase();
    let (requested_co, csv_text, period_13) =
        if ct_lower.starts_with("text/csv") || ct_lower.starts_with("text/plain") {
            let text = std::str::from_utf8(raw_body)
                .map_err(|_| {
                    FinanceError::Validation("CPA adjustments CSV must be valid UTF-8".into())
                })?
                .to_string();
            (None, text, false)
        } else {
            let req: ImportCpaAdjustmentsBody = serde_json::from_slice(raw_body).map_err(|e| {
                FinanceError::Validation(format!("invalid CPA adjustments payload: {e}"))
            })?;
            (req.company, req.csv_text, req.period_13)
        };

    let company = resolve_company_code(db, caller.actor, requested_co.as_deref())?;
    enforce_write(caller, &company, None, Permission::PostJournal)?;

    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let imported = import_cpa_adjusting_entries_csv_with_options(
        &ws,
        &csv_text,
        period_13,
        caller_sign_off(caller),
    )
    .map_err(map_books_err)?;
    let event = json!({
        "kind": "finance.cpa_adjustments_imported",
        "company": company.as_str(),
        "posted_count": imported.posted_count,
        "entry_ids": imported.entry_ids,
        "actor": caller.actor.id,
    });
    Ok(FinanceOutcome::write(to_json(imported)?, event))
}

/// Normalizes ordered, deduplicated tenant slugs for multi-entity consolidation, defaulting to the
/// primary tenant slug when none are supplied.
pub fn resolve_consolidation_slugs(primary_tenant: &str, requested: &[String]) -> Vec<String> {
    let mut ordered = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for raw in requested {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            ordered.push(trimmed.to_string());
        }
    }
    if ordered.is_empty() {
        ordered.push(primary_tenant.to_string());
    }
    ordered
}

/// Validates company overrides for consolidation against each authorized tenant principal.
pub fn resolve_consolidation_targets(
    primary_tenant: &str,
    ordered_slugs: &[String],
    requested_companies: &[String],
    company_overrides: &BTreeMap<String, String>,
    authorized: &[(String, FinanceCaller<'_>, Arc<TenantDb>)],
) -> FinanceResult<(Vec<(String, CompanyCode)>, Currency)> {
    let by_slug: BTreeMap<&str, (FinanceCaller<'_>, &Arc<TenantDb>)> = authorized
        .iter()
        .map(|(slug, caller, db)| (slug.as_str(), (*caller, db)))
        .collect();

    let mut targets: Vec<(String, CompanyCode)> = Vec::new();
    let mut primary_currency = Currency::USD;

    if ordered_slugs.len() == 1 && !requested_companies.is_empty() {
        let slug = &ordered_slugs[0];
        let (caller, db) = by_slug.get(slug.as_str()).copied().ok_or_else(|| {
            FinanceError::Forbidden(format!("caller does not have access to tenant '{slug}'"))
        })?;
        let mut seen_cos = std::collections::BTreeSet::new();
        for (idx, raw_co) in requested_companies.iter().enumerate() {
            let trimmed = raw_co.trim();
            if trimmed.is_empty() || !seen_cos.insert(trimmed.to_string()) {
                continue;
            }
            let co = CompanyCode::new(trimmed);
            enforce_read_financials(caller, &co)?;
            if idx == 0 {
                primary_currency = company_base_currency(db, &co);
            }
            targets.push((slug.clone(), co));
        }
    }

    if targets.is_empty() {
        for (idx, slug) in ordered_slugs.iter().enumerate() {
            let (caller, db) = by_slug.get(slug.as_str()).copied().ok_or_else(|| {
                FinanceError::Forbidden(format!(
                    "caller does not have access to tenant '{slug}' from '{primary_tenant}'"
                ))
            })?;
            let requested_co = company_overrides.get(slug).map(String::as_str);
            let co = resolve_company_code(db, caller.actor, requested_co)?;
            enforce_read_financials(caller, &co)?;
            if idx == 0 {
                primary_currency = company_base_currency(db, &co);
            }
            targets.push((slug.clone(), co));
        }
    }

    Ok((targets, primary_currency))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::str::FromStr;
    use tempfile::TempDir;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn post_journal_preserves_period_13_and_adjusting_metadata_on_cash_schedule_f() {
        let dir = TempDir::new().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FSVC01");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: company.clone(),
                    legal_name: "Callahan Creek Farms LLC".into(),
                    business_profile: BusinessProfile::AgFarm,
                    base_currency: Currency::USD,
                    fiscal_year_start_month: 1,
                    tax_id: String::new(),
                    street: String::new(),
                    city: String::new(),
                    state: String::new(),
                    postal_code: String::new(),
                    country_iso2: "US".into(),
                    phone: None,
                    email: None,
                    website: None,
                    remit_to_note: None,
                    logo_base64: None,
                    show_barcode: false,
                    multi_entity_group_id: None,
                },
            )?;
            Ok(())
        })
        .unwrap();

        let actor = Actor::system_admin("jerry");
        let caller = FinanceCaller {
            actor: &actor,
            display_name: "Jerry Callahan",
            is_agent: false,
        };

        // Cash repair expense paid during the year.
        post_journal(
            &db,
            dir.path(),
            caller,
            json!({
                "company": "FSVC01",
                "date": "2026-08-10",
                "reference": "CHK-410",
                "memo": "Combine hydraulic overhaul",
                "lines": [
                    { "account": "6250", "debit": "8000.00", "memo": "Combine repair" },
                    { "account": "1100", "credit": "8000.00", "memo": "Farm checking" }
                ]
            }),
        )
        .unwrap();

        // Period-13 balance-sheet-to-P&L adjustment with an ordinary reference (no CPA-ADJ/AJE prefix).
        let p13_outcome = post_journal(
            &db,
            dir.path(),
            caller,
            json!({
                "company": "FSVC01",
                "date": "2026-12-31",
                "reference": "YE-2026-01",
                "memo": "Capitalize combine overhaul to machinery",
                "period": 13,
                "is_adjusting_entry": true,
                "lines": [
                    { "account": "1500", "debit": "5000.00", "memo": "Capitalized machinery" },
                    { "account": "6250", "credit": "5000.00", "memo": "Reduce repair expense" }
                ]
            }),
        )
        .unwrap();
        assert_eq!(p13_outcome.data["entry"]["period"]["period"], json!(13));
        assert_eq!(
            p13_outcome.data["entry"]["lines"][0]["dimensions"]["custom"]["source"],
            json!("cpa_adjustment")
        );
        assert_eq!(
            p13_outcome.data["entry"]["lines"][0]["dimensions"]["custom"]["is_adjusting_entry"],
            json!("true")
        );

        let ws = open_books_workspace(&db, dir.path(), &company).unwrap();
        let sf = build_schedule_f_report(
            &ws,
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            AccountingBasis::Cash,
        )
        .unwrap();
        let repairs_line_25 = sf
            .part_ii_expenses
            .iter()
            .find(|l| l.line == "25")
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO);
        assert_eq!(repairs_line_25, dec("3000.00"));
    }

    #[test]
    fn get_trial_balance_honors_non_calendar_fiscal_year_start_month() {
        let dir = TempDir::new().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FYTB01");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: company.clone(),
                    legal_name: "April Fiscal Farms LLC".into(),
                    business_profile: BusinessProfile::AgFarm,
                    base_currency: Currency::USD,
                    fiscal_year_start_month: 4,
                    tax_id: String::new(),
                    street: String::new(),
                    city: String::new(),
                    state: String::new(),
                    postal_code: String::new(),
                    country_iso2: "US".into(),
                    phone: None,
                    email: None,
                    website: None,
                    remit_to_note: None,
                    logo_base64: None,
                    show_barcode: false,
                    multi_entity_group_id: None,
                },
            )?;
            Ok(())
        })
        .unwrap();

        let actor = Actor::system_admin("jerry");
        let caller = FinanceCaller {
            actor: &actor,
            display_name: "Jerry Callahan",
            is_agent: false,
        };

        for (date, reference, dr_acct, cr_acct, amount) in [
            ("2025-04-15", "OPEN-CAP", "1100", "3000", "10000.00"),
            ("2025-11-15", "FY25-REV", "1100", "4120", "2000.00"),
            ("2026-02-15", "FY25-EXP", "6250", "1100", "500.00"),
            ("2026-05-10", "FY26-REV", "1100", "4120", "5000.00"),
        ] {
            post_journal(
                &db,
                dir.path(),
                caller,
                json!({
                    "company": "FYTB01",
                    "date": date,
                    "reference": reference,
                    "memo": reference,
                    "lines": [
                        { "account": dr_acct, "debit": amount, "memo": reference },
                        { "account": cr_acct, "credit": amount, "memo": reference }
                    ]
                }),
            )
            .unwrap();
        }

        let line_net = |tb: &Value, acct: &str| -> (Decimal, Decimal) {
            tb["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|l| l["account"].as_str() == Some(acct))
                .map(|l| {
                    (
                        dec(l["net_debit"].as_str().unwrap()),
                        dec(l["net_credit"].as_str().unwrap()),
                    )
                })
                .unwrap_or((Decimal::ZERO, Decimal::ZERO))
        };

        let tb_fy25_end = get_trial_balance(
            &db,
            dir.path(),
            caller,
            &TrialBalanceQuery {
                company: Some("FYTB01".to_string()),
                as_of: Some("2026-03-31".to_string()),
            },
        )
        .unwrap();
        assert_eq!(tb_fy25_end["is_balanced"], json!(true));
        assert_eq!(line_net(&tb_fy25_end, "3100"), (Decimal::ZERO, Decimal::ZERO));
        assert_eq!(line_net(&tb_fy25_end, "4120"), (Decimal::ZERO, dec("2000.00")));
        assert_eq!(line_net(&tb_fy25_end, "6250"), (dec("500.00"), Decimal::ZERO));

        let tb_fy26 = get_trial_balance(
            &db,
            dir.path(),
            caller,
            &TrialBalanceQuery {
                company: Some("FYTB01".to_string()),
                as_of: Some("2026-05-31".to_string()),
            },
        )
        .unwrap();
        assert_eq!(tb_fy26["is_balanced"], json!(true));
        assert_eq!(line_net(&tb_fy26, "3100"), (Decimal::ZERO, dec("1500.00")));
        assert_eq!(line_net(&tb_fy26, "6250"), (Decimal::ZERO, Decimal::ZERO));
        assert_eq!(line_net(&tb_fy26, "4120"), (Decimal::ZERO, dec("5000.00")));
    }
}
