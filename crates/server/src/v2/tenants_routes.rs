//! Multi-tenant vault lifecycle, O(1) health inspection, portable `.tar.gz` backup streaming,
//! and per-tenant live SSE stream routes under `/api/v2/tenants`.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use bomcad_books::{
    AccountRole, AccountingBasis, ActionSignOff, CreateInvoiceRequest, CreateInvoiceV2Request,
    DepreciationMethod, FuelKind, GrainBinDepositRequest, ImportStatementRequest,
    InvoiceLineInput, InvoiceLineV2, LivestockClass, LoanKind, ManualJournalLineV2Input,
    OpeningBalanceLine, OpeningBalanceRequest, PayBillRequest, PaymentFrequency,
    PostManualJournalV2Request, RawStatementLine, RecordBillV2Request,
    RecordCustomerPaymentRequest, RecordFuelPurchaseRequest, RecordGrainScaleTicketRequest,
    RecordLoanPaymentRequest, RecordPatronageDividendRequest, RecordRouteVisitRequest,
    RegisterFixedAssetV2Request, RegisterLoanRequest, RouteCadence, RouteLineItem,
    ServiceProperty, SetEnterpriseAcresRequest, StatementFormat, StatementSignConvention,
    UpsertRecurringRouteRequest, UpsertServiceCustomerRequest, VisitStatus,
    create_customer_invoice, financial_statements, import_statement, list_accounts,
    list_customer_invoices, list_vendor_bills, pay_vendor_bill, post_manual_journal_v2,
    record_customer_payment, record_fuel_purchase, record_grain_bin_deposit,
    record_grain_scale_ticket, record_loan_payment, record_opening_balances,
    record_patronage_dividend, record_route_visit, record_vendor_bill, register_fixed_asset_v2,
    register_loan, set_enterprise_acres, upsert_recurring_route, upsert_service_customer,
};
use bomcad_configurator::{Axis, box_solid, cylinder_solid, finalize_scene};
use bomcad_copilots::{ProposalBus, StageProposalRequest, VerificationContext};
use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    AccountCode, Actor, BinId, BusinessCalendar, CompanyCode, Currency, CustomerId, DimensionTags,
    EventEnvelope, EventStore, LotId, PartId, Permission, PlantId, Qty, Revision, Role,
    StorageLocation, Unit, VendorId,
};
use bomcad_ledger::{
    CrossSection, InventoryClass, LedgerPolicy, LedgerService, MovementRequest,
    PartValuationConfig, ReceiveBarRequest, RemnantLedger, RemnantService, RemnantStatus,
    ValuationMethod,
};
use bomcad_master::{
    AbcClass, BomLineRecord, BomRecord, BusinessProfile, CompanyRecord, CustomerRecord,
    Form1099Type, ItemKind, ItemRecord, ListQuery, MasterStore, MrpLotSizing, MrpType,
    PlannedOrderKind, PlannedOrderRecord, PlannedOrderStatus, PlanningStrategy, PlantMrpSettings,
    PlantRecord, PoLineRecord, PostalAddress, PurchaseOrderRecord, PurchaseOrderStatus,
    RecurringCadence, RecurringScheduleKind, RecurringScheduleRecord, RoutingOpRecord,
    RoutingRecord, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus, ServiceItemRecord,
    ServiceRateKind, SpecialProcurement, UomConversion, VendorRecord, WarehouseBinRecord,
    WorkCenterRecord, WorkOrderComponentRecord, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::{FilePdmFieldsUpdate, TenantDb, TenantHealthStats, validate_tenant_slug};
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_quality::{
    Characteristic, CharacteristicKind, GaugeRecord, InspectionPlan, InspectionPlanId,
    InspectionStage, QualityEngine,
};
use bomcad_sales::{SalesOrder, SalesOrderLine};
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use futures_util::stream::{self, Stream};
use rusqlite::{OptionalExtension, params};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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

fn default_currency() -> Currency {
    Currency::USD
}

fn default_fiscal_year_start_month() -> u8 {
    1
}

fn parse_business_profile_flex(raw: &str) -> Result<BusinessProfile, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ag_farm" | "farm" | "agriculture" | "farming" | "ranch" | "orchard" | "schedule_f" => {
            Ok(BusinessProfile::AgFarm)
        }
        "local_service" | "service" | "trades" | "field_service" | "lawn_care" | "schedule_c" => {
            Ok(BusinessProfile::LocalService)
        }
        "smb_general" | "smb" | "general" | "general_smb" => Ok(BusinessProfile::SmbGeneral),
        "hardware_d2c" | "hardware" | "d2c" | "electronics" => Ok(BusinessProfile::HardwareD2c),
        "cnc_job_shop" | "cnc" | "job_shop" | "machine_shop" => Ok(BusinessProfile::CncJobShop),
        "enterprise_mfg" | "manufacturing" | "enterprise" | "mfg" => {
            Ok(BusinessProfile::EnterpriseMfg)
        }
        other => other.parse::<BusinessProfile>().map_err(|_| {
            ApiV2Err::validation(format!(
                "unsupported business_profile / industry '{other}'; expected one of ag_farm, local_service, smb_general, hardware_d2c, cnc_job_shop, enterprise_mfg"
            ))
        }),
    }
}

fn default_accounting_basis_for_profile(profile: BusinessProfile) -> AccountingBasis {
    match profile {
        BusinessProfile::AgFarm => AccountingBasis::Cash,
        _ => AccountingBasis::Accrual,
    }
}

fn accounting_basis_label(basis: AccountingBasis) -> &'static str {
    match basis {
        AccountingBasis::Cash => "cash",
        AccountingBasis::Accrual => "accrual",
    }
}

fn default_area_for_profile(profile: BusinessProfile) -> &'static str {
    match profile {
        BusinessProfile::AgFarm
        | BusinessProfile::LocalService
        | BusinessProfile::SmbGeneral => "books",
        BusinessProfile::HardwareD2c
        | BusinessProfile::CncJobShop
        | BusinessProfile::EnterpriseMfg => "engineering",
    }
}

fn parse_optional_basis(raw: Option<&str>) -> Result<Option<AccountingBasis>, ApiV2Err> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "cash" => Ok(Some(AccountingBasis::Cash)),
            "accrual" => Ok(Some(AccountingBasis::Accrual)),
            other => Err(ApiV2Err::validation(format!(
                "invalid accounting_basis '{other}'; expected 'cash' or 'accrual'"
            ))),
        },
    }
}

#[derive(Debug, Deserialize)]
struct CreateTenantRequest {
    #[serde(alias = "tenant_id")]
    slug: String,
    legal_name: String,
    #[serde(default = "default_company_code")]
    company_code: String,
    #[serde(default, alias = "coa_template", alias = "profile")]
    business_profile: Option<String>,
    #[serde(default)]
    industry: Option<String>,
    #[serde(default)]
    accounting_basis: Option<String>,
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
    accounting_basis: String,
    default_area: String,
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
        let parsed_profile = business_profile
            .as_deref()
            .and_then(|raw| parse_business_profile_flex(raw).ok())
            .unwrap_or(BusinessProfile::SmbGeneral);

        items.push(TenantSummaryView {
            slug,
            legal_name,
            business_profile,
            accounting_basis: accounting_basis_label(default_accounting_basis_for_profile(
                parsed_profile,
            ))
            .to_string(),
            default_area: default_area_for_profile(parsed_profile).to_string(),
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

    let resolved_profile = match req
        .business_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            req.industry
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        }) {
        Some(raw) => parse_business_profile_flex(raw)?,
        None => BusinessProfile::SmbGeneral,
    };
    let resolved_basis = parse_optional_basis(req.accounting_basis.as_deref())?
        .unwrap_or_else(|| default_accounting_basis_for_profile(resolved_profile));
    let default_area = default_area_for_profile(resolved_profile);

    let db = state
        .tenants
        .create_tenant(&slug, Some(resolved_profile.as_str()))
        .map_err(map_erp_err_v2)?;

    let company_record = CompanyRecord {
        company_code: CompanyCode::new(&company_code),
        legal_name: legal_name.clone(),
        business_profile: resolved_profile,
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
                MasterStore::seed_coa_for_profile(tx, &company_code, resolved_profile)?;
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
            "business_profile": resolved_profile.as_str(),
            "accounting_basis": accounting_basis_label(resolved_basis),
            "default_area": default_area,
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
        "business_profile": resolved_profile.as_str(),
        "coa_template": resolved_profile.as_str(),
        "accounting_basis": accounting_basis_label(resolved_basis),
        "default_area": default_area,
        "company": stored_company,
        "coa_accounts_seeded": seeded_accounts.len(),
        "health": health,
    }))
}

const SAMPLE_SEEDER_WRITER: &str = "bomcad-sample-seeder";

#[derive(Debug, Deserialize)]
struct SeedSampleTenantRequest {
    #[serde(alias = "business_profile", alias = "profile")]
    sample: String,
    #[serde(default, alias = "tenant_id")]
    slug: Option<String>,
    #[serde(default)]
    legal_name: Option<String>,
    #[serde(default)]
    reuse_existing: bool,
}

#[derive(Debug, Clone, Copy)]
struct SampleWorkspaceSpec {
    sample_key: &'static str,
    profile: BusinessProfile,
    default_slug: &'static str,
    default_legal_name: &'static str,
    company_code: &'static str,
    street: &'static str,
    city: &'static str,
    state: &'static str,
    postal_code: &'static str,
    country_iso2: &'static str,
}

fn resolve_sample_spec(raw: &str) -> Result<SampleWorkspaceSpec, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "hardware_d2c" => Ok(SampleWorkspaceSpec {
            sample_key: "hardware_d2c",
            profile: BusinessProfile::HardwareD2c,
            default_slug: "sunpulse-telemetry",
            default_legal_name: "Sunpulse Telemetry LLC",
            company_code: "SP01",
            street: "412 Industrial Pkwy Suite B",
            city: "Austin",
            state: "TX",
            postal_code: "78745",
            country_iso2: "US",
        }),
        "ag_farm" => Ok(SampleWorkspaceSpec {
            sample_key: "ag_farm",
            profile: BusinessProfile::AgFarm,
            default_slug: "cedar-ridge-orchard",
            default_legal_name: "Cedar Ridge Orchard & Cider Mill LLC",
            company_code: "CRO1",
            street: "1840 Peninsula Orchard Rd",
            city: "Traverse City",
            state: "MI",
            postal_code: "49686",
            country_iso2: "US",
        }),
        "cnc_job_shop" => Ok(SampleWorkspaceSpec {
            sample_key: "cnc_job_shop",
            profile: BusinessProfile::CncJobShop,
            default_slug: "redstone-precision",
            default_legal_name: "Redstone Precision CNC LLC",
            company_code: "RP01",
            street: "2210 Pewaukee Machine Way",
            city: "Waukesha",
            state: "WI",
            postal_code: "53188",
            country_iso2: "US",
        }),
        "local_service" => Ok(SampleWorkspaceSpec {
            sample_key: "local_service",
            profile: BusinessProfile::LocalService,
            default_slug: "sparkline-exterior",
            default_legal_name: "Sparkline Exterior Services LLC",
            company_code: "SE01",
            street: "640 Meadowbrook Yard Dr",
            city: "Madison",
            state: "WI",
            postal_code: "53711",
            country_iso2: "US",
        }),
        "enterprise_mfg" => Ok(SampleWorkspaceSpec {
            sample_key: "enterprise_mfg",
            profile: BusinessProfile::EnterpriseMfg,
            default_slug: "midwest-hydraulics",
            default_legal_name: "Midwest Hydraulic Controls Corp.",
            company_code: "MH01",
            street: "900 Harbor Industrial Blvd",
            city: "Milwaukee",
            state: "WI",
            postal_code: "53204",
            country_iso2: "US",
        }),
        other => Err(ApiV2Err::validation(format!(
            "unsupported sample workspace '{other}'; expected one of: hardware_d2c, ag_farm, cnc_job_shop, local_service, enterprise_mfg"
        ))),
    }
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid static decimal literal")
}

/// Returns a recent date clamped to the current calendar year so YTD statements always include it.
fn recent_ytd_date(today: NaiveDate, days_ago: i64) -> NaiveDate {
    let ytd_start = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
    (today - ChronoDuration::days(days_ago)).max(ytd_start)
}

#[derive(Debug, Clone, Serialize)]
struct SeededTenantFile {
    file_id: String,
    filename: String,
    sha256: String,
    size_bytes: i64,
    url: String,
    model_url: String,
    linked_entity_kind: Option<String>,
    linked_entity_id: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn persist_sample_file_with_mime(
    state: &V2State,
    tenant_slug: &str,
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    filename: &str,
    mime_type: &str,
    bytes: &[u8],
    linked_kind: Option<&str>,
    linked_id: Option<&str>,
) -> Result<SeededTenantFile, ApiV2Err> {
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let files_dir = state
        .tenants
        .tenant_dir(tenant_slug)
        .map_err(map_erp_err_v2)?
        .join("files");
    fs::create_dir_all(&files_dir)
        .map_err(|e| ApiV2Err::internal(format!("creating tenant files directory: {e}")))?;
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        fs::write(&blob_path, bytes)
            .map_err(|e| ApiV2Err::internal(format!("writing sample file blob: {e}")))?;
    }
    let storage_rel_path = format!("files/{sha256}");
    let seq = db
        .next_sequence(&format!("FILE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let file_id = format!("FILE-{seq:06}");
    let size_bytes = bytes.len() as i64;
    let now = Utc::now().to_rfc3339();
    let linked_kind_owned = linked_kind.map(ToOwned::to_owned);
    let linked_id_owned = linked_id.map(ToOwned::to_owned);

    db.with_writer_tx(|tx| {
        tx.execute(
            "INSERT INTO tenant_files (file_id, company, filename, mime_type, sha256, size_bytes,
                storage_rel_path, linked_entity_kind, linked_entity_id, uploaded_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                file_id,
                company.as_str(),
                filename,
                mime_type,
                sha256,
                size_bytes,
                storage_rel_path,
                linked_kind_owned,
                linked_id_owned,
                actor_id,
                now,
            ],
        )?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let url = format!("/api/v2/tenants/{tenant_slug}/files/{file_id}");
    let model_url = if mime_type == "application/pdf" {
        url.clone()
    } else {
        format!("/api/v2/tenants/{tenant_slug}/cad/models/{file_id}")
    };

    Ok(SeededTenantFile {
        url,
        model_url,
        file_id,
        filename: filename.to_string(),
        sha256,
        size_bytes,
        linked_entity_kind: linked_kind_owned,
        linked_entity_id: linked_id_owned,
    })
}

fn persist_sample_mesh_file(
    state: &V2State,
    tenant_slug: &str,
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    filename: &str,
    bytes: &[u8],
    linked_kind: Option<&str>,
    linked_id: Option<&str>,
) -> Result<SeededTenantFile, ApiV2Err> {
    persist_sample_file_with_mime(
        state,
        tenant_slug,
        db,
        company,
        actor_id,
        filename,
        "application/octet-stream",
        bytes,
        linked_kind,
        linked_id,
    )
}

fn list_seeded_files_meta(db: &TenantDb, tenant_slug: &str, company: &CompanyCode) -> Vec<Value> {
    db.with_reader(|conn| {
        let mut stmt = conn.prepare(
            "SELECT file_id, filename, mime_type, sha256, size_bytes, linked_entity_kind, linked_entity_id
             FROM tenant_files
             WHERE company = ?1
             ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![company.as_str()], |r| {
                let file_id: String = r.get(0)?;
                let filename: String = r.get(1)?;
                let mime_type: String = r.get(2)?;
                let sha256: String = r.get(3)?;
                let size_bytes: i64 = r.get(4)?;
                let linked_entity_kind: Option<String> = r.get(5)?;
                let linked_entity_id: Option<String> = r.get(6)?;
                let url = format!("/api/v2/tenants/{tenant_slug}/files/{file_id}");
                let model_url = if mime_type == "application/pdf" {
                    url.clone()
                } else {
                    format!("/api/v2/tenants/{tenant_slug}/cad/models/{file_id}")
                };
                Ok(json!({
                    "file_id": file_id,
                    "filename": filename,
                    "sha256": sha256,
                    "size_bytes": size_bytes,
                    "url": url,
                    "model_url": model_url,
                    "linked_entity_kind": linked_entity_kind,
                    "linked_entity_id": linked_entity_id,
                }))
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    })
    .unwrap_or_default()
}

fn build_procedural_mesh_bytes(sample_key: &str) -> Result<Vec<u8>, ApiV2Err> {
    let (solids, meta) = match sample_key {
        "hardware_d2c" => (
            vec![
                box_solid(
                    "SP-ENC-01_ASA_Enclosure",
                    [-55.0, -38.0, 0.0],
                    [55.0, 38.0, 42.0],
                    Some([0.22, 0.34, 0.48]),
                ),
                box_solid(
                    "SP-PCBA-01_LoRaWAN_Mainboard",
                    [-46.0, -30.0, 8.0],
                    [46.0, 30.0, 11.5],
                    Some([0.13, 0.52, 0.28]),
                ),
                box_solid(
                    "SP-CLAMP-01_6061_Mount_Clamp",
                    [-24.0, -48.0, -14.0],
                    [24.0, 48.0, 0.0],
                    Some([0.74, 0.77, 0.80]),
                ),
                cylinder_solid(
                    "SP-ANT-01_LoRa_Mast",
                    [34.0, 0.0, 68.0],
                    Axis::Z,
                    5.5,
                    52.0,
                    24,
                    Some([0.18, 0.19, 0.22]),
                ),
            ],
            json!({
                "assembly": "SP-UNIT-01",
                "title": "Ranch Water Monitor Assembly",
                "units": "mm",
            }),
        ),
        "cnc_job_shop" => (
            vec![
                box_solid(
                    "RP-MANIFOLD-01_Body_6061T6",
                    [-48.0, -32.0, 0.0],
                    [48.0, 32.0, 64.0],
                    Some([0.72, 0.76, 0.81]),
                ),
                box_solid(
                    "RP-MANIFOLD-01_Mounting_Flange",
                    [-58.0, -38.0, 0.0],
                    [58.0, 38.0, 10.0],
                    Some([0.62, 0.67, 0.73]),
                ),
                cylinder_solid(
                    "RP-MANIFOLD-01_Spool_Boss_A",
                    [-20.0, 0.0, 70.0],
                    Axis::Z,
                    14.5,
                    12.0,
                    24,
                    Some([0.82, 0.64, 0.24]),
                ),
                cylinder_solid(
                    "RP-MANIFOLD-01_Spool_Boss_B",
                    [20.0, 0.0, 70.0],
                    Axis::Z,
                    14.5,
                    12.0,
                    24,
                    Some([0.82, 0.64, 0.24]),
                ),
            ],
            json!({
                "assembly": "RP-MANIFOLD-01",
                "title": "Hydraulic Distribution Manifold Block (6061-T6)",
                "units": "mm",
            }),
        ),
        _ => (
            vec![
                box_solid(
                    "MHC-CAST-01_Valve_Body",
                    [-65.0, -40.0, 0.0],
                    [65.0, 40.0, 72.0],
                    Some([0.36, 0.40, 0.45]),
                ),
                box_solid(
                    "MHC-VALVE_Subplate_Base",
                    [-78.0, -50.0, -14.0],
                    [78.0, 50.0, 0.0],
                    Some([0.55, 0.59, 0.64]),
                ),
                cylinder_solid(
                    "MHC-SOL-01_Proportional_Coil_A",
                    [-85.0, 0.0, 36.0],
                    Axis::X,
                    22.0,
                    40.0,
                    24,
                    Some([0.16, 0.38, 0.68]),
                ),
                cylinder_solid(
                    "MHC-SOL-01_Proportional_Coil_B",
                    [85.0, 0.0, 36.0],
                    Axis::X,
                    22.0,
                    40.0,
                    24,
                    Some([0.16, 0.38, 0.68]),
                ),
                cylinder_solid(
                    "MHC-SPOOL-01_Spool_Cap",
                    [0.0, 0.0, 82.0],
                    Axis::Z,
                    18.0,
                    20.0,
                    24,
                    Some([0.78, 0.79, 0.82]),
                ),
            ],
            json!({
                "assembly": "MHC-VALVE-ASSY",
                "title": "Proportional 4-Way Hydraulic Control Valve",
                "units": "mm",
            }),
        ),
    };

    let built_solids = solids
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ApiV2Err::internal(format!("generating sample 3D solids failed: {e}")))?;
    let scene = finalize_scene(built_solids, meta)
        .map_err(|e| ApiV2Err::internal(format!("finalizing sample 3D scene failed: {e}")))?;
    bomcad_io::write_payload(&scene)
        .map_err(|e| ApiV2Err::internal(format!("serializing sample .mesh payload failed: {e}")))
}

fn load_or_generate_hardware_mesh(state: &V2State) -> Result<Vec<u8>, ApiV2Err> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = &state.workspace_root {
        candidates.push(root.join("examples/pump-mount/cad/pump-mount.mesh"));
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount/cad/pump-mount.mesh"),
    );
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("examples/pump-mount/cad/pump-mount.mesh"));
    }
    for path in candidates {
        if path.is_file()
            && let Ok(bytes) = fs::read(&path)
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }
    }
    build_procedural_mesh_bytes("hardware_d2c")
}

fn build_ledger_policy_for_items(company: &CompanyCode, items: &[ItemRecord]) -> LedgerPolicy {
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer(SAMPLE_SEEDER_WRITER)
        .with_company_currency(company.clone(), Currency::USD);
    for item in items {
        let inv_class = match item.kind {
            ItemKind::Manufactured => InventoryClass::FinishedGoods,
            ItemKind::Purchased
            | ItemKind::RawBarStock
            | ItemKind::Service
            | ItemKind::NonInventory
            | ItemKind::Phantom => InventoryClass::Raw,
        };
        let mut cfg = PartValuationConfig::new(
            item.id.clone(),
            item.base_unit,
            ValuationMethod::Fifo,
            inv_class,
            Currency::USD,
        );
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }
    policy
}

fn allocate_unique_sample_slug_and_create(
    state: &V2State,
    base_slug: &str,
    profile: BusinessProfile,
) -> Result<(String, Arc<TenantDb>), ApiV2Err> {
    for idx in 1u32..=999 {
        let candidate = if idx == 1 {
            base_slug.to_string()
        } else {
            let suffix = format!("-{idx}");
            let max_prefix = 64usize.saturating_sub(suffix.len()).max(1);
            let trimmed = base_slug
                .get(..base_slug.len().min(max_prefix))
                .unwrap_or(base_slug)
                .trim_end_matches(['-', '_']);
            let prefix = if trimmed.is_empty() { "sample" } else { trimmed };
            format!("{prefix}{suffix}")
        };
        validate_tenant_slug(&candidate).map_err(map_erp_err_v2)?;
        if state
            .tenants
            .tenant_db_path(&candidate)
            .map_err(map_erp_err_v2)?
            .exists()
        {
            continue;
        }
        match state
            .tenants
            .create_tenant(&candidate, Some(profile.as_str()))
        {
            Ok(db) => return Ok((candidate, db)),
            Err(err) if err.to_string().contains("already exists") => continue,
            Err(err) => return Err(map_erp_err_v2(err)),
        }
    }
    Err(ApiV2Err::conflict(format!(
        "unable to allocate an unused workspace slug derived from '{base_slug}'"
    )))
}

fn make_sample_admin_actor(user_id: &str, display_name: &str, company: &CompanyCode) -> Actor {
    Actor {
        id: user_id.to_string(),
        display_name: display_name.to_string(),
        roles: vec![Role::Admin],
        allowed_companies: vec![company.clone()],
        allowed_plants: Vec::new(),
    }
}

fn seed_hardware_d2c_workspace(
    state: &V2State,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> Result<(Value, Vec<SeededTenantFile>), ApiV2Err> {
    let plant = PlantId::new("SP-US01");
    let sloc = StorageLocation::new("WH-MAIN");
    let open_date = recent_ytd_date(today, 10);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = load_or_generate_hardware_mesh(state)?;
    let cad_file = persist_sample_mesh_file(
        state,
        slug,
        db,
        company,
        &actor.id,
        "pump-mount.mesh",
        &mesh_bytes,
        Some("item"),
        Some("SP-UNIT-01"),
    )?;

    let plant_rec = PlantRecord {
        plant_id: plant.clone(),
        company: company.clone(),
        name: "Austin Hardware Assembly Lab".to_string(),
        address: PostalAddress {
            street: "412 Industrial Pkwy Suite B".to_string(),
            street2: None,
            city: "Austin".to_string(),
            state: "TX".to_string(),
            postal_code: "78745".to_string(),
            country_iso2: "US".to_string(),
        },
        country_iso2: "US".to_string(),
        timezone: "America/Chicago".to_string(),
        calendar_code: "STD".to_string(),
    };
    let bin_rec = WarehouseBinRecord {
        id: "BIN-SP-A01".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        sloc: sloc.clone(),
        zone: "A-ELECTRONICS".to_string(),
        bin_code: BinId::new("A-01-01"),
        barcode: Some("SP-A0101".to_string()),
        max_weight_kg: Some(dec("250")),
        abc_class: Some(AbcClass::A),
        active: true,
    };
    let vendors = vec![
        VendorRecord {
            id: VendorId::new("V-CIRCUIT"),
            company: company.clone(),
            code: "V-CIRCUIT".to_string(),
            name: "Pacific PCBA Foundry LLC".to_string(),
            email: Some("orders@pacificpcba.example".to_string()),
            phone: Some("512-555-0148".to_string()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: Some(AccountCode::new("1300")),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("V-MOLD"),
            company: company.clone(),
            code: "V-MOLD".to_string(),
            name: "Sierra Additive & CNC Inc.".to_string(),
            email: Some("sales@sierraadditive.example".to_string()),
            phone: Some("512-555-0192".to_string()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: Some(AccountCode::new("1300")),
            is_subcontractor: false,
            intercompany_partner: None,
        },
    ];
    let customer = CustomerRecord {
        id: CustomerId::new("C-RANCH"),
        company: company.clone(),
        code: "C-RANCH".to_string(),
        name: "High Plains Ranch Supply".to_string(),
        email: Some("ap@highplainsranch.example".to_string()),
        phone: Some("806-555-0174".to_string()),
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(dec("25000")),
        tax_exempt: false,
        exemption_cert_no: None,
        saved_payment_ref: None,
        properties: Vec::new(),
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };

    let mut pcba_mrp = BTreeMap::new();
    pcba_mrp.insert(
        plant.as_str().to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::VB,
            mrp_controller: "HW1".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::FX,
            fixed_lot_size: Some(dec("50")),
            reorder_point: Some(dec("30")),
            safety_stock: dec("15"),
            lead_time_days: 14,
            preferred_vendor_id: Some(VendorId::new("V-CIRCUIT")),
            ..PlantMrpSettings::default()
        },
    );

    let items = vec![
        ItemRecord {
            id: PartId::new("SP-ENC-01"),
            company: company.clone(),
            sku: "SP-ENC-01".to_string(),
            name: "ASA Weatherproof Enclosure".to_string(),
            description: "UV-stabilized ASA telemetry housing with silicone gasket groove"
                .to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("14.250000"),
            default_sell_price: dec("29.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("enclosure".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SP-PCBA-01"),
            company: company.clone(),
            sku: "SP-PCBA-01".to_string(),
            name: "LoRaWAN Mainboard Rev B".to_string(),
            description: "915 MHz LoRaWAN + solar MPPT sensor controller PCB assembly".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("28.500000"),
            default_sell_price: dec("58.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("pcba".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: pcba_mrp,
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SP-CLAMP-01"),
            company: company.clone(),
            sku: "SP-CLAMP-01".to_string(),
            name: "6061 Mount Clamp".to_string(),
            description: "CNC-milled 6061-T6 tank rim mounting clamp with stainless fasteners"
                .to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("9.750000"),
            default_sell_price: dec("22.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("clamp".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SP-CORE-01"),
            company: company.clone(),
            sku: "SP-CORE-01".to_string(),
            name: "Sealed Telemetry Core Subassembly".to_string(),
            description: "Conformal-coated LoRaWAN mainboard potted in ASA enclosure".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("46.500000"),
            default_sell_price: dec("94.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: None,
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SP-UNIT-01"),
            company: company.clone(),
            sku: "SP-UNIT-01".to_string(),
            name: "Ranch Water Monitor Assembly".to_string(),
            description: "Complete solar LoRaWAN ranch water-trough telemetry monitor".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("64.000000"),
            default_sell_price: dec("189.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("pump-mount".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];

    let bom_line = |part: &str, qty: &str| BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: dec(qty),
        unit: Unit::Ea,
        component_scrap_pct: Decimal::ZERO,
        is_phantom: false,
        operation_seq: Some(10),
        is_optional: false,
        effective_from: None,
        effective_to: None,
        alt_group: None,
        usage_probability_pct: None,
        is_co_product: false,
        is_by_product: false,
    };

    let boms = vec![
        BomRecord {
            id: "BOM-SP-UNIT-01".to_string(),
            company: company.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new("SP-UNIT-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("SP-CORE-01", "1"), bom_line("SP-CLAMP-01", "1")],
        },
        BomRecord {
            id: "BOM-SP-CORE-01".to_string(),
            company: company.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new("SP-CORE-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("SP-ENC-01", "1"), bom_line("SP-PCBA-01", "1")],
        },
    ];

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant_rec)?;
        MasterStore::create(tx, &bin_rec)?;
        for v in &vendors {
            MasterStore::create(tx, v)?;
        }
        MasterStore::create(tx, &customer)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        for bom in &boms {
            MasterStore::create(tx, bom)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let policy = build_ledger_policy_for_items(company, &items);
    let initial_receipts = [
        ("SP-ENC-01", "40", "14.25", "LOT-ENC-2601", "PO-INIT-ENC"),
        ("SP-PCBA-01", "18", "28.50", "LOT-PCBA-2601", "PO-INIT-PCBA"),
        ("SP-CLAMP-01", "45", "9.75", "LOT-CLAMP-2601", "PO-INIT-CLAMP"),
        ("SP-UNIT-01", "12", "64.00", "LOT-UNIT-2601", "PO-INIT-UNIT"),
    ];
    for (part, qty, cost, lot, po_ref) in initial_receipts {
        let mut mv = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            sloc.clone(),
            PartId::new(part),
            Qty::new(dec(qty), Unit::Ea),
            dec(cost),
            receipt_date,
            po_ref,
        );
        mv.lot_id = Some(LotId::new(lot));
        LedgerService::post_movement(db.as_ref(), actor, &policy, mv).map_err(map_erp_err_v2)?;
    }

    let ws = open_synced_books_workspace(state, slug, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "SP-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening operating cash, tooling & paid-in capital".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("68500.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("24000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("92500.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )
    .map_err(map_erp_err_v2)?;

    let ctx = VerificationContext::from_tenant_db(db, company).map_err(map_erp_err_v2)?;
    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let expected_delivery = (today + ChronoDuration::days(14)).to_string();
    let prop = bus
        .propose(
            db.as_ref(),
            actor,
            StageProposalRequest {
                id: Some("PROP-PO-PCBA-01".to_string()),
                area: WorkspaceArea::Operations,
                kind: "purchase_order".to_string(),
                company: company.clone(),
                plant: Some(plant.clone()),
                title: "Replenish LoRaWAN Mainboard (SP-PCBA-01) below reorder point".to_string(),
                summary: "On-hand stock (18 EA) is below the 30 EA reorder point at Austin Hardware Assembly Lab. Review and approve draft PO for 50 EA ($1,425.00) from Pacific PCBA Foundry LLC.".to_string(),
                source: ProposalSource::DeterministicAnalyzer,
                required_roles: vec![Role::Buyer, Role::Admin],
                payload: json!({
                    "vendor_id": "V-CIRCUIT",
                    "vendor_name": "Pacific PCBA Foundry LLC",
                    "plant": plant.as_str(),
                    "date": today.to_string(),
                    "expected_delivery": expected_delivery,
                    "currency": "USD",
                    "notes": "Triggered by VB reorder-point threshold (18 EA on hand < 30 EA minimum).",
                    "lines": [
                        {
                            "part_id": "SP-PCBA-01",
                            "description": "LoRaWAN Mainboard Rev B",
                            "quantity": "50",
                            "unit_cost_6dp": "28.500000",
                            "unit": "ea",
                            "expected_delivery": expected_delivery,
                            "target_storage_location": "WH-MAIN",
                        }
                    ]
                }),
                tenant_slug: Some(slug.to_string()),
            },
            &ctx,
        )
        .map_err(map_erp_err_v2)?;

    Ok((
        json!({
            "items": items.len(),
            "boms": boms.len(),
            "initial_receipts": initial_receipts.len(),
            "pending_proposal_id": prop.id,
            "cad_file_id": cad_file.file_id,
        }),
        vec![cad_file],
    ))
}

fn seed_ag_farm_workspace(
    state: &V2State,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> Result<(Value, Vec<SeededTenantFile>), ApiV2Err> {
    let open_date = recent_ytd_date(today, 14);
    let plant = PlantRecord {
        plant_id: PlantId::new("CRO-01"),
        company: company.clone(),
        name: "Cedar Ridge Orchard & Cider Press".to_string(),
        address: PostalAddress {
            street: "1840 Peninsula Orchard Rd".to_string(),
            street2: None,
            city: "Traverse City".to_string(),
            state: "MI".to_string(),
            postal_code: "49686".to_string(),
            country_iso2: "US".to_string(),
        },
        country_iso2: "US".to_string(),
        timezone: "America/Detroit".to_string(),
        calendar_code: "STD".to_string(),
    };
    let customers = vec![
        CustomerRecord {
            id: CustomerId::new("C-MARKET"),
            company: company.clone(),
            code: "C-MARKET".to_string(),
            name: "Great Lakes Harvest Market".to_string(),
            email: Some("receiving@glharvest.example".to_string()),
            phone: Some("231-555-0132".to_string()),
            sms_opt_in: false,
            billing_address: None,
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("30000")),
            tax_exempt: true,
            exemption_cert_no: Some("MI-AG-RESALE-4410".to_string()),
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("C-CIDERY"),
            company: company.clone(),
            code: "C-CIDERY".to_string(),
            name: "Northshore Craft Bottling Co.".to_string(),
            email: Some("ap@northshorecraft.example".to_string()),
            phone: Some("231-555-0166".to_string()),
            sms_opt_in: false,
            billing_address: None,
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("20000")),
            tax_exempt: true,
            exemption_cert_no: Some("MI-AG-RESALE-8821".to_string()),
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
    ];
    let vendors = vec![
        VendorRecord {
            id: VendorId::new("V-COOP"),
            company: company.clone(),
            code: "V-COOP".to_string(),
            name: "Heartland Ag Co-op".to_string(),
            email: Some("billing@heartlandcoop.example".to_string()),
            phone: Some("231-555-0118".to_string()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: Some(AccountCode::new("6170")),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("V-FUEL"),
            company: company.clone(),
            code: "V-FUEL".to_string(),
            name: "Lakeshore Bulk Fuel & Oil".to_string(),
            email: Some("dispatch@lakeshorefuel.example".to_string()),
            phone: Some("231-555-0185".to_string()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 15,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: Some(AccountCode::new("6190")),
            is_subcontractor: false,
            intercompany_partner: None,
        },
    ];

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant)?;
        for c in &customers {
            MasterStore::create(tx, c)?;
        }
        for v in &vendors {
            MasterStore::create(tx, v)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let ws = open_synced_books_workspace(state, slug, db, company)?;
    let sign_off = ActionSignOff::owner_confirmed(&actor.id);

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "CRO-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening farm checking, orchard land, tractor equipment, breeding herd & loans"
                .to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("42800.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("145000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1520".to_string(),
                    amount: dec("54000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1530".to_string(),
                    amount: dec("420000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2520".to_string(),
                    amount: dec("68000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2530".to_string(),
                    amount: dec("215000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("378800.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    // Register 2 Fixed Assets matching opening 1500 Machinery & 1520 Breeding Livestock balances.
    register_fixed_asset_v2(
        &ws,
        RegisterFixedAssetV2Request {
            asset_id: "FA-CRO-TRACTOR".to_string(),
            name: "John Deere 5100M Orchard Tractor".to_string(),
            category: "Machinery & Equipment".to_string(),
            in_service_date: open_date,
            cost_basis: dec("96500.00"),
            salvage_value: dec("12000.00"),
            method: DepreciationMethod::Macrs7,
            useful_life_months: Some(84),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".to_string(),
            funding_account: None,
            enterprise_tag: Some("Honeycrisp Orchard".to_string()),
            serial_or_vin: Some("1LV5100MPHH410822".to_string()),
            declining_balance_pct: Some(200),
            tax_regime: None,
            notes: "100 HP narrow-cab orchard tractor for spraying & bin hauling".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    register_fixed_asset_v2(
        &ws,
        RegisterFixedAssetV2Request {
            asset_id: "FA-CRO-HERD-01".to_string(),
            name: "Breeding Beef Herd (24 head)".to_string(),
            category: "Breeding Livestock".to_string(),
            in_service_date: open_date,
            cost_basis: dec("54000.00"),
            salvage_value: dec("14400.00"),
            method: DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: Some(24),
            livestock_class: LivestockClass::PurchasedBreeding,
            asset_account: "1520".to_string(),
            funding_account: None,
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            serial_or_vin: Some("EAR-TAG-24-ANGUS".to_string()),
            declining_balance_pct: Some(200),
            tax_regime: None,
            notes: "24-head registered Black Angus breeding herd ($2,250/head purchased basis)"
                .to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    // Register 1 Equipment Loan on 2520 + 1 posted monthly principal/interest payment.
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-CRO-JD5100".to_string(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "GreenStone Farm Credit Services".to_string(),
            liability_account: Some("2520".to_string()),
            original_principal: dec("68000.00"),
            credit_limit: None,
            apr_percent: dec("6.25"),
            origination_date: open_date,
            maturity_date: open_date + ChronoDuration::days(365 * 5),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(60),
            proceeds_account: None,
            enterprise_tag: Some("Honeycrisp Orchard".to_string()),
            notes: "60-month orchard tractor & sprayer equipment term note".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LPAY-CRO-001".to_string(),
            loan_id: "LOAN-CRO-JD5100".to_string(),
            date: recent_ytd_date(today, 3),
            total_payment: Some(dec("1322.42")),
            principal_amount: Some(dec("968.25")),
            interest_amount: Some(dec("354.17")),
            use_actual_365_interest: false,
            pay_from_account: "1100".to_string(),
            memo: "Monthly tractor equipment loan payment #1 (GreenStone Farm Credit)".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    // Seed 1 Form 4136 off-road diesel fuel entry (420 gal tax-paid clear off-road diesel).
    record_fuel_purchase(
        &ws,
        RecordFuelPurchaseRequest {
            purchase_id: "FUEL-CRO-001".to_string(),
            date: recent_ytd_date(today, 6),
            vendor_name: "Lakeshore Bulk Fuel & Oil".to_string(),
            fuel_kind: FuelKind::UndyedOffRoadDiesel,
            gallons: dec("420"),
            total_cost: dec("1596.00"),
            farming_use: true,
            post_to_ledger: true,
            paid_from_account: "1100".to_string(),
            linked_journal_id: None,
            enterprise_tag: Some("Honeycrisp Orchard".to_string()),
            notes: "420 gal clear off-road diesel for orchard sprayer & tractor (Form 4136)"
                .to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    // Seed 1 On-Farm Bin deposit + 1 cash-settled Grain Scale Ticket + 1 1099-PATR patronage notice.
    record_grain_bin_deposit(
        &ws,
        GrainBinDepositRequest {
            deposit_id: "GDEP-CRO-001".to_string(),
            date: recent_ytd_date(today, 10),
            bin_id: "BIN-NORTH-01".to_string(),
            commodity: "corn".to_string(),
            crop_year: today.year(),
            gross_bushels: dec("6250"),
            moisture_pct: Some(dec("15.4")),
            shrink_bushels: dec("125"),
            net_bushels: Some(dec("6125")),
            field_tract: Some("South 80 — Sec 14".to_string()),
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            notes: "Harvest deposit into North 10,000-bu grain bin".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    record_grain_scale_ticket(
        &ws,
        RecordGrainScaleTicketRequest {
            ticket_id: "GTKT-CRO-001".to_string(),
            date: recent_ytd_date(today, 5),
            elevator_customer_id: "C-MARKET".to_string(),
            elevator_name: "Grand Traverse Grain Elevator".to_string(),
            commodity: "corn".to_string(),
            crop_year: today.year(),
            bin_id: Some("BIN-NORTH-01".to_string()),
            contract_id: None,
            gross_bushels: dec("1450"),
            moisture_pct: Some(dec("16.2")),
            shrink_bushels: dec("30"),
            net_bushels: Some(dec("1420")),
            price_per_bushel: dec("4.65"),
            drying_charge: dec("142.00"),
            storage_charge: Decimal::ZERO,
            checkoff_assessment: dec("28.40"),
            hauling_deduction: Decimal::ZERO,
            other_deductions: Decimal::ZERO,
            deferred_payment_date: None,
            deposit_account: "1100".to_string(),
            revenue_account: Some("4120".to_string()),
            deduction_expense_account: None,
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            field_tract: Some("South 80 — Sec 14".to_string()),
            notes: "Cash elevator settlement hauled from Bin North-01".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    record_patronage_dividend(
        &ws,
        RecordPatronageDividendRequest {
            dividend_id: "PATR-CRO-001".to_string(),
            date: recent_ytd_date(today, 4),
            tax_year: today.year(),
            coop_name: "Heartland Ag Co-op".to_string(),
            coop_tin: Some("38-4120987".to_string()),
            cash_amount: dec("1450.00"),
            qualified_retained_equity: dec("950.00"),
            nonqualified_retained_equity: dec("300.00"),
            section_199a_g_dpad: dec("225.00"),
            deposit_account: "1100".to_string(),
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            notes: "Annual cooperative patronage notice (IRS Form 1099-PATR)".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    for (enterprise, acres) in [("Honeycrisp Orchard", "45"), ("Row Crops — Corn", "120")] {
        set_enterprise_acres(
            &ws,
            SetEnterpriseAcresRequest {
                enterprise: enterprise.to_string(),
                acres: dec(acres),
                sign_off: sign_off.clone(),
            },
        )
        .map_err(map_erp_err_v2)?;
    }

    // Settled cash harvest sale + settled co-op seed/diesel bill + Sweet Cider Mill cash activity
    // so both Cash-Basis and Accrual By Enterprise P&L show real enterprises and $/Unit immediately.
    let orchard_576_bu_dims = DimensionTags::new()
        .with_enterprise("Honeycrisp Orchard")
        .with_custom("physical_qty", "576")
        .with_custom("unit", "bu");
    let orchard_dims = DimensionTags::new().with_enterprise("Honeycrisp Orchard");
    let cider_dims = DimensionTags::new().with_enterprise("Sweet Cider Mill");

    create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-CRO-1000".to_string(),
            date: recent_ytd_date(today, 12),
            due_date: Some(recent_ytd_date(today, 2)),
            customer_id: "C-MARKET".to_string(),
            customer_name: "Great Lakes Harvest Market".to_string(),
            shipment_id: None,
            estimate_id: None,
            selected_option_index: None,
            customer_po: None,
            revenue_account: Some("4120".to_string()),
            lines: vec![InvoiceLineV2 {
                part_id: "APPLES-GALA".to_string(),
                description: "Early-Harvest Honeycrisp & Gala Orchard Bins (576 bu)".to_string(),
                quantity: dec("32"),
                unit_price: dec("400.00"),
                is_service: false,
                revenue_account: Some("4120".to_string()),
                deduction_expense_account: None,
                dimensions: Some(orchard_576_bu_dims),
                option_label: None,
            }],
            dimensions: Some(orchard_dims.clone()),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Wholesale agricultural food exemption".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;
    record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "PAY-CRO-1000".to_string(),
            invoice_id: "INV-CRO-1000".to_string(),
            date: recent_ytd_date(today, 9),
            amount: dec("12800.00"),
            deposit_account: "1100".to_string(),
            reference: "ACH-GLHARVEST-901".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    post_manual_journal_v2(
        &ws,
        PostManualJournalV2Request {
            entry_id: "JE-CRO-CIDER-SALE".to_string(),
            date: recent_ytd_date(today, 7),
            reference: "FARMSTAND-CIDER-01".to_string(),
            memo: "Farmstand fresh-pressed sweet cider cash sales (240 gal)".to_string(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineV2Input {
                    account: "1100".to_string(),
                    debit: Some(dec("2280.00")),
                    credit: None,
                    memo: "Farmstand sweet cider cash deposit".to_string(),
                    dimensions: Some(cider_dims.clone()),
                    cost_center: None,
                    wbs: None,
                    quantity: None,
                    unit: None,
                },
                ManualJournalLineV2Input {
                    account: "4120".to_string(),
                    debit: None,
                    credit: Some(dec("2280.00")),
                    memo: "Fresh-pressed sweet cider sales (240 gal @ $9.50/gal)".to_string(),
                    dimensions: Some(cider_dims.clone()),
                    cost_center: None,
                    wbs: None,
                    quantity: Some(dec("240")),
                    unit: Some("gal".to_string()),
                },
            ],
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    post_manual_journal_v2(
        &ws,
        PostManualJournalV2Request {
            entry_id: "JE-CRO-CIDER-SUP".to_string(),
            date: recent_ytd_date(today, 7),
            reference: "CIDER-JUGS-01".to_string(),
            memo: "Cider press food-grade 1-gal jugs, caps & press cloths".to_string(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineV2Input {
                    account: "6280".to_string(),
                    debit: Some(dec("640.00")),
                    credit: None,
                    memo: "Cider bottling jugs, caps & press cloths".to_string(),
                    dimensions: Some(cider_dims.clone()),
                    cost_center: None,
                    wbs: None,
                    quantity: None,
                    unit: None,
                },
                ManualJournalLineV2Input {
                    account: "1100".to_string(),
                    debit: None,
                    credit: Some(dec("640.00")),
                    memo: "Check #1419 — Orchard Packaging Supply".to_string(),
                    dimensions: Some(cider_dims.clone()),
                    cost_center: None,
                    wbs: None,
                    quantity: None,
                    unit: None,
                },
            ],
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-CRO-2000".to_string(),
            date: recent_ytd_date(today, 11),
            due_date: Some(recent_ytd_date(today, 1)),
            vendor_id: "V-COOP".to_string(),
            vendor_name: "Heartland Ag Co-op".to_string(),
            printed_reference: "COOP-88104".to_string(),
            receipt_id: None,
            offset_account: Some("6260".to_string()),
            description: "Cover crop seed & spring orchard soil amendments (paid check #1418)"
                .to_string(),
            amount: Some(dec("3450.00")),
            lines: Vec::new(),
            dimensions: Some(orchard_dims.clone()),
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-BILL-CRO-2000".to_string(),
            bill_id: "BILL-CRO-2000".to_string(),
            vendor_id: Some("V-COOP".to_string()),
            date: recent_ytd_date(today, 8),
            amount: dec("3450.00"),
            pay_from_account: "1100".to_string(),
            reference: "CHK-1418".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-CRO-1001".to_string(),
            date: recent_ytd_date(today, 5),
            due_date: Some(today + ChronoDuration::days(25)),
            customer_id: "C-MARKET".to_string(),
            customer_name: "Great Lakes Harvest Market".to_string(),
            shipment_id: None,
            estimate_id: None,
            selected_option_index: None,
            customer_po: None,
            revenue_account: Some("4120".to_string()),
            lines: vec![
                InvoiceLineV2 {
                    part_id: "APPLES-HC".to_string(),
                    description: "Honeycrisp Apple Wholesale Bins (18-bushel)".to_string(),
                    quantity: dec("12"),
                    unit_price: dec("385.00"),
                    is_service: false,
                    revenue_account: Some("4120".to_string()),
                    deduction_expense_account: None,
                    dimensions: Some(
                        DimensionTags::new()
                            .with_enterprise("Honeycrisp Orchard")
                            .with_custom("physical_qty", "216")
                            .with_custom("unit", "bu"),
                    ),
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "CIDER-GAL".to_string(),
                    description: "Fresh Pressed Sweet Cider Cases (4 x 1 gal)".to_string(),
                    quantity: dec("40"),
                    unit_price: dec("34.00"),
                    is_service: false,
                    revenue_account: Some("4120".to_string()),
                    deduction_expense_account: None,
                    dimensions: Some(
                        DimensionTags::new()
                            .with_enterprise("Sweet Cider Mill")
                            .with_custom("physical_qty", "160")
                            .with_custom("unit", "gal"),
                    ),
                    option_label: None,
                },
            ],
            dimensions: Some(orchard_dims.clone()),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Wholesale agricultural food exemption".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-CRO-1002".to_string(),
            date: recent_ytd_date(today, 2),
            due_date: Some(today + ChronoDuration::days(28)),
            customer_id: "C-CIDERY".to_string(),
            customer_name: "Northshore Craft Bottling Co.".to_string(),
            shipment_id: None,
            estimate_id: None,
            selected_option_index: None,
            customer_po: None,
            revenue_account: Some("4120".to_string()),
            lines: vec![InvoiceLineV2 {
                part_id: "CIDER-TOTE".to_string(),
                description: "Unpasteurized Heritage Blend Cider Totes (275 gal)".to_string(),
                quantity: dec("6"),
                unit_price: dec("640.00"),
                is_service: false,
                revenue_account: Some("4120".to_string()),
                deduction_expense_account: None,
                dimensions: Some(
                    DimensionTags::new()
                        .with_enterprise("Sweet Cider Mill")
                        .with_custom("physical_qty", "1650")
                        .with_custom("unit", "gal"),
                ),
                option_label: None,
            }],
            dimensions: Some(cider_dims),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Wholesale food processing resale".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-CRO-2001".to_string(),
            date: recent_ytd_date(today, 4),
            due_date: Some(today + ChronoDuration::days(26)),
            vendor_id: "V-COOP".to_string(),
            vendor_name: "Heartland Ag Co-op".to_string(),
            printed_reference: "COOP-88412".to_string(),
            receipt_id: None,
            offset_account: Some("6170".to_string()),
            description: "Orchard potash & dolomitic lime blend — North Block".to_string(),
            amount: Some(dec("2480.00")),
            lines: Vec::new(),
            dimensions: Some(orchard_dims.clone()),
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-CRO-2002".to_string(),
            date: recent_ytd_date(today, 2),
            due_date: Some(today + ChronoDuration::days(13)),
            vendor_id: "V-FUEL".to_string(),
            vendor_name: "Lakeshore Bulk Fuel & Oil".to_string(),
            printed_reference: "LBF-4490".to_string(),
            receipt_id: None,
            offset_account: Some("6190".to_string()),
            description: "Off-road dyed diesel delivery — 350 gal orchard tank".to_string(),
            amount: Some(dec("1190.00")),
            lines: Vec::new(),
            dimensions: Some(orchard_dims),
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".to_string(),
            format: StatementFormat::JsonLines,
            source_label: "farm-checking-recent.json".to_string(),
            sign_convention: Some(StatementSignConvention::BankChecking),
            statement_id: Some("STMT-CRO-01".to_string()),
            period_start: Some(recent_ytd_date(today, 7)),
            period_end: Some(today),
            opening_balance: Some(dec("42800.00")),
            closing_balance: Some(dec("46760.85")),
            raw_content: None,
            lines: vec![
                RawStatementLine {
                    date: recent_ytd_date(today, 6),
                    external_id: Some("CRO-BNK-01".to_string()),
                    description: "GREAT LAKES HARVEST ACH DEPOSIT".to_string(),
                    amount: dec("3420.00"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 5),
                    external_id: Some("CRO-BNK-02".to_string()),
                    description: "TRACTOR SUPPLY CO #418 TRAVERSE CITY".to_string(),
                    amount: dec("-286.45"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 3),
                    external_id: Some("CRO-BNK-03".to_string()),
                    description: "CONSUMERS ENERGY RURAL ELECTRIC".to_string(),
                    amount: dec("-418.20"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 1),
                    external_id: Some("CRO-BNK-04".to_string()),
                    description: "FARMSTAND SQUARE PAYOUT".to_string(),
                    amount: dec("1245.50"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
            ],
            sign_off,
        },
    )
    .map_err(map_erp_err_v2)?;

    Ok((
        json!({
            "customers": customers.len(),
            "vendors": vendors.len(),
            "open_invoices": 2,
            "open_bills": 2,
            "fixed_assets": 2,
            "loans": 1,
            "fuel_entries": 1,
            "grain_bins": 1,
            "grain_tickets": 1,
            "patronage_notices": 1,
            "bank_transactions_imported": 4,
        }),
        Vec::new(),
    ))
}

fn seed_cnc_job_shop_workspace(
    state: &V2State,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> Result<(Value, Vec<SeededTenantFile>), ApiV2Err> {
    let plant = PlantId::new("RP-01");
    let open_date = recent_ytd_date(today, 12);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = build_procedural_mesh_bytes("cnc_job_shop")?;
    let cad_file = persist_sample_mesh_file(
        state,
        slug,
        db,
        company,
        &actor.id,
        "rp-manifold-01.mesh",
        &mesh_bytes,
        Some("item"),
        Some("RP-MANIFOLD-01"),
    )?;

    let plant_rec = PlantRecord {
        plant_id: plant.clone(),
        company: company.clone(),
        name: "Waukesha CNC Machining Shop".to_string(),
        address: PostalAddress {
            street: "2210 Pewaukee Machine Way".to_string(),
            street2: None,
            city: "Waukesha".to_string(),
            state: "WI".to_string(),
            postal_code: "53188".to_string(),
            country_iso2: "US".to_string(),
        },
        country_iso2: "US".to_string(),
        timezone: "America/Chicago".to_string(),
        calendar_code: "STD".to_string(),
    };
    let bin_rec = WarehouseBinRecord {
        id: "BIN-RP-RACKB1".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        sloc: StorageLocation::new("WH-MAIN"),
        zone: "BAR-STOCK".to_string(),
        bin_code: BinId::new("RACK-B1"),
        barcode: Some("RP-RACKB1".to_string()),
        max_weight_kg: Some(dec("1800")),
        abc_class: Some(AbcClass::A),
        active: true,
    };
    let customer = CustomerRecord {
        id: CustomerId::new("C-AERO"),
        company: company.clone(),
        code: "C-AERO".to_string(),
        name: "Apex Fluid Power Systems".to_string(),
        email: Some("purchasing@apexfluid.example".to_string()),
        phone: Some("262-555-0155".to_string()),
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(dec("50000")),
        tax_exempt: true,
        exemption_cert_no: Some("WI-MFG-2026-991".to_string()),
        saved_payment_ref: None,
        properties: Vec::new(),
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let vendor = VendorRecord {
        id: VendorId::new("V-METALS"),
        company: company.clone(),
        code: "V-METALS".to_string(),
        name: "Midwest Alloy Bar & Plate".to_string(),
        email: Some("certs@midwestalloy.example".to_string()),
        phone: Some("414-555-0129".to_string()),
        address: None,
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: None,
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: Some(AccountCode::new("1300")),
        is_subcontractor: false,
        intercompany_partner: None,
    };

    let items = vec![
        ItemRecord {
            id: PartId::new("BAR-6061-2IN"),
            company: company.clone(),
            sku: "BAR-6061-2IN".to_string(),
            name: "6061-T6 Aluminum Round Bar 2.00\" Dia".to_string(),
            description: "ASTM B211 6061-T6 extruded round bar stock, DFARS domestic melt"
                .to_string(),
            kind: ItemKind::RawBarStock,
            base_unit: Unit::In,
            uom_conversions: vec![UomConversion {
                from_unit: "BAR".to_string(),
                to_unit: "IN".to_string(),
                factor: dec("144"),
                alloy: Some("6061-T6".to_string()),
                density_lb_per_in3: Some(dec("0.0975")),
                cross_section_in2: Some(dec("3.1416")),
                saw_kerf_in: Some(dec("0.125")),
            }],
            standard_unit_cost_6dp: dec("1.333333"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("BAR-174PH-15IN"),
            company: company.clone(),
            sku: "BAR-174PH-15IN".to_string(),
            name: "17-4PH Stainless Round Bar 1.50\" Dia".to_string(),
            description: "AMS 5643 17-4PH Condition A stainless bar stock with full MTR"
                .to_string(),
            kind: ItemKind::RawBarStock,
            base_unit: Unit::In,
            uom_conversions: vec![UomConversion {
                from_unit: "BAR".to_string(),
                to_unit: "IN".to_string(),
                factor: dec("144"),
                alloy: Some("17-4PH".to_string()),
                density_lb_per_in3: Some(dec("0.2820")),
                cross_section_in2: Some(dec("1.7671")),
                saw_kerf_in: Some(dec("0.125")),
            }],
            standard_unit_cost_6dp: dec("3.416667"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("RP-MANIFOLD-01"),
            company: company.clone(),
            sku: "RP-MANIFOLD-01".to_string(),
            name: "Hydraulic Distribution Manifold Block".to_string(),
            description: "Precision 3-axis machined 6061-T6 hydraulic manifold with H7 spool bores"
                .to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("74.500000"),
            default_sell_price: dec("168.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("RP-MANIFOLD-01_Body_6061T6".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];

    let bom = BomRecord {
        id: "BOM-RP-MANIFOLD-01".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        parent_item_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        alt_bom: "01".to_string(),
        valid_from: Some(open_date),
        valid_to: None,
        base_qty: Decimal::ONE,
        lines: vec![BomLineRecord {
            component_item_id: PartId::new("BAR-6061-2IN"),
            qty_per: dec("4.250"),
            unit: Unit::In,
            component_scrap_pct: dec("2.5"),
            is_phantom: false,
            operation_seq: Some(10),
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }],
    };

    let wc = WorkCenterRecord {
        id: "WC-HAAS-VF3".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        code: "WC-HAAS-VF3".to_string(),
        name: "Haas VF-3 3-Axis Vertical Machining Center".to_string(),
        daily_capacity_minutes: 960,
        shifts_per_day: 2,
        machine_count: 1,
        labor_rate_per_hr: dec("72.00"),
        setup_rate_per_hr: Some(dec("85.00")),
        machine_overhead_rate_per_hr: dec("58.00"),
        alternate_wc_id: None,
        equipment_ids: vec!["EQ-HAAS-VF3-01".to_string()],
    };

    let routing = RoutingRecord {
        id: "RT-RP-MANIFOLD-A".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        ops: vec![
            RoutingOpRecord {
                op_seq: 10,
                name: "CNC Rough & Finish Spool Bores".to_string(),
                work_center_id: "WC-HAAS-VF3".to_string(),
                setup_minutes: dec("35"),
                run_minutes_per_unit: dec("14"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: Some("IP-RP-MANIFOLD-A".to_string()),
            },
            RoutingOpRecord {
                op_seq: 20,
                name: "Deburr & Final Metrology Inspection".to_string(),
                work_center_id: "WC-HAAS-VF3".to_string(),
                setup_minutes: dec("15"),
                run_minutes_per_unit: dec("5"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: Some("IP-RP-MANIFOLD-A".to_string()),
            },
        ],
    };

    let wo_start = recent_ytd_date(today, 2);
    let wo_due = today + ChronoDuration::days(12);
    let wo_record = WorkOrderRecord {
        id: "WO-RP-2026-01".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        qty_ordered: dec("25"),
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: None,
        wbs_id: None,
        bom_id: Some(bom.id.clone()),
        routing_id: Some(routing.id.clone()),
        start_date: wo_start,
        due_date: wo_due,
        status: WorkOrderStatus::Released,
        cad_commit: None,
        quoted_total: Some(dec("4200.00")),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: "normal".to_string(),
        is_rush: false,
        components: Vec::new(),
    };

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant_rec)?;
        MasterStore::create(tx, &bin_rec)?;
        MasterStore::create(tx, &customer)?;
        MasterStore::create(tx, &vendor)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        MasterStore::create(tx, &bom)?;
        MasterStore::create(tx, &wc)?;
        MasterStore::create(tx, &routing)?;
        MasterStore::create(tx, &wo_record)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let mut ops = OpsEngine::new(SAMPLE_SEEDER_WRITER);
    ops.register_work_center(WorkCenter {
        id: WorkCenterId::new("WC-HAAS-VF3"),
        plant: plant.clone(),
        name: wc.name.clone(),
        kind: WorkCenterKind::Cnc,
        daily_capacity_minutes: wc.daily_capacity_minutes,
        labor_rate_per_hr: wc.labor_rate_per_hr,
        machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
        currency: Currency::USD,
        cost_center: None,
        calendar: BusinessCalendar::standard_mon_fri("STD"),
    })
    .map_err(map_erp_err_v2)?;
    ops.register_routing(Routing {
        id: RoutingId::new(&routing.id),
        part_id: routing.item_id.clone(),
        revision: routing.revision.clone(),
        plant: plant.clone(),
        operations: routing
            .ops
            .iter()
            .map(|op| RoutingOperation {
                seq: op.op_seq,
                work_center_id: WorkCenterId::new(&op.work_center_id),
                description: op.name.clone(),
                setup_minutes: op.setup_minutes,
                run_minutes_per_unit: op.run_minutes_per_unit,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            })
            .collect(),
    })
    .map_err(map_erp_err_v2)?;
    ops.create_work_order(
        db.as_ref(),
        actor,
        CreateWorkOrderInput {
            id: WorkOrderId::new(&wo_record.id),
            company: company.clone(),
            plant: plant.clone(),
            part_id: wo_record.item_id.clone(),
            revision: wo_record.revision.clone(),
            planned_qty: Qty::new(wo_record.qty_ordered, Unit::Ea),
            routing_id: RoutingId::new(&routing.id),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("74.50")),
            planned_start: wo_start,
            planned_due: wo_due,
            git_commit: None,
            reservations: Vec::new(),
        },
    )
    .map_err(map_erp_err_v2)?;
    ops.release_work_order(db.as_ref(), actor, &WorkOrderId::new(&wo_record.id), wo_start)
        .map_err(map_erp_err_v2)?;

    let mut qm = QualityEngine::new(SAMPLE_SEEDER_WRITER);
    let gauge = GaugeRecord {
        gauge_id: "GAUGE-MIC-001".to_string(),
        name: "Mitutoyo 0-25mm Digital Micrometer (ISO 17025)".to_string(),
        serial_no: "MIT-293-88412".to_string(),
        calibration_due_date: today + ChronoDuration::days(240),
        cert_ref: "ISO17025-NIST-2026-0419".to_string(),
    };
    qm.register_gauge(db.as_ref(), actor, company.clone(), plant.clone(), gauge)
        .map_err(map_erp_err_v2)?;
    let gauge_meta_ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &actor.id,
        SAMPLE_SEEDER_WRITER,
        "qm",
        "GAUGE-MIC-001",
        "qm.gauge_meta",
        json!({
            "gauge_id": "GAUGE-MIC-001",
            "calibrated_on": recent_ytd_date(today, 30),
            "status": "calibrated",
        }),
    );

    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-RP-MANIFOLD-A"),
        part_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        stage: InspectionStage::FinalFat,
        title: "Hydraulic Distribution Manifold Ballooned FAI Plan".to_string(),
        characteristics: vec![
            Characteristic::diameter(
                "B1",
                "Main Spool Bore Diameter",
                dec("25.000"),
                dec("-0.015"),
                dec("0.015"),
                Unit::Mm,
            )
            .with_critical(true)
            .with_method("Mitutoyo 0-25mm Digital Micrometer / Bore Gauge")
            .with_drawing_zone("B2"),
            Characteristic::bilateral(
                "B2",
                "Overall Manifold Height",
                dec("64.000"),
                dec("-0.050"),
                dec("0.050"),
                Unit::Mm,
            )
            .with_method("Mitutoyo 0-25mm Digital Micrometer")
            .with_drawing_zone("C3"),
            Characteristic::gdt(
                "B3",
                "Port Face Flatness",
                CharacteristicKind::FlatnessGdt,
                dec("0.012"),
                Unit::Mm,
                vec!["A".to_string()],
            )
            .with_critical(true)
            .with_drawing_zone("A4"),
        ],
        required_digital_checks: Vec::new(),
        atex_certificate_ref: None,
    };
    plan.validate().map_err(map_erp_err_v2)?;
    let plan_ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &actor.id,
        SAMPLE_SEEDER_WRITER,
        "qm",
        plan.id.as_str(),
        "qm.plan_registered",
        json!({ "plan": plan }),
    );
    db.append(&[gauge_meta_ev, plan_ev])
        .map_err(map_erp_err_v2)?;

    RemnantService::receive_bar(
        db.as_ref(),
        actor,
        SAMPLE_SEEDER_WRITER,
        ReceiveBarRequest {
            remnant_id: "REM-6061-001".to_string(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::new("BAR-6061-2IN"),
            alloy: "6061-T6".to_string(),
            cross_section: CrossSection::Round {
                diameter_in: dec("2.00"),
            },
            original_length_in: dec("96.00"),
            min_usable_length_in: dec("6.00"),
            saw_kerf_in: dec("0.125"),
            unit_cost_per_in: dec("1.333333"),
            currency: Currency::USD,
            heat_number: "HT-6061-8841A".to_string(),
            dfars_melt_country: Some("USA".to_string()),
            mtr_attachment_id: None,
            lot_id: Some(LotId::new("LOT-6061-8841A")),
            rack_location: "RACK-B1".to_string(),
            posting_date: receipt_date,
            reference: "PO-RP-BAR-101".to_string(),
        },
    )
    .map_err(map_erp_err_v2)?;

    RemnantService::receive_bar(
        db.as_ref(),
        actor,
        SAMPLE_SEEDER_WRITER,
        ReceiveBarRequest {
            remnant_id: "REM-174PH-001".to_string(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::new("BAR-174PH-15IN"),
            alloy: "17-4PH".to_string(),
            cross_section: CrossSection::Round {
                diameter_in: dec("1.50"),
            },
            original_length_in: dec("72.00"),
            min_usable_length_in: dec("5.00"),
            saw_kerf_in: dec("0.125"),
            unit_cost_per_in: dec("3.416667"),
            currency: Currency::USD,
            heat_number: "HT-174PH-3910C".to_string(),
            dfars_melt_country: Some("USA".to_string()),
            mtr_attachment_id: None,
            lot_id: Some(LotId::new("LOT-174PH-3910C")),
            rack_location: "RACK-B2".to_string(),
            posting_date: receipt_date,
            reference: "PO-RP-BAR-102".to_string(),
        },
    )
    .map_err(map_erp_err_v2)?;

    let ws = open_synced_books_workspace(state, slug, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "RP-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening shop checking, CNC & CMM equipment, loans & equity".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("84200.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("210000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1510".to_string(),
                    amount: dec("38000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("122000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("210200.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )
    .map_err(map_erp_err_v2)?;

    Ok((
        json!({
            "items": items.len(),
            "work_center": wc.id,
            "work_order": wo_record.id,
            "gauge_id": "GAUGE-MIC-001",
            "inspection_plan_id": "IP-RP-MANIFOLD-A",
            "remnants": 2,
            "cad_file_id": cad_file.file_id,
        }),
        vec![cad_file],
    ))
}

fn seed_local_service_workspace(
    state: &V2State,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> Result<(Value, Vec<SeededTenantFile>), ApiV2Err> {
    let open_date = recent_ytd_date(today, 14);
    let ytd_start = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);

    let service_items = vec![
        ServiceItemRecord {
            id: "SVC-MOW-RES".to_string(),
            company: company.clone(),
            code: "SVC-MOW-RES".to_string(),
            name: "Residential Weekly Mow & Edge".to_string(),
            description: "Turf cut, string trim, concrete edge, and hardscape blow-off".to_string(),
            rate_kind: ServiceRateKind::Flat,
            rate: dec("75.00"),
            unit: Unit::Ea,
            default_crew_duration_minutes: Some(35),
            taxable_by_default: false,
            service_tax_category: None,
            revenue_account: Some(AccountCode::new("4010")),
        },
        ServiceItemRecord {
            id: "SVC-COM-GROUNDS".to_string(),
            company: company.clone(),
            code: "SVC-COM-GROUNDS".to_string(),
            name: "Commercial Grounds Maintenance".to_string(),
            description: "Full commercial turf mowing, shrub policing, and bed cleanup".to_string(),
            rate_kind: ServiceRateKind::Flat,
            rate: dec("220.00"),
            unit: Unit::Ea,
            default_crew_duration_minutes: Some(90),
            taxable_by_default: false,
            service_tax_category: None,
            revenue_account: Some(AccountCode::new("4020")),
        },
    ];
    db.with_writer_tx(|tx| {
        for svc in &service_items {
            MasterStore::create(tx, svc)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let ws = open_synced_books_workspace(state, slug, db, company)?;
    let sign_off = ActionSignOff::owner_confirmed(&actor.id);

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "SE-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening business checking, mower fleet, credit card & equipment loan"
                .to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("26400.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("48500.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2050".to_string(),
                    amount: dec("1850.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("18000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("55050.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    struct RouteSeed {
        customer_id: &'static str,
        customer_name: &'static str,
        email: &'static str,
        phone: &'static str,
        property_id: &'static str,
        property_label: &'static str,
        street: &'static str,
        gate_code: Option<&'static str>,
        dog_warning: bool,
        route_id: &'static str,
        route_name: &'static str,
        cadence: RouteCadence,
        master_cadence: RecurringCadence,
        price: &'static str,
        revenue_account: &'static str,
        visit_id: &'static str,
        visit_days_ago: i64,
        duration_min: u32,
        mileage: &'static str,
    }

    let routes = [
        RouteSeed {
            customer_id: "CUST-HENDERSON",
            customer_name: "Marcus & Elena Henderson",
            email: "henderson.home@example.com",
            phone: "608-555-0114",
            property_id: "PROP-HEND-1",
            property_label: "418 Maple Creek Dr",
            street: "418 Maple Creek Dr",
            gate_code: Some("#4821"),
            dog_warning: true,
            route_id: "RT-HEND-WK",
            route_name: "Weekly Residential Mow & Edge",
            cadence: RouteCadence::Weekly,
            master_cadence: RecurringCadence::Weekly,
            price: "75.00",
            revenue_account: "4010",
            visit_id: "VIS-SE-01",
            visit_days_ago: 4,
            duration_min: 32,
            mileage: "6.4",
        },
        RouteSeed {
            customer_id: "CUST-OAKRIDGE",
            customer_name: "Oakridge Dental Plaza",
            email: "facilities@oakridgedental.example",
            phone: "608-555-0142",
            property_id: "PROP-OAK-1",
            property_label: "1250 Commerce Pkwy",
            street: "1250 Commerce Pkwy",
            gate_code: None,
            dog_warning: false,
            route_id: "RT-OAK-WK",
            route_name: "Weekly Commercial Grounds Maintenance",
            cadence: RouteCadence::Weekly,
            master_cadence: RecurringCadence::Weekly,
            price: "220.00",
            revenue_account: "4020",
            visit_id: "VIS-SE-02",
            visit_days_ago: 3,
            duration_min: 85,
            mileage: "9.2",
        },
        RouteSeed {
            customer_id: "CUST-PATEL",
            customer_name: "Priya Patel Residence",
            email: "priya.patel@example.com",
            phone: "608-555-0169",
            property_id: "PROP-PAT-1",
            property_label: "882 Birchwood Ln",
            street: "882 Birchwood Ln",
            gate_code: None,
            dog_warning: false,
            route_id: "RT-PAT-BIWK",
            route_name: "Biweekly Lawn & Bed Care",
            cadence: RouteCadence::Biweekly,
            master_cadence: RecurringCadence::Biweekly,
            price: "85.00",
            revenue_account: "4010",
            visit_id: "VIS-SE-03",
            visit_days_ago: 2,
            duration_min: 38,
            mileage: "5.1",
        },
        RouteSeed {
            customer_id: "CUST-RIVERVIEW",
            customer_name: "Riverview HOA Commons",
            email: "board@riverviewhoa.example",
            phone: "608-555-0197",
            property_id: "PROP-RIV-1",
            property_label: "200 Riverwalk Blvd",
            street: "200 Riverwalk Blvd",
            gate_code: Some("KEYBOX-12"),
            dog_warning: false,
            route_id: "RT-RIV-WK",
            route_name: "Weekly HOA Turf & Trim",
            cadence: RouteCadence::Weekly,
            master_cadence: RecurringCadence::Weekly,
            price: "340.00",
            revenue_account: "4010",
            visit_id: "VIS-SE-04",
            visit_days_ago: 1,
            duration_min: 110,
            mileage: "11.8",
        },
    ];

    for r in &routes {
        upsert_service_customer(
            &ws,
            UpsertServiceCustomerRequest {
                customer_id: r.customer_id.to_string(),
                name: r.customer_name.to_string(),
                email: Some(r.email.to_string()),
                phone: Some(r.phone.to_string()),
                sms_opt_in: true,
                payment_terms_days: 15,
                tax_exempt: false,
                exemption_cert_no: None,
                default_revenue_account: r.revenue_account.to_string(),
                default_tax_zone: None,
                properties: vec![ServiceProperty {
                    property_id: r.property_id.to_string(),
                    label: r.property_label.to_string(),
                    street: r.street.to_string(),
                    city: "Madison".to_string(),
                    state: "WI".to_string(),
                    postal_code: "53711".to_string(),
                    lot_sqft: Some(dec("12500")),
                    gate_code: r.gate_code.map(ToOwned::to_owned),
                    dog_warning: r.dog_warning,
                    mowing_height_in: Some(dec("3.25")),
                    tax_zone: None,
                    notes: None,
                }],
                active: true,
                sign_off: sign_off.clone(),
            },
        )
        .map_err(map_erp_err_v2)?;

        upsert_recurring_route(
            &ws,
            UpsertRecurringRouteRequest {
                route_id: r.route_id.to_string(),
                name: r.route_name.to_string(),
                customer_id: r.customer_id.to_string(),
                property_id: r.property_id.to_string(),
                cadence: r.cadence,
                day_of_week: 5,
                start_date: ytd_start,
                next_due_date: Some(today + ChronoDuration::days(3)),
                end_date: None,
                price: dec(r.price),
                taxable: false,
                revenue_account: Some(r.revenue_account.to_string()),
                line_items: vec![RouteLineItem {
                    description: r.route_name.to_string(),
                    quantity: Decimal::ONE,
                    unit_price: dec(r.price),
                    taxable: false,
                    revenue_account: Some(r.revenue_account.to_string()),
                }],
                assigned_crew_id: Some("CREW-NORTH".to_string()),
                active: true,
                sign_off: sign_off.clone(),
            },
        )
        .map_err(map_erp_err_v2)?;

        record_route_visit(
            &ws,
            RecordRouteVisitRequest {
                visit_id: r.visit_id.to_string(),
                route_id: r.route_id.to_string(),
                visit_date: recent_ytd_date(today, r.visit_days_ago),
                status: VisitStatus::Completed,
                add_on_lines: Vec::new(),
                crew_id: Some("CREW-NORTH".to_string()),
                duration_minutes: r.duration_min,
                mileage: dec(r.mileage),
                notes: Some("Completed cleanly — ready for Friday batch invoicing.".to_string()),
                sign_off: sign_off.clone(),
            },
        )
        .map_err(map_erp_err_v2)?;
    }

    db.with_writer_tx(|tx| {
        for r in &routes {
            MasterStore::create(
                tx,
                &RecurringScheduleRecord {
                    id: r.route_id.to_string(),
                    company: company.clone(),
                    schedule_kind: RecurringScheduleKind::ServiceJob,
                    name: r.route_name.to_string(),
                    customer_id: Some(CustomerId::new(r.customer_id)),
                    property_id: Some(r.property_id.to_string()),
                    vendor_id: None,
                    cadence: r.master_cadence,
                    day_of_week_or_month: 5,
                    next_run_date: today + ChronoDuration::days(3),
                    end_date: None,
                    auto_send: false,
                    auto_charge: false,
                    template_json: json!({
                        "price": r.price,
                        "revenue_account": r.revenue_account,
                        "assigned_crew_id": "CREW-NORTH",
                    }),
                    active: true,
                },
            )?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-SE-1001".to_string(),
            date: recent_ytd_date(today, 3),
            due_date: Some(today + ChronoDuration::days(12)),
            customer_id: "CUST-OAKRIDGE".to_string(),
            customer_name: "Oakridge Dental Plaza".to_string(),
            shipment_id: None,
            estimate_id: None,
            revenue_account: Some("4040".to_string()),
            lines: vec![InvoiceLineInput {
                part_id: "SVC-MULCH".to_string(),
                description: "Spring Hardwood Mulch Refresh & Bed Edging (8 cu yd)".to_string(),
                quantity: dec("1"),
                unit_price: dec("680.00"),
                is_service: true,
            }],
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Commercial landscaping services".to_string(),
            sign_off: sign_off.clone(),
        },
    )
    .map_err(map_erp_err_v2)?;

    import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2050".to_string(),
            format: StatementFormat::JsonLines,
            source_label: "business-card-recent.json".to_string(),
            sign_convention: Some(StatementSignConvention::CreditCard),
            statement_id: Some("STMT-SE-CC-01".to_string()),
            period_start: Some(recent_ytd_date(today, 7)),
            period_end: Some(today),
            opening_balance: Some(dec("1850.00")),
            closing_balance: Some(dec("2064.35")),
            raw_content: None,
            lines: vec![
                RawStatementLine {
                    date: recent_ytd_date(today, 4),
                    external_id: Some("SE-CC-01".to_string()),
                    description: "KWIK TRIP #612 CREW TRUCK FUEL".to_string(),
                    amount: dec("128.45"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 2),
                    external_id: Some("SE-CC-02".to_string()),
                    description: "MIDWEST TURF SUPPLY TRIMMER LINE & BLADES".to_string(),
                    amount: dec("85.90"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
            ],
            sign_off,
        },
    )
    .map_err(map_erp_err_v2)?;

    Ok((
        json!({
            "route_customers": routes.len(),
            "recurring_routes": routes.len(),
            "completed_unbilled_visits": routes.len(),
            "open_invoices": 1,
            "card_transactions_imported": 2,
        }),
        Vec::new(),
    ))
}

fn seeded_po_actor(actor: &Actor) -> Actor {
    let name_norm = actor.display_name.trim().to_ascii_lowercase();
    let id_norm = actor.id.trim().to_ascii_lowercase();
    let is_generic_name = name_norm.is_empty()
        || matches!(
            name_norm.as_str(),
            "workspace owner"
                | "workspace-owner"
                | "workspace_owner"
                | "local owner"
                | "local-owner"
                | "local_owner"
                | "system"
        );
    if is_generic_name {
        let mut cloned = actor.clone();
        cloned.id = "Purchasing Operations".to_string();
        cloned.display_name = "Purchasing Operations".to_string();
        cloned
    } else if matches!(
        id_norm.as_str(),
        "" | "local-owner" | "local_owner" | "local owner" | "workspace-owner" | "system"
    ) {
        let mut cloned = actor.clone();
        cloned.id = actor.display_name.trim().to_string();
        cloned
    } else {
        actor.clone()
    }
}

fn seed_enterprise_mfg_workspace(
    state: &V2State,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> Result<(Value, Vec<SeededTenantFile>), ApiV2Err> {
    let p100 = PlantId::new("P100");
    let p200 = PlantId::new("P200");
    let open_date = recent_ytd_date(today, 14);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = build_procedural_mesh_bytes("enterprise_mfg")?;
    let cad_file = persist_sample_mesh_file(
        state,
        slug,
        db,
        company,
        &actor.id,
        "mhc-valve-assy.mesh",
        &mesh_bytes,
        Some("item"),
        Some("MHC-VALVE-ASSY"),
    )?;
    db.update_file_pdm_fields(
        &cad_file.file_id,
        &FilePdmFieldsUpdate {
            doc_number: Some(Some("CAD-MHC-VALVE-ASSY".to_string())),
            revision: Some(Some("A".to_string())),
            pdm_state: Some("released".to_string()),
            ..FilePdmFieldsUpdate::default()
        },
    )
    .map_err(map_erp_err_v2)?;

    let drawing_bytes = bomcad_samples::build_valve_assy_drawing_pdf_bytes();
    let drawing_file = persist_sample_file_with_mime(
        state,
        slug,
        db,
        company,
        &actor.id,
        "MHC-VALVE-ASSY-RevA-Drawing.pdf",
        "application/pdf",
        &drawing_bytes,
        Some("item"),
        Some("MHC-VALVE-ASSY"),
    )?;
    db.update_file_pdm_fields(
        &drawing_file.file_id,
        &FilePdmFieldsUpdate {
            doc_number: Some(Some("DWG-MHC-VALVE-ASSY".to_string())),
            revision: Some(Some("A".to_string())),
            pdm_state: Some("released".to_string()),
            ..FilePdmFieldsUpdate::default()
        },
    )
    .map_err(map_erp_err_v2)?;
    bomcad_samples::seed_valve_drawing_balloons(db.as_ref(), company, &drawing_file.file_id)
        .map_err(|e| ApiV2Err::internal(format!("seeding valve drawing balloons: {e}")))?;

    let plants = vec![
        PlantRecord {
            plant_id: p100.clone(),
            company: company.clone(),
            name: "Milwaukee Hydraulic Assembly Plant".to_string(),
            address: PostalAddress {
                street: "900 Harbor Industrial Blvd".to_string(),
                street2: None,
                city: "Milwaukee".to_string(),
                state: "WI".to_string(),
                postal_code: "53204".to_string(),
                country_iso2: "US".to_string(),
            },
            country_iso2: "US".to_string(),
            timezone: "America/Chicago".to_string(),
            calendar_code: "STD".to_string(),
        },
        PlantRecord {
            plant_id: p200.clone(),
            company: company.clone(),
            name: "Stuttgart Precision Valve Works".to_string(),
            address: PostalAddress {
                street: "Industriestrasse 44".to_string(),
                street2: None,
                city: "Stuttgart".to_string(),
                state: "BW".to_string(),
                postal_code: "70565".to_string(),
                country_iso2: "DE".to_string(),
            },
            country_iso2: "DE".to_string(),
            timezone: "Europe/Berlin".to_string(),
            calendar_code: "STD".to_string(),
        },
    ];

    let customer = CustomerRecord {
        id: CustomerId::new("C-NORTHSTAR"),
        company: company.clone(),
        code: "C-NORTHSTAR".to_string(),
        name: "Northstar Heavy Equipment Inc.".to_string(),
        email: Some("supplychain@northstarheavy.example".to_string()),
        phone: Some("414-555-0190".to_string()),
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 45,
        credit_limit: Some(dec("250000")),
        tax_exempt: true,
        exemption_cert_no: Some("WI-OEM-77201".to_string()),
        saved_payment_ref: None,
        properties: Vec::new(),
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let vendor = VendorRecord {
        id: VendorId::new("V-FORGE"),
        company: company.clone(),
        code: "V-FORGE".to_string(),
        name: "Great Lakes Forgings GmbH".to_string(),
        email: Some("orders@glforgings.example".to_string()),
        phone: Some("+49 211 555 0148".to_string()),
        address: Some(PostalAddress {
            street: "Industriepark West 18".to_string(),
            street2: None,
            city: "Düsseldorf".to_string(),
            state: "NW".to_string(),
            postal_code: "40221".to_string(),
            country_iso2: "DE".to_string(),
        }),
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: None,
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: Some(AccountCode::new("1300")),
        is_subcontractor: false,
        intercompany_partner: None,
    };

    let mut cast_mrp = BTreeMap::new();
    cast_mrp.insert(
        "P200".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M02".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("25"),
            lead_time_days: 10,
            preferred_vendor_id: Some(VendorId::new("V-FORGE")),
            ..PlantMrpSettings::default()
        },
    );

    let mut spool_mrp = BTreeMap::new();
    spool_mrp.insert(
        "P200".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M02".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("15"),
            lead_time_days: 5,
            ..PlantMrpSettings::default()
        },
    );
    spool_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("15"),
            lead_time_days: 7,
            special_procurement: SpecialProcurement::StoTransfer40,
            source_plant: Some(p200.clone()),
            ..PlantMrpSettings::default()
        },
    );

    let mut sol_mrp = BTreeMap::new();
    sol_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::VB,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::FX,
            fixed_lot_size: Some(dec("50")),
            reorder_point: Some(dec("40")),
            safety_stock: dec("20"),
            lead_time_days: 8,
            preferred_vendor_id: Some(VendorId::new("V-FORGE")),
            ..PlantMrpSettings::default()
        },
    );

    let mut valve_mrp = BTreeMap::new();
    valve_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::PlanningWithFinalAssembly40,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("10"),
            lead_time_days: 4,
            ..PlantMrpSettings::default()
        },
    );

    let items = vec![
        ItemRecord {
            id: PartId::new("MHC-CAST-01"),
            company: company.clone(),
            sku: "MHC-CAST-01".to_string(),
            name: "Ductile Iron Valve Body Casting".to_string(),
            description: "ASTM A536 65-45-12 ductile iron rough valve housing casting".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("48.000000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("MHC-CAST-01_Valve_Body".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: cast_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-SPOOL-01"),
            company: company.clone(),
            sku: "MHC-SPOOL-01".to_string(),
            name: "Hardened Proportional Spool Core".to_string(),
            description: "5-axis precision turned & honed valve spool machined in Stuttgart (P200)"
                .to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("92.000000"),
            default_sell_price: dec("185.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("MHC-SPOOL-01_Spool_Cap".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: spool_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-SOL-01"),
            company: company.clone(),
            sku: "MHC-SOL-01".to_string(),
            name: "24VDC Proportional Solenoid Coil".to_string(),
            description: "IP67 sealed 24VDC PWM proportional actuator coil".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("36.500000"),
            default_sell_price: dec("78.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("MHC-SOL-01_Proportional_Coil_A".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: sol_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-VALVE-ASSY"),
            company: company.clone(),
            sku: "MHC-VALVE-ASSY".to_string(),
            name: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            description: "350-bar proportional directional control valve assembled & tested in Milwaukee (P100)".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("245.000000"),
            default_sell_price: dec("590.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("MHC-CAST-01_Valve_Body".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: valve_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];

    let bom_line = |part: &str, qty: &str| BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: dec(qty),
        unit: Unit::Ea,
        component_scrap_pct: Decimal::ZERO,
        is_phantom: false,
        operation_seq: Some(10),
        is_optional: false,
        effective_from: None,
        effective_to: None,
        alt_group: None,
        usage_probability_pct: None,
        is_co_product: false,
        is_by_product: false,
    };

    let boms = vec![
        BomRecord {
            id: "BOM-MHC-VALVE-P100".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            parent_item_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("MHC-SPOOL-01", "1"),
                bom_line("MHC-SOL-01", "2"),
            ],
        },
        BomRecord {
            id: "BOM-MHC-SPOOL-P200".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            parent_item_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("MHC-CAST-01", "1")],
        },
    ];

    let wcs = vec![
        WorkCenterRecord {
            id: "WC-CNC-5X".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            code: "WC-CNC-5X".to_string(),
            name: "DMG Mori 5-Axis Machining Cell".to_string(),
            daily_capacity_minutes: 960,
            shifts_per_day: 2,
            machine_count: 2,
            labor_rate_per_hr: dec("78.00"),
            setup_rate_per_hr: Some(dec("92.00")),
            machine_overhead_rate_per_hr: dec("95.00"),
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-DMG-5X-01".to_string(), "EQ-DMG-5X-02".to_string()],
        },
        WorkCenterRecord {
            id: "WC-ASM-01".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            code: "WC-ASM-01".to_string(),
            name: "Milwaukee Valve Final Assembly & Test Bench".to_string(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 2,
            labor_rate_per_hr: dec("64.00"),
            setup_rate_per_hr: None,
            machine_overhead_rate_per_hr: dec("42.00"),
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-HYDRO-TEST-01".to_string()],
        },
    ];

    let routings = vec![
        RoutingRecord {
            id: "RT-MHC-SPOOL-A".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            item_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "5-Axis Precision Turn & Hone Spool".to_string(),
                work_center_id: "WC-CNC-5X".to_string(),
                setup_minutes: dec("45"),
                run_minutes_per_unit: dec("18"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: None,
            }],
        },
        RoutingRecord {
            id: "RT-MHC-VALVE-A".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            item_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "Valve Final Assembly & 350-Bar Bench Test".to_string(),
                work_center_id: "WC-ASM-01".to_string(),
                setup_minutes: dec("30"),
                run_minutes_per_unit: dec("22"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: None,
            }],
        },
    ];

    let planned_orders = vec![
        PlannedOrderRecord {
            id: "PLO-MH-001".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            part_id: PartId::new("MHC-VALVE-ASSY"),
            segment: None,
            kind: PlannedOrderKind::Make,
            qty: dec("20"),
            start_date: today + ChronoDuration::days(2),
            due_date: today + ChronoDuration::days(9),
            firmed: false,
            root_pegging_ref: Some("SO-MH-8001".to_string()),
            source_plant: None,
            status: PlannedOrderStatus::Planned,
            converted_ref: None,
        },
        PlannedOrderRecord {
            id: "PLO-MH-002".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            part_id: PartId::new("MHC-SPOOL-01"),
            segment: None,
            kind: PlannedOrderKind::Transfer,
            qty: dec("20"),
            start_date: today + ChronoDuration::days(1),
            due_date: today + ChronoDuration::days(6),
            firmed: true,
            root_pegging_ref: Some("SO-MH-8001".to_string()),
            source_plant: Some(p200.clone()),
            status: PlannedOrderStatus::Firmed,
            converted_ref: None,
        },
    ];

    let po_due = today + ChronoDuration::days(7);
    let po_master = PurchaseOrderRecord {
        id: "PO-MH-5001".to_string(),
        company: company.clone(),
        plant_id: p200.clone(),
        vendor_id: VendorId::new("V-FORGE"),
        order_date: recent_ytd_date(today, 3),
        expected_date: Some(po_due),
        currency: Currency::USD,
        is_subcontract: false,
        parent_wo_id: None,
        status: PurchaseOrderStatus::Issued,
        lines: vec![PoLineRecord {
            line_no: 1,
            item_id: PartId::new("MHC-CAST-01"),
            description: "Ductile Iron Valve Body Casting".to_string(),
            unit_cost: dec("48.000000"),
            unit: Unit::Ea,
            qty_ordered: dec("40"),
            qty_received: Decimal::ZERO,
            require_mtr_cert: true,
            item_category: "stock".to_string(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: None,
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date: None,
        }],
        landed_cost_charges: Vec::new(),
        required_date: None,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };

    let so_due = today + ChronoDuration::days(14);
    let so_master = SalesOrderRecord {
        id: "SO-MH-8001".to_string(),
        company: company.clone(),
        plant_id: p100.clone(),
        customer_id: CustomerId::new("C-NORTHSTAR"),
        customer_po: Some("NS-PO-2026-4418".to_string()),
        order_date: recent_ytd_date(today, 2),
        requested_date: Some(so_due),
        currency: Currency::USD,
        payment_terms_days: 45,
        bill_to: None,
        ship_to: None,
        status: SalesOrderStatus::Confirmed,
        lines: vec![SalesOrderLineRecord {
            line_no: 1,
            item_id: PartId::new("MHC-VALVE-ASSY"),
            description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            qty_ordered: dec("30"),
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("590.00"),
            requested_date: Some(so_due),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };

    let wo_start = today;
    let wo_due = today + ChronoDuration::days(6);
    let wo_qty = dec("12");
    let item_lookup: BTreeMap<&str, &ItemRecord> =
        items.iter().map(|it| (it.id.as_str(), it)).collect();
    let valve_bom_lines = boms
        .iter()
        .find(|b| b.id == "BOM-MHC-VALVE-P100")
        .map(|b| b.lines.as_slice())
        .unwrap_or(&[]);
    let wo_components: Vec<WorkOrderComponentRecord> = valve_bom_lines
        .iter()
        .map(|line| {
            let desc = item_lookup
                .get(line.component_item_id.as_str())
                .map(|it| it.name.clone())
                .unwrap_or_else(|| line.component_item_id.as_str().to_string());
            WorkOrderComponentRecord {
                part_id: line.component_item_id.clone(),
                description: desc,
                qty_required: (line.qty_per * wo_qty).normalize(),
                qty_issued: Decimal::ZERO,
                unit: line.unit,
            }
        })
        .collect();
    let wo_reservations: Vec<ComponentReservation> = valve_bom_lines
        .iter()
        .map(|line| {
            let std_cost = item_lookup
                .get(line.component_item_id.as_str())
                .map(|it| it.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            ComponentReservation {
                part_id: line.component_item_id.clone(),
                required_qty: Qty::new((line.qty_per * wo_qty).normalize(), line.unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: std_cost,
                storage_location: StorageLocation::new("WH-MKE"),
                backflush: false,
            }
        })
        .collect();

    let wo_master = WorkOrderRecord {
        id: "WO-MH-3001".to_string(),
        company: company.clone(),
        plant_id: p100.clone(),
        item_id: PartId::new("MHC-VALVE-ASSY"),
        revision: Revision::new("A"),
        qty_ordered: wo_qty,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: Some("SO-MH-8001".to_string()),
        wbs_id: None,
        bom_id: Some("BOM-MHC-VALVE-P100".to_string()),
        routing_id: Some("RT-MHC-VALVE-A".to_string()),
        start_date: wo_start,
        due_date: wo_due,
        status: WorkOrderStatus::Released,
        cad_commit: None,
        quoted_total: Some(dec("7080.00")),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: "normal".to_string(),
        is_rush: false,
        components: wo_components,
    };

    db.with_writer_tx(|tx| {
        for p in &plants {
            MasterStore::create(tx, p)?;
        }
        MasterStore::create(tx, &customer)?;
        MasterStore::create(tx, &vendor)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        for bom in &boms {
            MasterStore::create(tx, bom)?;
        }
        for wc in &wcs {
            MasterStore::create(tx, wc)?;
        }
        for rt in &routings {
            MasterStore::create(tx, rt)?;
        }
        for plo in &planned_orders {
            MasterStore::create(tx, plo)?;
        }
        MasterStore::create(tx, &po_master)?;
        MasterStore::create(tx, &so_master)?;
        MasterStore::create(tx, &wo_master)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let policy = build_ledger_policy_for_items(company, &items);
    let receipts = [
        (&p200, "WH-STG", "MHC-CAST-01", "60", "48.00", "LOT-CAST-2601"),
        (&p200, "WH-STG", "MHC-SPOOL-01", "28", "92.00", "LOT-SPL-P200"),
        (&p100, "WH-MKE", "MHC-SPOOL-01", "18", "92.00", "LOT-SPL-P100"),
        (&p100, "WH-MKE", "MHC-SOL-01", "55", "36.50", "LOT-SOL-2601"),
        (&p100, "WH-MKE", "MHC-VALVE-ASSY", "14", "245.00", "LOT-VLV-2601"),
    ];
    for (pl, sloc, part, qty, cost, lot) in receipts {
        let mut mv = MovementRequest::goods_receipt_po(
            company.clone(),
            pl.clone(),
            StorageLocation::new(sloc),
            PartId::new(part),
            Qty::new(dec(qty), Unit::Ea),
            dec(cost),
            receipt_date,
            format!("INIT-{part}"),
        );
        mv.lot_id = Some(LotId::new(lot));
        LedgerService::post_movement(db.as_ref(), actor, &policy, mv).map_err(map_erp_err_v2)?;
    }

    let po_actor = seeded_po_actor(actor);
    let mut po_dom = PurchaseOrder::draft(
        "PO-MH-5001",
        company.clone(),
        p200.clone(),
        VendorId::new("V-FORGE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("MHC-CAST-01"),
            description: "Ductile Iron Valve Body Casting".to_string(),
            ordered_qty: dec("40"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("48.000000"),
            weight_kg_per_unit: Some(dec("6.4")),
            wbs_id: None,
            expected_delivery: Some(po_due),
        }],
        &po_actor,
        db.as_ref(),
        SAMPLE_SEEDER_WRITER,
    )
    .map_err(map_erp_err_v2)?;
    po_dom
        .approve(&po_actor, db.as_ref(), SAMPLE_SEEDER_WRITER)
        .map_err(map_erp_err_v2)?;

    SalesOrder::create(
        "SO-MH-8001",
        company.clone(),
        p100.clone(),
        CustomerId::new("C-NORTHSTAR"),
        None,
        Some("NS-PO-2026-4418".to_string()),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        recent_ytd_date(today, 2),
        so_due,
        vec![SalesOrderLine {
            line_no: 1,
            part_id: PartId::new("MHC-VALVE-ASSY"),
            description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            ordered_qty: dec("30"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("590.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("590.00"),
            line_total: dec("17700.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(p100.clone()),
            fulfillment_path: None,
            promised_date: Some(so_due),
        }],
        None,
        actor,
        db.as_ref(),
        SAMPLE_SEEDER_WRITER,
    )
    .map_err(map_erp_err_v2)?;

    let mut ops = OpsEngine::new(SAMPLE_SEEDER_WRITER);
    let cal = BusinessCalendar::standard_mon_fri("STD");
    for wc in &wcs {
        ops.register_work_center(WorkCenter {
            id: WorkCenterId::new(&wc.id),
            plant: wc.plant_id.clone(),
            name: wc.name.clone(),
            kind: WorkCenterKind::Cnc,
            daily_capacity_minutes: wc.daily_capacity_minutes,
            labor_rate_per_hr: wc.labor_rate_per_hr,
            machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
            currency: Currency::USD,
            cost_center: None,
            calendar: cal.clone(),
        })
        .map_err(map_erp_err_v2)?;
    }
    for rt in &routings {
        ops.register_routing(Routing {
            id: RoutingId::new(&rt.id),
            part_id: rt.item_id.clone(),
            revision: rt.revision.clone(),
            plant: rt.plant_id.clone(),
            operations: rt
                .ops
                .iter()
                .map(|op| RoutingOperation {
                    seq: op.op_seq,
                    work_center_id: WorkCenterId::new(&op.work_center_id),
                    description: op.name.clone(),
                    setup_minutes: op.setup_minutes,
                    run_minutes_per_unit: op.run_minutes_per_unit,
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                })
                .collect(),
        })
        .map_err(map_erp_err_v2)?;
    }
    ops.create_work_order(
        db.as_ref(),
        actor,
        CreateWorkOrderInput {
            id: WorkOrderId::new("WO-MH-3001"),
            company: company.clone(),
            plant: p100.clone(),
            part_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            planned_qty: Qty::new(dec("12"), Unit::Ea),
            routing_id: RoutingId::new("RT-MHC-VALVE-A"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("245.00")),
            planned_start: wo_start,
            planned_due: wo_due,
            git_commit: None,
            reservations: wo_reservations,
        },
    )
    .map_err(map_erp_err_v2)?;
    ops.release_work_order(db.as_ref(), actor, &WorkOrderId::new("WO-MH-3001"), wo_start)
        .map_err(map_erp_err_v2)?;

    let ws = open_synced_books_workspace(state, slug, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "MH-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening multi-plant cash, PP&E, long-term debt & common stock".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("425000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("1280000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("540000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("1165000.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )
    .map_err(map_erp_err_v2)?;

    Ok((
        json!({
            "plants": ["P100", "P200"],
            "items": items.len(),
            "boms": boms.len(),
            "work_centers": wcs.len(),
            "planned_orders": planned_orders.len(),
            "purchase_order": "PO-MH-5001",
            "sales_order": "SO-MH-8001",
            "work_order": "WO-MH-3001",
            "cad_file_id": cad_file.file_id,
            "drawing_file_id": drawing_file.file_id,
        }),
        vec![cad_file, drawing_file],
    ))
}

/// `POST /api/v2/tenants/seed-sample` — provisions a live, persisted, balanced sample workspace
/// vault for one of the five industry profiles (`hardware_d2c`, `ag_farm`, `cnc_job_shop`,
/// `local_service`, `enterprise_mfg`) so new users can explore real data and 3D models immediately.
pub async fn seed_sample_tenant(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let auth_user = authenticate_user(&state, &headers)?;
    if auth_user.is_agent || auth_user.pinned_tenant.is_some() {
        return Err(ApiV2Err::forbidden(
            "seeding sample workspaces requires a human session or loopback token",
        ));
    }

    let req: SeedSampleTenantRequest = parse_json_body(&body)?;
    let spec = resolve_sample_spec(&req.sample)?;
    let base_slug = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(spec.default_slug)
        .to_string();
    validate_tenant_slug(&base_slug).map_err(map_erp_err_v2)?;

    let legal_name = req
        .legal_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(spec.default_legal_name)
        .to_string();

    if req.reuse_existing
        && state
            .tenants
            .tenant_db_path(&base_slug)
            .map_err(map_erp_err_v2)?
            .exists()
    {
        let authorized = auth_user.is_local_owner
            || state
                .auth
                .store()
                .get_membership(&auth_user.user.user_id, &base_slug)
                .map_err(map_erp_err_v2)?
                .is_some();
        if authorized {
            let db = state
                .open_tenant_for_master(&base_slug)
                .map_err(map_erp_err_v2)?;
            let stored_company = db
                .with_reader(|conn| {
                    let page = MasterStore::list::<CompanyRecord>(
                        conn,
                        &ListQuery {
                            include_archived: false,
                            limit: Some(1),
                            ..Default::default()
                        },
                    )?;
                    Ok(page.items.into_iter().next())
                })
                .map_err(map_erp_err_v2)?;
            let company_code = stored_company
                .as_ref()
                .map(|c| c.data.company_code.as_str().to_string())
                .unwrap_or_else(|| spec.company_code.to_string());
            let files = list_seeded_files_meta(&db, &base_slug, &CompanyCode::new(&company_code));
            let health = scrub_health_stats(db.health_stats().map_err(map_erp_err_v2)?);
            return ok_v2(json!({
                "slug": base_slug,
                "sample": spec.sample_key,
                "business_profile": spec.profile.as_str(),
                "company_code": company_code,
                "company": stored_company,
                "reused": true,
                "files": files,
                "health": health,
            }));
        }
    }

    let (slug, db) = allocate_unique_sample_slug_and_create(&state, &base_slug, spec.profile)?;
    let company_code = CompanyCode::new(spec.company_code);
    let company_record = CompanyRecord {
        company_code: company_code.clone(),
        legal_name: legal_name.clone(),
        business_profile: spec.profile,
        base_currency: Currency::USD,
        fiscal_year_start_month: 1,
        tax_id: String::new(),
        street: spec.street.to_string(),
        city: spec.city.to_string(),
        state: spec.state.to_string(),
        postal_code: spec.postal_code.to_string(),
        country_iso2: spec.country_iso2.to_string(),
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
                MasterStore::seed_coa_for_profile(tx, company_code.as_str(), spec.profile)?;
            let company = MasterStore::create(tx, &company_record)?;
            Ok((company, accounts))
        })
        .map_err(map_erp_err_v2)?;

    state.mark_master_initialized(&slug);

    let company_ev = EventEnvelope::new(
        company_code.clone(),
        None,
        auth_user.user.user_id.clone(),
        SAMPLE_SEEDER_WRITER,
        "company",
        company_code.as_str(),
        "company.created",
        json!({
            "tenant_slug": slug,
            "company_code": company_code.as_str(),
            "legal_name": legal_name,
            "functional_currency": "USD",
            "business_profile": spec.profile.as_str(),
            "sample_workspace": spec.sample_key,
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

    let actor = make_sample_admin_actor(
        &auth_user.user.user_id,
        &auth_user.user.display_name,
        &company_code,
    );
    let today = Utc::now().date_naive();

    let (seeded_summary, files) = match spec.sample_key {
        "hardware_d2c" => {
            seed_hardware_d2c_workspace(&state, &slug, &db, &company_code, &actor, today)?
        }
        "ag_farm" => seed_ag_farm_workspace(&state, &slug, &db, &company_code, &actor, today)?,
        "cnc_job_shop" => {
            seed_cnc_job_shop_workspace(&state, &slug, &db, &company_code, &actor, today)?
        }
        "local_service" => {
            seed_local_service_workspace(&state, &slug, &db, &company_code, &actor, today)?
        }
        "enterprise_mfg" => {
            seed_enterprise_mfg_workspace(&state, &slug, &db, &company_code, &actor, today)?
        }
        _ => unreachable!("resolve_sample_spec restricts sample_key"),
    };

    let health = scrub_health_stats(db.health_stats().map_err(map_erp_err_v2)?);

    created_v2(json!({
        "slug": slug,
        "sample": spec.sample_key,
        "business_profile": spec.profile.as_str(),
        "company_code": company_code.as_str(),
        "company": stored_company,
        "coa_accounts_seeded": seeded_accounts.len(),
        "reused": false,
        "seeded": seeded_summary,
        "files": files,
        "health": health,
    }))
}

/// `GET /api/v2/tenants/{tenant}` — returns O(1) `TenantHealthStats` with `db_path` scrubbed to `None`
/// plus profile-derived `accounting_basis` and `default_area`.
pub async fn get_tenant(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
) -> ApiV2Result {
    let _principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state.open_tenant(&tenant).map_err(map_erp_err_v2)?;
    let stats = scrub_health_stats(db.health_stats().map_err(map_erp_err_v2)?);
    let parsed_profile = stats
        .business_profile
        .as_deref()
        .and_then(|raw| parse_business_profile_flex(raw).ok())
        .unwrap_or(BusinessProfile::SmbGeneral);
    let mut val = serde_json::to_value(&stats).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "accounting_basis".to_string(),
            json!(accounting_basis_label(default_accounting_basis_for_profile(
                parsed_profile
            ))),
        );
        obj.insert(
            "default_area".to_string(),
            json!(default_area_for_profile(parsed_profile)),
        );
    }
    ok_v2(val)
}

#[derive(Debug, Default, Deserialize)]
pub struct TenantOverviewQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default, alias = "year")]
    pub tax_year: Option<i32>,
    #[serde(default)]
    pub basis: Option<String>,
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
        None => match query.tax_year {
            Some(yr) => NaiveDate::from_ymd_opt(yr, 12, 31).ok_or_else(|| {
                ApiV2Err::validation(format!("invalid tax_year '{yr}'"))
            })?,
            None => Utc::now().date_naive(),
        },
    };
    let ytd_start = NaiveDate::from_ymd_opt(query.tax_year.unwrap_or(as_of.year()), 1, 1)
        .unwrap_or(as_of);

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
    let work_orders = db
        .with_reader(|conn| Ok(MasterStore::list::<WorkOrderRecord>(conn, &co_query)?.items))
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

    // Live MD07 MRP exception count hydrated from live MRP output and reconciled against
    // resolved or closed triage rows.
    let triage_rows = db
        .list_mrp_exception_triage(&company)
        .unwrap_or_default();
    let resolved_triage_keys: BTreeSet<String> = triage_rows
        .into_iter()
        .filter(|t| {
            t.status.eq_ignore_ascii_case("resolved") || t.status.eq_ignore_ascii_case("closed")
        })
        .map(|t| t.exception_key.trim().to_ascii_lowercase())
        .collect();

    let live_mrp_exceptions = crate::v2::mrp_routes::hydrate_live_tenant_mrp(
        &db, &company, None, as_of, None,
    )
    .ok()
    .and_then(|hydrated| {
        if hydrated.mrp_v2.parts.is_empty() {
            return None;
        }
        bomcad_mrp::run_mrp_v2(&hydrated.mrp_v2).ok().map(|output| {
            output
                .exceptions
                .iter()
                .filter(|exc| {
                    exc.plant
                        .as_ref()
                        .is_none_or(|pl| principal.actor.can_access_scope(&company, Some(pl)))
                })
                .filter(|exc| {
                    let kind_key = match exc.kind {
                        bomcad_mrp::MrpExceptionKind::Shortage => "shortage",
                        bomcad_mrp::MrpExceptionKind::PastDue => "past_due",
                        bomcad_mrp::MrpExceptionKind::Expedite => "expedite",
                        bomcad_mrp::MrpExceptionKind::Defer => "defer",
                        bomcad_mrp::MrpExceptionKind::Cancel => "cancel",
                        bomcad_mrp::MrpExceptionKind::SafetyStockBreach => "safety_stock_breach",
                    };
                    let plant_str = exc.plant.as_ref().map(|p| p.as_str()).unwrap_or("");
                    let pipe_key = format!(
                        "{}|{}|{}|{}|{}",
                        exc.part_id.as_str(),
                        plant_str,
                        kind_key,
                        exc.reference_id,
                        exc.date
                    )
                    .to_ascii_lowercase();
                    let ref_kind_key =
                        format!("{kind_key}:{}", exc.reference_id).to_ascii_lowercase();
                    let part_kind_key =
                        format!("{kind_key}:{}", exc.part_id.as_str()).to_ascii_lowercase();
                    let raw_ref_key = exc.reference_id.trim().to_ascii_lowercase();
                    !resolved_triage_keys.contains(&pipe_key)
                        && !resolved_triage_keys.contains(&ref_kind_key)
                        && !resolved_triage_keys.contains(&part_kind_key)
                        && !resolved_triage_keys.contains(&raw_ref_key)
                })
                .count()
        })
    });

    let md07_exceptions = if let Some(count) = live_mrp_exceptions {
        count
    } else {
        let (purchase_orders, sales_orders, planned_orders, items) = db
            .with_reader(|conn| {
                let pos = MasterStore::list::<PurchaseOrderRecord>(conn, &co_query)?.items;
                let sos = MasterStore::list::<SalesOrderRecord>(conn, &co_query)?.items;
                let plos = MasterStore::list::<PlannedOrderRecord>(conn, &co_query)?.items;
                let its = MasterStore::list::<ItemRecord>(conn, &co_query)?.items;
                Ok((pos, sos, plos, its))
            })
            .map_err(map_erp_err_v2)?;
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
        raw_md07_exceptions.saturating_sub(resolved_triage_keys.len())
    };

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
    let tenant_profile = ws
        .business_profile()
        .or_else(|| {
            health
                .business_profile
                .as_deref()
                .and_then(|raw| parse_business_profile_flex(raw).ok())
        })
        .unwrap_or(BusinessProfile::SmbGeneral);
    let overview_basis = parse_optional_basis(query.basis.as_deref())?
        .unwrap_or_else(|| default_accounting_basis_for_profile(tenant_profile));
    let statements = financial_statements(&ws, ytd_start, as_of, overview_basis)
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
        "accounting_basis": accounting_basis_label(overview_basis),
        "tax_year": as_of.year(),
        "cash_balance": cash_balance.to_string(),
        "checking_balance": statements.checking_balance.to_string(),
        "processor_balance": statements.processor_balance.to_string(),
        "credit_card_balance": credit_card_balance.to_string(),
        "operating_loc_balance": statements.operating_loc_balance.to_string(),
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
        "schedule_f": statements.schedule_f,
    });

    let mut overview = serde_json::Map::new();
    overview.insert("tenant".to_string(), json!(tenant));
    overview.insert("company".to_string(), json!(company.as_str()));
    overview.insert("as_of".to_string(), json!(as_of.to_string()));
    overview.insert("tax_year".to_string(), json!(as_of.year()));
    overview.insert(
        "accounting_basis".to_string(),
        json!(accounting_basis_label(overview_basis)),
    );
    overview.insert(
        "default_area".to_string(),
        json!(default_area_for_profile(tenant_profile)),
    );
    overview.insert("health".to_string(), json!(health));
    overview.insert("master_counts".to_string(), json!(master_counts));
    overview.insert("coa_accounts_count".to_string(), json!(accounts_count));
    // Top-level compatibility fields (C11)
    overview.insert("pending_proposals".to_string(), json!(pending_proposals.len()));
    overview.insert("verified_proposals".to_string(), json!(verified_proposals_count));
    overview.insert("coc_blocked_count".to_string(), json!(coc_blocked_count));
    overview.insert("md07_exceptions".to_string(), json!(md07_exceptions));
    overview.insert(
        "open_planning_exceptions".to_string(),
        json!(md07_exceptions),
    );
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
        json!({
            "md07_exceptions": md07_exceptions,
            "open_planning_exceptions": md07_exceptions,
        }),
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
///
/// Authorizes unrestricted tenant `Admin` and `Accountant` (`Permission::Admin`,
/// `Permission::ManageFinanceMaster`, or `Permission::PostJournal`, strictly rejecting agents),
/// matching `capabilities.can_download_backup`. Restore remains strictly `Admin`-only.
pub async fn download_tenant_backup(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
) -> Result<Response, ApiV2Err> {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let can_download = !principal.is_agent
        && principal.actor.allowed_companies.is_empty()
        && principal.actor.allowed_plants.is_empty()
        && (principal.actor.has_permission(Permission::Admin)
            || principal.actor.has_permission(Permission::ManageFinanceMaster)
            || principal.actor.has_permission(Permission::PostJournal));
    if !can_download {
        return Err(ApiV2Err::forbidden(
            "downloading a full tenant backup requires unrestricted Admin or Accountant privileges",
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

    #[tokio::test]
    async fn seed_sample_tenant_provisions_all_five_live_balanced_workspaces_and_models() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let samples = [
            ("hardware_d2c", "sunpulse-telemetry", true),
            ("ag_farm", "cedar-ridge-orchard", false),
            ("cnc_job_shop", "redstone-precision", true),
            ("local_service", "sparkline-exterior", false),
            ("enterprise_mfg", "midwest-hydraulics", true),
        ];

        for (sample, expected_slug, expect_mesh) in samples {
            let (st, res) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/seed-sample",
                &owner_tok,
                Some(&json!({ "sample": sample })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "sample={sample}: {res}");
            assert_eq!(res["data"]["slug"], expected_slug);
            assert_eq!(res["data"]["sample"], sample);
            assert_eq!(res["data"]["reused"], false);
            assert!(res["data"]["coa_accounts_seeded"].as_u64().unwrap_or(0) > 10);

            let (st_ov, ov) = call_json(
                &app,
                Method::GET,
                &format!("/api/v2/tenants/{expected_slug}/overview"),
                &owner_tok,
                None,
            )
            .await;
            assert_eq!(st_ov, StatusCode::OK, "overview sample={sample}: {ov}");
            assert_eq!(
                ov["data"]["books"]["ledger_balanced"],
                true,
                "ledger imbalanced for {sample}: {ov}"
            );
            let ar_overdue = Decimal::from_str(
                ov["data"]["books"]["ar_overdue_total"]
                    .as_str()
                    .unwrap_or("999"),
            )
            .expect("decimal ar_overdue_total");
            assert!(
                ar_overdue.is_zero(),
                "sample invoices should use future due dates for {sample}: {ov}"
            );
            let ap_overdue = Decimal::from_str(
                ov["data"]["books"]["ap_overdue_total"]
                    .as_str()
                    .unwrap_or("999"),
            )
            .expect("decimal ap_overdue_total");
            assert!(
                ap_overdue.is_zero(),
                "sample bills should use future due dates for {sample}: {ov}"
            );

            match sample {
                "hardware_d2c" => {
                    assert_eq!(ov["data"]["pending_proposals"], 1, "{ov}");
                    assert_eq!(ov["data"]["verified_proposals"], 1, "{ov}");
                }
                "ag_farm" => {
                    assert_eq!(ov["data"]["books"]["open_invoices_count"], 2, "{ov}");
                    assert_eq!(ov["data"]["books"]["open_bills_count"], 2, "{ov}");

                    let db = state
                        .open_tenant(expected_slug)
                        .expect("open ag_farm tenant db");
                    let co = CompanyCode::new("CRO1");
                    let ws = open_synced_books_workspace(&state, expected_slug, &db, &co)
                        .expect("open ag_farm books workspace");
                    let assets = bomcad_books::list_fixed_assets(&ws).expect("list fixed assets");
                    assert_eq!(assets.len(), 2, "expected 2 seeded farm fixed assets");
                    let tractor = assets
                        .iter()
                        .find(|a| a.asset_id == "FA-CRO-TRACTOR")
                        .expect("orchard tractor asset");
                    assert_eq!(tractor.method, bomcad_books::DepreciationMethod::Macrs7);
                    let herd = assets
                        .iter()
                        .find(|a| a.asset_id == "FA-CRO-HERD-01")
                        .expect("breeding beef herd asset");
                    assert_eq!(herd.method, bomcad_books::DepreciationMethod::Macrs5);
                    assert_eq!(herd.asset_account.as_str(), "1520");
                    assert_eq!(herd.head_count, Some(24));
                    assert_eq!(herd.remaining_head_count, Some(24));

                    let loans = bomcad_books::list_loans(&ws).expect("list loans");
                    assert_eq!(loans.len(), 1, "expected 1 seeded farm loan");
                    assert!(loans[0].total_principal_paid > Decimal::ZERO);

                    let fuel = bomcad_books::list_fuel_purchases(&ws, None).expect("list fuel");
                    assert_eq!(fuel.len(), 1, "expected 1 Form 4136 fuel entry");
                    assert_eq!(fuel[0].gallons, dec("420"));

                    let bins = bomcad_books::list_grain_bins(&ws).expect("list grain bins");
                    assert_eq!(bins.len(), 1, "expected 1 on-farm grain bin");
                    let tickets =
                        bomcad_books::list_grain_tickets(&ws, None).expect("list grain tickets");
                    assert_eq!(tickets.len(), 1, "expected 1 grain scale ticket");
                    let patr = bomcad_books::list_patronage_dividends(&ws, None)
                        .expect("list 1099-PATR patronage");
                    assert_eq!(patr.len(), 1, "expected 1 1099-PATR patronage notice");

                    let year = Utc::now().date_naive().year();
                    let ent_pl = bomcad_books::dimension_profit_and_loss(
                        &ws,
                        NaiveDate::from_ymd_opt(year, 1, 1).unwrap(),
                        NaiveDate::from_ymd_opt(year, 12, 31).unwrap(),
                        AccountingBasis::Cash,
                        "enterprise",
                    )
                    .expect("enterprise P&L");
                    let ent_names: Vec<&str> = ent_pl
                        .columns
                        .iter()
                        .map(|c| c.dimension_value.as_str())
                        .collect();
                    assert!(
                        ent_names.contains(&"Honeycrisp Orchard"),
                        "missing Honeycrisp Orchard in {ent_names:?}"
                    );
                    assert!(
                        ent_names.contains(&"Sweet Cider Mill"),
                        "missing Sweet Cider Mill in {ent_names:?}"
                    );
                    assert!(
                        ent_names.contains(&"Row Crops — Corn"),
                        "missing Row Crops — Corn in {ent_names:?}"
                    );
                    assert!(
                        !ent_names.contains(&"unassigned"),
                        "seeded ag_farm P&L should have zero unassigned operating rows: {ent_names:?}"
                    );
                    let orchard_col = ent_pl
                        .columns
                        .iter()
                        .find(|c| c.dimension_value == "Honeycrisp Orchard")
                        .expect("Honeycrisp Orchard column");
                    assert_eq!(orchard_col.acres.as_deref(), Some("45"));
                    assert!(orchard_col.net_per_acre.is_some());

                    let corn_col = ent_pl
                        .columns
                        .iter()
                        .find(|c| c.dimension_value == "Row Crops — Corn")
                        .expect("Row Crops — Corn column");
                    assert_eq!(corn_col.acres.as_deref(), Some("120"));
                    assert!(corn_col.net_per_acre.is_some());
                    assert!(
                        corn_col
                            .account_balances
                            .contains_key(&AccountCode::from("6325")),
                        "GTKT-CRO-001 drying should post to 6325: {:?}",
                        corn_col.account_balances
                    );
                    assert!(
                        corn_col
                            .account_balances
                            .contains_key(&AccountCode::from("6320")),
                        "GTKT-CRO-001 checkoff should post to 6320: {:?}",
                        corn_col.account_balances
                    );
                }
                "cnc_job_shop" => {
                    assert_eq!(ov["data"]["remnant_count"], 2, "{ov}");
                }
                "local_service" => {
                    assert_eq!(ov["data"]["books"]["open_invoices_count"], 1, "{ov}");
                }
                "enterprise_mfg" => {
                    assert!(
                        ov["data"]["master_counts"]["planned_order"]
                            .as_u64()
                            .unwrap_or(0)
                            >= 2,
                        "{ov}"
                    );
                    let db = state
                        .open_tenant(expected_slug)
                        .expect("open enterprise_mfg tenant db");
                    let wo = db
                        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-MH-3001"))
                        .expect("read WO-MH-3001")
                        .expect("WO-MH-3001 exists")
                        .data;
                    assert_eq!(
                        wo.components.len(),
                        2,
                        "WO-MH-3001 must hydrate BOM components from MHC-VALVE-ASSY"
                    );
                    assert_eq!(wo.components[0].part_id.as_str(), "MHC-SPOOL-01");
                    assert_eq!(wo.components[0].qty_required, dec("12"));
                    assert_eq!(wo.components[1].part_id.as_str(), "MHC-SOL-01");
                    assert_eq!(wo.components[1].qty_required, dec("24"));
                }
                _ => {}
            }

            if expect_mesh {
                let files = res["data"]["files"].as_array().expect("files array");
                assert!(!files.is_empty(), "expected 3D .mesh file for {sample}");
                let model_url = files[0]["model_url"].as_str().expect("model_url");
                let mesh_req = Request::builder()
                    .method(Method::GET)
                    .uri(model_url)
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap();
                let mesh_resp = app.clone().oneshot(mesh_req).await.unwrap();
                assert_eq!(
                    mesh_resp.status(),
                    StatusCode::OK,
                    "failed fetching 3D mesh {model_url} for {sample}"
                );
                let mesh_bytes = to_bytes(mesh_resp.into_body(), usize::MAX).await.unwrap();
                assert!(!mesh_bytes.is_empty(), "empty 3D mesh for {sample}");
            }
        }

        // Collision generates a clean `-2` suffix when `reuse_existing` is false.
        let (st_dup, dup) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/seed-sample",
            &owner_tok,
            Some(&json!({ "sample": "hardware_d2c" })),
        )
        .await;
        assert_eq!(st_dup, StatusCode::CREATED, "{dup}");
        assert_eq!(dup["data"]["slug"], "sunpulse-telemetry-2");
        assert_eq!(dup["data"]["reused"], false);

        // `reuse_existing: true` returns the existing workspace cleanly without duplicating.
        let (st_reuse, reuse) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/seed-sample",
            &owner_tok,
            Some(&json!({ "sample": "hardware_d2c", "reuse_existing": true })),
        )
        .await;
        assert_eq!(st_reuse, StatusCode::OK, "{reuse}");
        assert_eq!(reuse["data"]["slug"], "sunpulse-telemetry");
        assert_eq!(reuse["data"]["reused"], true);

        // Unknown sample returns clean validation error.
        let (st_bad, _bad) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/seed-sample",
            &owner_tok,
            Some(&json!({ "sample": "unknown_profile" })),
        )
        .await;
        assert_eq!(st_bad, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn blank_slate_farm_industry_alias_boots_cash_ag_farm_and_accountant_can_download_backup() {
        use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};

        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3484).expect("v2 state"),
        );
        let app = v2_router(Arc::clone(&state));

        let admin = state
            .auth
            .register_user("owner@prairie.example", "Owner", "OwnerPass!2026")
            .unwrap();
        let accountant = state
            .auth
            .register_user("cpa@prairie.example", "Delbert CPA", "AcctPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sales@prairie.example", "Sales", "SalesPass!2026")
            .unwrap();

        let admin_sess = state
            .auth
            .authenticate_password("owner@prairie.example", "OwnerPass!2026")
            .unwrap();
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);

        // 1. Create blank-slate tenant using `industry: "farm"` (NOT `business_profile`)!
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
                            "slug": "prairie-acres",
                            "company_code": "PA01",
                            "legal_name": "Prairie Acres Family Farm LLC",
                            "industry": "farm"
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_slice(
            &to_bytes(create_resp.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(created["data"]["business_profile"], "ag_farm");
        assert_eq!(created["data"]["accounting_basis"], "cash");
        assert_eq!(created["data"]["default_area"], "books");
        assert_eq!(
            created["data"]["company"]["data"]["business_profile"],
            "ag_farm"
        );

        // Verify `ag_farm` CoA was seeded (6200 = Farm & Crop Insurance, 6310 = Vet, 2510 = Operating LOC)!
        let db = state.open_tenant_for_master("prairie-acres").unwrap();
        let ws = open_synced_books_workspace(&state, "prairie-acres", &db, &CompanyCode::new("PA01"))
            .unwrap();
        let accts = list_accounts(&ws, NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()).unwrap();
        assert!(accts.iter().any(|a| a.code.as_str() == "6200" && a.name.contains("Insurance")));
        assert!(accts.iter().any(|a| a.code.as_str() == "6310" && a.role == AccountRole::Contractors1099));
        assert!(accts.iter().any(|a| a.code.as_str() == "2510" && a.role == AccountRole::OperatingLoc));

        // 2. Grant Accountant & SalesRep memberships and verify backup download vs restore RBAC!
        state
            .auth
            .grant_membership(&accountant.user_id, "prairie-acres", vec![Role::Accountant], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&sales.user_id, "prairie-acres", vec![Role::SalesRep], vec![], vec![])
            .unwrap();
        let agent_tok = state
            .auth
            .mint_agent_token(&admin.user_id, "prairie-acres", "bot", vec![], vec![], None)
            .unwrap()
            .raw_token;

        let acct_sess = state
            .auth
            .authenticate_password("cpa@prairie.example", "AcctPass!2026")
            .unwrap();
        let acct_cookie = format!("{SESSION_COOKIE_NAME}={}", acct_sess.raw_token);
        let sales_sess = state
            .auth
            .authenticate_password("sales@prairie.example", "SalesPass!2026")
            .unwrap();
        let sales_cookie = format!("{SESSION_COOKIE_NAME}={}", sales_sess.raw_token);

        // Accountant CAN download local tenant backup (200 OK).
        let acct_bak = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/prairie-acres/backup")
                    .header(header::COOKIE, &acct_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(acct_bak.status(), StatusCode::OK);
        let bak_bytes = to_bytes(acct_bak.into_body(), usize::MAX).await.unwrap();
        assert!(!bak_bytes.is_empty());

        // Accountant CANNOT restore backup (Admin-only -> 403 FORBIDDEN).
        let acct_restore = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/prairie-acres/backups/restore")
                    .header(header::COOKIE, &acct_cookie)
                    .header(header::CONTENT_TYPE, "application/gzip")
                    .body(Body::from(bak_bytes))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(acct_restore.status(), StatusCode::FORBIDDEN);

        // SalesRep and Agent CANNOT download backup (403 FORBIDDEN).
        let agent_auth = format!("Bearer {agent_tok}");
        for (hdr_name, hdr_val) in [
            (header::COOKIE, sales_cookie.as_str()),
            (header::AUTHORIZATION, agent_auth.as_str()),
        ] {
            let denied = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri("/api/v2/tenants/prairie-acres/backup")
                        .header(hdr_name, hdr_val)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn overview_planning_exception_count_aligns_with_live_mrp_and_triage() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "ov-mrp-align-co",
                "company_code": "OM01",
                "legal_name": "Overview MRP Alignment Co",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let (st_it, r_it) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ov-mrp-align-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "PUMP-OV-1",
                "company": "OM01",
                "sku": "PUMP-OV-1",
                "name": "Hydraulic Pump",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "120.000000",
                "default_sell_price": "240.00",
                "plant_mrp": {
                    "OM01-01": {
                        "mrp_type": "PD",
                        "safety_stock": "5",
                        "lead_time_days": 10
                    }
                }
            })),
        )
        .await;
        assert_eq!(st_it, StatusCode::CREATED, "{r_it}");

        let (st_so, r_so) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ov-mrp-align-co/master/sales-orders",
            &owner_tok,
            Some(&json!({
                "id": "SO-OV-1",
                "company": "OM01",
                "plant_id": "OM01-01",
                "customer_id": "CUST-OV-1",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-05",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "PUMP-OV-1",
                    "description": "Hydraulic Pump",
                    "qty_ordered": "12",
                    "unit": "ea",
                    "unit_price": "240.00",
                    "requested_date": "2026-06-05"
                }]
            })),
        )
        .await;
        assert_eq!(st_so, StatusCode::CREATED, "{r_so}");

        let (st_md04, md04) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ov-mrp-align-co/mrp/md04?company=OM01&planning_date=2026-06-01",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_md04, StatusCode::OK, "{md04}");
        let live_exceptions = md04["data"]["mrp"]["exceptions"]
            .as_array()
            .expect("live mrp exceptions array");
        assert!(
            !live_exceptions.is_empty(),
            "expected live MRP exceptions for unstocked inside-lead-time demand: {md04}"
        );

        let (st_ov1, ov1) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ov-mrp-align-co/overview?company=OM01&as_of=2026-06-01",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_ov1, StatusCode::OK, "{ov1}");
        assert_eq!(
            ov1["data"]["mrp"]["md07_exceptions"],
            json!(live_exceptions.len())
        );
        assert_eq!(
            ov1["data"]["open_planning_exceptions"],
            json!(live_exceptions.len())
        );

        // Resolving one exception via triage reduces the Overview count by exactly 1.
        let first_exc = &live_exceptions[0];
        let exc_key = format!(
            "{}|{}|{}|{}|{}",
            first_exc["part_id"].as_str().unwrap(),
            first_exc["plant"].as_str().unwrap_or(""),
            first_exc["kind"].as_str().unwrap(),
            first_exc["reference_id"].as_str().unwrap(),
            first_exc["date"].as_str().unwrap(),
        );
        let (st_tr, r_tr) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ov-mrp-align-co/mrp/exceptions/triage",
            &owner_tok,
            Some(&json!({
                "company": "OM01",
                "exception_key": exc_key,
                "status": "resolved",
                "note": "Handled by planner"
            })),
        )
        .await;
        assert_eq!(st_tr, StatusCode::OK, "{r_tr}");

        let (st_ov2, ov2) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ov-mrp-align-co/overview?company=OM01&as_of=2026-06-01",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_ov2, StatusCode::OK, "{ov2}");
        assert_eq!(
            ov2["data"]["mrp"]["md07_exceptions"],
            json!(live_exceptions.len() - 1)
        );
        assert_eq!(
            ov2["data"]["open_planning_exceptions"],
            json!(live_exceptions.len() - 1)
        );
    }

    #[tokio::test]
    async fn enterprise_mfg_overview_and_mrp_report_identical_exceptions_without_contradictory_defer()
    {
        use bomcad_erp_core::EventFilter;

        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_seed, r_seed) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/seed-sample",
            &owner_tok,
            Some(&json!({ "sample": "enterprise_mfg" })),
        )
        .await;
        assert_eq!(st_seed, StatusCode::CREATED, "{r_seed}");
        let slug = r_seed["data"]["slug"].as_str().expect("seeded slug");

        let (st_md04, md04) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{slug}/mrp/md04?company=MH01"),
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_md04, StatusCode::OK, "{md04}");
        let md04_exceptions = md04["data"]["mrp"]["exceptions"]
            .as_array()
            .expect("md04 exceptions");
        assert!(
            !md04_exceptions
                .iter()
                .any(|e| e["part_id"] == "MHC-VALVE-ASSY" && e["kind"] == "defer"),
            "MHC-VALVE-ASSY experiences negative projected stock and should not emit defer: {md04_exceptions:?}"
        );

        let (st_md07, md07) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{slug}/mrp/md07?company=MH01"),
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_md07, StatusCode::OK, "{md07}");
        let md07_group_sum: u64 = md07["data"]["cockpit"]["exception_group_totals"]
            .as_object()
            .expect("group totals")
            .values()
            .filter_map(Value::as_u64)
            .sum();

        let (st_ov, ov) = call_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/{slug}/overview?company=MH01"),
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_ov, StatusCode::OK, "{ov}");
        let ov_count = ov["data"]["mrp"]["md07_exceptions"]
            .as_u64()
            .expect("overview exception count");
        assert_eq!(ov_count, md04_exceptions.len() as u64);
        assert_eq!(ov_count, md07_group_sum);

        let db = state.open_tenant(slug).expect("open seeded tenant db");
        let vendor = db
            .with_reader(|conn| MasterStore::get::<VendorRecord>(conn, "V-FORGE"))
            .expect("read V-FORGE")
            .expect("V-FORGE exists")
            .data;
        assert_eq!(vendor.phone.as_deref(), Some("+49 211 555 0148"));
        let addr = vendor.address.expect("V-FORGE address");
        assert_eq!(addr.street, "Industriepark West 18");
        assert_eq!(addr.postal_code, "40221");
        assert_eq!(addr.city, "Düsseldorf");
        assert_eq!(addr.state, "NW");
        assert_eq!(addr.country_iso2, "DE");

        let po_events = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("MH01")),
                aggregate_id: Some("PO-MH-5001".to_string()),
                ..Default::default()
            })
            .expect("query PO-MH-5001 events");
        let drafted = po_events
            .iter()
            .find(|e| e.event_type == "po.drafted")
            .expect("po.drafted event");
        assert_eq!(drafted.actor_id, "Purchasing Operations");
    }
}
