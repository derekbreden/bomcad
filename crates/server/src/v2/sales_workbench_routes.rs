//! Sales Workbench routes under `/api/v2/tenants/{tenant}/*`:
//! - 3D Geometry-Coupled Variant Configurator (`GET /configurator/families`, `POST /configurator/configure`)
//! - Sales Order Diagnostics & Plain-English Blockers (`GET /sales/orders/{id}/diagnostics`)
//! - Sales Order Blocks & Credit Release (`POST /sales/orders/{id}/blocks`)
//! - Sales Order Notes & Internal Escalations (`POST /sales/orders/{id}/notes`, `POST /sales/orders/{id}/notes/{note_id}/resolve`)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::list_customer_invoices;
use bomcad_configurator::{
    CharacteristicValue, ConfiguratorError, ConfiguredQuoteEngine,
    QuoteStatus as ConfiguratorQuoteStatus,
};
use bomcad_erp_core::{
    CompanyCode, CustomerId, EventEnvelope, EventStore, Permission, PlantId, Role,
};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    CustomerRecord, EcoRecord, ItemKind, ItemRecord, MasterStore, PostalAddress,
    SalesOrderNoteRecord, SalesOrderRecord, SalesOrderStatus,
};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ops_api::{
    deserialize_opt_decimal_flex, list_configurator_families, parse_configuration_selections,
    resolve_family,
};
use crate::v2::finance_routes::{
    enforce_tenant_read, enforce_tenant_write, open_synced_books_workspace, resolve_company_code,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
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
            "/tenants/{tenant}/sales/orders/{id}/diagnostics",
            get(get_sales_order_diagnostics),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/blocks",
            post(post_sales_order_blocks),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/notes",
            post(post_sales_order_note),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/notes/{note_id}/resolve",
            post(post_sales_order_note_resolve),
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

fn load_sales_order_for_company(
    db: &TenantDb,
    company: &CompanyCode,
    so_id: &str,
) -> Result<bomcad_master::StoredEntity<SalesOrderRecord>, ApiV2Err> {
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

fn compute_customer_open_ar(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &CustomerId,
    customer: Option<&CustomerRecord>,
) -> Decimal {
    let Ok(ws) = open_synced_books_workspace(state, tenant, db, company) else {
        return Decimal::ZERO;
    };
    let Ok(report) = list_customer_invoices(&ws, Utc::now().date_naive()) else {
        return Decimal::ZERO;
    };
    let cust_id = customer_id.as_str();
    let cust_code = customer.map(|c| c.code.as_str());
    let cust_name = customer.map(|c| c.name.as_str());

    report
        .invoices
        .into_iter()
        .filter(|inv| inv.open_amount > Decimal::ZERO)
        .filter(|inv| {
            inv.customer_id.eq_ignore_ascii_case(cust_id)
                || cust_code.is_some_and(|code| inv.customer_id.eq_ignore_ascii_case(code))
                || cust_name.is_some_and(|name| inv.customer_name.eq_ignore_ascii_case(name))
        })
        .map(|inv| inv.open_amount)
        .sum()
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
    };
    db.insert_tenant_file(&row).ok()?;
    Some(file_id)
}

// ============================================================================
// 1. 3D Variant Configurator on v2
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/configurator/families`
///
/// Lists all live configurable product families backed by `bomcad-configurator`.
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

    let families = list_configurator_families();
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

/// `POST /api/v2/tenants/{tenant}/configurator/configure`
///
/// Runs the live `bomcad-configurator` constraint solver, Super-BOM / Super-Routing explosion,
/// pricing & lead-time engine, and parametric 3D `bomcad-fit` clash/clearance check.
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
    let customer_name = match customer_id.as_deref() {
        Some(cid) => load_customer_for_order(&db, &company, &CustomerId::new(cid))?
            .map(|c| c.name),
        None => None,
    };

    let (model, builder) = resolve_family(&req.family_id).map_err(map_erp_err_v2)?;
    let input =
        parse_configuration_selections(&model, &merged_selections).map_err(map_erp_err_v2)?;
    let engine = ConfiguredQuoteEngine::new();

    match engine.configure_and_verify(&model, builder.as_ref(), &input) {
        Ok(quote) => {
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

            let unit_price = quote.manufacturing.pricing.list_price.amount;
            let unit_cost = quote.manufacturing.pricing.total_cost.amount;
            let extended_price = (unit_price * qty).round_dp(2);
            let extended_cost = (unit_cost * qty).round_dp(2);
            let violations_json: Vec<Value> = quote
                .violations
                .iter()
                .filter_map(|v| serde_json::to_value(v).ok())
                .collect();

            ok_v2(json!({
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
            }))
        }
        Err(ConfiguratorError::ConstraintConflict(conflicts)) => {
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
                "customer_id": &customer_id,
                "customer_name": &customer_name,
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
        Err(
            err @ (ConfiguratorError::DomainViolation { .. }
            | ConfiguratorError::IncompleteConfiguration(_)
            | ConfiguratorError::UnknownCharacteristic(_, _)),
        ) => {
            let msg = err.to_string();
            ok_v2(json!({
                "company": company.as_str(),
                "status": "invalid_constraints",
                "family_id": &model.family_code,
                "configured_sku": Value::Null,
                "quote_id": Value::Null,
                "qty": qty.to_string(),
                "customer_id": &customer_id,
                "customer_name": &customer_name,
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
        Err(other) => Err(ApiV2Err::validation(other.to_string())),
    }
}

// ============================================================================
// 2. Sales Order Diagnostics & Plain-English Blockers
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderCustomerSummary {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit_limit: Option<String>,
    pub credit_hold: bool,
    pub open_ar_estimate: String,
    pub order_total: String,
    pub total_exposure: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_block: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_block: Option<String>,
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
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderBlocker {
    pub code: String,
    pub severity: String,   // "error" | "warning"
    pub department: String, // "Finance" | "Engineering" | "Operations" | "Sales"
    pub title: String,
    pub detail: String,
    pub suggested_action: String,
}

/// `GET /api/v2/tenants/{tenant}/sales/orders/{id}/diagnostics`
///
/// Aggregates live order header blocks, customer credit & AR exposure, per-line `StockLedger`
/// availability, item status / discontinuation checks, and open Engineering Change Order holds
/// into plain-English front-line diagnostics.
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

    let customer = load_customer_for_order(&db, &company, &order.customer_id)?;
    let order_total: Decimal = order
        .lines
        .iter()
        .map(|l| (l.qty_ordered * l.unit_price).round_dp(2))
        .sum();
    let open_ar_estimate = compute_customer_open_ar(
        &state,
        &tenant,
        &db,
        &company,
        &order.customer_id,
        customer.as_ref(),
    );
    let total_exposure = (open_ar_estimate + order_total).round_dp(2);

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let ecos: Vec<EcoRecord> = db
        .with_reader(|conn| MasterStore::list_ecos(conn, company.as_str()))
        .unwrap_or_default();

    let today = Utc::now().date_naive();
    let mut line_availability = Vec::with_capacity(order.lines.len());
    let mut blockers: Vec<SalesOrderBlocker> = Vec::new();

    if order.status == SalesOrderStatus::Cancelled {
        blockers.push(SalesOrderBlocker {
            code: "ORDER_CANCELLED".to_string(),
            severity: "error".to_string(),
            department: "Sales".to_string(),
            title: "Sales order is cancelled".to_string(),
            detail: format!("Order {} has been cancelled and cannot be shipped.", order.id),
            suggested_action: "Create a new sales order if the customer still needs these items."
                .to_string(),
        });
    }

    // 1. Finance credit checks (account hold, order credit block, credit limit vs exposure).
    let order_credit_status = order
        .credit_status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let cust_credit_hold = customer.as_ref().is_some_and(|c| c.credit_hold);
    let cust_credit_limit = customer.as_ref().and_then(|c| c.credit_limit);

    if order_credit_status.as_deref() == Some("blocked") {
        blockers.push(SalesOrderBlocker {
            code: "CREDIT_BLOCKED".to_string(),
            severity: "error".to_string(),
            department: "Finance".to_string(),
            title: "Credit hold active on order".to_string(),
            detail: format!(
                "Order {} is currently marked credit-blocked (order total {} {}, open receivables {} {}).",
                order.id, order_total, order.currency, open_ar_estimate, order.currency
            ),
            suggested_action:
                "Have Finance review customer balance and release the credit hold on this order."
                    .to_string(),
        });
    } else if order_credit_status.as_deref() == Some("released") {
        if cust_credit_hold
            || cust_credit_limit
                .is_some_and(|limit| order_total > limit || total_exposure > limit)
        {
            blockers.push(SalesOrderBlocker {
                code: "CREDIT_RELEASED_OVERRIDE".to_string(),
                severity: "warning".to_string(),
                department: "Finance".to_string(),
                title: "Credit release override applied".to_string(),
                detail: format!(
                    "Finance released order {} to proceed even though the customer account has an active credit warning or limit threshold.",
                    order.id
                ),
                suggested_action:
                    "Monitor payment collection closely after shipment and invoicing.".to_string(),
            });
        }
    } else {
        if cust_credit_hold {
            blockers.push(SalesOrderBlocker {
                code: "CUSTOMER_CREDIT_HOLD".to_string(),
                severity: "error".to_string(),
                department: "Finance".to_string(),
                title: "Customer account is on credit hold".to_string(),
                detail: format!(
                    "{} is on credit hold and cannot receive shipments until cleared.",
                    customer
                        .as_ref()
                        .map(|c| c.name.as_str())
                        .unwrap_or(order.customer_id.as_str())
                ),
                suggested_action:
                    "Contact Finance to collect overdue invoices or release credit for this order."
                        .to_string(),
            });
        }
        if let Some(limit) = cust_credit_limit
            && (order_total > limit || total_exposure > limit)
        {
            let over_by = (total_exposure - limit).max(order_total - limit).round_dp(2);
            blockers.push(SalesOrderBlocker {
                code: "CREDIT_LIMIT_EXCEEDED".to_string(),
                severity: "error".to_string(),
                department: "Finance".to_string(),
                title: "Order exceeds customer credit limit".to_string(),
                detail: format!(
                    "Order total ({} {}) plus open receivables ({} {}) brings total exposure to {} {}, which exceeds the {} {} credit limit by {} {}.",
                    order_total,
                    order.currency,
                    open_ar_estimate,
                    order.currency,
                    total_exposure,
                    order.currency,
                    limit,
                    order.currency,
                    over_by,
                    order.currency
                ),
                suggested_action:
                    "Request a deposit, collect open invoices, or obtain a Finance credit release."
                        .to_string(),
            });
        }
    }

    // 2. Delivery blocks (order level -> Operations; customer level -> Sales).
    if let Some(block) = order
        .delivery_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blockers.push(SalesOrderBlocker {
            code: "ORDER_DELIVERY_BLOCK".to_string(),
            severity: "error".to_string(),
            department: "Operations".to_string(),
            title: "Delivery block set on sales order".to_string(),
            detail: format!("Order {} has an active delivery block: \"{}\".", order.id, block),
            suggested_action:
                "Confirm fulfillment readiness and clear the delivery block before shipping."
                    .to_string(),
        });
    }
    if let Some(block) = customer
        .as_ref()
        .and_then(|c| c.delivery_block.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blockers.push(SalesOrderBlocker {
            code: "CUSTOMER_DELIVERY_BLOCK".to_string(),
            severity: "error".to_string(),
            department: "Sales".to_string(),
            title: "Delivery block on customer account".to_string(),
            detail: format!(
                "Customer {} has an account-wide delivery block: \"{}\".",
                customer
                    .as_ref()
                    .map(|c| c.name.as_str())
                    .unwrap_or(order.customer_id.as_str()),
                block
            ),
            suggested_action:
                "Review the customer record with Sales and lift the account delivery block."
                    .to_string(),
        });
    }

    // 3. Billing blocks (order level & customer level -> Finance).
    if let Some(block) = order
        .billing_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blockers.push(SalesOrderBlocker {
            code: "ORDER_BILLING_BLOCK".to_string(),
            severity: "error".to_string(),
            department: "Finance".to_string(),
            title: "Billing block set on sales order".to_string(),
            detail: format!("Order {} has an active billing block: \"{}\".", order.id, block),
            suggested_action:
                "Verify pricing, PO terms, or tax details and clear the billing block with Finance."
                    .to_string(),
        });
    }
    if let Some(block) = customer
        .as_ref()
        .and_then(|c| c.billing_block.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blockers.push(SalesOrderBlocker {
            code: "CUSTOMER_BILLING_BLOCK".to_string(),
            severity: "error".to_string(),
            department: "Finance".to_string(),
            title: "Billing block on customer account".to_string(),
            detail: format!(
                "Customer {} has an account-wide billing block: \"{}\".",
                customer
                    .as_ref()
                    .map(|c| c.name.as_str())
                    .unwrap_or(order.customer_id.as_str()),
                block
            ),
            suggested_action:
                "Resolve billing details on the customer account with Finance.".to_string(),
        });
    }

    // 4. Sales incompletion checks (ship-to, bill-to, line items).
    if order.lines.is_empty() {
        blockers.push(SalesOrderBlocker {
            code: "MISSING_LINE_ITEMS".to_string(),
            severity: "error".to_string(),
            department: "Sales".to_string(),
            title: "No line items on sales order".to_string(),
            detail: format!("Order {} does not contain any products or services.", order.id),
            suggested_action: "Add at least one line item before confirming or shipping."
                .to_string(),
        });
    }
    let effective_ship_to = order
        .ship_to
        .as_ref()
        .or_else(|| customer.as_ref().and_then(|c| c.shipping_address.as_ref()));
    if !is_address_populated(effective_ship_to) {
        blockers.push(SalesOrderBlocker {
            code: "MISSING_SHIP_TO".to_string(),
            severity: "error".to_string(),
            department: "Sales".to_string(),
            title: "Shipping address is missing".to_string(),
            detail: format!(
                "Order {} has no shipping address on the order or customer profile.",
                order.id
            ),
            suggested_action:
                "Add a ship-to address on the sales order or update the customer's shipping address."
                    .to_string(),
        });
    }
    let effective_bill_to = order
        .bill_to
        .as_ref()
        .or_else(|| customer.as_ref().and_then(|c| c.billing_address.as_ref()));
    if !is_address_populated(effective_bill_to) {
        blockers.push(SalesOrderBlocker {
            code: "MISSING_BILL_TO".to_string(),
            severity: "warning".to_string(),
            department: "Sales".to_string(),
            title: "Billing address is missing".to_string(),
            detail: format!(
                "Order {} has no billing address on the order or customer profile.",
                order.id
            ),
            suggested_action:
                "Add a bill-to address before generating the customer invoice.".to_string(),
        });
    }

    // 5 & 6. Per-line StockLedger availability & Engineering item/ECO holds.
    let mut seen_eco_holds: BTreeSet<(String, String)> = BTreeSet::new();
    let mut seen_item_blocks: BTreeSet<String> = BTreeSet::new();

    for line in &order.lines {
        let qty_open = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
        let stored_item = db
            .with_reader(|conn| MasterStore::get::<ItemRecord>(conn, line.item_id.as_str()))
            .map_err(map_erp_err_v2)?
            .filter(|s| s.data.company == company);

        let is_non_inventory = stored_item.as_ref().is_some_and(|s| {
            matches!(s.data.kind, ItemKind::Service | ItemKind::NonInventory)
        });

        let plant_summary =
            ledger.summary_filtered(&line.item_id, Some(&order.plant_id), None);
        let on_hand = plant_summary.total_on_hand;
        let available = plant_summary.available;
        let shortfall = if is_non_inventory || qty_open <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            (qty_open - available).max(Decimal::ZERO)
        };
        let status = if qty_open <= Decimal::ZERO || is_non_inventory || shortfall <= Decimal::ZERO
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
        });

        if !is_non_inventory && shortfall > Decimal::ZERO {
            let all_plants_available = ledger.part_summary(&line.item_id).available;
            let other_plant_avail = (all_plants_available - available).max(Decimal::ZERO);
            let suggested_action = if other_plant_avail > Decimal::ZERO {
                format!(
                    "{other_plant_avail} {} available in another plant — create a stock transfer, receive inventory, or release a work order for {}.",
                    line.unit,
                    line.item_id.as_str()
                )
            } else if available > Decimal::ZERO {
                format!(
                    "Ship {available} {} now as a partial shipment, or expedite purchasing/production for the remaining {shortfall} {}.",
                    line.unit, line.unit
                )
            } else {
                format!(
                    "Check MRP supply, release a work order, or receive purchase orders for {} before shipping.",
                    line.item_id.as_str()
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
            blockers.push(SalesOrderBlocker {
                code: if available > Decimal::ZERO {
                    "STOCK_PARTIAL_SHORTAGE".to_string()
                } else {
                    "STOCK_SHORTAGE".to_string()
                },
                severity: severity.to_string(),
                department: "Operations".to_string(),
                title,
                detail: format!(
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
            });
        }

        // Engineering check 6a: Inactive / archived / blocked item or plant discontinuation.
        if let Some(ref item_env) = stored_item {
            let item_status = item_env.status.trim().to_ascii_lowercase();
            if matches!(
                item_status.as_str(),
                "archived" | "inactive" | "blocked" | "hold" | "discontinued"
            ) && seen_item_blocks.insert(format!("status:{}", line.item_id.as_str()))
            {
                blockers.push(SalesOrderBlocker {
                    code: "ITEM_INACTIVE".to_string(),
                    severity: "error".to_string(),
                    department: "Engineering".to_string(),
                    title: format!("Item {} is inactive", line.item_id.as_str()),
                    detail: format!(
                        "Line {} references part {} ({}), whose status is '{}' and cannot be shipped.",
                        line.line_no,
                        line.item_id.as_str(),
                        item_env.data.name,
                        item_env.status
                    ),
                    suggested_action:
                        "Restore the part or replace this line with an active released part."
                            .to_string(),
                });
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
                blockers.push(SalesOrderBlocker {
                    code: "ITEM_DISCONTINUED".to_string(),
                    severity: "error".to_string(),
                    department: "Engineering".to_string(),
                    title: format!("Item {} is discontinued at plant {}", line.item_id.as_str(), order.plant_id.as_str()),
                    detail: format!(
                        "Part {} on line {} was discontinued on {} at plant {}.",
                        line.item_id.as_str(),
                        line.line_no,
                        disc_date,
                        order.plant_id.as_str()
                    ),
                    suggested_action: format!(
                        "Confirm replacement part with Engineering.{followup}"
                    ),
                });
            }
        }

        // Engineering check 6b: Open (unimplemented) ECO affecting this line item.
        for eco in &ecos {
            if eco.part_id != line.item_id {
                continue;
            }
            let eco_status = eco.status.trim().to_ascii_lowercase();
            if matches!(
                eco_status.as_str(),
                "implemented" | "rejected" | "cancelled"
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
            blockers.push(SalesOrderBlocker {
                code: "ENGINEERING_ECO_HOLD".to_string(),
                severity: "error".to_string(),
                department: "Engineering".to_string(),
                title: format!("Open engineering change {} on {}", eco.eco_id, eco.part_id.as_str()),
                detail: format!(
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
                suggested_action: format!(
                    "Coordinate with Engineering to complete and implement {} before releasing shipment.",
                    eco.eco_id
                ),
            });
        }
    }

    let error_count = blockers.iter().filter(|b| b.severity == "error").count();
    let warning_count = blockers.iter().filter(|b| b.severity == "warning").count();
    let can_ship = error_count == 0;

    let customer_summary = SalesOrderCustomerSummary {
        id: order.customer_id.as_str().to_string(),
        name: customer
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| order.customer_id.as_str().to_string()),
        credit_limit: cust_credit_limit.map(|d| d.to_string()),
        credit_hold: cust_credit_hold,
        open_ar_estimate: open_ar_estimate.round_dp(2).to_string(),
        order_total: order_total.round_dp(2).to_string(),
        total_exposure: total_exposure.to_string(),
        delivery_block: customer
            .as_ref()
            .and_then(|c| c.delivery_block.clone())
            .filter(|s| !s.trim().is_empty()),
        billing_block: customer
            .as_ref()
            .and_then(|c| c.billing_block.clone())
            .filter(|s| !s.trim().is_empty()),
    };

    ok_v2(json!({
        "company": company.as_str(),
        "order": order,
        "customer": customer_summary,
        "line_availability": line_availability,
        "blockers": blockers,
        "can_ship": can_ship,
        "error_count": error_count,
        "warning_count": warning_count,
    }))
}

// ============================================================================
// 3. Update Sales Order Blocks & Credit Release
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
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/blocks`
///
/// Updates `delivery_block`, `billing_block`, and/or `credit_status` (`"ok" | "blocked" | "released"`)
/// on a `SalesOrderRecord`, records a plain-English audit note in `order.notes`, and emits an SSE update.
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

    let mut updated = stored.data;
    let mut change_parts: Vec<String> = Vec::new();
    let mut touched_finance = false;
    let mut touched_ops = false;

    if let Some(new_delivery) = req.delivery_block {
        let normalized = normalize_opt_text(new_delivery);
        match &normalized {
            Some(val) => change_parts.push(format!("Delivery block set to \"{val}\"")),
            None => change_parts.push("Delivery block cleared".to_string()),
        }
        updated.delivery_block = normalized;
        touched_ops = true;
    }

    if let Some(new_billing) = req.billing_block {
        let normalized = normalize_opt_text(new_billing);
        match &normalized {
            Some(val) => change_parts.push(format!("Billing block set to \"{val}\"")),
            None => change_parts.push("Billing block cleared".to_string()),
        }
        updated.billing_block = normalized;
        touched_finance = true;
    }

    if let Some(new_credit) = req.credit_status {
        let normalized = match normalize_opt_text(new_credit) {
            None => None,
            Some(raw) => {
                let lower = raw.to_ascii_lowercase();
                match lower.as_str() {
                    "ok" | "blocked" | "released" => Some(lower),
                    _ => {
                        return Err(ApiV2Err::validation(
                            "credit_status must be 'ok', 'blocked', or 'released'",
                        ));
                    }
                }
            }
        };
        match &normalized {
            Some(val) => change_parts.push(format!("Credit status set to \"{val}\"")),
            None => change_parts.push("Credit status cleared".to_string()),
        }
        updated.credit_status = normalized;
        touched_finance = true;
    }

    let reason_clean = normalize_opt_text(req.reason);
    let mut audit_body = change_parts.join("; ");
    if let Some(ref reason) = reason_clean {
        audit_body.push_str(" — ");
        audit_body.push_str(reason);
    }

    let department = normalize_opt_text(req.department).or_else(|| {
        if touched_finance {
            Some("Finance".to_string())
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
        "order": &updated,
        "sales_order": &updated,
        "audit_note": &audit_note,
    }))
}

// ============================================================================
// 4. Sales Order Notes & Internal Escalations
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct AddSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    pub body: String,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/notes`
///
/// Appends a note, escalation, or workaround entry to `order.notes` in `MasterStore`.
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

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    require_human_sales_writer(&principal, &company, Some(&stored.data.plant_id))?;

    let note_seq = db
        .next_sequence(&format!("NOTE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: actor_display_label(&principal),
        department: normalize_opt_text(req.department),
        kind,
        body: note_body.to_string(),
        resolved: false,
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
pub struct ResolveSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub resolved: Option<bool>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/notes/{note_id}/resolve`
///
/// Toggles (or explicitly sets) `resolved` on a note in `order.notes` in `MasterStore`.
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
            "actor": &principal.actor.id,
        }),
    );

    ok_v2(json!({
        "note": &updated_note,
        "order": &updated,
        "sales_order": &updated,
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
}
