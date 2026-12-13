//! Multi-tenant vault lifecycle, O(1) health inspection, portable `.tar.gz` backup streaming,
//! and per-tenant live SSE stream routes under `/api/v2/tenants`.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use bomcad_books::{
    AccountRole, AccountingBasis, financial_statements, list_accounts, list_customer_invoices,
    list_vendor_bills,
};
use bomcad_erp_core::{CompanyCode, Currency, EventEnvelope, EventStore, Permission, Role};
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore};
use bomcad_platform_db::{TenantHealthStats, validate_tenant_slug};
use chrono::{Datelike, NaiveDate, Utc};
use futures_util::stream::{self, Stream};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use crate::v2::finance_routes::{
    enforce_tenant_read, open_synced_books_workspace, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, authenticate_user, authorized_tenant_slugs,
    created_v2, map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

fn default_company_code() -> String {
    "US01".to_string()
}

fn default_business_profile() -> BusinessProfile {
    BusinessProfile::SmbGeneral
}

fn default_currency() -> Currency {
    Currency::USD
}

fn default_fiscal_year_start_month() -> u8 {
    1
}

#[derive(Debug, Deserialize)]
struct CreateTenantRequest {
    #[serde(alias = "tenant_id")]
    slug: String,
    legal_name: String,
    #[serde(default = "default_company_code")]
    company_code: String,
    #[serde(default = "default_business_profile", alias = "coa_template")]
    business_profile: BusinessProfile,
    #[serde(default = "default_currency", alias = "functional_currency")]
    currency: Currency,
    #[serde(default = "default_fiscal_year_start_month")]
    fiscal_year_start_month: u8,
    #[serde(default)]
    country_iso2: String,
}

#[derive(Debug, Serialize)]
struct TenantSummaryView {
    slug: String,
    business_profile: Option<String>,
    schema_version: u32,
    last_seq: u64,
    event_count: u64,
    companies: Vec<CompanyCode>,
    wal_mode: bool,
    reader_pool_size: usize,
}

fn scrub_health_stats(mut stats: TenantHealthStats) -> TenantHealthStats {
    stats.db_path = None;
    stats
}

/// `GET /api/v2/tenants` — lists ONLY the tenants the authenticated user has membership in.
///
/// Never leaks unauthorized tenants, EINs, addresses, or host filesystem paths.
pub async fn list_tenants(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    let slugs = authorized_tenant_slugs(&state, &auth_user)?;

    let mut items = Vec::with_capacity(slugs.len());
    for slug in slugs {
        let Ok(db) = state.open_tenant(&slug) else {
            continue;
        };
        let Ok(stats) = db.health_stats() else {
            continue;
        };
        items.push(TenantSummaryView {
            slug,
            business_profile: stats.business_profile,
            schema_version: stats.schema_version,
            last_seq: stats.last_seq,
            event_count: stats.event_count,
            companies: stats.companies,
            wal_mode: stats.wal_mode,
            reader_pool_size: stats.reader_pool_size,
        });
    }

    ok_v2(json!({
        "tenants": items,
    }))
}

/// `POST /api/v2/tenants` — provisions an isolated `<slug>/workspace.sqlite` vault, initializes
/// master schema, seeds the industry Chart of Accounts template, creates the initial
/// `CompanyRecord`, and grants the creator `Role::Admin` membership.
pub async fn create_tenant(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if auth_user.is_agent || auth_user.pinned_tenant.is_some() {
        return Err(ApiV2Err::forbidden(
            "creating tenants requires a human session or loopback token",
        ));
    }

    let req: CreateTenantRequest = parse_json_body(&body)?;
    let slug = req.slug.trim().to_string();
    validate_tenant_slug(&slug).map_err(map_erp_err_v2)?;

    let legal_name = req.legal_name.trim().to_string();
    if legal_name.is_empty() {
        return Err(ApiV2Err::validation("legal_name must not be empty"));
    }
    let company_code = req.company_code.trim().to_string();
    if company_code.is_empty() {
        return Err(ApiV2Err::validation("company_code must not be empty"));
    }
    if !(1..=12).contains(&req.fiscal_year_start_month) {
        return Err(ApiV2Err::validation(
            "fiscal_year_start_month must be between 1 and 12",
        ));
    }

    let db = state
        .tenants
        .create_tenant(&slug, Some(req.business_profile.as_str()))
        .map_err(map_erp_err_v2)?;

    let company_record = CompanyRecord {
        company_code: CompanyCode::new(&company_code),
        legal_name: legal_name.clone(),
        business_profile: req.business_profile,
        base_currency: req.currency,
        fiscal_year_start_month: req.fiscal_year_start_month,
        tax_id: String::new(),
        street: String::new(),
        city: String::new(),
        state: String::new(),
        postal_code: String::new(),
        country_iso2: req.country_iso2.trim().to_string(),
        phone: None,
        email: None,
        website: None,
        remit_to_note: None,
        logo_base64: None,
        show_barcode: false,
        multi_entity_group_id: None,
    };

    let (stored_company, seeded_accounts) = db
        .with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let accounts =
                MasterStore::seed_coa_for_profile(tx, &company_code, req.business_profile)?;
            let company = MasterStore::create(tx, &company_record)?;
            Ok((company, accounts))
        })
        .map_err(map_erp_err_v2)?;

    state.mark_master_initialized(&slug);

    // Record canonical company.created event so O(1) proj_meta.known_companies and proj_companies
    // reflect the provisioned company immediately without table scans.
    let company_ev = EventEnvelope::new(
        company_code.clone(),
        None,
        auth_user.user.user_id.clone(),
        "bomcad-server-v2",
        "company",
        company_code.clone(),
        "company.created",
        json!({
            "tenant_slug": slug,
            "company_code": company_code,
            "legal_name": legal_name,
            "functional_currency": req.currency.as_str(),
            "business_profile": req.business_profile.as_str(),
        }),
    );
    let _ = db.append(&[company_ev]).map_err(map_erp_err_v2)?;

    state
        .auth
        .grant_membership(
            &auth_user.user.user_id,
            &slug,
            vec![Role::Admin],
            vec![],
            vec![],
        )
        .map_err(map_erp_err_v2)?;

    let health = scrub_health_stats(db.health_stats().map_err(map_erp_err_v2)?);

    created_v2(json!({
        "slug": slug,
        "company": stored_company,
        "coa_accounts_seeded": seeded_accounts.len(),
        "health": health,
    }))
}

/// `GET /api/v2/tenants/{tenant}` — returns O(1) `TenantHealthStats` with `db_path` scrubbed to `None`.
pub async fn get_tenant(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
) -> ApiV2Result {
    let _principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state.open_tenant(&tenant).map_err(map_erp_err_v2)?;
    let stats = scrub_health_stats(db.health_stats().map_err(map_erp_err_v2)?);
    ok_v2(stats)
}

#[derive(Debug, Default, Deserialize)]
pub struct TenantOverviewQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/overview` — single-call live executive overview combining
/// `TenantDb::health_stats`, live `MasterStore` counts, `ProposalBus` pending count, active PM
/// breakdowns, and live Books cash/AR/AP financial summary.
pub async fn get_tenant_overview(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    Query(query): Query<TenantOverviewQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let as_of = match query
        .as_of
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
            ApiV2Err::validation(format!("invalid as_of date '{raw}'; expected YYYY-MM-DD"))
        })?,
        None => Utc::now().date_naive(),
    };
    let ytd_start = NaiveDate::from_ymd_opt(as_of.year(), 1, 1).unwrap_or(as_of);

    let health = scrub_health_stats(db.health_stats().map_err(map_erp_err_v2)?);

    let (master_counts, accounts_count) = db
        .with_reader(|conn| {
            let counts = MasterStore::count_by_kind(conn, Some(company.as_str()), false)?;
            let mapped: BTreeMap<String, u64> = counts
                .into_iter()
                .map(|(k, v)| (k.as_str().to_string(), v))
                .collect();
            let accts = MasterStore::list_accounts(conn, company.as_str(), false)?.len() as u64;
            Ok((mapped, accts))
        })
        .map_err(map_erp_err_v2)?;

    let pending_proposals = db
        .query_proposals(&company, Some("pending"))
        .map_err(map_erp_err_v2)?;
    let all_proposals = db.query_proposals(&company, None).map_err(map_erp_err_v2)?;
    let mut pending_by_area: BTreeMap<String, u64> = BTreeMap::new();
    for p in &pending_proposals {
        *pending_by_area.entry(p.area.clone()).or_insert(0) += 1;
    }

    let active_outages = db
        .query_pm_outages(&company, None, true)
        .map_err(map_erp_err_v2)?;
    let visible_active_outages: usize = active_outages
        .iter()
        .filter(|o| {
            o.plant.trim().is_empty()
                || principal
                    .actor
                    .can_access_scope(&company, Some(&bomcad_erp_core::PlantId::new(&o.plant)))
        })
        .count();

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let books_accounts = list_accounts(&ws, as_of).map_err(map_erp_err_v2)?;
    let cash_balance: Decimal = books_accounts
        .iter()
        .filter(|a| matches!(a.role, AccountRole::Bank | AccountRole::ProcessorClearing))
        .map(|a| a.balance)
        .sum();
    let ar_report = list_customer_invoices(&ws, as_of).map_err(map_erp_err_v2)?;
    let ap_report = list_vendor_bills(&ws, as_of).map_err(map_erp_err_v2)?;
    let statements = financial_statements(&ws, ytd_start, as_of, AccountingBasis::Accrual)
        .map_err(map_erp_err_v2)?;

    let open_invoice_count = ar_report
        .invoices
        .iter()
        .filter(|i| i.open_amount > Decimal::ZERO)
        .count();
    let open_bill_count = ap_report
        .bills
        .iter()
        .filter(|b| b.open_amount > Decimal::ZERO)
        .count();

    ok_v2(json!({
        "tenant": tenant,
        "company": company.as_str(),
        "as_of": as_of.to_string(),
        "health": health,
        "master_counts": master_counts,
        "coa_accounts_count": accounts_count,
        "proposals": {
            "pending_count": pending_proposals.len(),
            "total_count": all_proposals.len(),
            "pending_by_area": pending_by_area,
        },
        "maintenance": {
            "active_breakdowns_count": visible_active_outages,
        },
        "books": {
            "currency": ws.currency().as_str(),
            "cash_balance": cash_balance.to_string(),
            "checking_balance": statements.checking_balance.to_string(),
            "processor_balance": statements.processor_balance.to_string(),
            "ar_open_total": ar_report.total_open_invoices.to_string(),
            "ar_overdue_total": ar_report.total_overdue_invoices.to_string(),
            "ar_open_invoice_count": open_invoice_count,
            "ap_open_total": ap_report.total_open_bills.to_string(),
            "ap_overdue_total": ap_report.total_overdue_bills.to_string(),
            "ap_open_bill_count": open_bill_count,
            "total_assets": statements.balance_sheet.total_assets.to_string(),
            "total_liabilities": statements.balance_sheet.total_liabilities.to_string(),
            "total_equity": statements.balance_sheet.total_equity.to_string(),
            "ytd_net_income": statements.income_statement.net_income.to_string(),
            "ledger_balanced": statements.ledger_imbalance.is_zero(),
        },
    }))
}

/// `GET /api/v2/tenants/{tenant}/backup` — streams a SHA-256 verified portable `.tar.gz` backup
/// of ONLY the authorized tenant.
pub async fn download_tenant_backup(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
) -> Result<Response, ApiV2Err> {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent
        || !principal.actor.roles.contains(&Role::Admin)
        || !principal.actor.allowed_companies.is_empty()
        || !principal.actor.allowed_plants.is_empty()
    {
        return Err(ApiV2Err::forbidden(
            "downloading a full tenant backup requires unrestricted tenant Admin privileges",
        ));
    }

    let tmp_dir = tempfile::tempdir()
        .map_err(|_| ApiV2Err::internal("failed creating backup staging directory"))?;
    let archive_path = tmp_dir.path().join(format!("{tenant}-backup.tar.gz"));

    let report = state
        .tenants
        .backup_tenant(&tenant, &archive_path)
        .map_err(map_erp_err_v2)?;
    let archive_bytes = fs::read(&archive_path)
        .map_err(|_| ApiV2Err::internal("failed reading generated tenant backup archive"))?;

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{tenant}-backup.tar.gz\""))
    {
        resp_headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    if let Ok(sha_val) = HeaderValue::from_str(&report.archive_sha256) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha_val);
    }

    Ok((StatusCode::OK, resp_headers, archive_bytes).into_response())
}

/// `GET /api/v2/tenants/{tenant}/stream` — per-tenant live SSE notification stream.
pub async fn stream_tenant_events(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiV2Err> {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }

    let db = state.open_tenant(&tenant).map_err(map_erp_err_v2)?;
    let last_seq = db.latest_seq().unwrap_or(0);
    let rx = state.subscribe_tenant_sse(&tenant);

    let init = Event::default().event("connected").data(
        json!({
            "tenant": tenant,
            "last_seq": last_seq,
        })
        .to_string(),
    );
    let initial_stream = stream::once(async move { Ok::<Event, Infallible>(init) });

    let actor = principal.actor;
    let live_stream = stream::unfold((rx, actor), |(mut rx, actor)| async move {
        loop {
            match rx.recv().await {
                Ok(payload) => {
                    if let Some(co) = payload.get("company").and_then(Value::as_str)
                        && !co.trim().is_empty()
                        && !actor.can_access_scope(&CompanyCode::new(co), None)
                    {
                        continue;
                    }
                    let event_name = payload
                        .get("event")
                        .and_then(Value::as_str)
                        .unwrap_or("tenant_event")
                        .to_string();
                    let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
                    let ev = Event::default().event(event_name).data(data);
                    return Some((Ok::<Event, Infallible>(ev), (rx, actor)));
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    });

    let combined = futures_util::StreamExt::chain(initial_stream, live_stream);
    Ok(Sse::new(combined).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}
