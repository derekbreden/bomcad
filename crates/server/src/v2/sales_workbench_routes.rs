//! Sales Workbench routes under `/api/v2/tenants/{tenant}/*`:
//! - 3D Geometry-Coupled Variant Configurator (`GET /configurator/families`, `POST /configurator/configure`,
//!   `POST /configurator/domains`, `GET/POST /configurator/custom-families`)
//! - Shared Sales Order Diagnostics & Plain-English Blockers (`GET /sales/orders/{id}/diagnostics`,
//!   `GET /sales/orders/readiness-summary`)
//! - Sales Order Blocks & RBAC Credit/Block Release with Approvals Routing (`POST /sales/orders/{id}/blocks`)
//! - Structured Cross-Department Escalations & Workarounds (`POST /sales/orders/{id}/notes`,
//!   `PATCH /sales/orders/{id}/notes/{note_id}`, `POST /sales/orders/{id}/notes/{note_id}/resolve`,
//!   `GET /sales/escalations`)
//! - B2B Customer 360 (`GET /sales/customers/{id}/360`)
//! - Multi-Plant ATP/CTP & Rescue STO (`POST /sales/atp`, `POST /sales/atp/stage-rescue-sto`)
//! - Tiered Price Lists & Margin-Floor Lookup (`GET/POST /sales/price-lists`, `POST /sales/price-lookup`)

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::list_customer_invoices;
use bomcad_configurator::{
    AvailableDomain, CharacteristicValue, ConfigurationSolver, ConfiguratorError,
    ConfiguredQuoteEngine, DynamicFamilyCatalog, DynamicProductFamily, FamilySummary,
    PriceBreakdownLine, ProductModel, PrunedOption, QuotePricing,
    QuoteStatus as ConfiguratorQuoteStatus,
};
use bomcad_copilots::{
    BlockReleasePayload, CreditReleasePayload, PricingApprovalPayload, ProposalBus, ProposalKind,
    StageProposalRequest, StockTransferPayload, VerificationContext,
};
use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, CustomerId, EventEnvelope, EventFilter, EventStore,
    Money, PartId, PartyTaxInfo, Permission, PlantId, Qty, Role, Unit,
};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    BomRecord, CompanyRecord, CustomerRecord, EcoRecord, ItemKind, ItemRecord, ListQuery,
    MasterEntity, MasterStore, PlantRecord, PostalAddress, PurchaseOrderRecord,
    PurchaseOrderStatus, QuoteEstimateRecord, RoutingRecord, SalesOrderNoteRecord,
    SalesOrderRecord, SalesOrderStatus, StoredEntity, WorkCenterRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::{
    ApsConfig, BomEdge, LotSizingRule, MakeOrBuy, MrpPart, PmBreakdownOutage, ScheduledReceipt,
    SupplySource,
};
use bomcad_ops::{
    Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind, WorkOrder,
    WorkOrderId, WorkOrderStatus,
};
use bomcad_platform_db::{DocumentRow, TenantDb, TenantFileRow};
use bomcad_sales::{
    AtpQuery, CustomerMaster, CustomerTier, DiscountRule, FulfillmentLegKind, GlobalAtpNetwork,
    PlantInventorySnapshot, PriceList, PriceListEntry, SalesMasterCatalog, TransferLane,
    VolumeTier, evaluate_atp_ctp,
};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ops_api::{
    ConfiguratorFamilyInfo, deserialize_decimal_flex, deserialize_opt_decimal_flex,
    list_configurator_families, parse_configuration_selections, resolve_family,
};
use crate::v2::finance_routes::{
    enforce_tenant_read, enforce_tenant_write, open_synced_books_workspace, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, json_v2_with_headers,
    map_erp_err_v2, ok_v2, parse_json_body,
};
use crate::v2::state::V2State;

const SALES_WORKBENCH_WRITER_ID: &str = "v2-sales-workbench";

/// Builds the `/api/v2/tenants/{tenant}/*` router for the Sales Workbench & 3D Variant Configurator.
pub fn sales_workbench_router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/configurator/families",
            get(get_configurator_families),
        )
        .route(
            "/tenants/{tenant}/configurator/configure",
            post(post_configurator_configure),
        )
        .route(
            "/tenants/{tenant}/configurator/domains",
            post(post_configurator_domains),
        )
        .route(
            "/tenants/{tenant}/configurator/custom-families",
            get(get_configurator_custom_families).post(post_configurator_custom_family),
        )
        .route(
            "/tenants/{tenant}/sales/orders/readiness-summary",
            get(get_sales_orders_readiness_summary),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/diagnostics",
            get(get_sales_order_diagnostics),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/blocks",
            post(post_sales_order_blocks),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/request-pricing-approval",
            post(post_sales_order_request_pricing_approval),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/notes",
            post(post_sales_order_note),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/notes/{note_id}",
            patch(patch_sales_order_note),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/notes/{note_id}/resolve",
            post(post_sales_order_note_resolve),
        )
        .route(
            "/tenants/{tenant}/sales/escalations",
            get(get_sales_escalations),
        )
        .route(
            "/tenants/{tenant}/sales/customers/{id}/360",
            get(get_sales_customer_360),
        )
        .route(
            "/tenants/{tenant}/sales/atp",
            post(post_sales_atp),
        )
        .route(
            "/tenants/{tenant}/sales/atp/stage-rescue-sto",
            post(post_sales_atp_stage_rescue_sto),
        )
        .route(
            "/tenants/{tenant}/sales/price-lists",
            get(get_sales_price_lists).post(post_sales_price_list),
        )
        .route(
            "/tenants/{tenant}/sales/price-lookup",
            post(post_sales_price_lookup),
        )
}

/// Alias matching sibling v2 route modules (`quality_routes::router()`, `proposals_routes::router()`).
pub fn router() -> Router<Arc<V2State>> {
    sales_workbench_router()
}

// ============================================================================
// Shared Request / Response Types & Helpers
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct CompanyQuery {
    #[serde(default)]
    pub company: Option<String>,
}

fn default_true_bool() -> bool {
    true
}

/// Distinguishes omitted JSON keys (`None`), explicit JSON `null` (`Some(None)`), and strings (`Some(Some(s))`).
fn deserialize_tri_state_opt_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

fn normalize_opt_text(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_optional_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                ApiV2Err::validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

fn actor_display_label(principal: &AuthenticatedPrincipal) -> String {
    let name = principal.display_name.trim();
    if !name.is_empty() {
        name.to_string()
    } else {
        principal.actor.id.clone()
    }
}

/// Rejects agents and read-only viewer roles immediately after authentication (before JSON parsing).
fn reject_agent_or_viewer_early(principal: &AuthenticatedPrincipal) -> Result<(), ApiV2Err> {
    if principal.is_agent
        || principal.actor.roles.is_empty()
        || principal.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        return Err(ApiV2Err::forbidden(
            "automated agents cannot modify sales order blocks or notes; human authorization is required",
        ));
    }
    if !principal.actor.has_permission(Permission::WriteDraft) {
        return Err(ApiV2Err::forbidden(
            "read-only roles cannot modify sales order blocks or notes",
        ));
    }
    Ok(())
}

/// Enforces non-viewer, non-agent authenticated write access for sales order controls & notes.
fn require_human_sales_writer(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> Result<(), ApiV2Err> {
    reject_agent_or_viewer_early(principal)?;
    enforce_tenant_write(principal, company, plant, Permission::WriteDraft)
}

/// Enforces human commercial write access (`Permission::WriteSales` or `Permission::ManageMasterData`)
/// for VK11 price lists and commercial master controls (`SalesRep`, `Accountant`, `Buyer`, `Admin`).
fn require_sales_or_master_writer(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> Result<(), ApiV2Err> {
    reject_agent_or_viewer_early(principal)?;
    if principal.actor.has_permission(Permission::WriteSales) {
        enforce_tenant_write(principal, company, plant, Permission::WriteSales)
    } else {
        enforce_tenant_write(principal, company, plant, Permission::ManageMasterData)
    }
}

fn list_all_master_stored<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
    include_archived: bool,
) -> Result<Vec<StoredEntity<T>>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items);
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    Ok(list_all_master_stored::<T>(db, company, false)?
        .into_iter()
        .map(|s| s.data)
        .collect())
}

fn load_sales_order_for_company(
    db: &TenantDb,
    company: &CompanyCode,
    so_id: &str,
) -> Result<StoredEntity<SalesOrderRecord>, ApiV2Err> {
    let stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("sales order '{so_id}' not found")))?;
    if &stored.data.company != company {
        return Err(ApiV2Err::not_found(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    Ok(stored)
}

fn load_customer_for_order(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &CustomerId,
) -> Result<Option<CustomerRecord>, ApiV2Err> {
    db.with_reader(|conn| {
        if let Some(stored) = MasterStore::get::<CustomerRecord>(conn, customer_id.as_str())?
            && &stored.data.company == company
        {
            return Ok(Some(stored.data));
        }
        if let Some(stored) =
            MasterStore::get_by_code::<CustomerRecord>(conn, company.as_str(), customer_id.as_str())?
        {
            return Ok(Some(stored.data));
        }
        Ok(None)
    })
    .map_err(map_erp_err_v2)
}

fn is_address_populated(addr: Option<&PostalAddress>) -> bool {
    let Some(a) = addr else {
        return false;
    };
    !a.street.trim().is_empty() || !a.city.trim().is_empty()
}

fn is_open_sales_order_status(status: SalesOrderStatus) -> bool {
    !matches!(
        status,
        SalesOrderStatus::Closed
            | SalesOrderStatus::Cancelled
            | SalesOrderStatus::Invoiced
            | SalesOrderStatus::Shipped
    )
}

fn sales_order_open_value(order: &SalesOrderRecord) -> Decimal {
    order
        .lines
        .iter()
        .map(|l| {
            let open_qty = (l.qty_ordered - l.qty_shipped).max(Decimal::ZERO);
            (open_qty * l.unit_price).round_dp(2)
        })
        .sum()
}

fn sales_order_total_value(order: &SalesOrderRecord) -> Decimal {
    order
        .lines
        .iter()
        .map(|l| (l.qty_ordered * l.unit_price).round_dp(2))
        .sum()
}

fn resolved_payer_id(order: &SalesOrderRecord) -> CustomerId {
    order
        .partners
        .as_ref()
        .and_then(|p| p.payer_customer_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CustomerId::new)
        .unwrap_or_else(|| order.customer_id.clone())
}

fn document_matches_customer(
    doc: &DocumentRow,
    cust_id: &str,
    cust_code: Option<&str>,
    cust_name: Option<&str>,
) -> bool {
    if let Some(ref pid) = doc.party_id {
        if pid.eq_ignore_ascii_case(cust_id)
            || cust_code.is_some_and(|code| pid.eq_ignore_ascii_case(code))
            || cust_name.is_some_and(|name| pid.eq_ignore_ascii_case(name))
        {
            return true;
        }
    }
    if let Ok(val) = serde_json::from_str::<Value>(&doc.payload_json) {
        for key in ["customer_id", "counterparty_id", "party_id"] {
            if let Some(s) = val.get(key).and_then(Value::as_str)
                && (s.eq_ignore_ascii_case(cust_id)
                    || cust_code.is_some_and(|code| s.eq_ignore_ascii_case(code)))
            {
                return true;
            }
        }
        if let Some(cname) = val.get("customer_name").and_then(Value::as_str)
            && cust_name.is_some_and(|name| cname.eq_ignore_ascii_case(name))
        {
            return true;
        }
    }
    false
}

fn open_ar_from_documents(
    docs: &[DocumentRow],
    customer_id: &CustomerId,
    customer: Option<&CustomerRecord>,
) -> Decimal {
    let cust_id = customer_id.as_str();
    let cust_code = customer.map(|c| c.code.as_str());
    let cust_name = customer.map(|c| c.name.as_str());

    docs.iter()
        .filter(|doc| {
            let st = doc.status.trim().to_ascii_lowercase();
            !matches!(st.as_str(), "paid" | "voided" | "cancelled" | "credited")
        })
        .filter(|doc| document_matches_customer(doc, cust_id, cust_code, cust_name))
        .filter_map(|doc| Decimal::from_str(doc.balance_str.trim()).ok())
        .filter(|bal| *bal > Decimal::ZERO)
        .sum()
}

fn parse_customer_tier(raw: Option<&str>) -> CustomerTier {
    raw.map(CustomerTier::parse)
        .unwrap_or(CustomerTier::Standard)
        .canonical()
}

fn default_company_currency(db: &TenantDb, company: &CompanyCode) -> Currency {
    db.with_reader(|conn| {
        Ok(
            MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency),
        )
    })
    .ok()
    .flatten()
    .unwrap_or(Currency::USD)
}

fn customer_master_adapter(
    customer: Option<&CustomerRecord>,
    customer_id: &CustomerId,
    company: &CompanyCode,
    currency: Currency,
    price_list_id: &str,
) -> CustomerMaster {
    let addr = customer.and_then(|c| c.billing_address.as_ref().or(c.shipping_address.as_ref()));
    CustomerMaster {
        id: customer
            .map(|c| c.id.clone())
            .unwrap_or_else(|| customer_id.clone()),
        company: company.clone(),
        default_plant: PlantId::new("DEFAULT"),
        tier: parse_customer_tier(customer.and_then(|c| c.customer_tier.as_deref())),
        tax_info: PartyTaxInfo {
            legal_name: customer
                .map(|c| c.name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| customer_id.as_str().to_string()),
            tax_id: customer
                .and_then(|c| c.exemption_cert_no.clone())
                .unwrap_or_default(),
            country_iso2: addr
                .map(|a| a.country_iso2.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "US".to_string()),
            postal_code: addr.map(|a| a.postal_code.clone()).unwrap_or_default(),
            state: addr.map(|a| a.state.clone()).unwrap_or_default(),
            city: addr.map(|a| a.city.clone()).unwrap_or_default(),
            street: addr.map(|a| a.street.clone()).unwrap_or_default(),
            tax_regime: None,
            email: customer.and_then(|c| c.email.clone()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: customer.and_then(|c| c.exemption_cert_no.clone()),
        },
        currency,
        payment_terms: format!(
            "Net {}",
            customer.map(|c| c.payment_terms_days).unwrap_or(30)
        ),
        payment_days: i64::from(customer.map(|c| c.payment_terms_days).unwrap_or(30)),
        payment_method: "PPD".to_string(),
        payment_form: "30".to_string(),
        buyer_reference: None,
        credit_limit: Money::new(
            customer.and_then(|c| c.credit_limit).unwrap_or(Decimal::ZERO),
            currency,
        ),
        price_list_id: price_list_id.to_string(),
        negotiated_discount_pct: Decimal::ZERO,
        active: true,
    }
}

fn sanitize_sku_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else if ch == '.' {
            out.push('P');
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn build_configured_sku(
    family_code: &str,
    values: &BTreeMap<String, CharacteristicValue>,
) -> String {
    let base = sanitize_sku_token(family_code);
    let mut canonical = String::new();
    let mut tokens = Vec::new();
    for (k, v) in values {
        let val_str = match v {
            CharacteristicValue::Enum(s) => sanitize_sku_token(s),
            CharacteristicValue::Int(i) => i.to_string(),
            CharacteristicValue::Decimal(d) => sanitize_sku_token(&d.normalize().to_string()),
            CharacteristicValue::Bool(b) => {
                if *b {
                    "Y".to_string()
                } else {
                    "N".to_string()
                }
            }
        };
        if !canonical.is_empty() {
            canonical.push('|');
        }
        canonical.push_str(k);
        canonical.push('=');
        canonical.push_str(&val_str);
        if !val_str.is_empty() {
            tokens.push(val_str);
        }
    }

    if tokens.is_empty() {
        return base;
    }

    let joined = format!("{base}-{}", tokens.join("-"));
    if joined.len() <= 52 {
        return joined;
    }

    let hash = format!("{:x}", Sha256::digest(canonical.as_bytes()));
    let short_tokens: Vec<&str> = tokens.iter().take(3).map(String::as_str).collect();
    let prefix = format!("{base}-{}", short_tokens.join("-"));
    let trimmed = if prefix.len() > 44 {
        prefix[..44].trim_end_matches('-')
    } else {
        prefix.as_str()
    };
    format!("{trimmed}-{}", hash[..6].to_ascii_uppercase())
}

fn persist_cpq_mesh_to_tenant_files(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    family_code: &str,
    quote_id: &str,
    mesh_bytes: &[u8],
) -> Option<String> {
    let tenant_dir = state.tenants.tenant_dir(tenant).ok()?;
    let files_dir = tenant_dir.join("files");
    std::fs::create_dir_all(&files_dir).ok()?;

    let sha256 = format!("{:x}", Sha256::digest(mesh_bytes));
    if let Ok(Some(existing)) = db.get_tenant_file_by_sha256(company, &sha256)
        && tenant_dir.join(&existing.storage_rel_path).is_file()
    {
        return Some(existing.file_id);
    }

    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        std::fs::write(&blob_path, mesh_bytes).ok()?;
    }

    let seq = db.next_sequence(&format!("FILE-{}", company.as_str())).ok()?;
    let file_id = format!("FILE-{seq:06}");
    let slug = family_code.to_ascii_lowercase().replace('-', "_");
    let filename = format!("cpq-{slug}-{}.mesh", &sha256[..10]);
    let row = TenantFileRow {
        file_id: file_id.clone(),
        company: company.clone(),
        filename,
        mime_type: "application/octet-stream".to_string(),
        sha256: sha256.clone(),
        size_bytes: mesh_bytes.len() as u64,
        storage_rel_path: format!("files/{sha256}"),
        linked_entity_kind: Some("configurator_quote".to_string()),
        linked_entity_id: Some(quote_id.to_string()),
        uploaded_by: actor_id.to_string(),
        created_at: Utc::now().to_rfc3339(),
        doc_number: None,
        revision: None,
        pdm_state: "in_work".to_string(),
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: None,
        eco_id: None,
    };
    db.insert_tenant_file(&row).ok()?;
    Some(file_id)
}

fn load_custom_families_for_company(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<DynamicProductFamily>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("cpq_family".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut latest: BTreeMap<String, DynamicProductFamily> = BTreeMap::new();
    for ev in events {
        if ev.event_type == "cpq.family_upserted"
            && let Ok(fam) = DynamicProductFamily::from_json_value(ev.payload)
            && fam.company == *company
        {
            latest.insert(fam.family_code.clone(), fam);
        }
    }
    Ok(latest.into_values().collect())
}

fn build_family_catalog_for_company(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<(DynamicFamilyCatalog, BTreeMap<String, DynamicProductFamily>), ApiV2Err> {
    let mut catalog = DynamicFamilyCatalog::with_builtins();
    let custom_list = load_custom_families_for_company(db, company)?;
    let mut custom_map = BTreeMap::new();
    for fam in custom_list {
        let code = fam.family_code.clone();
        if catalog.register_dynamic(fam.clone()).is_ok() {
            custom_map.insert(code, fam);
        }
    }
    Ok((catalog, custom_map))
}

fn resolve_model_from_catalog(
    catalog: &DynamicFamilyCatalog,
    family_id: &str,
) -> Result<(String, ProductModel), ApiV2Err> {
    let trimmed = family_id.trim();
    if let Ok((model, _builder)) = resolve_family(trimmed) {
        return Ok((model.family_code.clone(), model));
    }
    if let Some(model) = catalog.get_model(trimmed) {
        return Ok((model.family_code.clone(), model.clone()));
    }
    for summary in catalog.list_families() {
        if summary.family_code.eq_ignore_ascii_case(trimmed)
            && let Some(model) = catalog.get_model(&summary.family_code)
        {
            return Ok((model.family_code.clone(), model.clone()));
        }
    }
    Err(ApiV2Err::not_found(format!(
        "unknown product family '{trimmed}'"
    )))
}

// ============================================================================
// 1. 3D Variant Configurator on v2 (CU50: Families, Configure, Domains, Custom Families)
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/configurator/families`
///
/// Lists all live configurable product families backed by `bomcad-configurator`
/// (built-in families plus any active tenant-defined `DynamicProductFamily` records).
pub async fn get_configurator_families(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let mut families = list_configurator_families();
    let custom_families = load_custom_families_for_company(&db, &company)?;
    let mut existing_codes: BTreeSet<String> = families
        .iter()
        .map(|f| f.family_id.to_ascii_uppercase())
        .collect();
    for fam in custom_families {
        if !fam.active {
            continue;
        }
        if existing_codes.insert(fam.family_code.to_ascii_uppercase()) {
            let m = fam.to_product_model();
            families.push(ConfiguratorFamilyInfo {
                family_id: m.family_code,
                name: m.name,
                description: m.description,
                revision: m.revision.to_string(),
                plant: m.plant.to_string(),
                currency: m.pricing.currency,
                base_price: m.pricing.base_price,
                characteristics: m.characteristics,
                rules: m.rules,
                super_bom_items: m.super_bom.len(),
                super_routing_ops: m.super_routing.len(),
            });
        }
    }

    ok_v2(json!({
        "company": company.as_str(),
        "families": families,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ConfigureVariantRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "family_code")]
    pub family_id: String,
    #[serde(default)]
    pub selections: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub options: Option<BTreeMap<String, Value>>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub qty: Option<Decimal>,
    #[serde(default)]
    pub customer_id: Option<String>,
}

#[derive(Debug, Clone)]
struct Vk11ConfiguratorPricing {
    price_list_id: String,
    price_list_name: String,
    customer_tier: String,
    pre_discount_unit_price: Decimal,
    applied_discount_pct: Decimal,
    discount_amount: Decimal,
    applied_rules: Vec<String>,
}

/// Applies active `VK11` customer price-list overrides and tier discount rules onto a configured
/// variant's [`QuotePricing`] when `customer_id` is supplied. Leaves un-targeted calls unchanged.
fn apply_vk11_pricing_to_configurator(
    db: &TenantDb,
    company: &CompanyCode,
    customer_opt: Option<&CustomerRecord>,
    customer_id: Option<&str>,
    family_code: &str,
    configured_sku: &str,
    qty: Decimal,
    pricing: &mut QuotePricing,
) -> Option<Vk11ConfiguratorPricing> {
    customer_id?;
    let catalog = SalesMasterCatalog::rebuild_from_store(db, Some(company)).ok()?;
    if catalog.price_lists.is_empty() {
        return None;
    }

    let today = Utc::now().date_naive();
    let tier = parse_customer_tier(customer_opt.and_then(|c| c.customer_tier.as_deref()));
    let sku_part = PartId::new(configured_sku);
    let family_part = PartId::new(family_code);

    let pl_matches_sku_or_rule = |pl: &PriceList| -> bool {
        if !pl.is_effective_on(today) {
            return false;
        }
        if pl.entries.contains_key(&sku_part) || pl.entries.contains_key(&family_part) {
            return true;
        }
        pl.discount_rules.iter().any(|rule| {
            rule.applies(tier, &sku_part, qty, today)
                || rule.applies(tier, &family_part, qty, today)
        })
    };

    let selected_pl: &PriceList = customer_opt
        .and_then(|c| c.price_list_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|pl_id| catalog.price_lists.get(pl_id))
        .filter(|pl| pl.is_effective_on(today))
        .or_else(|| catalog.price_lists.values().find(|pl| pl_matches_sku_or_rule(pl)))?;

    let matched_entry = selected_pl
        .entries
        .get(&sku_part)
        .or_else(|| selected_pl.entries.get(&family_part));

    let pre_discount_unit_price = pricing.list_price.amount;
    let minor_dp = pricing.currency.minor_units();
    let mut changed = false;

    // Exact configured-SKU entry on the active price list can adjust the base configured price.
    if let Some(exact_entry) = selected_pl.entries.get(&sku_part)
        && selected_pl.currency == pricing.currency
    {
        let entry_price = exact_entry.list_price_for_qty(qty).round_dp(minor_dp);
        if entry_price > Decimal::ZERO && entry_price != pricing.list_price.amount {
            let delta = (entry_price - pricing.list_price.amount).round_dp(minor_dp);
            pricing.breakdown.push(PriceBreakdownLine {
                rule_id: format!("VK11:{}:ENTRY", selected_pl.id),
                description: format!(
                    "Price list '{}' ({}) unit price",
                    selected_pl.name,
                    exact_entry.part_id.as_str()
                ),
                amount: Money::new(delta, pricing.currency),
            });
            pricing.list_price = Money::new(entry_price, pricing.currency);
            changed = true;
        }
    }

    let mut combined_discount_pct = Decimal::ZERO;
    let mut applied_rules: Vec<String> = Vec::new();
    for rule in &selected_pl.discount_rules {
        if rule.applies(tier, &sku_part, qty, today)
            || rule.applies(tier, &family_part, qty, today)
        {
            combined_discount_pct += rule.discount_pct;
            applied_rules.push(rule.name.clone());
        }
    }
    let max_cap = matched_entry
        .map(|e| e.max_discount_pct)
        .unwrap_or(Decimal::from(100));
    let applied_discount_pct = combined_discount_pct
        .min(max_cap)
        .min(Decimal::from(100))
        .max(Decimal::ZERO);

    let mut discount_amount = Decimal::ZERO;
    if applied_discount_pct > Decimal::ZERO {
        let base_for_discount = pricing.list_price.amount;
        discount_amount =
            (base_for_discount * applied_discount_pct / Decimal::from(100)).round_dp(minor_dp);
        let net_unit = (base_for_discount - discount_amount)
            .max(Decimal::ZERO)
            .round_dp(minor_dp);
        let rule_label = if applied_rules.is_empty() {
            format!("{} tier", tier.as_str())
        } else {
            applied_rules.join(", ")
        };
        pricing.breakdown.push(PriceBreakdownLine {
            rule_id: format!("VK11:{}", selected_pl.id),
            description: format!(
                "Price list '{}' discount ({}% — {})",
                selected_pl.name,
                applied_discount_pct.normalize(),
                rule_label
            ),
            amount: Money::new(-discount_amount, pricing.currency),
        });
        pricing.list_price = Money::new(net_unit, pricing.currency);
        changed = true;
    }

    if !changed {
        return None;
    }

    let net_unit_price = pricing.list_price.amount;
    let gross_margin_amt = (net_unit_price - pricing.total_cost.amount).round_dp(minor_dp);
    pricing.gross_margin = Money::new(gross_margin_amt, pricing.currency);
    pricing.margin_percent = if net_unit_price > Decimal::ZERO {
        (((net_unit_price - pricing.total_cost.amount) * Decimal::from(100)) / net_unit_price)
            .round_dp(2)
    } else {
        Decimal::ZERO
    };

    Some(Vk11ConfiguratorPricing {
        price_list_id: selected_pl.id.clone(),
        price_list_name: selected_pl.name.clone(),
        customer_tier: tier.as_str().to_string(),
        pre_discount_unit_price,
        applied_discount_pct,
        discount_amount,
        applied_rules,
    })
}

fn attach_vk11_fields(payload: &mut Value, vk11: Option<Vk11ConfiguratorPricing>) {
    if let (Some(obj), Some(info)) = (payload.as_object_mut(), vk11) {
        obj.insert("price_list_id".to_string(), json!(info.price_list_id));
        obj.insert("price_list_name".to_string(), json!(info.price_list_name));
        obj.insert("customer_tier".to_string(), json!(info.customer_tier));
        obj.insert(
            "pre_discount_unit_price".to_string(),
            json!(info.pre_discount_unit_price.to_string()),
        );
        obj.insert(
            "applied_discount_pct".to_string(),
            json!(info.applied_discount_pct.normalize().to_string()),
        );
        obj.insert(
            "discount_amount".to_string(),
            json!(info.discount_amount.to_string()),
        );
        obj.insert(
            "applied_discount_rules".to_string(),
            json!(info.applied_rules),
        );
    }
}

/// `POST /api/v2/tenants/{tenant}/configurator/configure`
///
/// Runs the live `bomcad-configurator` constraint solver, Super-BOM / Super-Routing explosion,
/// pricing & lead-time engine, and parametric 3D `bomcad-fit` clash/clearance check across both
/// built-in and tenant-defined custom product families.
pub async fn post_configurator_configure(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ConfigureVariantRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    principal
        .authorize(&company, Permission::ConfigureQuote)
        .map_err(map_erp_err_v2)?;

    let qty = req.qty.unwrap_or(Decimal::ONE);
    if qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation("qty must be greater than zero"));
    }

    let mut merged_selections = req.options.unwrap_or_default();
    if let Some(sel) = req.selections {
        merged_selections.extend(sel);
    }

    let customer_id = normalize_opt_text(req.customer_id);
    let customer_opt = match customer_id.as_deref() {
        Some(cid) => load_customer_for_order(&db, &company, &CustomerId::new(cid))?,
        None => None,
    };
    let customer_name = customer_opt.as_ref().map(|c| c.name.clone());

    let (catalog, custom_map) = build_family_catalog_for_company(&db, &company)?;
    let (canonical_code, model) = resolve_model_from_catalog(&catalog, &req.family_id)?;
    let input =
        parse_configuration_selections(&model, &merged_selections).map_err(map_erp_err_v2)?;
    let engine = ConfiguredQuoteEngine::new();

    // Check if this is a custom family without 3D geometry.
    let custom_without_3d = custom_map
        .get(&canonical_code)
        .is_some_and(|fam| fam.geometry.is_none());

    if custom_without_3d {
        return match catalog.solve_and_explode(&canonical_code, &input) {
            Ok((solved, mut manufacturing)) => {
                let configured_sku = build_configured_sku(&canonical_code, &solved.values);
                let quote_id_str = format!("CPQ-{}", Utc::now().timestamp_millis());
                let vk11_applied = apply_vk11_pricing_to_configurator(
                    &db,
                    &company,
                    customer_opt.as_ref(),
                    customer_id.as_deref(),
                    &canonical_code,
                    &configured_sku,
                    qty,
                    &mut manufacturing.pricing,
                );
                let unit_price = manufacturing.pricing.list_price.amount;
                let unit_cost = manufacturing.pricing.total_cost.amount;
                let extended_price = (unit_price * qty).round_dp(2);
                let extended_cost = (unit_cost * qty).round_dp(2);

                let mut resp = json!({
                    "company": company.as_str(),
                    "status": "verified",
                    "family_id": &canonical_code,
                    "configured_sku": &configured_sku,
                    "quote_id": &quote_id_str,
                    "qty": qty.to_string(),
                    "customer_id": &customer_id,
                    "customer_name": &customer_name,
                    "currency": manufacturing.pricing.currency,
                    "unit_price": unit_price.to_string(),
                    "extended_price": extended_price.to_string(),
                    "unit_cost": &manufacturing.pricing.total_cost,
                    "selling_price": &manufacturing.pricing.list_price,
                    "extended_cost": extended_cost.to_string(),
                    "margin_pct": manufacturing.pricing.margin_percent.to_string(),
                    "lead_days": manufacturing.total_lead_days,
                    "shop_lead_days": manufacturing.shop_lead_days,
                    "file_id": Value::Null,
                    "mesh_url": Value::Null,
                    "solid_count": 0,
                    "triangle_count": 0,
                    "configuration": &solved,
                    "fit_results": Vec::<Value>::new(),
                    "bom": &manufacturing.bom,
                    "bom_lines": &manufacturing.bom.lines,
                    "routing": &manufacturing.routing,
                    "pricing": &manufacturing.pricing,
                    "violations": Vec::<Value>::new(),
                    "geometry_violations": Vec::<Value>::new(),
                    "constraint_violations": Vec::<Value>::new(),
                    "error": Value::Null,
                });
                attach_vk11_fields(&mut resp, vk11_applied);
                ok_v2(resp)
            }
            Err(err) => map_configurator_error_response(
                &company,
                &model,
                qty,
                &customer_id,
                &customer_name,
                err,
            ),
        };
    }

    match catalog.configure_and_verify(&engine, &canonical_code, &input) {
        Ok(mut quote) => {
            let status = match quote.status {
                ConfiguratorQuoteStatus::Verified => "verified",
                ConfiguratorQuoteStatus::BlockedByGeometry => "blocked_by_geometry",
            };
            let quote_id_str = quote.quote_id.to_string();
            let configured_sku =
                build_configured_sku(&quote.family_code, &quote.configuration.values);

            let (file_id, mesh_url) = if !principal.is_agent {
                match quote.to_mesh_bytes() {
                    Ok(bytes) => {
                        let fid = persist_cpq_mesh_to_tenant_files(
                            &state,
                            &tenant,
                            &db,
                            &company,
                            &principal.actor.id,
                            &quote.family_code,
                            &quote_id_str,
                            &bytes,
                        );
                        let url = fid
                            .as_ref()
                            .map(|id| format!("/api/v2/tenants/{tenant}/cad/models/{id}"));
                        (fid, url)
                    }
                    Err(_) => (None, None),
                }
            } else {
                (None, None)
            };

            let vk11_applied = apply_vk11_pricing_to_configurator(
                &db,
                &company,
                customer_opt.as_ref(),
                customer_id.as_deref(),
                &quote.family_code,
                &configured_sku,
                qty,
                &mut quote.manufacturing.pricing,
            );

            let unit_price = quote.manufacturing.pricing.list_price.amount;
            let unit_cost = quote.manufacturing.pricing.total_cost.amount;
            let extended_price = (unit_price * qty).round_dp(2);
            let extended_cost = (unit_cost * qty).round_dp(2);
            let violations_json: Vec<Value> = quote
                .violations
                .iter()
                .filter_map(|v| serde_json::to_value(v).ok())
                .collect();

            let mut resp = json!({
                "company": company.as_str(),
                "status": status,
                "family_id": &quote.family_code,
                "configured_sku": &configured_sku,
                "quote_id": &quote_id_str,
                "qty": qty.to_string(),
                "customer_id": &customer_id,
                "customer_name": &customer_name,
                "currency": quote.manufacturing.pricing.currency,
                "unit_price": unit_price.to_string(),
                "extended_price": extended_price.to_string(),
                "unit_cost": &quote.manufacturing.pricing.total_cost,
                "selling_price": &quote.manufacturing.pricing.list_price,
                "extended_cost": extended_cost.to_string(),
                "margin_pct": quote.manufacturing.pricing.margin_percent.to_string(),
                "lead_days": quote.manufacturing.total_lead_days,
                "shop_lead_days": quote.manufacturing.shop_lead_days,
                "file_id": &file_id,
                "mesh_url": &mesh_url,
                "solid_count": quote.scene.solids.len(),
                "triangle_count": quote.scene.triangle_count(),
                "configuration": &quote.configuration,
                "fit_results": &quote.fit_results,
                "bom": &quote.manufacturing.bom,
                "bom_lines": &quote.manufacturing.bom.lines,
                "routing": &quote.manufacturing.routing,
                "pricing": &quote.manufacturing.pricing,
                "violations": &violations_json,
                "geometry_violations": &quote.violations,
                "constraint_violations": Vec::<Value>::new(),
                "error": Value::Null,
            });
            attach_vk11_fields(&mut resp, vk11_applied);
            ok_v2(resp)
        }
        Err(err) => map_configurator_error_response(
            &company,
            &model,
            qty,
            &customer_id,
            &customer_name,
            err,
        ),
    }
}

fn map_configurator_error_response(
    company: &CompanyCode,
    model: &ProductModel,
    qty: Decimal,
    customer_id: &Option<String>,
    customer_name: &Option<String>,
    err: ConfiguratorError,
) -> ApiV2Result {
    match err {
        ConfiguratorError::ConstraintConflict(conflicts) => {
            let violations_json: Vec<Value> = conflicts
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            ok_v2(json!({
                "company": company.as_str(),
                "status": "invalid_constraints",
                "family_id": &model.family_code,
                "configured_sku": Value::Null,
                "quote_id": Value::Null,
                "qty": qty.to_string(),
                "customer_id": customer_id,
                "customer_name": customer_name,
                "currency": model.pricing.currency,
                "unit_price": Value::Null,
                "extended_price": Value::Null,
                "unit_cost": Value::Null,
                "selling_price": Value::Null,
                "extended_cost": Value::Null,
                "margin_pct": Value::Null,
                "lead_days": Value::Null,
                "shop_lead_days": Value::Null,
                "file_id": Value::Null,
                "mesh_url": Value::Null,
                "solid_count": Value::Null,
                "triangle_count": Value::Null,
                "configuration": Value::Null,
                "fit_results": Vec::<Value>::new(),
                "bom": Value::Null,
                "bom_lines": Vec::<Value>::new(),
                "routing": Value::Null,
                "pricing": Value::Null,
                "violations": &violations_json,
                "geometry_violations": Vec::<Value>::new(),
                "constraint_violations": &conflicts,
                "error": "Configuration rules do not allow this combination of options.",
            }))
        }
        other @ (ConfiguratorError::DomainViolation { .. }
        | ConfiguratorError::IncompleteConfiguration(_)
        | ConfiguratorError::UnknownCharacteristic(_, _)) => {
            let msg = other.to_string();
            ok_v2(json!({
                "company": company.as_str(),
                "status": "invalid_constraints",
                "family_id": &model.family_code,
                "configured_sku": Value::Null,
                "quote_id": Value::Null,
                "qty": qty.to_string(),
                "customer_id": customer_id,
                "customer_name": customer_name,
                "currency": model.pricing.currency,
                "unit_price": Value::Null,
                "extended_price": Value::Null,
                "unit_cost": Value::Null,
                "selling_price": Value::Null,
                "extended_cost": Value::Null,
                "margin_pct": Value::Null,
                "lead_days": Value::Null,
                "shop_lead_days": Value::Null,
                "file_id": Value::Null,
                "mesh_url": Value::Null,
                "solid_count": Value::Null,
                "triangle_count": Value::Null,
                "configuration": Value::Null,
                "fit_results": Vec::<Value>::new(),
                "bom": Value::Null,
                "bom_lines": Vec::<Value>::new(),
                "routing": Value::Null,
                "pricing": Value::Null,
                "violations": vec![json!({ "rule_id": "DOMAIN", "explanation": &msg })],
                "geometry_violations": Vec::<Value>::new(),
                "constraint_violations": Vec::<Value>::new(),
                "error": &msg,
            }))
        }
        other => Err(ApiV2Err::validation(other.to_string())),
    }
}

#[derive(Debug, Deserialize)]
pub struct ConfiguratorDomainsRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "family_code")]
    pub family_id: String,
    #[serde(default)]
    pub selections: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub options: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlattenedPrunedOption {
    pub characteristic: String,
    pub value: CharacteristicValue,
    pub rule_id: String,
    pub reason: String,
}

/// `POST /api/v2/tenants/{tenant}/configurator/domains`
///
/// Runs interactive constraint-propagation domain pruning (`ConfigurationSolver::available_options`)
/// for every characteristic of `family_id`, returning surviving allowed values and pruned options
/// explaining WHY each incompatible option is dimmed.
pub async fn post_configurator_domains(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ConfiguratorDomainsRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let mut merged_selections = req.options.unwrap_or_default();
    if let Some(sel) = req.selections {
        merged_selections.extend(sel);
    }

    let (catalog, _custom_map) = build_family_catalog_for_company(&db, &company)?;
    let (canonical_code, model) = resolve_model_from_catalog(&catalog, &req.family_id)?;
    let input =
        parse_configuration_selections(&model, &merged_selections).map_err(map_erp_err_v2)?;

    let mut domains: Vec<AvailableDomain> = Vec::with_capacity(model.characteristics.len());
    let mut domains_by_characteristic: BTreeMap<String, AvailableDomain> = BTreeMap::new();
    let mut pruned_options: Vec<FlattenedPrunedOption> = Vec::new();

    for def in &model.characteristics {
        let dom = ConfigurationSolver::available_options(&model, &input, &def.name)
            .map_err(|e| ApiV2Err::validation(e.to_string()))?;
        for PrunedOption {
            value,
            rule_id,
            reason,
        } in &dom.pruned
        {
            pruned_options.push(FlattenedPrunedOption {
                characteristic: dom.characteristic.clone(),
                value: value.clone(),
                rule_id: rule_id.clone(),
                reason: reason.clone(),
            });
        }
        domains_by_characteristic.insert(dom.characteristic.clone(), dom.clone());
        domains.push(dom);
    }

    ok_v2(json!({
        "company": company.as_str(),
        "family_id": canonical_code,
        "domains": domains,
        "domains_by_characteristic": domains_by_characteristic,
        "pruned_options": pruned_options,
    }))
}

/// `GET /api/v2/tenants/{tenant}/configurator/custom-families`
///
/// Lists all tenant-defined custom `DynamicProductFamily` definitions persisted in this tenant.
pub async fn get_configurator_custom_families(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let custom_families = load_custom_families_for_company(&db, &company)?;
    let mut custom_catalog = DynamicFamilyCatalog::empty();
    for fam in &custom_families {
        let _ = custom_catalog.register_dynamic(fam.clone());
    }
    let summaries: Vec<FamilySummary> = custom_catalog.list_families();

    ok_v2(json!({
        "company": company.as_str(),
        "count": custom_families.len(),
        "families": custom_families,
        "summaries": summaries,
    }))
}

/// `POST /api/v2/tenants/{tenant}/configurator/custom-families`
///
/// Validates and persists a tenant-defined custom `DynamicProductFamily` into `TenantDb` so shops
/// can define custom configurable product families alongside built-in CPQ families.
pub async fn post_configurator_custom_family(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let mut payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ConfigureQuote)?;

    if let Some(obj) = payload.as_object_mut() {
        obj.insert("company".to_string(), Value::String(company.as_str().to_string()));
    }

    let family = DynamicProductFamily::from_json_value(payload)
        .map_err(|e| ApiV2Err::validation(e.to_string()))?;
    family
        .validate()
        .map_err(|e| ApiV2Err::validation(e.to_string()))?;

    let mut catalog = DynamicFamilyCatalog::empty();
    catalog
        .register_dynamic(family.clone())
        .map_err(|e| ApiV2Err::validation(e.to_string()))?;
    let summary = catalog.list_families().into_iter().next();

    let ev = EventEnvelope::new(
        company.clone(),
        Some(family.plant.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "cpq_family",
        &family.family_code,
        "cpq.family_upserted",
        family
            .to_json_value()
            .map_err(|e| ApiV2Err::validation(e.to_string()))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "cpq.family_upserted",
            "company": company.as_str(),
            "family_code": &family.family_code,
            "name": &family.name,
            "actor": &principal.actor.id,
        }),
    );

    created_v2(json!({
        "company": company.as_str(),
        "family": &family,
        "summary": summary,
    }))
}

// ============================================================================
// 2. Shared Single-Source-of-Truth Sales Order Diagnostics & Batch Readiness
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderCustomerSummary {
    pub id: String,
    pub name: String,
    pub payer_id: String,
    pub payer_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit_limit: Option<String>,
    pub credit_hold: bool,
    pub open_ar_estimate: String,
    pub open_so_backlog: String,
    pub order_total: String,
    pub total_exposure: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_block: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_block: Option<String>,
    pub tax_exempt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_cert_no: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderLineAvailability {
    pub line_no: u32,
    pub item_id: String,
    pub part_id: String,
    pub description: String,
    pub unit: String,
    pub qty_ordered: String,
    pub qty_shipped: String,
    pub qty_open: String,
    pub on_hand: String,
    pub available: String,
    pub shortfall: String,
    pub status: String, // "available" | "partial" | "short"
    pub is_configured_mto: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderBlocker {
    pub code: String,
    pub severity: String,   // "error" | "warning"
    pub department: String, // "Finance" | "Engineering" | "Operations" | "Sales" | "Master Data" | "Pricing"
    pub title: String,
    pub detail: String,
    pub suggested_action: String,
    pub owner_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_contact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderDiagnosticsResult {
    pub company: String,
    pub order: SalesOrderRecord,
    pub customer: SalesOrderCustomerSummary,
    pub line_availability: Vec<SalesOrderLineAvailability>,
    pub blockers: Vec<SalesOrderBlocker>,
    pub can_ship: bool,
    pub error_count: usize,
    pub warning_count: usize,
}

struct DiagnosticsCompanySnapshot {
    company: CompanyCode,
    company_contact: Option<String>,
    ledger: StockLedger,
    ecos: Vec<EcoRecord>,
    customers_by_id: BTreeMap<String, CustomerRecord>,
    customers_by_code: BTreeMap<String, CustomerRecord>,
    items_by_id: BTreeMap<String, StoredEntity<ItemRecord>>,
    items_by_sku: BTreeMap<String, StoredEntity<ItemRecord>>,
    all_orders: Vec<SalesOrderRecord>,
    invoice_docs: Vec<DocumentRow>,
    price_catalog: SalesMasterCatalog,
    pricing_approved_orders: BTreeSet<String>,
}

impl DiagnosticsCompanySnapshot {
    fn load(db: &TenantDb, company: &CompanyCode) -> Result<Self, ApiV2Err> {
        let company_contact = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                    .and_then(|s| s.data.email))
            })
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());

        let ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
        let ecos: Vec<EcoRecord> = db
            .with_reader(|conn| MasterStore::list_ecos(conn, company.as_str()))
            .unwrap_or_default();

        let customers = list_all_master::<CustomerRecord>(db, company)?;
        let mut customers_by_id = BTreeMap::new();
        let mut customers_by_code = BTreeMap::new();
        for c in customers {
            if !c.code.trim().is_empty() {
                customers_by_code.insert(c.code.to_ascii_uppercase(), c.clone());
            }
            customers_by_id.insert(c.id.as_str().to_string(), c);
        }

        let item_envs = list_all_master_stored::<ItemRecord>(db, company, true)?;
        let mut items_by_id = BTreeMap::new();
        let mut items_by_sku = BTreeMap::new();
        for env in item_envs {
            if !env.data.sku.trim().is_empty() {
                items_by_sku.insert(env.data.sku.to_ascii_uppercase(), env.clone());
            }
            items_by_id.insert(env.data.id.as_str().to_string(), env);
        }

        let all_orders = list_all_master::<SalesOrderRecord>(db, company)?;
        let invoice_docs = db
            .query_documents(company, Some("invoice"), None)
            .unwrap_or_default();
        let price_catalog =
            SalesMasterCatalog::rebuild_from_store(db, Some(company)).unwrap_or_default();
        let pricing_approved_orders: BTreeSet<String> = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("so".to_string()),
                event_type: Some("so.pricing_approved".to_string()),
                ..Default::default()
            })
            .unwrap_or_default()
            .into_iter()
            .filter_map(|ev| {
                let id = ev
                    .payload
                    .get("sales_order_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| ev.aggregate_id.trim());
                (!id.is_empty()).then(|| id.to_string())
            })
            .collect();

        Ok(Self {
            company: company.clone(),
            company_contact,
            ledger,
            ecos,
            customers_by_id,
            customers_by_code,
            items_by_id,
            items_by_sku,
            all_orders,
            invoice_docs,
            price_catalog,
            pricing_approved_orders,
        })
    }

    fn resolve_customer(&self, id_or_code: &str) -> Option<&CustomerRecord> {
        let trimmed = id_or_code.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.customers_by_id
            .get(trimmed)
            .or_else(|| self.customers_by_code.get(&trimmed.to_ascii_uppercase()))
    }

    fn resolve_item(&self, id_or_sku: &str) -> Option<&StoredEntity<ItemRecord>> {
        let trimmed = id_or_sku.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.items_by_id
            .get(trimmed)
            .or_else(|| self.items_by_sku.get(&trimmed.to_ascii_uppercase()))
    }

    fn default_owner(&self, department: &str) -> (String, Option<String>) {
        let name = match department {
            "Master Data" => "Master Data Team",
            "Pricing" => "Pricing & Commercial Desk",
            "Finance" => "Credit & Finance Team",
            "Engineering" => "Engineering Control",
            "Operations" => "Operations & Fulfillment",
            _ => "Sales Operations",
        };
        (name.to_string(), self.company_contact.clone())
    }
}

fn is_blocking_material_status(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    matches!(
        norm.as_str(),
        "01" | "02"
            | "04"
            | "blocked"
            | "hold"
            | "blocked_for_sales"
            | "blocked_all"
            | "discontinued"
            | "obsolete"
            | "prototype"
            | "z1"
            | "z2"
            | "z4"
    ) || norm.contains("block")
        || norm.contains("hold")
        || norm.contains("obsolete")
        || norm.contains("discont")
}

fn is_engineering_block_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "02"
        || lower.starts_with("02 ")
        || lower.starts_with("02-")
        || lower.starts_with("02:")
        || lower.contains("eng")
        || lower.contains("eco")
        || lower.contains("cad")
        || lower.contains("design")
        || lower.contains("drawing")
        || lower.contains("spec")
}

fn is_finance_delivery_block_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "01"
        || lower.starts_with("01 ")
        || lower.starts_with("01-")
        || lower.starts_with("01:")
        || lower.contains("credit")
        || lower.contains("finance")
        || lower.contains("billing")
        || lower.contains("revenue")
        || lower.contains("payment")
        || lower.contains("prepay")
        || lower.contains("ar ")
        || lower.starts_with("ar-")
        || lower.contains("tax")
}

fn configured_variant_clash_reason(cfg: &Value) -> Option<String> {
    let obj = cfg.as_object()?;
    let is_blocked_label = |s: &str| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "blocked"
                | "blocked_by_geometry"
                | "invalid_constraints"
                | "invalid"
                | "clash"
                | "clashing"
                | "fail"
                | "failed"
        )
    };

    if let Some(fit_st) = obj.get("fit_status").and_then(Value::as_str)
        && is_blocked_label(fit_st)
    {
        return Some(format!("3D fit status is '{fit_st}'"));
    }
    if let Some(st) = obj.get("status").and_then(Value::as_str)
        && is_blocked_label(st)
    {
        return Some(format!("configuration status is '{st}'"));
    }
    for key in ["clashes", "clash_count", "interference_count"] {
        if let Some(val) = obj.get(key) {
            if let Some(n) = val.as_u64()
                && n > 0
            {
                return Some(format!("{n} 3D clash(es) detected"));
            }
            if let Some(n) = val.as_i64()
                && n > 0
            {
                return Some(format!("{n} 3D clash(es) detected"));
            }
            if let Some(arr) = val.as_array()
                && !arr.is_empty()
            {
                return Some(format!("{} 3D clash(es) detected", arr.len()));
            }
        }
    }
    for key in ["geometry_violations", "constraint_violations", "violations"] {
        if let Some(arr) = obj.get(key).and_then(Value::as_array)
            && !arr.is_empty()
        {
            return Some(format!("{} configuration/geometry violation(s)", arr.len()));
        }
    }
    if let Some(fit_results) = obj.get("fit_results").and_then(Value::as_array) {
        let failed = fit_results
            .iter()
            .filter(|r| {
                r.get("passed").and_then(Value::as_bool) == Some(false)
                    || r.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(is_blocked_label)
            })
            .count();
        if failed > 0 {
            return Some(format!("{failed} 3D clearance/fit check(s) failed"));
        }
    }
    None
}

fn evaluate_order_with_snapshot(
    snap: &DiagnosticsCompanySnapshot,
    order: &SalesOrderRecord,
) -> SalesOrderDiagnosticsResult {
    let today = Utc::now().date_naive();
    let customer = snap.resolve_customer(order.customer_id.as_str());
    let explicit_payer_id = order
        .partners
        .as_ref()
        .and_then(|p| p.payer_customer_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CustomerId::new);
    let payer_id = explicit_payer_id
        .clone()
        .unwrap_or_else(|| order.customer_id.clone());
    let payer_customer = snap.resolve_customer(payer_id.as_str()).or(customer);

    let order_total = sales_order_total_value(order).round_dp(2);
    let this_order_open_value = if is_open_sales_order_status(order.status) {
        sales_order_open_value(order).round_dp(2)
    } else {
        Decimal::ZERO
    };

    // Full Payer (RG) exposure: open AR + sum of ALL open Sales Orders for this payer.
    let open_ar_estimate =
        open_ar_from_documents(&snap.invoice_docs, &payer_id, payer_customer).round_dp(2);
    let other_open_so_backlog: Decimal = snap
        .all_orders
        .iter()
        .filter(|other| other.id != order.id && is_open_sales_order_status(other.status))
        .filter(|other| {
            let other_payer = resolved_payer_id(other);
            other_payer.as_str().eq_ignore_ascii_case(payer_id.as_str())
                || payer_customer.is_some_and(|pc| {
                    other_payer.as_str().eq_ignore_ascii_case(pc.id.as_str())
                        || other_payer.as_str().eq_ignore_ascii_case(&pc.code)
                })
        })
        .map(sales_order_open_value)
        .sum::<Decimal>()
        .round_dp(2);
    let open_so_backlog = (other_open_so_backlog + this_order_open_value).round_dp(2);
    let total_exposure = (open_ar_estimate + open_so_backlog).round_dp(2);

    let mut line_availability = Vec::with_capacity(order.lines.len());
    let mut blockers: Vec<SalesOrderBlocker> = Vec::new();

    let push_blocker = |blockers: &mut Vec<SalesOrderBlocker>,
                        code: &str,
                        severity: &str,
                        department: &str,
                        title: String,
                        detail: String,
                        suggested_action: String,
                        owner_override: Option<String>,
                        target_route: Option<&str>,
                        target_id: Option<String>| {
        let (default_owner, contact) = snap.default_owner(department);
        blockers.push(SalesOrderBlocker {
            code: code.to_string(),
            severity: severity.to_string(),
            department: department.to_string(),
            title,
            detail,
            suggested_action,
            owner_name: owner_override.unwrap_or(default_owner),
            owner_contact: contact,
            target_route: target_route.map(ToOwned::to_owned),
            target_id,
        });
    };

    if order.status == SalesOrderStatus::Cancelled {
        push_blocker(
            &mut blockers,
            "ORDER_CANCELLED",
            "error",
            "Sales",
            "Sales order is cancelled".to_string(),
            format!("Order {} has been cancelled and cannot be shipped.", order.id),
            "Create a new sales order if the customer still needs these items.".to_string(),
            None,
            Some("ops.sales"),
            Some(order.id.clone()),
        );
    }

    // V.02 #1: Unknown customer / unknown explicit payer in Master Data.
    if customer.is_none() {
        push_blocker(
            &mut blockers,
            "UNKNOWN_CUSTOMER",
            "error",
            "Master Data",
            format!("Customer '{}' is not registered", order.customer_id.as_str()),
            format!(
                "Order {} references customer '{}', which does not exist in customer master data.",
                order.id,
                order.customer_id.as_str()
            ),
            "Create the customer record in Master Data or assign this order to a valid customer."
                .to_string(),
            None,
            Some("ops.master"),
            Some(order.customer_id.as_str().to_string()),
        );
    }
    if let Some(ref exp_payer) = explicit_payer_id
        && snap.resolve_customer(exp_payer.as_str()).is_none()
    {
        push_blocker(
            &mut blockers,
            "UNKNOWN_PAYER",
            "error",
            "Master Data",
            format!("Payer account '{}' is not registered", exp_payer.as_str()),
            format!(
                "Order {} designates payer '{}', which does not exist in customer master data.",
                order.id,
                exp_payer.as_str()
            ),
            "Register the payer account in Master Data or update the order's payer partner."
                .to_string(),
            None,
            Some("ops.master"),
            Some(exp_payer.as_str().to_string()),
        );
    }

    // V.02 #4: Full Payer (RG) credit checks (account hold, order credit block, credit limit vs full exposure).
    let order_credit_status = order
        .credit_status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let payer_credit_hold = payer_customer.is_some_and(|c| c.credit_hold);
    let payer_credit_limit = payer_customer.and_then(|c| c.credit_limit);
    let payer_label = payer_customer
        .map(|c| c.name.as_str())
        .unwrap_or(payer_id.as_str());

    if order_credit_status.as_deref() == Some("blocked") {
        push_blocker(
            &mut blockers,
            "CREDIT_BLOCKED",
            "error",
            "Finance",
            "Credit hold active on order".to_string(),
            format!(
                "Order {} is currently marked credit-blocked (order total {} {}, open receivables {} {}, open order backlog {} {}).",
                order.id,
                order_total,
                order.currency,
                open_ar_estimate,
                order.currency,
                open_so_backlog,
                order.currency
            ),
            "Have Finance review customer balance and release the credit hold on this order."
                .to_string(),
            None,
            Some("ops.review"),
            Some(order.id.clone()),
        );
    } else if order_credit_status.as_deref() == Some("released") {
        if payer_credit_hold
            || payer_credit_limit
                .is_some_and(|limit| order_total > limit || total_exposure > limit)
        {
            push_blocker(
                &mut blockers,
                "CREDIT_RELEASED_OVERRIDE",
                "warning",
                "Finance",
                "Credit release override applied".to_string(),
                format!(
                    "Finance released order {} to proceed even though payer {} has an active credit warning or limit threshold.",
                    order.id, payer_label
                ),
                "Monitor payment collection closely after shipment and invoicing.".to_string(),
                None,
                Some("ops.review"),
                Some(order.id.clone()),
            );
        }
    } else {
        if payer_credit_hold {
            push_blocker(
                &mut blockers,
                "CUSTOMER_CREDIT_HOLD",
                "error",
                "Finance",
                "Customer account is on credit hold".to_string(),
                format!(
                    "Payer account {} ({}) is on credit hold and cannot receive shipments until cleared.",
                    payer_label,
                    payer_id.as_str()
                ),
                "Contact Finance to collect overdue invoices or release credit for this order."
                    .to_string(),
                None,
                Some("ops.review"),
                Some(order.id.clone()),
            );
        }
        if let Some(limit) = payer_credit_limit
            && (order_total > limit || total_exposure > limit)
        {
            let over_by = (total_exposure - limit)
                .max(order_total - limit)
                .round_dp(2);
            push_blocker(
                &mut blockers,
                "CREDIT_LIMIT_EXCEEDED",
                "error",
                "Finance",
                "Payer exposure exceeds credit limit".to_string(),
                format!(
                    "Payer {} has {} {} in open receivables plus {} {} in open sales orders (including this {} {} order), bringing total exposure to {} {} — {} {} above the {} {} credit limit.",
                    payer_label,
                    open_ar_estimate,
                    order.currency,
                    open_so_backlog,
                    order.currency,
                    order_total,
                    order.currency,
                    total_exposure,
                    order.currency,
                    over_by,
                    order.currency,
                    limit,
                    order.currency
                ),
                "Request a deposit, collect open invoices, or route a credit release request to Finance Approvals."
                    .to_string(),
                None,
                Some("ops.review"),
                Some(order.id.clone()),
            );
        }
    }

    // V.02 #5: Tax-exempt customer with blank exemption certificate number.
    let mut checked_tax_ids: BTreeSet<String> = BTreeSet::new();
    for cust_opt in [customer, payer_customer] {
        if let Some(cust) = cust_opt
            && checked_tax_ids.insert(cust.id.as_str().to_string())
            && cust.tax_exempt
            && cust
                .exemption_cert_no
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            push_blocker(
                &mut blockers,
                "MISSING_TAX_EXEMPTION_CERT",
                "error",
                "Finance",
                "Tax exemption certificate missing".to_string(),
                format!(
                    "Customer {} ({}) is flagged tax-exempt, but no exemption certificate number is recorded.",
                    cust.name,
                    cust.id.as_str()
                ),
                "Collect the signed exemption certificate and record its certificate number on the customer profile."
                    .to_string(),
                None,
                Some("ops.sales"),
                Some(cust.id.as_str().to_string()),
            );
        }
    }

    // V.02 #10: Delivery & Billing blocks (order level & customer level).
    if let Some(block) = order
        .delivery_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let dept = if is_engineering_block_text(block) {
            "Engineering"
        } else if is_finance_delivery_block_text(block) {
            "Finance"
        } else {
            "Operations"
        };
        let target_route = if dept == "Engineering" {
            "eng.eco"
        } else if dept == "Finance" {
            "ops.review"
        } else {
            "ops.sales"
        };
        push_blocker(
            &mut blockers,
            "ORDER_DELIVERY_BLOCK",
            "error",
            dept,
            "Delivery block set on sales order".to_string(),
            format!("Order {} has an active delivery block: \"{}\".", order.id, block),
            format!(
                "Confirm readiness with {dept} and clear the delivery block before shipping."
            ),
            None,
            Some(target_route),
            Some(order.id.clone()),
        );
    }
    if let Some(block) = customer
        .and_then(|c| c.delivery_block.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_blocker(
            &mut blockers,
            "CUSTOMER_DELIVERY_BLOCK",
            "error",
            "Sales",
            "Delivery block on customer account".to_string(),
            format!(
                "Customer {} has an account-wide delivery block: \"{}\".",
                customer
                    .map(|c| c.name.as_str())
                    .unwrap_or(order.customer_id.as_str()),
                block
            ),
            "Review the customer account with Sales and lift the account delivery block."
                .to_string(),
            None,
            Some("ops.sales"),
            Some(order.customer_id.as_str().to_string()),
        );
    }
    if let Some(block) = order
        .billing_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_blocker(
            &mut blockers,
            "ORDER_BILLING_BLOCK",
            "error",
            "Finance",
            "Billing block set on sales order".to_string(),
            format!("Order {} has an active billing block: \"{}\".", order.id, block),
            "Verify pricing, PO terms, or tax details and clear the billing block with Finance."
                .to_string(),
            None,
            Some("ops.review"),
            Some(order.id.clone()),
        );
    }
    if let Some(block) = payer_customer
        .and_then(|c| c.billing_block.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_blocker(
            &mut blockers,
            "CUSTOMER_BILLING_BLOCK",
            "error",
            "Finance",
            "Billing block on customer account".to_string(),
            format!(
                "Customer {} has an account-wide billing block: \"{}\".",
                payer_label, block
            ),
            "Resolve billing details on the customer account with Finance.".to_string(),
            None,
            Some("ops.review"),
            Some(payer_id.as_str().to_string()),
        );
    }

    // V.02 #8: Sales incompletion checks (empty lines, ship-to, bill-to).
    if order.lines.is_empty() {
        push_blocker(
            &mut blockers,
            "MISSING_LINE_ITEMS",
            "error",
            "Sales",
            "No line items on sales order".to_string(),
            format!("Order {} does not contain any products or services.", order.id),
            "Add at least one line item before confirming or shipping.".to_string(),
            None,
            Some("ops.sales"),
            Some(order.id.clone()),
        );
    }
    let ship_to_partner = order
        .partners
        .as_ref()
        .and_then(|p| p.ship_to_customer_id.as_deref())
        .and_then(|id| snap.resolve_customer(id));
    let bill_to_partner = order
        .partners
        .as_ref()
        .and_then(|p| p.bill_to_customer_id.as_deref())
        .and_then(|id| snap.resolve_customer(id));
    let effective_ship_to = order
        .ship_to
        .as_ref()
        .or_else(|| ship_to_partner.and_then(|c| c.shipping_address.as_ref()))
        .or_else(|| customer.and_then(|c| c.shipping_address.as_ref()));
    if !is_address_populated(effective_ship_to) {
        push_blocker(
            &mut blockers,
            "MISSING_SHIP_TO",
            "error",
            "Sales",
            "Shipping address is missing".to_string(),
            format!(
                "Order {} has no shipping address on the order or customer profile.",
                order.id
            ),
            "Add a ship-to address on the sales order or update the customer's shipping address."
                .to_string(),
            None,
            Some("ops.sales"),
            Some(order.id.clone()),
        );
    }
    let effective_bill_to = order
        .bill_to
        .as_ref()
        .or_else(|| bill_to_partner.and_then(|c| c.billing_address.as_ref()))
        .or_else(|| payer_customer.and_then(|c| c.billing_address.as_ref()))
        .or_else(|| customer.and_then(|c| c.billing_address.as_ref()));
    if !is_address_populated(effective_bill_to) {
        push_blocker(
            &mut blockers,
            "MISSING_BILL_TO",
            "warning",
            "Sales",
            "Billing address is missing".to_string(),
            format!(
                "Order {} has no billing address on the order or customer profile.",
                order.id
            ),
            "Add a bill-to address before generating the customer invoice.".to_string(),
            None,
            Some("ops.sales"),
            Some(order.id.clone()),
        );
    }

    // Resolve applicable PriceList (if any) for margin-floor checks.
    let active_price_list: Option<&PriceList> = customer
        .and_then(|c| c.price_list_id.as_deref())
        .and_then(|pl_id| snap.price_catalog.price_lists.get(pl_id))
        .filter(|pl| pl.is_effective_on(today))
        .or_else(|| {
            snap.price_catalog
                .price_lists
                .values()
                .find(|pl| pl.is_effective_on(today))
        });

    // Derive pricing override strictly from executed `so.pricing_approved` events in EventStore —
    // NEVER from a resolved escalation note in `order.notes`.
    let pricing_override_approved = snap.pricing_approved_orders.contains(&order.id);

    // Per-line checks: V.02 #2 (pricing/margin), #3 (uncataloged SKU & configured variant fit), #6 (material_status/inactive/discontinued),
    // #7 (open ECO holds), #9 (stock shortfall exempting MTO/Service/NonInventory).
    let mut seen_eco_holds: BTreeSet<(String, String)> = BTreeSet::new();
    let mut seen_item_blocks: BTreeSet<String> = BTreeSet::new();

    for line in &order.lines {
        let qty_open = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
        let stored_item = snap.resolve_item(line.item_id.as_str());

        // V.02 #2: Zero/negative unit price or below price-list floor.
        if line.unit_price <= Decimal::ZERO {
            push_blocker(
                &mut blockers,
                "INVALID_UNIT_PRICE",
                "error",
                "Pricing",
                format!(
                    "Missing or zero unit price on line {} ({})",
                    line.line_no,
                    line.item_id.as_str()
                ),
                format!(
                    "Line {} ({}) has unit price {} {}, which must be greater than zero.",
                    line.line_no,
                    line.item_id.as_str(),
                    line.unit_price,
                    order.currency
                ),
                "Enter a valid selling price from the customer price list before releasing this order."
                    .to_string(),
                None,
                Some("ops.sales"),
                Some(order.id.clone()),
            );
        } else if let Some(pl) = active_price_list
            && let Some(entry) = pl
                .entries
                .get(&line.item_id)
                .or_else(|| stored_item.and_then(|s| pl.entries.get(&s.data.id)))
        {
            let tier_list_price = entry.list_price_for_qty(line.qty_ordered);
            let floor_price = (tier_list_price
                * (Decimal::from(100) - entry.max_discount_pct)
                / Decimal::from(100))
            .round_dp(2);
            if line.unit_price < floor_price {
                if pricing_override_approved {
                    push_blocker(
                        &mut blockers,
                        "PRICING_OVERRIDE_APPROVED",
                        "warning",
                        "Pricing",
                        format!(
                            "Approved pricing override on line {} ({})",
                            line.line_no,
                            line.item_id.as_str()
                        ),
                        format!(
                            "Finance approved a margin-floor override for line {} ({} {} vs floor {} {} on price list '{}').",
                            line.line_no,
                            line.unit_price.round_dp(2),
                            order.currency,
                            floor_price,
                            order.currency,
                            pl.name
                        ),
                        "Proceed with shipment under the recorded commercial pricing approval."
                            .to_string(),
                        None,
                        Some("ops.sales"),
                        Some(order.id.clone()),
                    );
                } else {
                    push_blocker(
                        &mut blockers,
                        "BELOW_MARGIN_FLOOR",
                        "error",
                        "Pricing",
                        format!(
                            "Line {} ({}) is priced below margin floor",
                            line.line_no,
                            line.item_id.as_str()
                        ),
                        format!(
                            "Line {} unit price ({} {}) is below the minimum allowed price of {} {} (max discount {}% off {} {} on price list '{}').",
                            line.line_no,
                            line.unit_price.round_dp(2),
                            order.currency,
                            floor_price,
                            order.currency,
                            entry.max_discount_pct,
                            tier_list_price.round_dp(2),
                            pl.currency,
                            pl.name
                        ),
                        "Raise the line unit price to meet the price-list floor or request commercial pricing approval."
                            .to_string(),
                        None,
                        Some("ops.sales"),
                        Some(order.id.clone()),
                    );
                }
            }
        } else if let Some(item_env) = stored_item
            && item_env.data.standard_unit_cost_6dp > Decimal::ZERO
            && line.unit_price < item_env.data.standard_unit_cost_6dp
        {
            push_blocker(
                &mut blockers,
                "BELOW_STANDARD_COST",
                "warning",
                "Pricing",
                format!(
                    "Line {} ({}) is priced below standard unit cost",
                    line.line_no,
                    line.item_id.as_str()
                ),
                format!(
                    "Line {} unit price ({} {}) is below standard unit cost ({} {}).",
                    line.line_no,
                    line.unit_price.round_dp(2),
                    order.currency,
                    item_env.data.standard_unit_cost_6dp.round_dp(2),
                    order.currency
                ),
                "Review selling price and margin with Pricing before shipping.".to_string(),
                None,
                Some("ops.sales"),
                Some(order.id.clone()),
            );
        }

        // V.02 #3: Uncataloged SKU (missing from MasterStore items and not configured MTO).
        if stored_item.is_none() && !line.is_configured_mto {
            push_blocker(
                &mut blockers,
                "UNCATALOGED_SKU",
                "error",
                "Master Data",
                format!("Uncataloged SKU {}", line.item_id.as_str()),
                format!(
                    "Line {} references '{}', which does not exist in the item catalog and is not flagged as a configured make-to-order item.",
                    line.line_no,
                    line.item_id.as_str()
                ),
                "Register the part in Master Data or replace this line with a cataloged SKU."
                    .to_string(),
                None,
                Some("ops.master"),
                Some(line.item_id.as_str().to_string()),
            );
        }

        // V.02 #3b: Configured MTO variant fit/clash validation.
        if line.is_configured_mto
            && let Some(ref cfg) = line.configuration_json
            && let Some(clash_reason) = configured_variant_clash_reason(cfg)
        {
            let sku_label = line
                .configured_sku
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(line.item_id.as_str());
            push_blocker(
                &mut blockers,
                "CONFIGURED_VARIANT_CLASH",
                "error",
                "Engineering",
                format!(
                    "Configured variant clash on line {} ({})",
                    line.line_no, sku_label
                ),
                format!(
                    "Configured make-to-order line {} ({}) cannot be released because {}.",
                    line.line_no, sku_label, clash_reason
                ),
                "Open the 3D Configurator to adjust options and resolve all geometry/rule violations, or request an Engineering ETO review."
                    .to_string(),
                None,
                Some("ops.sales"),
                Some(order.id.clone()),
            );
        }

        // V.02 #9: Per-line StockLedger availability (exempting configured MTO, Service, NonInventory).
        let is_non_inventory = stored_item.is_some_and(|s| {
            matches!(s.data.kind, ItemKind::Service | ItemKind::NonInventory)
        });
        let exempt_from_stock = line.is_configured_mto || is_non_inventory;

        let plant_summary =
            snap.ledger
                .summary_filtered(&line.item_id, Some(&order.plant_id), None);
        let on_hand = plant_summary.total_on_hand;
        let available = plant_summary.available;
        let shortfall = if exempt_from_stock || qty_open <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            (qty_open - available).max(Decimal::ZERO)
        };
        let status = if qty_open <= Decimal::ZERO || exempt_from_stock || shortfall <= Decimal::ZERO
        {
            "available"
        } else if available > Decimal::ZERO {
            "partial"
        } else {
            "short"
        };

        line_availability.push(SalesOrderLineAvailability {
            line_no: line.line_no,
            item_id: line.item_id.as_str().to_string(),
            part_id: line.item_id.as_str().to_string(),
            description: line.description.clone(),
            unit: line.unit.to_string(),
            qty_ordered: line.qty_ordered.to_string(),
            qty_shipped: line.qty_shipped.to_string(),
            qty_open: qty_open.to_string(),
            on_hand: on_hand.to_string(),
            available: available.to_string(),
            shortfall: shortfall.to_string(),
            status: status.to_string(),
            is_configured_mto: line.is_configured_mto,
        });

        if !exempt_from_stock && shortfall > Decimal::ZERO {
            let all_plants_available = snap.ledger.part_summary(&line.item_id).available;
            let other_plant_avail = (all_plants_available - available).max(Decimal::ZERO);
            let (suggested_action, target_route) = if other_plant_avail > Decimal::ZERO {
                (
                    format!(
                        "{other_plant_avail} {} available in another plant — run Multi-Plant ATP to stage a rescue stock transfer for {}.",
                        line.unit,
                        line.item_id.as_str()
                    ),
                    "ops.inventory",
                )
            } else if available > Decimal::ZERO {
                (
                    format!(
                        "Ship {available} {} now as a partial shipment, or expedite purchasing/production for the remaining {shortfall} {}.",
                        line.unit, line.unit
                    ),
                    "ops.planning",
                )
            } else {
                (
                    format!(
                        "Check MRP supply, release a work order, or receive purchase orders for {} before shipping.",
                        line.item_id.as_str()
                    ),
                    "ops.planning",
                )
            };
            let severity = if available > Decimal::ZERO {
                "warning"
            } else {
                "error"
            };
            let title = if available > Decimal::ZERO {
                format!("Partial stock available for {}", line.item_id.as_str())
            } else {
                format!("Out of stock for {}", line.item_id.as_str())
            };
            push_blocker(
                &mut blockers,
                if available > Decimal::ZERO {
                    "STOCK_PARTIAL_SHORTAGE"
                } else {
                    "STOCK_SHORTAGE"
                },
                severity,
                "Operations",
                title,
                format!(
                    "Line {} ({}) needs {} {} at plant {}, but only {} {} is available (shortfall: {} {}).",
                    line.line_no,
                    line.item_id.as_str(),
                    qty_open,
                    line.unit,
                    order.plant_id.as_str(),
                    available,
                    line.unit,
                    shortfall,
                    line.unit
                ),
                suggested_action,
                None,
                Some(target_route),
                Some(line.item_id.as_str().to_string()),
            );
        }

        // V.02 #6: Material Status (`MMSTA`), inactive/archived item, or plant discontinuation.
        if let Some(item_env) = stored_item {
            let plant_mmsta = item_env
                .data
                .plant_mrp
                .get(order.plant_id.as_str())
                .and_then(|m| m.material_status.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let global_mmsta = item_env
                .data
                .material_status
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(mmsta) = plant_mmsta.or(global_mmsta)
                && is_blocking_material_status(mmsta)
                && seen_item_blocks.insert(format!("mmsta:{}", line.item_id.as_str()))
            {
                push_blocker(
                    &mut blockers,
                    "MATERIAL_STATUS_BLOCKED",
                    "error",
                    "Engineering",
                    format!(
                        "Material status '{}' blocks sales for {}",
                        mmsta,
                        line.item_id.as_str()
                    ),
                    format!(
                        "Line {} references part {} ({}), whose material status is '{}' at plant {} and blocks sales order release.",
                        line.line_no,
                        line.item_id.as_str(),
                        item_env.data.name,
                        mmsta,
                        order.plant_id.as_str()
                    ),
                    "Have Engineering review the part lifecycle status and clear the material block before shipping."
                        .to_string(),
                    None,
                    Some("eng.parts"),
                    Some(line.item_id.as_str().to_string()),
                );
            }

            let item_status = item_env.status.trim().to_ascii_lowercase();
            if matches!(
                item_status.as_str(),
                "archived" | "inactive" | "blocked" | "hold" | "discontinued"
            ) && seen_item_blocks.insert(format!("status:{}", line.item_id.as_str()))
            {
                push_blocker(
                    &mut blockers,
                    "ITEM_INACTIVE",
                    "error",
                    "Engineering",
                    format!("Item {} is inactive", line.item_id.as_str()),
                    format!(
                        "Line {} references part {} ({}), whose status is '{}' and cannot be shipped.",
                        line.line_no,
                        line.item_id.as_str(),
                        item_env.data.name,
                        item_env.status
                    ),
                    "Restore the part or replace this line with an active released part."
                        .to_string(),
                    None,
                    Some("eng.parts"),
                    Some(line.item_id.as_str().to_string()),
                );
            }

            if let Some(plant_mrp) = item_env.data.plant_mrp.get(order.plant_id.as_str())
                && let Some(disc_date) = plant_mrp.discontinuation_date
                && disc_date <= today
                && seen_item_blocks.insert(format!("disc:{}", line.item_id.as_str()))
            {
                let followup = plant_mrp
                    .followup_item_id
                    .as_ref()
                    .map(|f| format!(" Switch to follow-up part {}.", f.as_str()))
                    .unwrap_or_default();
                push_blocker(
                    &mut blockers,
                    "ITEM_DISCONTINUED",
                    "error",
                    "Engineering",
                    format!(
                        "Item {} is discontinued at plant {}",
                        line.item_id.as_str(),
                        order.plant_id.as_str()
                    ),
                    format!(
                        "Part {} on line {} was discontinued on {} at plant {}.",
                        line.item_id.as_str(),
                        line.line_no,
                        disc_date,
                        order.plant_id.as_str()
                    ),
                    format!("Confirm replacement part with Engineering.{followup}"),
                    None,
                    Some("eng.parts"),
                    Some(line.item_id.as_str().to_string()),
                );
            }
        }

        // V.02 #7: Open (unimplemented) Engineering Change Order hold affecting this line item.
        for eco in &snap.ecos {
            if eco.part_id != line.item_id {
                continue;
            }
            let eco_status = eco.status.trim().to_ascii_lowercase();
            if matches!(
                eco_status.as_str(),
                "implemented" | "rejected" | "cancelled" | "closed"
            ) {
                continue;
            }
            let dedupe_key = (eco.eco_id.clone(), line.item_id.as_str().to_string());
            if !seen_eco_holds.insert(dedupe_key) {
                continue;
            }
            let held_wo_note = if eco.held_work_orders.is_empty() {
                String::new()
            } else {
                format!(
                    " ({} work order(s) currently on hold)",
                    eco.held_work_orders.len()
                )
            };
            push_blocker(
                &mut blockers,
                "ENGINEERING_ECO_HOLD",
                "error",
                "Engineering",
                format!("Open engineering change {} on {}", eco.eco_id, eco.part_id.as_str()),
                format!(
                    "Engineering change {} (\"{}\", Rev {} -> {}, status: {}) is open for part {} on line {}{}.",
                    eco.eco_id,
                    eco.title,
                    eco.from_rev.as_str(),
                    eco.to_rev.as_str(),
                    eco.status,
                    eco.part_id.as_str(),
                    line.line_no,
                    held_wo_note
                ),
                format!(
                    "Coordinate with Engineering to complete and implement {} before releasing shipment.",
                    eco.eco_id
                ),
                eco.assignee.clone().filter(|s| !s.trim().is_empty()),
                Some("eng.eco"),
                Some(eco.eco_id.clone()),
            );
        }
    }

    let error_count = blockers.iter().filter(|b| b.severity == "error").count();
    let warning_count = blockers.iter().filter(|b| b.severity == "warning").count();
    let can_ship = error_count == 0;

    let customer_summary = SalesOrderCustomerSummary {
        id: order.customer_id.as_str().to_string(),
        name: customer
            .map(|c| c.name.clone())
            .unwrap_or_else(|| order.customer_id.as_str().to_string()),
        payer_id: payer_id.as_str().to_string(),
        payer_name: payer_label.to_string(),
        credit_limit: payer_credit_limit.map(|d| d.round_dp(2).to_string()),
        credit_hold: payer_credit_hold,
        open_ar_estimate: open_ar_estimate.to_string(),
        open_so_backlog: open_so_backlog.to_string(),
        order_total: order_total.to_string(),
        total_exposure: total_exposure.to_string(),
        delivery_block: customer
            .and_then(|c| c.delivery_block.clone())
            .filter(|s| !s.trim().is_empty()),
        billing_block: payer_customer
            .and_then(|c| c.billing_block.clone())
            .filter(|s| !s.trim().is_empty()),
        tax_exempt: customer.is_some_and(|c| c.tax_exempt)
            || payer_customer.is_some_and(|c| c.tax_exempt),
        exemption_cert_no: customer
            .and_then(|c| c.exemption_cert_no.clone())
            .or_else(|| payer_customer.and_then(|c| c.exemption_cert_no.clone()))
            .filter(|s| !s.trim().is_empty()),
    };

    SalesOrderDiagnosticsResult {
        company: snap.company.as_str().to_string(),
        order: order.clone(),
        customer: customer_summary,
        line_availability,
        blockers,
        can_ship,
        error_count,
        warning_count,
    }
}

/// Shared single-source-of-truth Sales Order readiness & V.02 blocker evaluator used by both
/// `GET /sales/orders/{id}/diagnostics`, `GET /sales/orders/readiness-summary`, and
/// `POST /sales/orders/{id}/ship` fail-closed shipment gating.
pub fn evaluate_sales_order_diagnostics(
    db: &TenantDb,
    company: &str,
    order: &SalesOrderRecord,
) -> Result<SalesOrderDiagnosticsResult, ApiV2Err> {
    let co = CompanyCode::new(company);
    let snap = DiagnosticsCompanySnapshot::load(db, &co)?;
    Ok(evaluate_order_with_snapshot(&snap, order))
}

/// `GET /api/v2/tenants/{tenant}/sales/orders/{id}/diagnostics`
///
/// Aggregates live order header blocks, full payer credit & open-SO/AR exposure, tax-exemption,
/// pricing margin floor, uncataloged SKU, per-line `StockLedger` availability, material status /
/// discontinuation checks, and open Engineering Change Order holds into plain-English diagnostics.
pub async fn get_sales_order_diagnostics(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    let order = stored.data;
    if !principal
        .actor
        .can_access_scope(&company, Some(&order.plant_id))
    {
        return Err(ApiV2Err::forbidden(format!(
            "plant '{}' is outside caller scope",
            order.plant_id.as_str()
        )));
    }

    let diag = evaluate_sales_order_diagnostics(&db, company.as_str(), &order)?;
    ok_v2(diag)
}

/// `GET /api/v2/tenants/{tenant}/sales/orders/readiness-summary`
///
/// Batch-evaluates `evaluate_sales_order_diagnostics` for EVERY open Sales Order in one fast pass
/// so table badges and KPI cards are 100% accurate without clicking individual rows.
pub async fn get_sales_orders_readiness_summary(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let snap = DiagnosticsCompanySnapshot::load(&db, &company)?;
    let mut open_orders = 0usize;
    let mut ready_to_ship = 0usize;
    let mut needs_attention = 0usize;
    let mut open_order_value = Decimal::ZERO;
    let mut by_order: BTreeMap<String, Value> = BTreeMap::new();

    for order in &snap.all_orders {
        if !is_open_sales_order_status(order.status) {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&order.plant_id))
        {
            continue;
        }
        open_orders += 1;
        open_order_value += sales_order_open_value(order);

        let diag = evaluate_order_with_snapshot(&snap, order);
        if diag.can_ship {
            ready_to_ship += 1;
        } else {
            needs_attention += 1;
        }
        let top_blocker = diag
            .blockers
            .iter()
            .find(|b| b.severity == "error")
            .or_else(|| diag.blockers.first());

        by_order.insert(
            order.id.clone(),
            json!({
                "can_ship": diag.can_ship,
                "error_count": diag.error_count,
                "warning_count": diag.warning_count,
                "top_blocker_code": top_blocker.map(|b| b.code.as_str()),
                "top_blocker_department": top_blocker.map(|b| b.department.as_str()),
                "top_blocker_title": top_blocker.map(|b| b.title.as_str()),
            }),
        );
    }

    ok_v2(json!({
        "company": company.as_str(),
        "open_orders": open_orders,
        "ready_to_ship": ready_to_ship,
        "needs_attention": needs_attention,
        "open_order_value": open_order_value.round_dp(2).to_string(),
        "by_order": by_order,
    }))
}

// ============================================================================
// 3. Sales Order Blocks & Credit Release RBAC (`VKM3`) + Approvals Staging
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct UpdateSalesOrderBlocksRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub delivery_block: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub billing_block: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub credit_status: Option<Option<String>>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub request_approval: bool,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/blocks`
///
/// Enforces RBAC (`VKM3`) for clearing credit holds, billing blocks, and engineering delivery
/// blocks:
/// - `Accountant` / `Admin` may directly clear credit holds and billing blocks.
/// - `Engineer` / `Admin` may directly clear engineering delivery blocks.
/// - Non-Finance / non-Engineering humans (such as `SalesRep`, `Planner`, `Operator`) requesting
///   a release — or any caller passing `request_approval: true` — stage a structured
///   `ProposalKind::CreditRelease` / `ProposalKind::BlockRelease` into Approvals (`202 Accepted`)
///   and append an escalation note linking `proposal_id`.
/// - Draft-only agents and read-only viewers remain strictly `403 FORBIDDEN`.
pub async fn post_sales_order_blocks(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let req: UpdateSalesOrderBlocksRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    require_human_sales_writer(&principal, &company, None)?;

    if req.delivery_block.is_none() && req.billing_block.is_none() && req.credit_status.is_none() {
        return Err(ApiV2Err::validation(
            "provide at least one of delivery_block, billing_block, or credit_status",
        ));
    }

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    require_human_sales_writer(&principal, &company, Some(&stored.data.plant_id))?;

    // Validate credit_status early before any RBAC / staging decision.
    let parsed_credit_status: Option<Option<String>> = match req.credit_status {
        None => None,
        Some(raw_opt) => match normalize_opt_text(raw_opt) {
            None => Some(None),
            Some(raw) => {
                let lower = raw.to_ascii_lowercase();
                match lower.as_str() {
                    "ok" | "blocked" | "released" => Some(Some(lower)),
                    _ => {
                        return Err(ApiV2Err::validation(
                            "credit_status must be 'ok', 'blocked', or 'released'",
                        ));
                    }
                }
            }
        },
    };
    let parsed_delivery_block: Option<Option<String>> =
        req.delivery_block.map(normalize_opt_text);
    let parsed_billing_block: Option<Option<String>> =
        req.billing_block.map(normalize_opt_text);

    let current_credit = stored
        .data
        .credit_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let was_credit_blocked = current_credit.is_some_and(|s| s.eq_ignore_ascii_case("blocked"));
    let was_credit_released = current_credit.is_some_and(|s| s.eq_ignore_ascii_case("released"));
    let requested_credit = parsed_credit_status.as_ref().and_then(|o| o.as_deref());
    let is_granting_credit_release =
        requested_credit == Some("released") && !was_credit_released;
    let is_clearing_credit = is_granting_credit_release
        || (was_credit_blocked
            && (matches!(requested_credit, Some("ok" | "released"))
                || matches!(parsed_credit_status, Some(None))));

    let live_billing_block = stored
        .data
        .billing_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let live_delivery_block = stored
        .data
        .delivery_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let is_clearing_billing =
        matches!(parsed_billing_block, Some(None)) && live_billing_block.is_some();

    let is_clearing_delivery =
        matches!(parsed_delivery_block, Some(None)) && live_delivery_block.is_some();

    // When a live delivery_block exists on the persisted Sales Order, classify Engineering vs Finance
    // strictly from the live DB value — NEVER trust caller-supplied `department`.
    let is_eng_delivery_block = match live_delivery_block {
        Some(live) => is_engineering_block_text(live),
        None => req
            .department
            .as_deref()
            .is_some_and(|d| d.trim().eq_ignore_ascii_case("engineering")),
    };

    // Direct release authority (VKM3):
    // - Credit holds, billing blocks, and finance/commercial delivery blocks require Finance (`PostJournal` = Accountant | Admin), NEVER `PostInvoice`.
    // - Engineering delivery blocks (including SAP `"02"`) require Engineering (`ApproveEco` = Engineer | Admin).
    let has_finance_release_perm = principal.actor.has_permission(Permission::PostJournal);
    let has_eng_release_perm = principal.actor.has_permission(Permission::ApproveEco);

    // Prevent non-Finance callers from overwriting an active Finance delivery_block (e.g. "01" -> "02")
    // or any active billing_block.
    let has_live_finance_delivery_block =
        live_delivery_block.is_some_and(|live| !is_engineering_block_text(live));
    if !has_finance_release_perm {
        if has_live_finance_delivery_block
            && let Some(Some(ref new_del)) = parsed_delivery_block
            && live_delivery_block.is_some_and(|live| !live.eq_ignore_ascii_case(new_del))
        {
            return Err(ApiV2Err::forbidden(
                "Cannot overwrite an active Finance delivery block without Finance authorization (Accountant or Admin).",
            ));
        }
        if live_billing_block.is_some()
            && let Some(Some(ref new_bill)) = parsed_billing_block
            && live_billing_block.is_some_and(|live| !live.eq_ignore_ascii_case(new_bill))
        {
            return Err(ApiV2Err::forbidden(
                "Cannot overwrite an active billing block without Finance authorization (Accountant or Admin).",
            ));
        }
    }

    let needs_finance_credit_approval =
        is_clearing_credit && (!has_finance_release_perm || req.request_approval);
    let needs_finance_billing_approval =
        is_clearing_billing && (!has_finance_release_perm || req.request_approval);
    let needs_eng_delivery_approval =
        is_clearing_delivery && is_eng_delivery_block && (!has_eng_release_perm || req.request_approval);
    let needs_finance_delivery_approval = is_clearing_delivery
        && !is_eng_delivery_block
        && (!has_finance_release_perm || req.request_approval);
    let needs_finance_approval = needs_finance_credit_approval
        || needs_finance_billing_approval
        || needs_finance_delivery_approval;
    let needs_eng_approval = needs_eng_delivery_approval;

    let reason_clean = normalize_opt_text(req.reason);

    if needs_finance_approval || needs_eng_approval {
        let mut updated = stored.data;
        let note_seq = db
            .next_sequence(&format!("NOTE-{}", company.as_str()))
            .map_err(map_erp_err_v2)?;
        let note_id = format!("NOTE-{note_seq:04}");

        let ctx = VerificationContext::from_tenant_db(&db, &company).map_err(map_erp_err_v2)?;
        let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
        let mut staged_proposals = Vec::new();
        let reason_text = reason_clean.clone().unwrap_or_else(|| {
            format!(
                "Release requested by {} for sales order {}",
                actor_display_label(&principal),
                updated.id
            )
        });

        if needs_finance_credit_approval {
            let payload_obj = CreditReleasePayload {
                sales_order_id: updated.id.clone(),
                customer_id: Some(updated.customer_id.as_str().to_string()),
                reason: Some(reason_text.clone()),
                note_id: Some(note_id.clone()),
                approved_credit_override: None,
                clear_customer_credit_hold: false,
            };
            let stage_req = StageProposalRequest {
                id: None,
                area: WorkspaceArea::Books,
                kind: ProposalKind::CreditRelease.as_str().to_string(),
                company: company.clone(),
                plant: Some(updated.plant_id.clone()),
                title: format!("Credit release request for {}", updated.id),
                summary: reason_text.clone(),
                source: ProposalSource::Human,
                required_roles: vec![],
                payload: serde_json::to_value(&payload_obj)
                    .map_err(|e| ApiV2Err::internal(format!("serializing credit release: {e}")))?,
                tenant_slug: Some(tenant.clone()),
            };
            let rec = bus
                .propose(db.as_ref(), &principal.actor, stage_req, &ctx)
                .map_err(map_erp_err_v2)?;
            staged_proposals.push(rec);
        }

        if needs_finance_billing_approval
            || needs_eng_delivery_approval
            || needs_finance_delivery_approval
        {
            let clear_del = needs_eng_delivery_approval || needs_finance_delivery_approval;
            let clear_bill = needs_finance_billing_approval;
            let block_kind = match (clear_del, clear_bill) {
                (true, true) => "both",
                (true, false) => "delivery",
                (false, true) => "billing",
                (false, false) => "delivery",
            };
            let block_scope = if clear_del && is_eng_delivery_block {
                "engineering"
            } else {
                "finance"
            };
            let (area, dept_label) = if block_scope == "engineering" {
                (WorkspaceArea::Operations, "Engineering")
            } else {
                (WorkspaceArea::Books, "Finance")
            };

            let payload_obj = BlockReleasePayload {
                sales_order_id: updated.id.clone(),
                block_kind: Some(block_kind.to_string()),
                clear_delivery_block: clear_del,
                clear_billing_block: clear_bill,
                reason: Some(reason_text.clone()),
                note_id: Some(note_id.clone()),
                department: Some(dept_label.to_string()),
            };
            let mut payload_val = serde_json::to_value(&payload_obj)
                .map_err(|e| ApiV2Err::internal(format!("serializing block release: {e}")))?;
            if let Some(obj) = payload_val.as_object_mut() {
                obj.insert(
                    "block_scope".to_string(),
                    Value::String(block_scope.to_string()),
                );
                if clear_del
                    && let Some(ref current_del_block) = updated.delivery_block
                {
                    obj.insert(
                        "delivery_block_code".to_string(),
                        Value::String(current_del_block.clone()),
                    );
                }
            }
            let stage_req = StageProposalRequest {
                id: None,
                area,
                kind: ProposalKind::BlockRelease.as_str().to_string(),
                company: company.clone(),
                plant: Some(updated.plant_id.clone()),
                title: format!("Block release request ({block_kind}) for {}", updated.id),
                summary: reason_text.clone(),
                source: ProposalSource::Human,
                required_roles: vec![],
                payload: payload_val,
                tenant_slug: Some(tenant.clone()),
            };
            let rec = bus
                .propose(db.as_ref(), &principal.actor, stage_req, &ctx)
                .map_err(map_erp_err_v2)?;
            staged_proposals.push(rec);
        }

        let primary = staged_proposals
            .first()
            .ok_or_else(|| ApiV2Err::internal("failed staging release approval proposal"))?
            .clone();
        let proposal_ids: Vec<String> = staged_proposals.iter().map(|p| p.id.clone()).collect();

        let (target_dept, linked_code, msg) = if needs_eng_approval && !needs_finance_approval {
            (
                "Engineering".to_string(),
                "ORDER_DELIVERY_BLOCK",
                "Routed to Engineering Approvals queue for sign-off",
            )
        } else {
            (
                "Finance".to_string(),
                if needs_finance_credit_approval {
                    "CREDIT_LIMIT_EXCEEDED"
                } else if needs_finance_billing_approval {
                    "ORDER_BILLING_BLOCK"
                } else {
                    "ORDER_DELIVERY_BLOCK"
                },
                "Routed to Finance Approvals queue for sign-off",
            )
        };

        let escalation_note = SalesOrderNoteRecord {
            id: note_id,
            created_at: Utc::now().to_rfc3339(),
            author: actor_display_label(&principal),
            department: Some(target_dept.clone()),
            kind: "escalation".to_string(),
            body: format!(
                "Release request staged for {target_dept} approval ({}) — {}",
                primary.id, reason_text
            ),
            resolved: false,
            status: "open".to_string(),
            assignee: Some(format!("{target_dept} Approvals")),
            priority: Some("high".to_string()),
            linked_blocker_code: Some(linked_code.to_string()),
            workaround_summary: None,
            proposal_id: Some(primary.id.clone()),
        };
        updated.notes.push(escalation_note.clone());

        db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
            .map_err(map_erp_err_v2)?;

        for rec in &staged_proposals {
            state.publish_tenant_event(
                &tenant,
                json!({
                    "kind": "proposal.created",
                    "proposal_id": rec.id,
                    "area": rec.area.as_str(),
                    "proposal_kind": rec.kind,
                    "company": rec.company.as_str(),
                    "status": rec.status.as_str(),
                    "actor": &principal.actor.id,
                }),
            );
        }
        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "so.note_added",
                "company": company.as_str(),
                "sales_order_id": &updated.id,
                "note_id": &escalation_note.id,
                "note_kind": "escalation",
                "proposal_id": &primary.id,
                "actor": &principal.actor.id,
            }),
        );

        return json_v2_with_headers(
            StatusCode::ACCEPTED,
            HeaderMap::new(),
            json!({
                "staged_for_approval": true,
                "proposal_id": &primary.id,
                "proposal_ids": proposal_ids,
                "proposal": &primary,
                "order": &updated,
                "sales_order": &updated,
                "audit_note": &escalation_note,
                "message": msg,
            }),
        );
    }

    // Authorized direct update path (Accountant/Admin for credit & billing, Engineer/Admin for eng delivery,
    // Ops/Admin for ops delivery, or any authorized writer placing a new hold).
    let mut updated = stored.data;
    let mut change_parts: Vec<String> = Vec::new();
    let mut touched_finance = false;
    let mut touched_ops = false;

    if let Some(normalized) = parsed_delivery_block {
        match &normalized {
            Some(val) => change_parts.push(format!("Delivery block set to \"{val}\"")),
            None => change_parts.push("Delivery block cleared".to_string()),
        }
        updated.delivery_block = normalized;
        touched_ops = true;
    }

    if let Some(normalized) = parsed_billing_block {
        match &normalized {
            Some(val) => change_parts.push(format!("Billing block set to \"{val}\"")),
            None => change_parts.push("Billing block cleared".to_string()),
        }
        updated.billing_block = normalized;
        touched_finance = true;
    }

    if let Some(normalized) = parsed_credit_status {
        match &normalized {
            Some(val) => change_parts.push(format!("Credit status set to \"{val}\"")),
            None => change_parts.push("Credit status cleared".to_string()),
        }
        updated.credit_status = normalized;
        touched_finance = true;
    }

    let mut audit_body = change_parts.join("; ");
    if let Some(ref reason) = reason_clean {
        audit_body.push_str(" — ");
        audit_body.push_str(reason);
    }

    let department = normalize_escalation_department(req.department).or_else(|| {
        if touched_finance {
            Some("Finance".to_string())
        } else if touched_ops && is_eng_delivery_block {
            Some("Engineering".to_string())
        } else if touched_ops {
            Some("Operations".to_string())
        } else {
            Some("Sales".to_string())
        }
    });

    let note_seq = db
        .next_sequence(&format!("NOTE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let audit_note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: actor_display_label(&principal),
        department,
        kind: "note".to_string(),
        body: audit_body.clone(),
        resolved: false,
        status: "open".to_string(),
        assignee: None,
        priority: None,
        linked_blocker_code: None,
        workaround_summary: None,
        proposal_id: None,
    };
    updated.notes.push(audit_note.clone());

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &so_id,
        "so.blocks_updated",
        json!({
            "sales_order_id": &updated.id,
            "delivery_block": &updated.delivery_block,
            "billing_block": &updated.billing_block,
            "credit_status": &updated.credit_status,
            "summary": &audit_body,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.blocks_updated",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "delivery_block": &updated.delivery_block,
            "billing_block": &updated.billing_block,
            "credit_status": &updated.credit_status,
            "actor": &principal.actor.id,
        }),
    );

    ok_v2(json!({
        "staged_for_approval": false,
        "order": &updated,
        "sales_order": &updated,
        "audit_note": &audit_note,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct RequestPricingApprovalRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub line_no: Option<u32>,
    #[serde(default, alias = "part_id")]
    pub item_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub approved_margin_pct: Option<Decimal>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/request-pricing-approval`
///
/// Allows `SalesRep` (and other human commercial writers) to stage a governed
/// `ProposalKind::PricingApproval` into Approvals (`202 Accepted`) for `BELOW_MARGIN_FLOOR`
/// sales order lines so Finance (`Accountant` / `Admin`) can review and approve the override.
pub async fn post_sales_order_request_pricing_approval(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let req: RequestPricingApprovalRequest = if body.is_empty() {
        RequestPricingApprovalRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    require_human_sales_writer(&principal, &company, None)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    require_human_sales_writer(&principal, &company, Some(&stored.data.plant_id))?;

    let target_line = req
        .line_no
        .and_then(|ln| stored.data.lines.iter().find(|l| l.line_no == ln))
        .or_else(|| {
            req.item_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|id| {
                    stored
                        .data
                        .lines
                        .iter()
                        .find(|l| l.item_id.as_str().eq_ignore_ascii_case(id))
                })
        })
        .or_else(|| stored.data.lines.first());

    let resolved_line_no = req.line_no.or_else(|| target_line.map(|l| l.line_no));
    let resolved_item_id = normalize_opt_text(req.item_id)
        .or_else(|| target_line.map(|l| l.item_id.as_str().to_string()));

    let mut updated = stored.data;
    let note_seq = db
        .next_sequence(&format!("NOTE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let note_id = format!("NOTE-{note_seq:04}");

    let reason_text = normalize_opt_text(req.reason).unwrap_or_else(|| {
        let item_suffix = resolved_item_id
            .as_deref()
            .map(|id| format!(" ({id})"))
            .unwrap_or_default();
        format!(
            "Commercial pricing margin-floor override requested by {} for sales order {}{}",
            actor_display_label(&principal),
            updated.id,
            item_suffix
        )
    });

    let payload_obj = PricingApprovalPayload {
        sales_order_id: updated.id.clone(),
        customer_id: Some(updated.customer_id.as_str().to_string()),
        line_no: resolved_line_no,
        item_id: resolved_item_id.clone(),
        approved_margin_pct: req.approved_margin_pct,
        reason: Some(reason_text.clone()),
        note_id: Some(note_id.clone()),
    };

    let ctx = VerificationContext::from_tenant_db(&db, &company).map_err(map_erp_err_v2)?;
    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let stage_req = StageProposalRequest {
        id: None,
        area: WorkspaceArea::Books,
        kind: ProposalKind::PricingApproval.as_str().to_string(),
        company: company.clone(),
        plant: Some(updated.plant_id.clone()),
        title: format!("Pricing margin-floor approval for {}", updated.id),
        summary: reason_text.clone(),
        source: ProposalSource::Human,
        required_roles: vec![],
        payload: serde_json::to_value(&payload_obj)
            .map_err(|e| ApiV2Err::internal(format!("serializing pricing approval: {e}")))?,
        tenant_slug: Some(tenant.clone()),
    };
    let proposal = bus
        .propose(db.as_ref(), &principal.actor, stage_req, &ctx)
        .map_err(map_erp_err_v2)?;

    let escalation_note = SalesOrderNoteRecord {
        id: note_id,
        created_at: Utc::now().to_rfc3339(),
        author: actor_display_label(&principal),
        department: Some("Pricing".to_string()),
        kind: "escalation".to_string(),
        body: format!(
            "Pricing override staged for Finance approval ({}) — {}",
            proposal.id, reason_text
        ),
        resolved: false,
        status: "open".to_string(),
        assignee: Some("Finance Approvals".to_string()),
        priority: Some("high".to_string()),
        linked_blocker_code: Some("BELOW_MARGIN_FLOOR".to_string()),
        workaround_summary: None,
        proposal_id: Some(proposal.id.clone()),
    };
    updated.notes.push(escalation_note.clone());

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.created",
            "proposal_id": &proposal.id,
            "area": proposal.area.as_str(),
            "proposal_kind": &proposal.kind,
            "company": proposal.company.as_str(),
            "status": proposal.status.as_str(),
            "actor": &principal.actor.id,
        }),
    );
    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.note_added",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "note_id": &escalation_note.id,
            "note_kind": "escalation",
            "proposal_id": &proposal.id,
            "actor": &principal.actor.id,
        }),
    );

    json_v2_with_headers(
        StatusCode::ACCEPTED,
        HeaderMap::new(),
        json!({
            "staged_for_approval": true,
            "proposal_id": &proposal.id,
            "proposal": &proposal,
            "order": &updated,
            "sales_order": &updated,
            "audit_note": &escalation_note,
            "message": "Routed to Finance Approvals queue for commercial pricing sign-off",
        }),
    )
}

// ============================================================================
// 4. Structured Cross-Department Escalations, Workarounds & Notes
// ============================================================================

fn normalize_escalation_department(raw: Option<String>) -> Option<String> {
    let cleaned = normalize_opt_text(raw)?;
    let normalized = match cleaned.to_ascii_lowercase().as_str() {
        "finance" | "accounting" | "credit" | "books" => "Finance".to_string(),
        "engineering" | "eng" | "cad" | "plm" => "Engineering".to_string(),
        "operations" | "ops" | "production" | "manufacturing" | "warehouse" => {
            "Operations".to_string()
        }
        "sales" | "commercial" | "crm" => "Sales".to_string(),
        "master data" | "master_data" | "master-data" | "masterdata" | "mdm" => {
            "Master Data".to_string()
        }
        "pricing" | "price" | "margin" | "pricing desk" => "Pricing".to_string(),
        "quality" | "qa" | "qc" => "Quality".to_string(),
        _ => cleaned,
    };
    Some(normalized)
}

fn normalize_note_status(raw: Option<String>) -> Result<String, ApiV2Err> {
    match normalize_opt_text(raw) {
        None => Ok("open".to_string()),
        Some(val) => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "open" | "in_progress" | "waiting_on_customer" | "resolved" => Ok(lower),
                "waiting" | "pending" => Ok("waiting_on_customer".to_string()),
                "closed" | "done" => Ok("resolved".to_string()),
                _ => Err(ApiV2Err::validation(
                    "status must be 'open', 'in_progress', 'waiting_on_customer', or 'resolved'",
                )),
            }
        }
    }
}

fn normalize_note_priority(raw: Option<String>) -> Result<Option<String>, ApiV2Err> {
    match normalize_opt_text(raw) {
        None => Ok(None),
        Some(val) => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "low" | "normal" | "high" | "critical" => Ok(Some(lower)),
                "medium" => Ok(Some("normal".to_string())),
                "urgent" | "blocker" => Ok(Some("critical".to_string())),
                _ => Err(ApiV2Err::validation(
                    "priority must be 'low', 'normal', 'high', or 'critical'",
                )),
            }
        }
    }
}

fn priority_sort_rank(priority: Option<&str>) -> u8 {
    match priority
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "critical" | "urgent" => 0,
        "high" => 1,
        "normal" | "medium" => 2,
        "low" => 3,
        _ => 4,
    }
}

#[derive(Debug, Deserialize)]
pub struct AddSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    pub body: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub linked_blocker_code: Option<String>,
    #[serde(default)]
    pub workaround_summary: Option<String>,
    #[serde(default)]
    pub proposal_id: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/notes`
///
/// Appends a structured note, escalation ticket, or workaround entry to `order.notes` in `MasterStore`.
pub async fn post_sales_order_note(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let req: AddSalesOrderNoteRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    require_human_sales_writer(&principal, &company, None)?;

    let note_body = req.body.trim();
    if note_body.is_empty() {
        return Err(ApiV2Err::validation("note body must not be empty"));
    }

    let kind = match normalize_opt_text(req.kind) {
        None => "note".to_string(),
        Some(raw) => {
            let lower = raw.to_ascii_lowercase();
            match lower.as_str() {
                "note" | "escalation" | "workaround" => lower,
                _ => {
                    return Err(ApiV2Err::validation(
                        "kind must be 'note', 'escalation', or 'workaround'",
                    ));
                }
            }
        }
    };
    let status = normalize_note_status(req.status)?;
    let resolved = status == "resolved";
    let priority = normalize_note_priority(req.priority)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    require_human_sales_writer(&principal, &company, Some(&stored.data.plant_id))?;

    let note_seq = db
        .next_sequence(&format!("NOTE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: actor_display_label(&principal),
        department: normalize_escalation_department(req.department),
        kind,
        body: note_body.to_string(),
        resolved,
        status,
        assignee: normalize_opt_text(req.assignee),
        priority,
        linked_blocker_code: normalize_opt_text(req.linked_blocker_code),
        workaround_summary: normalize_opt_text(req.workaround_summary),
        proposal_id: normalize_opt_text(req.proposal_id),
    };

    let mut updated = stored.data;
    updated.notes.push(note.clone());

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &so_id,
        "so.note_added",
        json!({
            "sales_order_id": &updated.id,
            "note": &note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.note_added",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "note_id": &note.id,
            "note_kind": &note.kind,
            "status": &note.status,
            "priority": &note.priority,
            "actor": &principal.actor.id,
        }),
    );

    created_v2(json!({
        "note": &note,
        "order": &updated,
        "sales_order": &updated,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub assignee: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub priority: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub workaround_summary: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub linked_blocker_code: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub department: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub proposal_id: Option<Option<String>>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub resolved: Option<bool>,
}

/// `PATCH /api/v2/tenants/{tenant}/sales/orders/{id}/notes/{note_id}`
///
/// Updates escalation/workaround ticket fields (`status`, `assignee`, `priority`,
/// `workaround_summary`, `body`, `resolved`, etc.) on an existing note.
pub async fn patch_sales_order_note(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id, note_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let req: PatchSalesOrderNoteRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    require_human_sales_writer(&principal, &company, None)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    require_human_sales_writer(&principal, &company, Some(&stored.data.plant_id))?;

    let validated_status = match req.status {
        Some(raw) => Some(normalize_note_status(Some(raw))?),
        None => None,
    };
    let validated_priority = match req.priority {
        None => None,
        Some(opt) => Some(normalize_note_priority(opt)?),
    };
    if let Some(ref b) = req.body
        && b.trim().is_empty()
    {
        return Err(ApiV2Err::validation("note body must not be empty"));
    }

    let mut updated = stored.data;
    let target = updated
        .notes
        .iter_mut()
        .find(|n| n.id == note_id)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "note '{note_id}' not found on sales order '{so_id}'"
            ))
        })?;

    if let Some(st) = validated_status {
        target.status = st.clone();
        target.resolved = st == "resolved";
    }
    if let Some(res) = req.resolved {
        target.resolved = res;
        if res {
            target.status = "resolved".to_string();
        } else if target.status == "resolved" {
            target.status = "open".to_string();
        }
    }
    if let Some(assignee_opt) = req.assignee {
        target.assignee = normalize_opt_text(assignee_opt);
    }
    if let Some(prio_opt) = validated_priority {
        target.priority = prio_opt;
    }
    if let Some(ws_opt) = req.workaround_summary {
        target.workaround_summary = normalize_opt_text(ws_opt);
    }
    if let Some(code_opt) = req.linked_blocker_code {
        target.linked_blocker_code = normalize_opt_text(code_opt);
    }
    if let Some(dept_opt) = req.department {
        target.department = normalize_escalation_department(dept_opt);
    }
    if let Some(prop_opt) = req.proposal_id {
        target.proposal_id = normalize_opt_text(prop_opt);
    }
    if let Some(b) = req.body {
        target.body = b.trim().to_string();
    }

    let updated_note = target.clone();
    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &so_id,
        "so.note_updated",
        json!({
            "sales_order_id": &updated.id,
            "note": &updated_note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.note_updated",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "note_id": &updated_note.id,
            "status": &updated_note.status,
            "resolved": updated_note.resolved,
            "actor": &principal.actor.id,
        }),
    );

    ok_v2(json!({
        "note": &updated_note,
        "order": &updated,
        "sales_order": &updated,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct ResolveSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub resolved: Option<bool>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/notes/{note_id}/resolve`
///
/// Toggles (or explicitly sets) `resolved` and `status` on a note in `order.notes` in `MasterStore`.
pub async fn post_sales_order_note_resolve(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id, note_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let req: ResolveSalesOrderNoteRequest = if body.is_empty() {
        ResolveSalesOrderNoteRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    require_human_sales_writer(&principal, &company, None)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    require_human_sales_writer(&principal, &company, Some(&stored.data.plant_id))?;

    let mut updated = stored.data;
    let target = updated
        .notes
        .iter_mut()
        .find(|n| n.id == note_id)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "note '{note_id}' not found on sales order '{so_id}'"
            ))
        })?;
    target.resolved = req.resolved.unwrap_or(!target.resolved);
    target.status = if target.resolved {
        "resolved".to_string()
    } else {
        "open".to_string()
    };
    let updated_note = target.clone();

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &so_id,
        "so.note_resolved",
        json!({
            "sales_order_id": &updated.id,
            "note_id": &updated_note.id,
            "resolved": updated_note.resolved,
            "status": &updated_note.status,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.note_resolved",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "note_id": &updated_note.id,
            "resolved": updated_note.resolved,
            "status": &updated_note.status,
            "actor": &principal.actor.id,
        }),
    );

    ok_v2(json!({
        "note": &updated_note,
        "order": &updated,
        "sales_order": &updated,
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct SalesEscalationsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub include_closed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesEscalationQueueItem {
    pub note_id: String,
    pub sales_order_id: String,
    pub customer_id: String,
    pub customer_name: String,
    pub plant_id: String,
    pub order_status: String,
    pub order_total: String,
    pub currency: Currency,
    pub created_at: String,
    pub author: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    pub kind: String,
    pub body: String,
    pub resolved: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_blocker_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workaround_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
}

/// `GET /api/v2/tenants/{tenant}/sales/escalations?department=&status=`
///
/// Unified cross-order Escalations & Workarounds Queue across all open Sales Orders,
/// sorted by unresolved-first, priority, and recency.
pub async fn get_sales_escalations(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<SalesEscalationsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let orders = list_all_master::<SalesOrderRecord>(&db, &company)?;
    let customers = list_all_master::<CustomerRecord>(&db, &company)?;
    let cust_names: BTreeMap<String, String> = customers
        .into_iter()
        .map(|c| (c.id.as_str().to_string(), c.name))
        .collect();

    let dept_filter = normalize_escalation_department(query.department)
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s != "all");
    let status_filter = normalize_opt_text(query.status).map(|s| s.to_ascii_lowercase());
    let kind_filter = normalize_opt_text(query.kind).map(|s| s.to_ascii_lowercase());

    let mut items: Vec<SalesEscalationQueueItem> = Vec::new();
    let mut by_department: BTreeMap<String, usize> = BTreeMap::new();

    for order in &orders {
        if !query.include_closed
            && matches!(
                order.status,
                SalesOrderStatus::Closed | SalesOrderStatus::Cancelled
            )
        {
            continue;
        }
        if !principal
            .actor
            .can_access_scope(&company, Some(&order.plant_id))
        {
            continue;
        }
        let order_total = sales_order_total_value(order).round_dp(2).to_string();
        let cust_name = cust_names
            .get(order.customer_id.as_str())
            .cloned()
            .unwrap_or_else(|| order.customer_id.as_str().to_string());

        for note in &order.notes {
            let note_kind = note.kind.trim().to_ascii_lowercase();
            let is_ticket = note_kind == "escalation"
                || note_kind == "workaround"
                || note.linked_blocker_code.is_some()
                || note.proposal_id.is_some()
                || note.assignee.is_some()
                || note.priority.is_some();
            if let Some(ref kf) = kind_filter {
                if kf != "all" && note_kind != *kf {
                    continue;
                }
            } else if !is_ticket {
                continue;
            }

            let effective_status = if note.resolved {
                "resolved".to_string()
            } else if note.status.trim().is_empty() {
                "open".to_string()
            } else {
                note.status.trim().to_ascii_lowercase()
            };

            if let Some(ref sf) = status_filter {
                match sf.as_str() {
                    "unresolved" | "active" => {
                        if note.resolved || effective_status == "resolved" {
                            continue;
                        }
                    }
                    "all" => {}
                    other => {
                        if effective_status != other {
                            continue;
                        }
                    }
                }
            }

            let normalized_dept = normalize_escalation_department(note.department.clone());
            let dept_key = normalized_dept
                .clone()
                .unwrap_or_else(|| "Unassigned".to_string());
            // Tally department counts across all matching escalations BEFORE applying `dept_filter`
            // so selecting a department filter pill in the UI preserves sibling pill counts.
            if !note.resolved {
                *by_department.entry(dept_key.clone()).or_insert(0) += 1;
            }

            if let Some(ref df) = dept_filter
                && dept_key.to_ascii_lowercase() != *df
            {
                continue;
            }

            items.push(SalesEscalationQueueItem {
                note_id: note.id.clone(),
                sales_order_id: order.id.clone(),
                customer_id: order.customer_id.as_str().to_string(),
                customer_name: cust_name.clone(),
                plant_id: order.plant_id.as_str().to_string(),
                order_status: order.status.as_str().to_string(),
                order_total: order_total.clone(),
                currency: order.currency,
                created_at: note.created_at.clone(),
                author: note.author.clone(),
                department: normalized_dept,
                kind: note.kind.clone(),
                body: note.body.clone(),
                resolved: note.resolved,
                status: effective_status,
                assignee: note.assignee.clone(),
                priority: note.priority.clone(),
                linked_blocker_code: note.linked_blocker_code.clone(),
                workaround_summary: note.workaround_summary.clone(),
                proposal_id: note.proposal_id.clone(),
            });
        }
    }

    items.sort_by(|a, b| {
        a.resolved
            .cmp(&b.resolved)
            .then_with(|| {
                priority_sort_rank(a.priority.as_deref())
                    .cmp(&priority_sort_rank(b.priority.as_deref()))
            })
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });

    let open_count = items.iter().filter(|i| !i.resolved).count();
    ok_v2(json!({
        "company": company.as_str(),
        "total": items.len(),
        "open_count": open_count,
        "by_department": by_department,
        "escalations": items,
    }))
}

// ============================================================================
// 5. B2B Customer 360 (`GET /sales/customers/{id}/360`)
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/sales/customers/{id}/360`
///
/// Aggregates customer profile, contacts, credit utilization (open AR + open SO backlog),
/// quotes, sales orders, open invoices, and credit/block audit history.
pub async fn get_sales_customer_360(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id_raw)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let cust_key = CustomerId::new(&customer_id_raw);
    let customer = load_customer_for_order(&db, &company, &cust_key)?.ok_or_else(|| {
        ApiV2Err::not_found(format!("customer '{customer_id_raw}' not found"))
    })?;

    // Quotes for this customer
    let mut quotes: Vec<QuoteEstimateRecord> = list_all_master::<QuoteEstimateRecord>(&db, &company)?
        .into_iter()
        .filter(|q| {
            q.customer_id == customer.id
                || q.customer_id.as_str().eq_ignore_ascii_case(&customer.code)
        })
        .collect();
    quotes.sort_by(|a, b| b.quote_date.cmp(&a.quote_date).then_with(|| b.id.cmp(&a.id)));

    // Orders where customer is sold-to OR payer
    let mut orders: Vec<SalesOrderRecord> = list_all_master::<SalesOrderRecord>(&db, &company)?
        .into_iter()
        .filter(|o| principal.actor.can_access_scope(&company, Some(&o.plant_id)))
        .filter(|o| {
            let payer = resolved_payer_id(o);
            o.customer_id == customer.id
                || o.customer_id.as_str().eq_ignore_ascii_case(&customer.code)
                || payer == customer.id
                || payer.as_str().eq_ignore_ascii_case(&customer.code)
        })
        .collect();
    orders.sort_by(|a, b| b.order_date.cmp(&a.order_date).then_with(|| b.id.cmp(&a.id)));

    let open_so_backlog: Decimal = orders
        .iter()
        .filter(|o| is_open_sales_order_status(o.status))
        .map(sales_order_open_value)
        .sum::<Decimal>()
        .round_dp(2);

    // Open invoices from Books workspace (preferred rich details) with TenantDb `proj_documents` fallback
    let mut open_invoices: Vec<Value> = Vec::new();
    let mut open_ar = Decimal::ZERO;
    let mut seen_invoice_ids: BTreeSet<String> = BTreeSet::new();

    if let Ok(ws) = open_synced_books_workspace(&state, &tenant, &db, &company)
        && let Ok(report) = list_customer_invoices(&ws, Utc::now().date_naive())
    {
        for inv in report.invoices {
            if inv.open_amount <= Decimal::ZERO {
                continue;
            }
            let matches = inv.customer_id.eq_ignore_ascii_case(customer.id.as_str())
                || (!customer.code.is_empty()
                    && inv.customer_id.eq_ignore_ascii_case(&customer.code))
                || inv.customer_name.eq_ignore_ascii_case(&customer.name);
            if matches && seen_invoice_ids.insert(inv.invoice_id.clone()) {
                open_ar += inv.open_amount;
                open_invoices.push(json!({
                    "invoice_id": inv.invoice_id,
                    "date": inv.date,
                    "due_date": inv.due_date,
                    "subtotal": inv.subtotal.round_dp(2).to_string(),
                    "tax_amount": inv.tax_amount.round_dp(2).to_string(),
                    "grand_total": inv.grand_total.round_dp(2).to_string(),
                    "open_amount": inv.open_amount.round_dp(2).to_string(),
                    "status": inv.status,
                    "days_past_due": inv.days_past_due,
                    "customer_po": inv.customer_po,
                }));
            }
        }
    }

    if let Ok(docs) = db.query_documents(&company, Some("invoice"), None) {
        let today = Utc::now().date_naive();
        for doc in docs {
            if seen_invoice_ids.contains(&doc.doc_id) {
                continue;
            }
            let st = doc.status.trim().to_ascii_lowercase();
            if matches!(st.as_str(), "paid" | "voided" | "cancelled" | "credited") {
                continue;
            }
            if !document_matches_customer(
                &doc,
                customer.id.as_str(),
                (!customer.code.is_empty()).then_some(customer.code.as_str()),
                Some(customer.name.as_str()),
            ) {
                continue;
            }
            let bal = Decimal::from_str(doc.balance_str.trim()).unwrap_or(Decimal::ZERO);
            if bal <= Decimal::ZERO {
                continue;
            }
            seen_invoice_ids.insert(doc.doc_id.clone());
            open_ar += bal;
            let days_past_due = doc
                .due_date
                .as_deref()
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .map(|due| (today - due).num_days().max(0))
                .unwrap_or(0);
            open_invoices.push(json!({
                "invoice_id": doc.doc_id,
                "date": doc.doc_date,
                "due_date": doc.due_date,
                "grand_total": doc.total_str,
                "open_amount": bal.round_dp(2).to_string(),
                "status": doc.status,
                "currency": doc.currency,
                "days_past_due": days_past_due,
            }));
        }
    }

    open_ar = open_ar.round_dp(2);
    let total_exposure = (open_ar + open_so_backlog).round_dp(2);
    let utilization_pct = customer
        .credit_limit
        .filter(|lim| *lim > Decimal::ZERO)
        .map(|lim| ((total_exposure * Decimal::from(100)) / lim).round_dp(1).to_string());
    let available_credit = customer
        .credit_limit
        .map(|lim| (lim - total_exposure).round_dp(2).to_string());

    // Credit & order block/audit history from EventStore
    let order_id_set: BTreeSet<String> = orders.iter().map(|o| o.id.clone()).collect();
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            ..Default::default()
        })
        .unwrap_or_default();

    let mut credit_history: Vec<Value> = events
        .into_iter()
        .filter(|ev| {
            matches!(
                ev.event_type.as_str(),
                "so.blocks_updated"
                    | "so.note_added"
                    | "so.note_updated"
                    | "so.note_resolved"
                    | "ar.invoice_posted"
                    | "ar.receipt_posted"
                    | "books.invoice_recorded"
                    | "proposal.created"
                    | "proposal.approved"
                    | "proposal.executed"
            )
        })
        .filter(|ev| {
            if order_id_set.contains(&ev.aggregate_id)
                || ev.aggregate_id.eq_ignore_ascii_case(customer.id.as_str())
            {
                return true;
            }
            let p_so = ev
                .payload
                .get("sales_order_id")
                .and_then(Value::as_str)
                .or_else(|| {
                    ev.payload
                        .get("payload")
                        .and_then(|inner| inner.get("sales_order_id"))
                        .and_then(Value::as_str)
                });
            if p_so.is_some_and(|sid| order_id_set.contains(sid)) {
                return true;
            }
            let p_cust = ev
                .payload
                .get("customer_id")
                .and_then(Value::as_str)
                .or_else(|| {
                    ev.payload
                        .get("payload")
                        .and_then(|inner| inner.get("customer_id"))
                        .and_then(Value::as_str)
                });
            p_cust.is_some_and(|cid| {
                cid.eq_ignore_ascii_case(customer.id.as_str())
                    || (!customer.code.is_empty() && cid.eq_ignore_ascii_case(&customer.code))
            })
        })
        .map(|ev| {
            let summary = ev
                .payload
                .get("summary")
                .and_then(Value::as_str)
                .or_else(|| ev.payload.get("title").and_then(Value::as_str))
                .or_else(|| {
                    ev.payload
                        .get("note")
                        .and_then(|n| n.get("body"))
                        .and_then(Value::as_str)
                })
                .unwrap_or(ev.event_type.as_str())
                .to_string();
            json!({
                "event_id": ev.id.to_string(),
                "occurred_at": ev.occurred_at.to_rfc3339(),
                "event_type": ev.event_type,
                "actor_id": ev.actor_id,
                "aggregate_id": ev.aggregate_id,
                "summary": summary,
            })
        })
        .collect();
    credit_history.reverse();
    credit_history.truncate(50);

    let contacts = customer.contacts.clone();

    ok_v2(json!({
        "company": company.as_str(),
        "customer": customer,
        "contacts": contacts,
        "credit": {
            "limit": customer.credit_limit.map(|d| d.round_dp(2).to_string()),
            "credit_hold": customer.credit_hold,
            "open_ar": open_ar.to_string(),
            "open_so_backlog": open_so_backlog.to_string(),
            "total_exposure": total_exposure.to_string(),
            "utilization_pct": utilization_pct,
            "available_credit": available_credit,
        },
        "quotes": quotes,
        "orders": orders,
        "open_invoices": open_invoices,
        "credit_history": credit_history,
    }))
}

// ============================================================================
// 6. Multi-Plant ATP/CTP (`CO09`) + Rescue STO Staging
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct SalesAtpRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(
        default,
        alias = "plant",
        alias = "plant_id",
        alias = "requesting_plant"
    )]
    pub requested_plant: Option<String>,
    #[serde(alias = "qty", deserialize_with = "deserialize_decimal_flex")]
    pub qty_requested: Decimal,
    #[serde(default, alias = "requested_delivery_date")]
    pub requested_date: Option<String>,
    #[serde(default = "default_true_bool")]
    pub allow_split: bool,
    #[serde(default = "default_true_bool")]
    pub allow_ctp: bool,
    #[serde(default)]
    pub sales_order_id: Option<String>,
}

fn map_wo_status_for_aps(status: MasterWorkOrderStatus) -> WorkOrderStatus {
    match status {
        MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
        MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
        MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
            WorkOrderStatus::InProgress
        }
        MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
        MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => WorkOrderStatus::Closed,
    }
}

fn infer_wc_kind(name: &str) -> WorkCenterKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("3d") || lower.contains("print") {
        WorkCenterKind::Printer3d
    } else if lower.contains("cnc") || lower.contains("mill") || lower.contains("lathe") {
        WorkCenterKind::Cnc
    } else if lower.contains("wind") {
        WorkCenterKind::Winding
    } else if lower.contains("wire") || lower.contains("harness") {
        WorkCenterKind::Wiring
    } else if lower.contains("test") || lower.contains("qa") {
        WorkCenterKind::TestBench
    } else {
        WorkCenterKind::Assembly
    }
}

/// `POST /api/v2/tenants/{tenant}/sales/atp`
///
/// Runs live Multi-Plant ATP & Finite-Capacity CTP (`bomcad_sales::evaluate_atp_ctp`) across all
/// plants in the tenant against real `StockLedger`, open POs, open WOs, open STOs, BOMs, routings,
/// work centers, and active PM outages.
pub async fn post_sales_atp(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: SalesAtpRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    if req.qty_requested <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "qty_requested must be greater than zero",
        ));
    }

    let today = Utc::now().date_naive();
    let requested_date = parse_optional_date(req.requested_date.as_deref(), "requested_date")?
        .unwrap_or_else(|| today + Duration::days(7));
    let part_id = PartId::new(part_id_str);
    let ccy = default_company_currency(&db, &company);

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let plants = list_all_master::<PlantRecord>(&db, &company)?;
    let items = list_all_master::<ItemRecord>(&db, &company)?;
    let boms = list_all_master::<BomRecord>(&db, &company)?;
    let routings = list_all_master::<RoutingRecord>(&db, &company)?;
    let work_centers = list_all_master::<WorkCenterRecord>(&db, &company)?;
    let pos = list_all_master::<PurchaseOrderRecord>(&db, &company)?;
    let wos = list_all_master::<WorkOrderRecord>(&db, &company)?;
    let stos = db.list_stos(&company, None, None).unwrap_or_default();
    let pm_outage_rows = db
        .query_pm_outages(&company, None, true)
        .unwrap_or_default();

    let requested_plant = normalize_opt_text(req.requested_plant)
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .or_else(|| ledger.positions().next().map(|p| p.key.plant.clone()))
        .unwrap_or_else(|| PlantId::new("US-01"));

    if !principal
        .actor
        .can_access_scope(&company, Some(&requested_plant))
    {
        return Err(ApiV2Err::forbidden(format!(
            "plant '{}' is outside caller scope",
            requested_plant.as_str()
        )));
    }

    let mut plant_ids: BTreeSet<PlantId> = BTreeSet::new();
    plant_ids.insert(requested_plant.clone());
    let mut plant_country: BTreeMap<PlantId, String> = BTreeMap::new();
    let mut plant_calendar_code: BTreeMap<PlantId, String> = BTreeMap::new();
    for p in &plants {
        plant_ids.insert(p.plant_id.clone());
        plant_country.insert(p.plant_id.clone(), p.country_iso2.clone());
        plant_calendar_code.insert(p.plant_id.clone(), p.calendar_code.clone());
    }
    for pos_row in ledger.positions() {
        plant_ids.insert(pos_row.key.plant.clone());
    }
    for po in &pos {
        plant_ids.insert(po.plant_id.clone());
    }
    for wo in &wos {
        plant_ids.insert(wo.plant_id.clone());
    }

    // Collect open scheduled receipts per plant.
    let mut receipts_by_plant: BTreeMap<PlantId, Vec<ScheduledReceipt>> = BTreeMap::new();
    let mut all_part_receipts: Vec<Value> = Vec::new();

    for po in &pos {
        if matches!(
            po.status,
            PurchaseOrderStatus::Closed
                | PurchaseOrderStatus::Cancelled
                | PurchaseOrderStatus::Received
        ) {
            continue;
        }
        for line in &po.lines {
            let cat = line.item_category.trim().to_ascii_lowercase();
            if cat == "non_stock" || cat == "service" {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let due = line
                .vendor_confirmed_date
                .or(po.vendor_confirmed_date)
                .or(line.vendor_promise_date)
                .or(line.required_date)
                .or(po.expected_date)
                .unwrap_or(today + Duration::days(7));
            let receipt_id = format!("{}-L{}", po.id, line.line_no);
            receipts_by_plant
                .entry(po.plant_id.clone())
                .or_default()
                .push(ScheduledReceipt {
                    id: receipt_id.clone(),
                    part_id: line.item_id.clone(),
                    plant: po.plant_id.clone(),
                    source: SupplySource::PurchaseOrder,
                    due_date: due,
                    qty: open_qty,
                });
            if line.item_id == part_id {
                all_part_receipts.push(json!({
                    "id": receipt_id,
                    "source": "purchase_order",
                    "plant": po.plant_id.as_str(),
                    "due_date": due,
                    "qty": open_qty.normalize().to_string(),
                }));
            }
        }
    }

    for wo in &wos {
        if matches!(
            wo.status,
            MasterWorkOrderStatus::Completed
                | MasterWorkOrderStatus::Closed
                | MasterWorkOrderStatus::Cancelled
        ) {
            continue;
        }
        let open_qty = (wo.qty_ordered - wo.qty_completed - wo.qty_scrapped).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        receipts_by_plant
            .entry(wo.plant_id.clone())
            .or_default()
            .push(ScheduledReceipt {
                id: wo.id.clone(),
                part_id: wo.item_id.clone(),
                plant: wo.plant_id.clone(),
                source: SupplySource::WorkOrder,
                due_date: wo.due_date,
                qty: open_qty,
            });
        if wo.item_id == part_id {
            all_part_receipts.push(json!({
                "id": wo.id,
                "source": "work_order",
                "plant": wo.plant_id.as_str(),
                "due_date": wo.due_date,
                "qty": open_qty.normalize().to_string(),
            }));
        }
    }

    for sto in &stos {
        let st = sto.status.trim().to_ascii_lowercase();
        if matches!(st.as_str(), "received" | "closed" | "cancelled") {
            continue;
        }
        let ordered = Decimal::from_str(sto.qty_ordered_str.trim()).unwrap_or(Decimal::ZERO);
        let received = Decimal::from_str(sto.qty_received_str.trim()).unwrap_or(Decimal::ZERO);
        let open_qty = (ordered - received).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let due = sto
            .due_date
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .unwrap_or(today + Duration::days(3));
        let recv_plant = PlantId::new(&sto.receiving_plant);
        let sto_part = PartId::new(&sto.part_id);
        receipts_by_plant
            .entry(recv_plant.clone())
            .or_default()
            .push(ScheduledReceipt {
                id: sto.sto_id.clone(),
                part_id: sto_part.clone(),
                plant: recv_plant.clone(),
                source: SupplySource::StockTransferOrder,
                due_date: due,
                qty: open_qty,
            });
        if sto_part == part_id {
            all_part_receipts.push(json!({
                "id": sto.sto_id,
                "source": "stock_transfer_order",
                "plant": recv_plant.as_str(),
                "due_date": due,
                "qty": open_qty.normalize().to_string(),
            }));
        }
    }

    let items_by_id: BTreeMap<PartId, &ItemRecord> =
        items.iter().map(|i| (i.id.clone(), i)).collect();

    let mut network = GlobalAtpNetwork::new();
    let mut plant_stocks_summary: Vec<Value> = Vec::new();

    for pid in &plant_ids {
        let country = plant_country
            .get(pid)
            .map(String::as_str)
            .unwrap_or("US");
        let cal_code = plant_calendar_code
            .get(pid)
            .map(String::as_str)
            .unwrap_or("STD");
        let cal = BusinessCalendar::from_code(cal_code, country, today.year());

        let mut snap = PlantInventorySnapshot::from_ledger(&ledger, pid.clone(), cal.clone());
        let p_receipts = receipts_by_plant.remove(pid).unwrap_or_default();
        let part_rcpt_qty: Decimal = p_receipts
            .iter()
            .filter(|r| r.part_id == part_id)
            .map(|r| r.qty)
            .sum();
        let part_avail = snap.available_qty(&part_id);
        plant_stocks_summary.push(json!({
            "plant": pid.as_str(),
            "available": part_avail.normalize().to_string(),
            "scheduled_receipt_qty": part_rcpt_qty.normalize().to_string(),
        }));
        snap = snap.with_scheduled_receipts(p_receipts);

        // BOM edges at this plant (fallback to company-wide BOMs if plant has none).
        let plant_boms: Vec<&BomRecord> = {
            let exact: Vec<&BomRecord> = boms.iter().filter(|b| &b.plant_id == pid).collect();
            if exact.is_empty() {
                boms.iter().collect()
            } else {
                exact
            }
        };
        let mut bom_edges: Vec<BomEdge> = Vec::new();
        let mut parents_with_bom: BTreeSet<PartId> = BTreeSet::new();
        let mut seen_edges: BTreeSet<(PartId, PartId)> = BTreeSet::new();
        for bom in plant_boms {
            for line in &bom.lines {
                if bom.parent_item_id == line.component_item_id
                    || line.qty_per <= Decimal::ZERO
                    || line.is_by_product
                {
                    continue;
                }
                if seen_edges.insert((bom.parent_item_id.clone(), line.component_item_id.clone())) {
                    parents_with_bom.insert(bom.parent_item_id.clone());
                    let scrap_frac =
                        (line.component_scrap_pct.max(Decimal::ZERO) / Decimal::from(100))
                            .normalize();
                    bom_edges.push(
                        BomEdge::new(
                            bom.parent_item_id.clone(),
                            line.component_item_id.clone(),
                            line.qty_per,
                        )
                        .with_scrap_rate(scrap_frac),
                    );
                }
            }
        }

        // MRP parts at this plant.
        let mut mrp_parts_map: BTreeMap<PartId, MrpPart> = BTreeMap::new();
        for item in &items {
            let plant_cfg = item.plant_mrp.get(pid.as_str());
            let has_bom = parents_with_bom.contains(&item.id);
            let make_or_buy = match item.kind {
                ItemKind::Manufactured | ItemKind::Phantom => MakeOrBuy::Make,
                _ if has_bom => MakeOrBuy::Make,
                _ => MakeOrBuy::Buy,
            };
            let default_lead = if matches!(make_or_buy, MakeOrBuy::Make) {
                5
            } else {
                7
            };
            let lead_days = plant_cfg
                .map(|c| c.lead_time_days)
                .filter(|d| *d > 0)
                .unwrap_or(default_lead);
            let safety_stock = plant_cfg
                .map(|c| c.safety_stock)
                .unwrap_or(Decimal::ZERO);
            mrp_parts_map.insert(
                item.id.clone(),
                MrpPart {
                    part_id: item.id.clone(),
                    plant: pid.clone(),
                    lead_days,
                    safety_stock,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy,
                    unit_cost: item.standard_unit_cost_6dp,
                },
            );
        }
        // Ensure every BOM component has an MrpPart entry so `run_mrp` never fails on missing parts.
        for edge in &bom_edges {
            mrp_parts_map
                .entry(edge.child.clone())
                .or_insert_with(|| MrpPart {
                    part_id: edge.child.clone(),
                    plant: pid.clone(),
                    lead_days: 7,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Buy,
                    unit_cost: Decimal::ZERO,
                });
        }
        let mrp_parts: Vec<MrpPart> = mrp_parts_map.into_values().collect();

        // Optional finite-capacity APS config for this plant.
        let plant_wcs: Vec<WorkCenter> = work_centers
            .iter()
            .filter(|wc| &wc.plant_id == pid && wc.daily_capacity_minutes > 0)
            .map(|wc| {
                let effective_cap = wc
                    .daily_capacity_minutes
                    .saturating_mul(wc.machine_count.max(1));
                WorkCenter::new(
                    wc.id.clone(),
                    pid.clone(),
                    wc.name.clone(),
                    infer_wc_kind(&wc.name),
                    effective_cap,
                    wc.labor_rate_per_hr,
                    wc.machine_overhead_rate_per_hr,
                    cal.clone(),
                )
                .with_currency(ccy)
            })
            .collect();
        let wc_id_set: BTreeSet<String> = plant_wcs.iter().map(|w| w.id.0.clone()).collect();

        let aps_config = if !plant_wcs.is_empty() {
            let mut aps_routings: BTreeMap<PartId, Routing> = BTreeMap::new();
            for rt in routings.iter().filter(|r| &r.plant_id == pid) {
                let ops: Vec<RoutingOperation> = rt
                    .ops
                    .iter()
                    .filter(|op| wc_id_set.contains(&op.work_center_id))
                    .map(|op| RoutingOperation {
                        seq: op.op_seq,
                        work_center_id: WorkCenterId::new(op.work_center_id.clone()),
                        description: op.name.clone(),
                        setup_minutes: op.setup_minutes,
                        run_minutes_per_unit: op.run_minutes_per_unit,
                        queue_minutes: Decimal::ZERO,
                        linked_plate_or_guide: None,
                    })
                    .collect();
                if !ops.is_empty() {
                    aps_routings.insert(
                        rt.item_id.clone(),
                        Routing {
                            id: RoutingId::new(rt.id.clone()),
                            part_id: rt.item_id.clone(),
                            revision: rt.revision.clone(),
                            plant: pid.clone(),
                            operations: ops,
                        },
                    );
                }
            }

            let open_wos: Vec<WorkOrder> = wos
                .iter()
                .filter(|wo| {
                    &wo.plant_id == pid
                        && !matches!(
                            wo.status,
                            MasterWorkOrderStatus::Completed
                                | MasterWorkOrderStatus::Closed
                                | MasterWorkOrderStatus::Cancelled
                        )
                })
                .map(|wo| {
                    let unit = items_by_id
                        .get(&wo.item_id)
                        .map(|i| i.base_unit)
                        .unwrap_or(Unit::Ea);
                    WorkOrder {
                        id: WorkOrderId::new(&wo.id),
                        company: wo.company.clone(),
                        plant: wo.plant_id.clone(),
                        part_id: wo.item_id.clone(),
                        revision: wo.revision.clone(),
                        planned_qty: Qty::new(wo.qty_ordered, unit),
                        completed_qty: wo.qty_completed,
                        scrapped_qty: wo.qty_scrapped,
                        status: map_wo_status_for_aps(wo.status),
                        routing_id: RoutingId::new(
                            wo.routing_id
                                .clone()
                                .unwrap_or_else(|| format!("RT-{}", wo.item_id.as_str())),
                        ),
                        wbs_id: wo.wbs_id.clone(),
                        currency: ccy,
                        functional_currency: ccy,
                        fx_rate: Decimal::ONE,
                        standard_unit_cost: Decimal::ZERO,
                        planned_start: wo.start_date,
                        planned_due: wo.due_date,
                        actual_start: None,
                        actual_finish: None,
                        git_commit: wo.cad_commit.clone(),
                        reservations: Vec::new(),
                        confirmations: Vec::new(),
                        wip_material_cost: wo.actual_material_cost,
                        wip_labor_cost: Decimal::ZERO,
                        wip_machine_cost: Decimal::ZERO,
                        wip_scrapped_cost: Decimal::ZERO,
                        wip_completed_fg_cost: Decimal::ZERO,
                        variance_posted: Decimal::ZERO,
                        wip_functional_balance: Decimal::ZERO,
                    }
                })
                .collect();

            let mut cfg = ApsConfig::new(plant_wcs, aps_routings, open_wos);
            for outage in pm_outage_rows.iter().filter(|o| o.active && o.plant == pid.as_str()) {
                if !wc_id_set.contains(&outage.work_center_id) {
                    continue;
                }
                let start = NaiveDate::parse_from_str(&outage.start_date, "%Y-%m-%d")
                    .unwrap_or(today);
                let dur_hrs = Decimal::from_str(outage.duration_hours_str.trim())
                    .unwrap_or(Decimal::from(8));
                let extra_days = ((dur_hrs / Decimal::from(8)).ceil())
                    .normalize()
                    .to_string()
                    .parse::<i64>()
                    .unwrap_or(1)
                    .max(1)
                    - 1;
                cfg.pm_outages.push(PmBreakdownOutage {
                    order_id: outage.outage_id.clone(),
                    equipment_id: outage.equipment_id.clone(),
                    work_center_id: WorkCenterId::new(outage.work_center_id.clone()),
                    plant: Some(pid.clone()),
                    start_date: start,
                    end_date: start + Duration::days(extra_days),
                    capacity_share: Decimal::ONE,
                    reduced_capacity_minutes: Some(0),
                    is_breakdown: true,
                    reason: "Active PM breakdown outage".to_string(),
                });
            }
            Some(cfg)
        } else {
            None
        };

        snap = snap.with_manufacturing(mrp_parts, bom_edges, aps_config);
        network.add_plant(snap);
    }

    // Add directed inter-plant transfer lanes between all distinct plants.
    let target_item = items_by_id.get(&part_id).copied();
    let plant_vec: Vec<PlantId> = plant_ids.iter().cloned().collect();
    for from_p in &plant_vec {
        for to_p in &plant_vec {
            if from_p == to_p {
                continue;
            }
            let from_cc = plant_country
                .get(from_p)
                .map(String::as_str)
                .unwrap_or("US");
            let to_cc = plant_country.get(to_p).map(String::as_str).unwrap_or("US");
            let cross_border = !from_cc.eq_ignore_ascii_case(to_cc);

            let preferred_from_item = target_item
                .and_then(|it| it.plant_mrp.get(to_p.as_str()))
                .filter(|cfg| cfg.source_plant.as_ref() == Some(from_p));

            let (transit_working_days, customs_days, priority) = match preferred_from_item {
                Some(cfg) => (
                    cfg.lead_time_days.max(1),
                    if cross_border { 1 } else { 0 },
                    1,
                ),
                None => (
                    if cross_border { 4 } else { 2 },
                    if cross_border { 1 } else { 0 },
                    10,
                ),
            };
            network.add_lane(TransferLane {
                from_plant: from_p.clone(),
                from_company: company.clone(),
                to_plant: to_p.clone(),
                to_company: company.clone(),
                transit_working_days,
                customs_days,
                transfer_cost_per_unit: Decimal::ZERO,
                currency: ccy,
                priority,
            });
        }
    }

    let local_available = network
        .plants
        .get(&requested_plant)
        .map(|p| p.available_qty(&part_id))
        .unwrap_or(Decimal::ZERO);

    let atp_query = AtpQuery {
        request_id: req
            .sales_order_id
            .clone()
            .unwrap_or_else(|| format!("ATP-{}", Utc::now().timestamp_millis())),
        part_id: part_id.clone(),
        requesting_company: company.clone(),
        requesting_plant: requested_plant.clone(),
        qty: req.qty_requested,
        request_date: today,
        requested_delivery_date: requested_date,
        allow_split: req.allow_split,
        allow_ctp: req.allow_ctp,
    };

    let promise = match evaluate_atp_ctp(&network, &atp_query) {
        Ok(res) => res,
        Err(_) if atp_query.allow_ctp => {
            let mut fallback = atp_query.clone();
            fallback.allow_ctp = false;
            evaluate_atp_ctp(&network, &fallback).map_err(map_erp_err_v2)?
        }
        Err(e) => return Err(map_erp_err_v2(e)),
    };

    let cross_plant_legs: Vec<_> = promise
        .legs
        .iter()
        .filter(|leg| {
            matches!(
                leg.kind,
                FulfillmentLegKind::CrossPlantTransfer { .. }
                    | FulfillmentLegKind::CrossPlantScheduledReceipt { .. }
            )
        })
        .cloned()
        .collect();

    let ctp_date: Option<NaiveDate> = promise.legs.iter().find_map(|leg| match leg.kind {
        FulfillmentLegKind::FiniteCtpMake {
            mfg_completion_date,
            ..
        } => Some(mfg_completion_date),
        _ => None,
    });

    let recommended_rescue_sto: Option<Value> = cross_plant_legs.first().map(|leg| {
        let (transit_days, customs_days) = match leg.kind {
            FulfillmentLegKind::CrossPlantTransfer {
                transit_working_days,
                customs_days,
                ..
            }
            | FulfillmentLegKind::CrossPlantScheduledReceipt {
                transit_working_days,
                customs_days,
                ..
            } => (transit_working_days, customs_days),
            _ => (2, 0),
        };
        json!({
            "from_plant": leg.source_plant.as_str(),
            "to_plant": requested_plant.as_str(),
            "part_id": part_id.as_str(),
            "qty": leg.qty.normalize().to_string(),
            "estimated_arrival_date": leg.available_date,
            "transit_working_days": transit_days,
            "customs_days": customs_days,
        })
    });

    let rescue_sto_recommended = recommended_rescue_sto.is_some();
    let can_promise_on_time = promise.on_time && promise.shortage_qty.is_zero();

    ok_v2(json!({
        "company": company.as_str(),
        "part_id": part_id.as_str(),
        "requested_plant": requested_plant.as_str(),
        "qty_requested": req.qty_requested.normalize().to_string(),
        "promised_qty": promise.promised_qty.normalize().to_string(),
        "shortage_qty": promise.shortage_qty.normalize().to_string(),
        "requested_date": requested_date,
        "promised_date": promise.promised_date,
        "can_promise_on_time": can_promise_on_time,
        "fulfillment_path": promise.fulfillment_path,
        "source_plant": promise.source_plant.as_str(),
        "local_available": local_available.normalize().to_string(),
        "plant_stocks": plant_stocks_summary,
        "cross_plant_legs": cross_plant_legs,
        "scheduled_receipts": all_part_receipts,
        "ctp_date": ctp_date,
        "legs": promise.legs,
        "rescue_sto_recommended": rescue_sto_recommended,
        "recommended_rescue_sto": recommended_rescue_sto,
        "explanation": promise.explanation,
    }))
}

#[derive(Debug, Deserialize)]
pub struct StageRescueStoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "source_plant")]
    pub from_plant: String,
    #[serde(alias = "target_plant", alias = "receiving_plant")]
    pub to_plant: String,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(alias = "quantity", deserialize_with = "deserialize_decimal_flex")]
    pub qty: Decimal,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/atp/stage-rescue-sto`
///
/// Stages a verified inter-plant rescue Stock Transfer Order (`ProposalKind::StockTransfer`)
/// into the tenant's Approvals queue via `ProposalBus`.
pub async fn post_sales_atp_stage_rescue_sto(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: StageRescueStoRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let from_plant = PlantId::new(req.from_plant.trim());
    let to_plant = PlantId::new(req.to_plant.trim());
    if from_plant.as_str().is_empty() || to_plant.as_str().is_empty() {
        return Err(ApiV2Err::validation(
            "from_plant and to_plant are required",
        ));
    }
    if from_plant == to_plant {
        return Err(ApiV2Err::validation(
            "from_plant and to_plant must be distinct plants",
        ));
    }
    if req.part_id.trim().is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    if req.qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation("qty must be greater than zero"));
    }

    principal
        .authorize_plant(&company, Some(&to_plant), Permission::WriteDraft)
        .map_err(map_erp_err_v2)?;
    principal
        .authorize_plant(&company, Some(&from_plant), Permission::WriteDraft)
        .map_err(map_erp_err_v2)?;

    let due_date = parse_optional_date(req.due_date.as_deref(), "due_date")?
        .map(|d| d.to_string())
        .or_else(|| Some((Utc::now().date_naive() + Duration::days(3)).to_string()));

    let sto_payload = StockTransferPayload {
        sto_id: None,
        from_company: Some(company.as_str().to_string()),
        from_plant: from_plant.as_str().to_string(),
        from_storage_location: None,
        to_company: Some(company.as_str().to_string()),
        to_plant: Some(to_plant.as_str().to_string()),
        to_storage_location: None,
        part_id: req.part_id.trim().to_string(),
        quantity: req.qty,
        due_date,
        segment: normalize_opt_text(req.sales_order_id.clone()),
    };

    let summary = normalize_opt_text(req.reason).unwrap_or_else(|| {
        format!(
            "ATP rescue transfer of {} {} from {} to {}{}",
            req.qty.normalize(),
            req.part_id.trim(),
            from_plant.as_str(),
            to_plant.as_str(),
            req.sales_order_id
                .as_deref()
                .map(|s| format!(" for sales order {s}"))
                .unwrap_or_default()
        )
    });

    let source = if principal.is_agent {
        ProposalSource::ExternalAgent
    } else {
        ProposalSource::Human
    };

    let ctx = VerificationContext::from_tenant_db(&db, &company).map_err(map_erp_err_v2)?;
    let mut bus = ProposalBus::replay(db.as_ref()).map_err(map_erp_err_v2)?;
    let stage_req = StageProposalRequest {
        id: None,
        area: WorkspaceArea::Operations,
        kind: ProposalKind::StockTransfer.as_str().to_string(),
        company: company.clone(),
        plant: Some(to_plant.clone()),
        title: format!(
            "Rescue STO: {} x {} ({} -> {})",
            req.qty.normalize(),
            req.part_id.trim(),
            from_plant.as_str(),
            to_plant.as_str()
        ),
        summary,
        source,
        required_roles: ProposalKind::StockTransfer.default_required_roles(),
        payload: serde_json::to_value(&sto_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing rescue STO: {e}")))?,
        tenant_slug: Some(tenant.clone()),
    };

    let record = bus
        .propose(db.as_ref(), &principal.actor, stage_req, &ctx)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "proposal.created",
            "proposal_id": &record.id,
            "area": record.area.as_str(),
            "proposal_kind": &record.kind,
            "company": record.company.as_str(),
            "status": record.status.as_str(),
            "actor": &principal.actor.id,
        }),
    );

    created_v2(json!({
        "proposal_id": &record.id,
        "proposal": &record,
        "verification": &record.verification,
        "deep_link": &record.deep_link,
        "message": format!("Rescue stock transfer {} staged in Approvals queue", record.id),
    }))
}

// ============================================================================
// 7. Tiered Price Lists (`VK11`) & Margin-Floor Lookup
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/sales/price-lists`
///
/// Lists all persisted commercial price lists (`SalesMasterCatalog`) for the company.
pub async fn get_sales_price_lists(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let catalog =
        SalesMasterCatalog::rebuild_from_store(db.as_ref(), Some(&company)).map_err(map_erp_err_v2)?;
    let price_lists: Vec<PriceList> = catalog.price_lists.into_values().collect();

    ok_v2(json!({
        "company": company.as_str(),
        "count": price_lists.len(),
        "price_lists": price_lists,
    }))
}

#[derive(Debug, Deserialize)]
struct VolumeTierInput {
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    min_qty: Decimal,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    unit_price: Decimal,
}

#[derive(Debug, Deserialize)]
struct PriceListEntryInput {
    #[serde(alias = "item_id")]
    part_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(alias = "list_price", deserialize_with = "deserialize_decimal_flex")]
    base_unit_price: Decimal,
    #[serde(default)]
    volume_tiers: Vec<VolumeTierInput>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    max_discount_pct: Option<Decimal>,
    #[serde(default)]
    commodity_code: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DiscountRuleInput {
    name: String,
    #[serde(default)]
    customer_tier: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    min_qty: Option<Decimal>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    discount_pct: Decimal,
    #[serde(default)]
    valid_from: Option<String>,
    #[serde(default)]
    valid_to: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertPriceListRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    /// Accepts either a JSON object keyed by `part_id` or a JSON array of entry objects.
    #[serde(default)]
    pub entries: Value,
    #[serde(default)]
    pub discount_rules: Vec<DiscountRuleInput>,
}

/// `POST /api/v2/tenants/{tenant}/sales/price-lists`
///
/// Creates or updates a tiered `PriceList` with `VolumeTier`s, `DiscountRule`s, and per-SKU
/// `max_discount_pct` margin-floor guards persisted in `TenantDb` via `SalesMasterCatalog`.
pub async fn post_sales_price_list(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    reject_agent_or_viewer_early(&principal)?;
    let req: UpsertPriceListRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    require_sales_or_master_writer(&principal, &company, None)?;

    let pl_id = req.id.trim();
    let pl_name = req.name.trim();
    if pl_id.is_empty() || pl_name.is_empty() {
        return Err(ApiV2Err::validation(
            "price list id and name must not be empty",
        ));
    }

    let currency = match normalize_opt_text(req.currency) {
        Some(raw) => Currency::from_str(&raw).map_err(map_erp_err_v2)?,
        None => default_company_currency(&db, &company),
    };
    let valid_from = parse_optional_date(req.valid_from.as_deref(), "valid_from")?;
    let valid_to = parse_optional_date(req.valid_to.as_deref(), "valid_to")?;

    let mut price_list = PriceList::new(pl_id, pl_name, currency);
    price_list.valid_from = valid_from;
    price_list.valid_to = valid_to;

    let entry_inputs: Vec<PriceListEntryInput> = match req.entries {
        Value::Null => Vec::new(),
        Value::Array(arr) => {
            let mut parsed = Vec::with_capacity(arr.len());
            for item in arr {
                let e: PriceListEntryInput = serde_json::from_value(item).map_err(|e| {
                    ApiV2Err::validation(format!("invalid price list entry: {e}"))
                })?;
                parsed.push(e);
            }
            parsed
        }
        Value::Object(map) => {
            let mut parsed = Vec::with_capacity(map.len());
            for (k, mut v) in map {
                if let Some(obj) = v.as_object_mut()
                    && !obj.contains_key("part_id")
                    && !obj.contains_key("item_id")
                {
                    obj.insert("part_id".to_string(), Value::String(k));
                }
                let e: PriceListEntryInput = serde_json::from_value(v).map_err(|e| {
                    ApiV2Err::validation(format!("invalid price list entry: {e}"))
                })?;
                parsed.push(e);
            }
            parsed
        }
        _ => {
            return Err(ApiV2Err::validation(
                "entries must be an object or array of price list entries",
            ));
        }
    };

    for inp in entry_inputs {
        let part_id = PartId::new(inp.part_id.trim());
        let item_opt = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|s| s.data))
            })
            .ok()
            .flatten();
        let unit = match normalize_opt_text(inp.unit) {
            Some(u) => Unit::from_str(&u).map_err(map_erp_err_v2)?,
            None => item_opt.as_ref().map(|i| i.base_unit).unwrap_or(Unit::Ea),
        };
        let description = normalize_opt_text(inp.description)
            .or_else(|| item_opt.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| part_id.as_str().to_string());
        let entry = PriceListEntry {
            part_id,
            description,
            unit,
            base_unit_price: inp.base_unit_price,
            volume_tiers: inp
                .volume_tiers
                .into_iter()
                .map(|t| VolumeTier {
                    min_qty: t.min_qty,
                    unit_price: t.unit_price,
                })
                .collect(),
            max_discount_pct: inp.max_discount_pct.unwrap_or(Decimal::from(15)),
            commodity_code: normalize_opt_text(inp.commodity_code),
        };
        price_list.add_entry(entry).map_err(map_erp_err_v2)?;
    }

    for rule_in in req.discount_rules {
        let tier = normalize_opt_text(rule_in.customer_tier)
            .map(|t| parse_customer_tier(Some(&t)));
        let rule = DiscountRule {
            name: rule_in.name.trim().to_string(),
            customer_tier: tier,
            part_id: normalize_opt_text(rule_in.part_id).map(PartId::new),
            min_qty: rule_in.min_qty,
            discount_pct: rule_in.discount_pct,
            valid_from: parse_optional_date(rule_in.valid_from.as_deref(), "rule.valid_from")?,
            valid_to: parse_optional_date(rule_in.valid_to.as_deref(), "rule.valid_to")?,
        };
        price_list.add_discount_rule(rule).map_err(map_erp_err_v2)?;
    }

    if principal.actor.has_permission(Permission::ManageMasterData) {
        let mut catalog = SalesMasterCatalog::rebuild_from_store(db.as_ref(), Some(&company))
            .map_err(map_erp_err_v2)?;
        catalog
            .upsert_price_list(
                price_list.clone(),
                &company,
                &principal.actor,
                db.as_ref(),
                SALES_WORKBENCH_WRITER_ID,
            )
            .map_err(map_erp_err_v2)?;
    } else {
        // Authorized via `Permission::WriteSales` (e.g. `Role::SalesRep`): append the canonical
        // `master.price_list_upserted` event with the caller's real actor ID.
        let env = EventEnvelope::new(
            company.clone(),
            None,
            &principal.actor.id,
            SALES_WORKBENCH_WRITER_ID,
            "master",
            format!("price_list:{}", price_list.id),
            "master.price_list_upserted",
            serde_json::to_value(&price_list)
                .map_err(|e| ApiV2Err::internal(format!("serializing price list: {e}")))?,
        );
        db.append(&[env]).map_err(map_erp_err_v2)?;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "sales.price_list_upserted",
            "company": company.as_str(),
            "price_list_id": &price_list.id,
            "name": &price_list.name,
            "actor": &principal.actor.id,
        }),
    );

    created_v2(json!({
        "company": company.as_str(),
        "price_list": &price_list,
    }))
}

#[derive(Debug, Deserialize)]
pub struct PriceLookupRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    pub qty: Decimal,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub proposed_unit_price: Option<Decimal>,
    #[serde(default)]
    pub price_list_id: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/price-lookup`
///
/// Resolves volume-tier list price, customer tier discounts, exact margin vs standard unit cost,
/// and margin-floor enforcement (`below_margin_floor` / `requires_pricing_approval`).
pub async fn post_sales_price_lookup(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: PriceLookupRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    if req.qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation("qty must be greater than zero"));
    }

    let as_of =
        parse_optional_date(req.as_of.as_deref(), "as_of")?.unwrap_or_else(|| Utc::now().date_naive());
    let part_id = PartId::new(part_id_str);
    let company_ccy = default_company_currency(&db, &company);

    let item_opt: Option<ItemRecord> = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<ItemRecord>(conn, part_id.as_str())?
                && s.data.company == company
            {
                return Ok(Some(s.data));
            }
            if let Some(s) =
                MasterStore::get_by_code::<ItemRecord>(conn, company.as_str(), part_id.as_str())?
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?;

    let customer_id_opt = normalize_opt_text(req.customer_id);
    let customer_opt: Option<CustomerRecord> = match customer_id_opt.as_deref() {
        Some(cid) => load_customer_for_order(&db, &company, &CustomerId::new(cid))?,
        None => None,
    };

    let catalog =
        SalesMasterCatalog::rebuild_from_store(db.as_ref(), Some(&company)).map_err(map_erp_err_v2)?;

    let explicit_pl_id = normalize_opt_text(req.price_list_id);
    let customer_pl_id = customer_opt
        .as_ref()
        .and_then(|c| c.price_list_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let selected_pl: Option<&PriceList> = explicit_pl_id
        .as_deref()
        .and_then(|id| catalog.price_lists.get(id))
        .or_else(|| customer_pl_id.and_then(|id| catalog.price_lists.get(id)))
        .or_else(|| {
            catalog.price_lists.values().find(|pl| {
                pl.is_effective_on(as_of)
                    && (pl.entries.contains_key(&part_id)
                        || item_opt
                            .as_ref()
                            .is_some_and(|i| pl.entries.contains_key(&i.id)))
            })
        });

    let unit_cost = item_opt
        .as_ref()
        .map(|i| i.standard_unit_cost_6dp)
        .unwrap_or(Decimal::ZERO);

    let (
        resolved_pl_id,
        currency,
        list_price,
        volume_tier_price,
        net_unit_price,
        applied_discount_pct,
        max_discount_pct,
        floor_unit_price,
        applied_rules,
    ) = if let Some(pl) = selected_pl
        && let Some(entry) = pl
            .entries
            .get(&part_id)
            .or_else(|| item_opt.as_ref().and_then(|i| pl.entries.get(&i.id)))
    {
        let cust_id = customer_opt
            .as_ref()
            .map(|c| c.id.clone())
            .or_else(|| customer_id_opt.as_deref().map(CustomerId::new))
            .unwrap_or_else(|| CustomerId::new("WALK-IN"));
        let adapter = customer_master_adapter(
            customer_opt.as_ref(),
            &cust_id,
            &company,
            pl.currency,
            &pl.id,
        );
        let breakdown = pl
            .price_line(&entry.part_id, req.qty, &adapter, as_of, None)
            .map_err(map_erp_err_v2)?;
        let tier_price = entry.list_price_for_qty(req.qty);
        let floor = (tier_price * (Decimal::from(100) - entry.max_discount_pct)
            / Decimal::from(100))
        .round_dp(2);
        (
            Some(pl.id.clone()),
            pl.currency,
            entry.base_unit_price.round_dp(2),
            tier_price.round_dp(2),
            breakdown.net_unit_price.round_dp(2),
            breakdown.applied_discount_pct,
            entry.max_discount_pct,
            floor,
            breakdown.applied_rules,
        )
    } else if let Some(ref item) = item_opt {
        let lp = item.default_sell_price.round_dp(2);
        (
            None,
            company_ccy,
            lp,
            lp,
            lp,
            Decimal::ZERO,
            Decimal::ZERO,
            lp,
            Vec::new(),
        )
    } else {
        return Err(ApiV2Err::not_found(format!(
            "part '{part_id_str}' not found on any active price list or item catalog"
        )));
    };

    let effective_price = req.proposed_unit_price.unwrap_or(net_unit_price);
    let margin_pct = if effective_price > Decimal::ZERO {
        (((effective_price - unit_cost) * Decimal::from(100)) / effective_price).round_dp(2)
    } else {
        Decimal::ZERO
    };
    let margin_floor_pct = if floor_unit_price > Decimal::ZERO {
        (((floor_unit_price - unit_cost) * Decimal::from(100)) / floor_unit_price).round_dp(2)
    } else {
        Decimal::ZERO
    };
    let below_margin_floor = effective_price <= Decimal::ZERO
        || effective_price < floor_unit_price
        || (unit_cost > Decimal::ZERO && effective_price < unit_cost);
    let requires_pricing_approval = below_margin_floor;

    ok_v2(json!({
        "company": company.as_str(),
        "customer_id": customer_id_opt,
        "part_id": part_id.as_str(),
        "price_list_id": resolved_pl_id,
        "currency": currency,
        "qty": req.qty.normalize().to_string(),
        "list_price": list_price.to_string(),
        "volume_tier_price": volume_tier_price.to_string(),
        "net_unit_price": net_unit_price.to_string(),
        "proposed_unit_price": req.proposed_unit_price.map(|d| d.round_dp(2).to_string()),
        "floor_unit_price": floor_unit_price.to_string(),
        "applied_discount_pct": applied_discount_pct.normalize().to_string(),
        "max_discount_pct": max_discount_pct.normalize().to_string(),
        "applied_rules": applied_rules,
        "unit_cost": unit_cost.round_dp(2).to_string(),
        "margin_pct": margin_pct.to_string(),
        "margin_floor_pct": margin_floor_pct.to_string(),
        "below_margin_floor": below_margin_floor,
        "requires_pricing_approval": requires_pricing_approval,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tri_state_block_patch_distinguishes_omitted_null_and_value() {
        let req: UpdateSalesOrderBlocksRequest =
            serde_json::from_str(r#"{"delivery_block": null, "credit_status": "released"}"#)
                .expect("valid block update json");
        assert_eq!(req.delivery_block, Some(None));
        assert_eq!(req.billing_block, None);
        assert_eq!(req.credit_status, Some(Some("released".to_string())));
        assert!(!req.request_approval);
    }

    #[test]
    fn configured_sku_is_deterministic_and_clean() {
        let mut vals = BTreeMap::new();
        vals.insert("frame".to_string(), CharacteristicValue::Enum("IEC100".into()));
        vals.insert("poles".to_string(), CharacteristicValue::Int(4));
        vals.insert("ip66".to_string(), CharacteristicValue::Bool(true));
        let sku = build_configured_sku("VT-MCR", &vals);
        assert_eq!(sku, "VT-MCR-IEC100-Y-4");
    }

    #[test]
    fn material_status_block_detection_handles_sap_mmsta_and_labels() {
        assert!(is_blocking_material_status("04"));
        assert!(is_blocking_material_status("01"));
        assert!(is_blocking_material_status("02"));
        assert!(is_blocking_material_status("blocked"));
        assert!(is_blocking_material_status("hold"));
        assert!(is_blocking_material_status("Obsolete"));
        assert!(!is_blocking_material_status("released"));
        assert!(!is_blocking_material_status("active"));
        assert!(!is_blocking_material_status(""));
    }

    #[test]
    fn note_status_and_priority_normalization() {
        assert_eq!(normalize_note_status(None).unwrap(), "open");
        assert_eq!(
            normalize_note_status(Some("in_progress".into())).unwrap(),
            "in_progress"
        );
        assert_eq!(
            normalize_note_status(Some("waiting_on_customer".into())).unwrap(),
            "waiting_on_customer"
        );
        assert_eq!(
            normalize_note_status(Some("resolved".into())).unwrap(),
            "resolved"
        );
        assert!(normalize_note_status(Some("bogus".into())).is_err());

        assert_eq!(
            normalize_note_priority(Some("high".into())).unwrap(),
            Some("high".to_string())
        );
        assert_eq!(
            normalize_note_priority(Some("urgent".into())).unwrap(),
            Some("critical".to_string())
        );
        assert!(normalize_note_priority(Some("bogus".into())).is_err());
    }

    #[test]
    fn engineering_block_and_customer_tier_and_department_normalization() {
        // SAP delivery block "02" and engineering keywords
        assert!(is_engineering_block_text("02"));
        assert!(is_engineering_block_text("02 - Engineering Hold"));
        assert!(is_engineering_block_text("02: CAD Review"));
        assert!(is_engineering_block_text("ECO pending"));
        assert!(!is_engineering_block_text("Credit hold"));
        assert!(!is_engineering_block_text("Credit Review"));
        assert!(!is_engineering_block_text("Finance Review"));
        assert!(!is_engineering_block_text("AR Review"));
        assert!(!is_engineering_block_text("Revenue Hold"));
        assert!(!is_engineering_block_text("01 Credit Hold"));
        assert!(!is_engineering_block_text("SO-0200"));

        // Unified CustomerTier preserves Gold, Silver/Preferred, Platinum/VIP, OEM, Distributor
        assert_eq!(parse_customer_tier(Some("Gold")), CustomerTier::Gold);
        assert_eq!(parse_customer_tier(Some("gold")), CustomerTier::Gold);
        assert_eq!(parse_customer_tier(Some("Silver")), CustomerTier::Silver);
        assert_eq!(parse_customer_tier(Some("Preferred")), CustomerTier::Silver);
        assert_eq!(parse_customer_tier(Some("Platinum")), CustomerTier::Platinum);
        assert_eq!(parse_customer_tier(Some("VIP")), CustomerTier::Platinum);
        assert_eq!(parse_customer_tier(Some("OEM")), CustomerTier::Oem);
        assert_eq!(
            parse_customer_tier(Some("Distributor")),
            CustomerTier::Distributor
        );
        assert_eq!(
            parse_customer_tier(Some("Intercompany")),
            CustomerTier::Intercompany
        );
        assert_eq!(parse_customer_tier(None), CustomerTier::Standard);

        // Escalation departments include Master Data and Pricing
        assert_eq!(
            normalize_escalation_department(Some("master_data".into())),
            Some("Master Data".to_string())
        );
        assert_eq!(
            normalize_escalation_department(Some("Master Data".into())),
            Some("Master Data".to_string())
        );
        assert_eq!(
            normalize_escalation_department(Some("pricing".into())),
            Some("Pricing".to_string())
        );

        // Configured variant clash detection
        assert!(configured_variant_clash_reason(&json!({"fit_status": "blocked"})).is_some());
        assert!(configured_variant_clash_reason(&json!({"status": "blocked_by_geometry"})).is_some());
        assert!(configured_variant_clash_reason(&json!({"clashes": 2})).is_some());
        assert!(configured_variant_clash_reason(&json!({"fit_status": "verified", "clashes": 0})).is_none());
    }

    async fn send_json(
        app: &Router,
        method: axum::http::Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        use axum::body::{Body, to_bytes};
        use axum::http::{Request, header};
        use tower::ServiceExt;

        let mut builder = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).expect("serialize JSON"))
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).expect("req"))
            .await
            .expect("oneshot");
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("bytes");
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "invalid JSON ({status}): {e}: {}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, parsed)
    }

    #[tokio::test]
    async fn sales_rep_vk11_price_list_gold_tier_and_configurator_discount() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "shari-vk11",
                "legal_name": "Shari VK11 Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        // Mint Role::SalesRep token
        let (st_rep, rep_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "shari-sales-rep",
                "tenant_slug": "shari-vk11",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "{rep_res}");
        let rep_auth = format!("Bearer {}", rep_res["data"]["token"].as_str().unwrap());

        // Seed a catalog item and a Gold-tier customer in MasterStore
        let db = state.open_tenant_for_master("shari-vk11").expect("open db");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-GOLD-100",
            "company": "US01",
            "sku": "PRT-GOLD-100",
            "name": "Precision Housing",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "200.00"
        }))
        .expect("item record");
        let gold_customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-GOLD-1",
            "company": "US01",
            "code": "GOLD1",
            "name": "Apex Gold OEM",
            "customer_tier": "Gold",
            "price_list_id": "PL-GOLD-2026"
        }))
        .expect("customer record");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &gold_customer)?;
            Ok(())
        })
        .expect("seed item and gold customer");

        // 1. Role::SalesRep succeeds creating a VK11 price list with a Gold 10% tier rule (NOT 403!)
        let (st_pl, pl_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vk11/sales/price-lists",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "id": "PL-GOLD-2026",
                "name": "2026 Commercial Tiered List",
                "currency": "USD",
                "entries": [
                    {
                        "part_id": "PRT-GOLD-100",
                        "base_unit_price": "200.00",
                        "max_discount_pct": "20"
                    }
                ],
                "discount_rules": [
                    {
                        "name": "Gold Partner 10%",
                        "customer_tier": "Gold",
                        "discount_pct": "10"
                    }
                ]
            })),
        )
        .await;
        assert_eq!(st_pl, StatusCode::CREATED, "SalesRep must create VK11 price list: {pl_res}");
        assert_eq!(
            pl_res["data"]["price_list"]["discount_rules"][0]["customer_tier"],
            "gold"
        );

        // 2. Price Lookup for the Gold customer applies the 10% Gold discount (200 -> 180)
        let (st_lu, lu_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vk11/sales/price-lookup",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "customer_id": "CUST-GOLD-1",
                "part_id": "PRT-GOLD-100",
                "qty": "5"
            })),
        )
        .await;
        assert_eq!(st_lu, StatusCode::OK, "{lu_res}");
        assert_eq!(lu_res["data"]["applied_discount_pct"], "10");
        assert_eq!(lu_res["data"]["net_unit_price"], "180.00");

        // 3. Configurator (CU50): un-targeted call stays at base price, customer_id call applies 10% Gold VK11 discount
        let base_selections = json!({
            "drum_diameter_mm": 600,
            "motor_frame": "IEC132",
            "bracket_profile": "Standard",
            "travel_length_m": 100,
            "voltage": "400V",
            "slip_ring_poles": 8,
            "atex_zone": "Zone1"
        });
        let (st_untargeted, untargeted) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vk11/configurator/configure",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "family_id": "VT-MCR",
                "selections": &base_selections
            })),
        )
        .await;
        assert_eq!(st_untargeted, StatusCode::OK, "{untargeted}");
        assert!(untargeted["data"].get("applied_discount_pct").is_none());
        let base_unit = Decimal::from_str(
            untargeted["data"]["unit_price"].as_str().expect("base unit_price"),
        )
        .unwrap();

        let (st_targeted, targeted) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vk11/configurator/configure",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "family_id": "VT-MCR",
                "customer_id": "CUST-GOLD-1",
                "selections": &base_selections
            })),
        )
        .await;
        assert_eq!(st_targeted, StatusCode::OK, "{targeted}");
        assert_eq!(targeted["data"]["applied_discount_pct"], "10");
        assert_eq!(targeted["data"]["customer_tier"], "gold");
        let discounted_unit = Decimal::from_str(
            targeted["data"]["unit_price"]
                .as_str()
                .expect("discounted unit_price"),
        )
        .unwrap();
        let expected_discount = (base_unit * Decimal::from(10) / Decimal::from(100)).round_dp(2);
        let expected_unit = (base_unit - expected_discount).round_dp(2);
        assert_eq!(discounted_unit, expected_unit);
        assert!(
            targeted["data"]["pricing"]["breakdown"]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| line["rule_id"] == "VK11:PL-GOLD-2026"),
            "expected VK11 discount line in configurator pricing breakdown: {targeted}"
        );
    }

    #[tokio::test]
    async fn sales_rep_vkm3_block_02_staging_self_approve_403_engineer_executes_and_clears_sqlite() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "shari-vkm3",
                "legal_name": "Shari VKM3 Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        // Mint SalesRep and Engineer tokens
        let (st_rep, rep_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "shari-sales",
                "tenant_slug": "shari-vkm3",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "{rep_res}");
        let rep_auth = format!("Bearer {}", rep_res["data"]["token"].as_str().unwrap());

        let (st_eng, eng_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "kelly-eng",
                "tenant_slug": "shari-vkm3",
                "is_agent": false,
                "roles": ["engineer"]
            })),
        )
        .await;
        assert_eq!(st_eng, StatusCode::CREATED, "{eng_res}");
        let eng_auth = format!("Bearer {}", eng_res["data"]["token"].as_str().unwrap());

        // Seed Plant, Customer, Item, PriceList, and SalesOrder with SAP delivery block "02" + clashing configured MTO line + escalations
        let db = state.open_tenant_for_master("shari-vkm3").expect("open db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Main Austin Plant",
            "address": {
                "street": "100 Main St",
                "city": "Austin",
                "state": "TX",
                "postal_code": "78701",
                "country_iso2": "US"
            },
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-VKM3",
            "company": "US01",
            "code": "CVKM3",
            "name": "VKM3 Industrial",
            "price_list_id": "PL-STD",
            "shipping_address": {
                "street": "100 Main St",
                "city": "Austin",
                "state": "TX",
                "postal_code": "78701",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-VALVE-01",
            "company": "US01",
            "sku": "PRT-VALVE-01",
            "name": "Control Valve",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "200.00"
        }))
        .expect("item");
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-VKM3-001",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-VKM3",
            "order_date": "2026-12-10",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "02",
            "lines": [
                {
                    "line_no": 1,
                    "item_id": "PRT-VALVE-01",
                    "description": "Control Valve",
                    "qty_ordered": "2",
                    "unit": Unit::Ea,
                    "unit_price": "120.00"
                },
                {
                    "line_no": 2,
                    "item_id": "VT-MCR-CLASH",
                    "description": "Configured Cable Reel",
                    "qty_ordered": "1",
                    "unit": Unit::Ea,
                    "unit_price": "1500.00",
                    "is_configured_mto": true,
                    "configured_sku": "VT-MCR-CLASH",
                    "configuration_json": {
                        "fit_status": "blocked",
                        "clashes": 2
                    }
                }
            ],
            "notes": [
                {
                    "id": "NOTE-ESC-1",
                    "created_at": "2026-12-11T10:00:00Z",
                    "author": "Shari",
                    "department": "Master Data",
                    "kind": "escalation",
                    "body": "SKU missing customs code",
                    "resolved": false,
                    "status": "open"
                },
                {
                    "id": "NOTE-ESC-2",
                    "created_at": "2026-12-11T10:05:00Z",
                    "author": "Shari",
                    "department": "Pricing",
                    "kind": "escalation",
                    "body": "Margin exception needed",
                    "resolved": false,
                    "status": "open"
                }
            ]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed vkm3 records");

        // Create price list with floor 170 (200 - 15%) so line 1 (120) triggers BELOW_MARGIN_FLOOR
        let (st_pl, _) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vkm3/sales/price-lists",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "id": "PL-STD",
                "name": "Standard List",
                "currency": "USD",
                "entries": [{ "part_id": "PRT-VALVE-01", "base_unit_price": "200.00", "max_discount_pct": "15" }]
            })),
        )
        .await;
        assert_eq!(st_pl, StatusCode::CREATED);

        // 1. Diagnostics catches SAP block "02" (Engineering), BELOW_MARGIN_FLOOR (Pricing), and CONFIGURED_VARIANT_CLASH (Engineering)
        let (st_diag, diag_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/shari-vkm3/sales/orders/SO-VKM3-001/diagnostics",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_diag, StatusCode::OK, "{diag_res}");
        let blockers = diag_res["data"]["blockers"].as_array().unwrap();
        assert!(
            blockers
                .iter()
                .any(|b| b["code"] == "ORDER_DELIVERY_BLOCK" && b["department"] == "Engineering"),
            "SAP 02 block must map to Engineering: {blockers:?}"
        );
        assert!(
            blockers
                .iter()
                .any(|b| b["code"] == "CONFIGURED_VARIANT_CLASH" && b["department"] == "Engineering"),
            "clashing MTO config must emit CONFIGURED_VARIANT_CLASH: {blockers:?}"
        );
        assert!(
            blockers.iter().any(|b| b["code"] == "BELOW_MARGIN_FLOOR"),
            "below-floor line must emit BELOW_MARGIN_FLOOR: {blockers:?}"
        );

        // 2. Escalations `by_department` preserves all department counts even when dept filter is active
        let (st_esc, esc_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/shari-vkm3/sales/escalations?department=Master%20Data",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_esc, StatusCode::OK, "{esc_res}");
        assert_eq!(esc_res["data"]["escalations"].as_array().unwrap().len(), 1);
        assert_eq!(esc_res["data"]["by_department"]["Master Data"], 1);
        assert_eq!(esc_res["data"]["by_department"]["Pricing"], 1);

        // 3. SalesRep stages engineering delivery block "02" release -> 202 Accepted
        let (st_stage, stage_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vkm3/sales/orders/SO-VKM3-001/blocks",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "delivery_block": null,
                "reason": "Customer confirmed drawing Rev B"
            })),
        )
        .await;
        assert_eq!(st_stage, StatusCode::ACCEPTED, "{stage_res}");
        assert_eq!(stage_res["data"]["staged_for_approval"], true);
        let proposal_id = stage_res["data"]["proposal_id"]
            .as_str()
            .expect("proposal_id")
            .to_string();
        let req_roles = stage_res["data"]["proposal"]["required_roles"]
            .as_array()
            .expect("required_roles");
        assert!(req_roles.iter().any(|r| r == "engineer"), "{req_roles:?}");
        assert!(!req_roles.iter().any(|r| r == "sales_rep"), "{req_roles:?}");

        // 4. SalesRep attempting to self-approve or execute gets 403 FORBIDDEN!
        let (st_rep_app, rep_app_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-vkm3/proposals/{proposal_id}/approve"),
            &[("Authorization", &rep_auth)],
            Some(&json!({ "note": "attempting self-approval" })),
        )
        .await;
        assert_eq!(st_rep_app, StatusCode::FORBIDDEN, "{rep_app_res}");

        let (st_rep_exec, rep_exec_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-vkm3/proposals/{proposal_id}/execute"),
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_rep_exec, StatusCode::FORBIDDEN, "{rep_exec_res}");

        // 5. Engineer cleanly approves AND executes the proposal, clearing delivery_block in SQLite!
        let (st_eng_app, eng_app_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-vkm3/proposals/{proposal_id}/approve"),
            &[("Authorization", &eng_auth)],
            Some(&json!({ "note": "Drawing Rev B verified" })),
        )
        .await;
        assert_eq!(st_eng_app, StatusCode::OK, "{eng_app_res}");

        let (st_eng_exec, eng_exec_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-vkm3/proposals/{proposal_id}/execute"),
            &[("Authorization", &eng_auth)],
            None,
        )
        .await;
        assert_eq!(st_eng_exec, StatusCode::OK, "{eng_exec_res}");

        let persisted = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-VKM3-001"))
            .expect("read sales order")
            .expect("sales order exists");
        assert_eq!(
            persisted.data.delivery_block, None,
            "Engineer execution must clear delivery_block in SQLite"
        );

        // 6. SalesRep can stage PricingApproval for BELOW_MARGIN_FLOOR line -> 202 Accepted
        let (st_pa, pa_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-vkm3/sales/orders/SO-VKM3-001/request-pricing-approval",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "line_no": 1,
                "approved_margin_pct": "16.67",
                "reason": "Strategic account match"
            })),
        )
        .await;
        assert_eq!(st_pa, StatusCode::ACCEPTED, "{pa_res}");
        assert_eq!(pa_res["data"]["proposal"]["kind"], "pricing_approval");
    }

    #[tokio::test]
    async fn finance_block_governance_pricing_event_and_non_blocked_credit_status_hardening() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "shari-r4-gov",
                "legal_name": "Shari Round 4 Governance Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let mint = |name: &'static str, role: &'static str| {
            let app = app.clone();
            let owner_auth = owner_auth.clone();
            async move {
                let (st_t, res) = send_json(
                    &app,
                    Method::POST,
                    "/api/v2/auth/tokens",
                    &[("Authorization", &owner_auth)],
                    Some(&json!({
                        "name": name,
                        "tenant_slug": "shari-r4-gov",
                        "is_agent": false,
                        "roles": [role]
                    })),
                )
                .await;
                assert_eq!(st_t, StatusCode::CREATED, "{res}");
                format!("Bearer {}", res["data"]["token"].as_str().unwrap())
            }
        };
        let rep_auth = mint("shari-rep", "sales_rep").await;
        let eng_auth = mint("kelly-eng", "engineer").await;
        let acct_auth = mint("jerry-acct", "accountant").await;

        let db = state.open_tenant_for_master("shari-r4-gov").expect("open db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Main Plant",
            "address": {
                "street": "100 Main St",
                "city": "Austin",
                "state": "TX",
                "postal_code": "78701",
                "country_iso2": "US"
            },
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-R4",
            "company": "US01",
            "code": "CR4",
            "name": "Round 4 Industrial",
            "price_list_id": "PL-R4",
            "billing_address": {
                "street": "100 Main St",
                "city": "Austin",
                "state": "TX",
                "postal_code": "78701",
                "country_iso2": "US"
            },
            "shipping_address": {
                "street": "100 Main St",
                "city": "Austin",
                "state": "TX",
                "postal_code": "78701",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-R4-01",
            "company": "US01",
            "sku": "PRT-R4-01",
            "name": "Control Valve",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "200.00"
        }))
        .expect("item");
        let so_fin: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-FIN-GOV-1",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-R4",
            "order_date": "2026-12-10",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "01 Credit Hold",
            "billing_block": "Z1",
            "credit_status": "ok",
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-R4-01",
                "description": "Control Valve",
                "qty_ordered": "2",
                "unit": Unit::Ea,
                "unit_price": "120.00"
            }]
        }))
        .expect("so_fin");
        let so_credit_rev: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-FIN-REV-2",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-R4",
            "order_date": "2026-12-10",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "Credit Review",
            "credit_status": "ok",
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-R4-01",
                "description": "Control Valve",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "200.00"
            }]
        }))
        .expect("so_credit_rev");
        let so_eng_ok: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-ENG-OK-3",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-R4",
            "order_date": "2026-12-10",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "02",
            "credit_status": "ok",
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-R4-01",
                "description": "Control Valve",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "200.00"
            }]
        }))
        .expect("so_eng_ok");

        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &so_fin)?;
            MasterStore::create(tx, &so_credit_rev)?;
            MasterStore::create(tx, &so_eng_ok)?;
            Ok(())
        })
        .expect("seed r4 records");

        let (st_pl, pl_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/price-lists",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "id": "PL-R4",
                "name": "R4 List",
                "currency": "USD",
                "entries": [{ "part_id": "PRT-R4-01", "base_unit_price": "200.00", "max_discount_pct": "15" }]
            })),
        )
        .await;
        assert_eq!(st_pl, StatusCode::CREATED, "{pl_res}");

        // Fix #9 Part B: "Credit Review" stays Finance (NOT Engineering)
        let (st_rev_diag, rev_diag) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-REV-2/diagnostics",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_rev_diag, StatusCode::OK, "{rev_diag}");
        assert!(
            rev_diag["data"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "ORDER_DELIVERY_BLOCK" && b["department"] == "Finance"),
            "'Credit Review' must be classified as Finance: {rev_diag}"
        );

        // Fix #9 Part A: Caller passing department="Engineering" cannot reclassify live "01 Credit Hold"
        let (st_eng_try, eng_try) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/blocks",
            &[("Authorization", &eng_auth)],
            Some(&json!({
                "delivery_block": null,
                "department": "Engineering",
                "reason": "Spoofing engineering department on live Finance block"
            })),
        )
        .await;
        assert_eq!(st_eng_try, StatusCode::ACCEPTED, "{eng_try}");
        assert_eq!(eng_try["data"]["staged_for_approval"], true);
        let fin_roles = eng_try["data"]["proposal"]["required_roles"]
            .as_array()
            .unwrap();
        assert!(
            fin_roles.iter().any(|r| r == "accountant")
                && !fin_roles.iter().any(|r| r == "engineer"),
            "live '01 Credit Hold' must route to Finance even when department=Engineering: {fin_roles:?}"
        );

        // Fix #9 Part C: Engineer CANNOT overwrite live Finance delivery_block ("01 Credit Hold" -> "02") or billing_block ("Z1" -> "Z2")
        let (st_ovw_del, ovw_del) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/blocks",
            &[("Authorization", &eng_auth)],
            Some(&json!({ "delivery_block": "02" })),
        )
        .await;
        assert_eq!(st_ovw_del, StatusCode::FORBIDDEN, "{ovw_del}");

        let (st_ovw_bill, ovw_bill) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/blocks",
            &[("Authorization", &eng_auth)],
            Some(&json!({ "billing_block": "Z2" })),
        )
        .await;
        assert_eq!(st_ovw_bill, StatusCode::FORBIDDEN, "{ovw_bill}");

        let persisted_fin = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-FIN-GOV-1"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(
            persisted_fin.delivery_block.as_deref(),
            Some("01 Credit Hold")
        );
        assert_eq!(persisted_fin.billing_block.as_deref(), Some("Z1"));

        // Fix #10: Resolving a BELOW_MARGIN_FLOOR escalation note MUST NOT bypass pricing approval!
        let (st_pa, pa_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/request-pricing-approval",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "line_no": 1,
                "approved_margin_pct": "16.67",
                "reason": "Needs Finance approval"
            })),
        )
        .await;
        assert_eq!(st_pa, StatusCode::ACCEPTED, "{pa_res}");
        let pa_prop_id = pa_res["data"]["proposal_id"].as_str().unwrap().to_string();
        let pa_note_id = pa_res["data"]["audit_note"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_res_note, res_note) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/notes/{pa_note_id}/resolve"),
            &[("Authorization", &rep_auth)],
            Some(&json!({ "resolved": true })),
        )
        .await;
        assert_eq!(st_res_note, StatusCode::OK, "{res_note}");
        assert_eq!(res_note["data"]["note"]["resolved"], true);

        let (st_d1, d1) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/diagnostics",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_d1, StatusCode::OK, "{d1}");
        let b1 = d1["data"]["blockers"].as_array().unwrap();
        assert!(
            b1.iter().any(|b| b["code"] == "BELOW_MARGIN_FLOOR"),
            "resolving note alone MUST NOT clear BELOW_MARGIN_FLOOR: {b1:?}"
        );
        assert!(
            !b1.iter().any(|b| b["code"] == "PRICING_OVERRIDE_APPROVED"),
            "resolving note alone MUST NOT emit PRICING_OVERRIDE_APPROVED: {b1:?}"
        );

        // Once Accountant approves & executes PricingApproval (emitting `so.pricing_approved`), override takes effect!
        let (st_pa_app, pa_app) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-r4-gov/proposals/{pa_prop_id}/approve"),
            &[("Authorization", &acct_auth)],
            Some(&json!({ "note": "Finance approves launch discount" })),
        )
        .await;
        assert_eq!(st_pa_app, StatusCode::OK, "{pa_app}");
        let (st_pa_exec, pa_exec) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/shari-r4-gov/proposals/{pa_prop_id}/execute"),
            &[("Authorization", &acct_auth)],
            None,
        )
        .await;
        assert_eq!(st_pa_exec, StatusCode::OK, "{pa_exec}");

        let (st_d2, d2) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-FIN-GOV-1/diagnostics",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_d2, StatusCode::OK, "{d2}");
        let b2 = d2["data"]["blockers"].as_array().unwrap();
        assert!(
            !b2.iter().any(|b| b["code"] == "BELOW_MARGIN_FLOOR")
                && b2.iter().any(|b| b["code"] == "PRICING_OVERRIDE_APPROVED"),
            "executed so.pricing_approved event must unlock PRICING_OVERRIDE_APPROVED: {b2:?}"
        );

        // Fix #11: Clearing Engineering delivery block "02" when credit_status is already "ok"
        // (1) SalesRep routes ONLY to Engineering (no bogus Finance CreditRelease)
        let (st_rep_eng, rep_eng) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-ENG-OK-3/blocks",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "delivery_block": null,
                "credit_status": "ok",
                "reason": "Drawing signed off"
            })),
        )
        .await;
        assert_eq!(st_rep_eng, StatusCode::ACCEPTED, "{rep_eng}");
        let staged_ids = rep_eng["data"]["proposal_ids"].as_array().unwrap();
        assert_eq!(
            staged_ids.len(),
            1,
            "must NOT stage a bogus Finance CreditRelease when credit_status is already 'ok': {rep_eng}"
        );
        assert_eq!(rep_eng["data"]["proposal"]["kind"], "block_release");
        assert!(
            rep_eng["data"]["proposal"]["required_roles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r == "engineer"),
            "must route to Engineering: {rep_eng}"
        );

        // (2) Engineer directly clears Engineering block "02" even when credit_status="ok" is echoed
        let (st_eng_clear, eng_clear) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/shari-r4-gov/sales/orders/SO-ENG-OK-3/blocks",
            &[("Authorization", &eng_auth)],
            Some(&json!({
                "delivery_block": null,
                "credit_status": "ok",
                "reason": "ECO completed"
            })),
        )
        .await;
        assert_eq!(st_eng_clear, StatusCode::OK, "{eng_clear}");
        assert_eq!(eng_clear["data"]["staged_for_approval"], false);
        assert!(eng_clear["data"]["order"]["delivery_block"].is_null());
    }
}
