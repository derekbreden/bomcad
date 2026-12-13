//! Multi-tenant vault lifecycle, O(1) health inspection, portable `.tar.gz` backup streaming,
//! and per-tenant live SSE stream routes under `/api/v2/tenants`.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fs;
use std::str::FromStr;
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
use bomcad_erp_core::{CompanyCode, Currency, EventEnvelope, EventStore, Permission, PlantId, Role};
use bomcad_ledger::{RemnantLedger, RemnantStatus};
use bomcad_master::{
    BusinessProfile, CompanyRecord, ItemRecord, ListQuery, MasterStore, PlannedOrderRecord,
    PlannedOrderStatus, PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_platform_db::{TenantHealthStats, validate_tenant_slug};
use bomcad_quality::QualityEngine;
use chrono::{Datelike, NaiveDate, Utc};
use futures_util::stream::{self, Stream};
use rusqlite::OptionalExtension;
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
    legal_name: Option<String>,
    business_profile: Option<String>,
    has_hana_sandbox: bool,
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
        let (legal_name, company_profile, has_hana_sandbox): (Option<String>, Option<String>, bool) =
            db.with_reader(|conn| {
                let has_hana_tbl: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'hana_sandbox_runs')",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|v| v != 0)
                    .unwrap_or(false);
                let has_hana = if has_hana_tbl {
                    conn.query_row("SELECT EXISTS(SELECT 1 FROM hana_sandbox_runs)", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map(|v| v != 0)
                    .unwrap_or(false)
                } else {
                    false
                };

                let has_master: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'master_entities')",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|v| v != 0)
                    .unwrap_or(false);
                if has_master
                    && let Ok(page) = MasterStore::list::<CompanyRecord>(
                        conn,
                        &ListQuery {
                            include_archived: false,
                            limit: Some(1),
                            ..Default::default()
                        },
                    )
                    && let Some(first) = page.items.into_iter().next()
                {
                    let name = first.data.legal_name.trim().to_string();
                    return Ok((
                        (!name.is_empty()).then_some(name),
                        Some(first.data.business_profile.as_str().to_string()),
                        has_hana,
                    ));
                }

                let row: Option<(String, String)> = conn
                    .query_row(
                        "SELECT legal_name, profile FROM proj_companies ORDER BY company_code ASC LIMIT 1",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Ok(match row {
                    Some((ln, prof)) => (
                        (!ln.trim().is_empty()).then(|| ln.trim().to_string()),
                        (!prof.trim().is_empty()).then(|| prof.trim().to_string()),
                        has_hana,
                    ),
                    None => (None, None, has_hana),
                })
            })
            .unwrap_or((None, None, false));

        let business_profile = stats
            .business_profile
            .filter(|s| !s.trim().is_empty())
            .or(company_profile);

        items.push(TenantSummaryView {
            slug,
            legal_name,
            business_profile,
            has_hana_sandbox,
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
        .query_proposals(&company, Some("pending_approval"))
        .map_err(map_erp_err_v2)?;
    let verified_proposals_count = pending_proposals
        .iter()
        .filter(|p| p.verification_passed)
        .count();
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
                    .can_access_scope(&company, Some(&PlantId::new(&o.plant)))
        })
        .count();

    // Live bar-stock remnants count (available remnants scoped to actor).
    let remnant_ledger =
        RemnantLedger::project_from_store(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let remnant_count = remnant_ledger
        .all()
        .filter(|r| {
            r.status == RemnantStatus::Available
                && r.remaining_length_in > Decimal::ZERO
                && principal.actor.can_access_scope(&r.company, Some(&r.plant))
        })
        .count();

    // Live Quality CoC readiness check across active/shippable work orders.
    let mut qm_engine = QualityEngine::new("v2-overview");
    qm_engine
        .replay_from_store(db.as_ref(), Some(&company))
        .map_err(map_erp_err_v2)?;

    let co_query = ListQuery {
        company: Some(company.as_str().to_string()),
        include_archived: false,
        limit: Some(1_000),
        ..Default::default()
    };
    let (work_orders, purchase_orders, sales_orders, planned_orders, items) = db
        .with_reader(|conn| {
            let wos = MasterStore::list::<WorkOrderRecord>(conn, &co_query)?.items;
            let pos = MasterStore::list::<PurchaseOrderRecord>(conn, &co_query)?.items;
            let sos = MasterStore::list::<SalesOrderRecord>(conn, &co_query)?.items;
            let plos = MasterStore::list::<PlannedOrderRecord>(conn, &co_query)?.items;
            let its = MasterStore::list::<ItemRecord>(conn, &co_query)?.items;
            Ok((wos, pos, sos, plos, its))
        })
        .map_err(map_erp_err_v2)?;

    let coc_blocked_count = work_orders
        .iter()
        .filter(|wo| {
            matches!(
                wo.data.status,
                WorkOrderStatus::Released
                    | WorkOrderStatus::InProgress
                    | WorkOrderStatus::OnHold
                    | WorkOrderStatus::Completed
            ) && principal
                .actor
                .can_access_scope(&company, Some(&wo.data.plant_id))
        })
        .filter(|wo| qm_engine.validate_coc_readiness(&wo.data.id).is_err())
        .count();

    // Live MD07 MRP exception count (past-due open orders + stock below safety/reorder point,
    // excluding explicitly resolved triage entries).
    let mut raw_md07_exceptions: usize = 0;
    for wo in &work_orders {
        if matches!(
            wo.data.status,
            WorkOrderStatus::Planned
                | WorkOrderStatus::Released
                | WorkOrderStatus::InProgress
                | WorkOrderStatus::OnHold
        ) && wo.data.due_date < as_of
            && principal
                .actor
                .can_access_scope(&company, Some(&wo.data.plant_id))
        {
            raw_md07_exceptions += 1;
        }
    }
    for po in &purchase_orders {
        if matches!(
            po.data.status,
            PurchaseOrderStatus::Draft
                | PurchaseOrderStatus::Issued
                | PurchaseOrderStatus::PartiallyReceived
        ) && po.data.expected_date.is_some_and(|d| d < as_of)
            && principal
                .actor
                .can_access_scope(&company, Some(&po.data.plant_id))
        {
            raw_md07_exceptions += 1;
        }
    }
    for so in &sales_orders {
        if matches!(
            so.data.status,
            SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
                | SalesOrderStatus::PartiallyShipped
        ) && so.data.requested_date.is_some_and(|d| d < as_of)
            && principal
                .actor
                .can_access_scope(&company, Some(&so.data.plant_id))
        {
            raw_md07_exceptions += 1;
        }
    }
    for plo in &planned_orders {
        if matches!(
            plo.data.status,
            PlannedOrderStatus::Planned | PlannedOrderStatus::Firmed
        ) && (plo.data.start_date < as_of || plo.data.due_date < as_of)
            && principal
                .actor
                .can_access_scope(&company, Some(&plo.data.plant_id))
        {
            raw_md07_exceptions += 1;
        }
    }

    let stock_rows = db
        .query_stock_positions(&company, None, None)
        .map_err(map_erp_err_v2)?;
    let mut unrestricted_by_plant_part: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for row in &stock_rows {
        let bucket_low = row.bucket.trim().to_ascii_lowercase();
        if bucket_low == "unrestricted" || bucket_low.contains("unrestricted") {
            let qty = Decimal::from_str(row.qty_str.trim()).unwrap_or(Decimal::ZERO);
            *unrestricted_by_plant_part
                .entry((row.plant.clone(), row.part_id.clone()))
                .or_insert(Decimal::ZERO) += qty;
        }
    }
    for item in &items {
        for (plant_id, mrp) in &item.data.plant_mrp {
            let pid = PlantId::new(plant_id);
            if !principal.actor.can_access_scope(&company, Some(&pid)) {
                continue;
            }
            let threshold = mrp
                .reorder_point
                .unwrap_or(Decimal::ZERO)
                .max(mrp.safety_stock);
            if threshold > Decimal::ZERO {
                let on_hand = unrestricted_by_plant_part
                    .get(&(plant_id.clone(), item.data.id.as_str().to_string()))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                if on_hand < threshold {
                    raw_md07_exceptions += 1;
                }
            }
        }
    }
    let resolved_triage_count = db
        .list_mrp_exception_triage(&company)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.status.eq_ignore_ascii_case("resolved"))
        .count();
    let md07_exceptions = raw_md07_exceptions.saturating_sub(resolved_triage_count);

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let books_accounts = list_accounts(&ws, as_of).map_err(map_erp_err_v2)?;
    let cash_balance: Decimal = books_accounts
        .iter()
        .filter(|a| matches!(a.role, AccountRole::Bank | AccountRole::ProcessorClearing))
        .map(|a| a.balance)
        .sum();
    let credit_card_balance: Decimal = books_accounts
        .iter()
        .filter(|a| matches!(a.role, AccountRole::CreditCard))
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

    let books_json = json!({
        "currency": ws.currency().as_str(),
        "cash_balance": cash_balance.to_string(),
        "checking_balance": statements.checking_balance.to_string(),
        "processor_balance": statements.processor_balance.to_string(),
        "credit_card_balance": credit_card_balance.to_string(),
        "ar_open_total": ar_report.total_open_invoices.to_string(),
        "ar_balance": ar_report.total_open_invoices.to_string(),
        "ar_overdue_total": ar_report.total_overdue_invoices.to_string(),
        "ar_open_invoice_count": open_invoice_count,
        "open_invoices_count": open_invoice_count,
        "ap_open_total": ap_report.total_open_bills.to_string(),
        "ap_balance": ap_report.total_open_bills.to_string(),
        "ap_overdue_total": ap_report.total_overdue_bills.to_string(),
        "ap_open_bill_count": open_bill_count,
        "open_bills_count": open_bill_count,
        "total_assets": statements.balance_sheet.total_assets.to_string(),
        "total_liabilities": statements.balance_sheet.total_liabilities.to_string(),
        "total_equity": statements.balance_sheet.total_equity.to_string(),
        "ytd_net_income": statements.income_statement.net_income.to_string(),
        "ledger_balanced": statements.ledger_imbalance.is_zero(),
    });

    let mut overview = serde_json::Map::new();
    overview.insert("tenant".to_string(), json!(tenant));
    overview.insert("company".to_string(), json!(company.as_str()));
    overview.insert("as_of".to_string(), json!(as_of.to_string()));
    overview.insert("health".to_string(), json!(health));
    overview.insert("master_counts".to_string(), json!(master_counts));
    overview.insert("coa_accounts_count".to_string(), json!(accounts_count));
    // Top-level compatibility fields (C11)
    overview.insert("pending_proposals".to_string(), json!(pending_proposals.len()));
    overview.insert("verified_proposals".to_string(), json!(verified_proposals_count));
    overview.insert("coc_blocked_count".to_string(), json!(coc_blocked_count));
    overview.insert("md07_exceptions".to_string(), json!(md07_exceptions));
    overview.insert("remnant_count".to_string(), json!(remnant_count));
    overview.insert("pm_outages".to_string(), json!(visible_active_outages));
    overview.insert(
        "credit_card_balance".to_string(),
        json!(credit_card_balance.to_string()),
    );
    overview.insert(
        "checking_cash".to_string(),
        json!(statements.checking_balance.to_string()),
    );
    overview.insert(
        "accounts_receivable".to_string(),
        json!(ar_report.total_open_invoices.to_string()),
    );
    overview.insert(
        "accounts_payable".to_string(),
        json!(ap_report.total_open_bills.to_string()),
    );
    overview.insert(
        "net_income".to_string(),
        json!(statements.income_statement.net_income.to_string()),
    );
    overview.insert("open_invoices".to_string(), json!(open_invoice_count));
    overview.insert("open_bills".to_string(), json!(open_bill_count));
    // Canonical nested objects (C11)
    overview.insert(
        "proposals".to_string(),
        json!({
            "pending_count": pending_proposals.len(),
            "verified_count": verified_proposals_count,
            "total_count": all_proposals.len(),
            "pending_by_area": pending_by_area,
        }),
    );
    overview.insert(
        "quality".to_string(),
        json!({ "coc_blocked_count": coc_blocked_count }),
    );
    overview.insert(
        "mrp".to_string(),
        json!({ "md07_exceptions": md07_exceptions }),
    );
    overview.insert(
        "inventory".to_string(),
        json!({ "remnant_count": remnant_count }),
    );
    overview.insert(
        "maintenance".to_string(),
        json!({ "active_breakdowns_count": visible_active_outages }),
    );
    overview.insert("books".to_string(), books_json);

    ok_v2(Value::Object(overview))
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
    // Start lightweight SQLite `PRAGMA data_version` watcher so out-of-process MCP writes
    // immediately emit `tenant.updated` events to this connected browser stream.
    state.ensure_tenant_db_watcher(&tenant);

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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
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
    async fn list_tenants_and_overview_expose_legal_name_pending_approval_and_c11_metrics() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "ridgeway-cnc",
                "company_code": "RWG1",
                "legal_name": "Ridgeway Precision CNC LLC",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // 1. GET /api/v2/tenants exposes legal_name + business_profile
        let (st_list, list_json) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_json}");
        let t0 = &list_json["data"]["tenants"][0];
        assert_eq!(t0["slug"], "ridgeway-cnc");
        assert_eq!(t0["legal_name"], "Ridgeway Precision CNC LLC");
        assert_eq!(t0["business_profile"], "cnc_job_shop");

        // 2. Stage a pending_approval proposal directly into TenantDb + create an uninspected released WO
        let db = state.open_tenant_for_master("ridgeway-cnc").unwrap();
        let prop_ev = EventEnvelope::new(
            "RWG1",
            None,
            "agent-1",
            "test-writer",
            "proposal",
            "PROP-OV-1",
            "proposal.created",
            json!({
                "proposal_id": "PROP-OV-1",
                "area": "books",
                "kind": "journal",
                "status": "pending_approval",
                "proposed_by": "agent-1",
                "verification_passed": true
            }),
        );
        db.append(&[prop_ev]).unwrap();

        let (st_wo, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ridgeway-cnc/master/work-orders",
            &owner_tok,
            Some(&json!({
                "id": "WO-COC-1",
                "company": "RWG1",
                "plant_id": "US-01",
                "item_id": "SHAFT-1",
                "revision": "A",
                "qty_ordered": "10",
                "start_date": "2026-05-01",
                "due_date": "2026-05-10",
                "status": "released"
            })),
        )
        .await;
        assert_eq!(st_wo, StatusCode::CREATED);

        // 3. GET /overview reflects accurate pending_approval count (1), coc_blocked_count (1),
        //    overdue md07_exceptions (1), and both nested + top-level C11 compat keys!
        let (st_ov, ov) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ridgeway-cnc/overview?company=RWG1&as_of=2026-06-30",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_ov, StatusCode::OK, "{ov}");
        assert_eq!(ov["data"]["proposals"]["pending_count"], 1);
        assert_eq!(ov["data"]["pending_proposals"], 1);
        assert_eq!(ov["data"]["quality"]["coc_blocked_count"], 1);
        assert_eq!(ov["data"]["coc_blocked_count"], 1);
        assert_eq!(ov["data"]["mrp"]["md07_exceptions"], 1);
        assert_eq!(ov["data"]["md07_exceptions"], 1);
        assert_eq!(ov["data"]["inventory"]["remnant_count"], 0);
        assert_eq!(ov["data"]["remnant_count"], 0);
        assert!(ov["data"]["books"]["credit_card_balance"].is_string());
        assert!(ov["data"]["credit_card_balance"].is_string());
        assert!(ov["data"]["books"]["ar_balance"].is_string());
        assert!(ov["data"]["books"]["ap_balance"].is_string());
        assert_eq!(ov["data"]["books"]["open_invoices_count"], 0);
        assert_eq!(ov["data"]["books"]["open_bills_count"], 0);
    }
}
