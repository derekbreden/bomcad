//! Sales Workbench routes under `/api/v2/tenants/{tenant}/*`:
//! - 3D Geometry-Coupled Variant Configurator (`GET /configurator/families`, `POST /configurator/configure`,
//!   `POST /configurator/evaluate`, `POST /configurator/domains`,
//!   `GET/POST /configurator/custom-families`, `GET/PUT/DELETE /configurator/custom-families/{code}`)
//! - Shared Sales Order Diagnostics & Plain-English Blockers (`GET /sales/orders/{id}/diagnostics`,
//!   `GET /sales/orders/readiness-summary`)
//! - Executable Order-Rescue Workarounds (`POST /sales/orders/{id}/split-line`,
//!   `POST /sales/orders/{id}/lines/{line_no}/swap-sku`, `PATCH /sales/orders/{id}/lines/{line_no}/plant`,
//!   `POST /sales/orders/{id}/lines/{line_no}/reconfigure`)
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
    AvailableDomain, Characteristic, CharacteristicDef, CharacteristicValue, ConfigurationSolver,
    ConfiguratorError, ConfiguredQuoteEngine, ConstraintRule, DynamicFamilyCatalog,
    DynamicGeometrySpec, DynamicProductFamily, ExplodedBom, ExplodedBomLine, FamilySummary,
    FitCheckResult, GeometryViolation, Predicate, PriceBreakdownLine, PricingRule, PricingSchedule,
    ProductModel, PrunedOption, QuantityExpr, QuotePricing, QuoteStatus as ConfiguratorQuoteStatus,
    SolvedConfiguration, SuperBomItem, SuperRoutingOp,
};
use bomcad_copilots::{
    BlockReleasePayload, CreditReleasePayload, PricingApprovalPayload, ProposalBus, ProposalKind,
    StageProposalRequest, StockTransferPayload, VerificationContext,
};
use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, CustomerId, EventEnvelope, EventFilter, EventStore,
    Money, PartId, PartyTaxInfo, Permission, PlantId, Qty, Revision, Role, Unit,
};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    BomRecord, CompanyRecord, CustomerRecord, EcoRecord, ItemKind, ItemRecord, ListQuery,
    MasterEntity, MasterStore, PlantMrpSettings, PlantRecord, PostalAddress, PurchaseOrderRecord,
    PurchaseOrderStatus, QuoteEstimateRecord, RoutingRecord, SalesOrderLineRecord,
    SalesOrderNoteRecord, SalesOrderRecord, SalesOrderStatus, StoredEntity, WorkCenterRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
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
use bomcad_sales::workbench::diagnostics::format_block_reason_label;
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
    ConfiguratorFamilyInfo, decimal_from_json, deserialize_decimal_flex,
    deserialize_opt_decimal_flex, list_scoped_configurator_families,
    parse_configuration_selections, resolve_family,
};
use crate::v2::auth_routes::{TenantMemberView, load_tenant_members_view};
use crate::v2::finance_routes::{
    enforce_tenant_read, enforce_tenant_write, enforce_tenant_write_any,
    open_synced_books_workspace, resolve_company_code,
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
            "/tenants/{tenant}/configurator/evaluate",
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
            "/tenants/{tenant}/configurator/custom-families/{code}",
            get(get_configurator_custom_family)
                .put(put_configurator_custom_family)
                .delete(delete_configurator_custom_family),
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
            "/tenants/{tenant}/sales/orders/{id}/split-line",
            post(post_sales_order_split_line),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/swap-sku",
            post(post_sales_order_line_swap_sku),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/plant",
            patch(patch_sales_order_line_plant),
        )
        .route(
            "/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/reconfigure",
            post(post_sales_order_line_reconfigure),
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

const ORDER_RESCUE_WRITE_PERMS: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

const CUSTOM_FAMILY_WRITE_PERMS: &[Permission] = &[
    Permission::ConfigureQuote,
    Permission::EditEngineeringMaster,
    Permission::Admin,
];

const RECONFIGURE_WRITE_PERMS: &[Permission] = &[
    Permission::WriteSales,
    Permission::ConfigureQuote,
    Permission::Admin,
];

/// Rejects agents and humans lacking ANY permission in `permissions` immediately after
/// authentication — BEFORE JSON body parsing — so unauthorized callers always receive
/// `403 FORBIDDEN` rather than `422 VALIDATION_ERROR`.
fn require_human_any_permission_early(
    principal: &AuthenticatedPrincipal,
    permissions: &[Permission],
    context: &str,
) -> Result<(), ApiV2Err> {
    if principal.is_agent
        || principal.actor.roles.is_empty()
        || principal.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        return Err(ApiV2Err::forbidden(format!(
            "automated agents cannot {context}; human authorization is required"
        )));
    }
    if !permissions
        .iter()
        .any(|p| principal.actor.has_permission(*p))
    {
        return Err(ApiV2Err::forbidden(format!(
            "insufficient permissions to {context}"
        )));
    }
    Ok(())
}

/// Ensures `line.configuration_json` is a JSON object and returns a mutable reference to its map.
fn ensure_line_config_object(
    line: &mut SalesOrderLineRecord,
) -> &mut serde_json::Map<String, Value> {
    let needs_init = !matches!(line.configuration_json, Some(Value::Object(_)));
    if needs_init {
        let mut map = serde_json::Map::new();
        if let Some(prev) = line.configuration_json.take()
            && !prev.is_null()
        {
            map.insert("previous_configuration".to_string(), prev);
        }
        line.configuration_json = Some(Value::Object(map));
    }
    match line.configuration_json.as_mut() {
        Some(Value::Object(map)) => map,
        _ => unreachable!("line.configuration_json was just initialized as an object"),
    }
}

/// Returns the effective fulfillment plant for a sales order line, honoring per-line
/// `configuration_json.fulfillment_plant_id` overrides before falling back to `order.plant_id`.
fn effective_line_plant(order: &SalesOrderRecord, line: &SalesOrderLineRecord) -> PlantId {
    line.configuration_json
        .as_ref()
        .and_then(|v| v.get("fulfillment_plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .unwrap_or_else(|| order.plant_id.clone())
}

/// Propagates updated master order lines (and terminal/shipped status when applicable) to the
/// event-sourced `SalesOrder` aggregate whenever the order already exists in `EventStore`.
fn sync_sales_order_lines_to_event_store(
    db: &TenantDb,
    company: &CompanyCode,
    updated: &SalesOrderRecord,
    actor_id: &str,
) -> Result<(), ApiV2Err> {
    let Ok(mut so) =
        bomcad_sales::SalesOrder::replay_from_store_for_company(db, company, &updated.id)
    else {
        return Ok(());
    };
    let synced_lines: Vec<bomcad_sales::SalesOrderLine> = updated
        .lines
        .iter()
        .map(|l| bomcad_sales::SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: if l.description.trim().is_empty() {
                l.item_id.as_str().to_string()
            } else {
                l.description.clone()
            },
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: l.qty_shipped,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: l.wbs_id.clone(),
            source_plant: Some(effective_line_plant(updated, l)),
            fulfillment_path: None,
            promised_date: l.requested_date.or(updated.requested_date),
        })
        .collect();
    let new_status = match updated.status {
        SalesOrderStatus::Shipped
            if so.status != bomcad_sales::SalesOrderStatus::PartiallyShipped =>
        {
            Some(bomcad_sales::SalesOrderStatus::Shipped)
        }
        SalesOrderStatus::Invoiced => Some(bomcad_sales::SalesOrderStatus::Invoiced),
        SalesOrderStatus::Closed => Some(bomcad_sales::SalesOrderStatus::Closed),
        SalesOrderStatus::Cancelled => Some(bomcad_sales::SalesOrderStatus::Cancelled),
        _ => None,
    };
    let sync_actor = bomcad_erp_core::Actor::system_admin(actor_id);
    so.sync_lines(
        synced_lines,
        new_status,
        &sync_actor,
        db,
        SALES_WORKBENCH_WRITER_ID,
    )
    .map_err(map_erp_err_v2)
}

fn default_owner_role(department: &str) -> String {
    match department {
        "Sales" => "sales_rep",
        "Finance" | "Pricing" => "accountant",
        "Engineering" => "engineer",
        "Operations" => "planner",
        "Master Data" => "admin",
        _ => "sales_rep",
    }
    .to_string()
}

fn append_so_audit_note(
    db: &TenantDb,
    company: &CompanyCode,
    order: &mut SalesOrderRecord,
    principal: &AuthenticatedPrincipal,
    department: &str,
    body: String,
) -> Result<SalesOrderNoteRecord, ApiV2Err> {
    let note_seq = db
        .next_sequence(&format!("NOTE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: actor_display_label(principal),
        department: Some(department.to_string()),
        kind: "note".to_string(),
        body,
        resolved: true,
        status: "resolved".to_string(),
        assignee: None,
        priority: None,
        linked_blocker_code: None,
        workaround_summary: None,
        proposal_id: None,
    };
    order.notes.push(note.clone());
    Ok(note)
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

/// Enforces human commercial write access (`Permission::WriteSales`,
/// `Permission::ManageFinanceMaster`, or `Permission::ManageMasterData`)
/// for VK11 price lists and commercial master controls (`SalesRep`, `Accountant`, `Admin`).
fn require_sales_or_master_writer(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> Result<(), ApiV2Err> {
    reject_agent_or_viewer_early(principal)?;
    crate::v2::ops_routes::enforce_tenant_write_any(
        principal,
        company,
        plant,
        &[
            Permission::WriteSales,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
    )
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

fn is_credit_note_doc(doc: &DocumentRow) -> bool {
    serde_json::from_str::<Value>(&doc.payload_json)
        .ok()
        .and_then(|v| {
            v.get("kind")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .is_some_and(|k| matches!(k.as_str(), "credit_note" | "creditnote" | "credit_memo"))
}

fn unapplied_credit_from_doc(doc: &DocumentRow) -> Decimal {
    if let Ok(val) = serde_json::from_str::<Value>(&doc.payload_json)
        && let Some(raw) = val.get("unapplied_credit").and_then(Value::as_str)
        && let Ok(d) = Decimal::from_str(raw.trim())
    {
        return d.max(Decimal::ZERO);
    }
    Decimal::from_str(doc.balance_str.trim())
        .unwrap_or(Decimal::ZERO)
        .abs()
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
        .map(|doc| {
            if is_credit_note_doc(doc) {
                -unapplied_credit_from_doc(doc)
            } else {
                Decimal::from_str(doc.balance_str.trim())
                    .unwrap_or(Decimal::ZERO)
                    .max(Decimal::ZERO)
            }
        })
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
            && let Ok(fam) = DynamicProductFamily::from_json_value(ev.payload.clone())
            && fam.company == *company
        {
            latest.insert(fam.family_code.clone(), fam);
        } else if ev.event_type == "cpq.family_deleted" && ev.company == *company {
            let code = ev
                .payload
                .get("family_code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ev.aggregate_id.trim());
            if !code.is_empty() {
                if latest.remove(code).is_none() {
                    let matching_key = latest
                        .keys()
                        .find(|k| k.eq_ignore_ascii_case(code))
                        .cloned();
                    if let Some(k) = matching_key {
                        latest.remove(&k);
                    }
                }
            }
        }
    }
    Ok(latest.into_values().collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CustomLeadTimeRule {
    pub id: String,
    pub condition: Predicate,
    pub delta_days: i64,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct AuthoringCompatibilityRule {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub when: Value,
    #[serde(default)]
    pub then: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub delta_amount: Option<Decimal>,
    #[serde(default)]
    pub delta_days: Option<i64>,
    #[serde(default, alias = "explanation")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentPlantStock {
    pub plant_id: String,
    pub unrestricted: String,
    pub available: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentAtpLine {
    pub part_id: String,
    pub description: String,
    pub required_qty: String,
    pub stock_by_plant: Vec<ComponentPlantStock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_plant_id: Option<String>,
    pub total_available: String,
    pub shortage_qty: String,
    pub item_lead_time_days: u32,
    pub component_ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlantAtpSummary {
    pub plant_id: String,
    pub plant_name: String,
    pub all_components_in_stock: bool,
    pub missing_components_count: usize,
    pub bottleneck_lead_time_days: u32,
    pub total_lead_time_days: u32,
    pub estimated_ship_date: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfiguratorComponentAtp {
    pub per_component: Vec<ComponentAtpLine>,
    pub per_plant_summary: Vec<PlantAtpSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_plant_id: Option<String>,
    pub earliest_ship_date: String,
    pub all_components_available: bool,
    pub total_lead_time_days: u32,
    pub shop_lead_time_days: u32,
    pub routing_hours: String,
    pub custom_lead_time_delta_days: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applied_lead_time_rules: Vec<Value>,
}

fn validate_tenant_cad_file(
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
    field_name: &str,
) -> Result<String, ApiV2Err> {
    let trimmed = file_id.trim();
    if trimmed.is_empty() {
        return Err(ApiV2Err::validation(format!(
            "{field_name} must not be empty when provided"
        )));
    }
    let row = db.get_file(trimmed).map_err(map_erp_err_v2)?;
    match row {
        Some(f) if f.company == *company => Ok(f.file_id),
        _ => Err(ApiV2Err::validation(format!(
            "{field_name} '{trimmed}' was not found in files for company '{}'",
            company.as_str()
        ))),
    }
}

fn extract_family_cad_metadata(
    family: &DynamicProductFamily,
    tenant: &str,
) -> (Option<String>, Option<String>, BTreeMap<String, String>) {
    let cad_file_id = family
        .metadata
        .get("cad_file_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cad_model_url = cad_file_id
        .as_ref()
        .map(|fid| format!("/api/v2/tenants/{tenant}/cad/models/{fid}"));
    let variant_cad_files: BTreeMap<String, String> = family
        .metadata
        .get("variant_cad_files_json")
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(raw).ok())
        .unwrap_or_default();
    (cad_file_id, cad_model_url, variant_cad_files)
}

fn resolve_family_cad_file(
    custom_family: Option<&DynamicProductFamily>,
    solved: &SolvedConfiguration,
    configured_sku: &str,
) -> Option<String> {
    let fam = custom_family?;
    if let Some(raw_map) = fam.metadata.get("variant_cad_files_json")
        && let Ok(variants) = serde_json::from_str::<BTreeMap<String, String>>(raw_map)
    {
        // 1. Exact configured SKU match (case-insensitive).
        for (k, fid) in &variants {
            if !fid.trim().is_empty() && k.trim().eq_ignore_ascii_case(configured_sku) {
                return Some(fid.trim().to_string());
            }
        }
        // 2. Multi-condition `char1=val1,char2=val2` or single `char=val` / `char:val` matches,
        //    preferring more specific keys (more conditions first).
        let mut pair_candidates: Vec<(usize, &str, &str)> = Vec::new();
        for (k, fid) in &variants {
            let trimmed_fid = fid.trim();
            if trimmed_fid.is_empty() {
                continue;
            }
            let parts: Vec<&str> = k
                .split([',', ';'])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect();
            if parts.is_empty() || !parts.iter().all(|p| p.contains('=') || p.contains(':')) {
                continue;
            }
            let all_match = parts.iter().all(|part| {
                let Some((ck, cv)) = part.split_once('=').or_else(|| part.split_once(':')) else {
                    return false;
                };
                let ck = ck.trim();
                let cv = cv.trim();
                solved
                    .values
                    .get(ck)
                    .is_some_and(|actual| actual.to_string().eq_ignore_ascii_case(cv))
            });
            if all_match {
                pair_candidates.push((parts.len(), k.as_str(), trimmed_fid));
            }
        }
        pair_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        if let Some((_, _, fid)) = pair_candidates.first() {
            return Some((*fid).to_string());
        }
        // 3. Bare option value match (e.g. `"Mechanical"` or `"Titanium"`).
        for (k, fid) in &variants {
            let trimmed_k = k.trim();
            let trimmed_fid = fid.trim();
            if trimmed_fid.is_empty() || trimmed_k.contains('=') || trimmed_k.contains(':') {
                continue;
            }
            if solved
                .values
                .values()
                .any(|v| v.to_string().eq_ignore_ascii_case(trimmed_k))
            {
                return Some(trimmed_fid.to_string());
            }
        }
    }

    fam.metadata
        .get("cad_file_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_i64_flex(val: &Value, field: &str) -> Result<i64, ApiV2Err> {
    match val {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && (f.fract().abs() < 1e-9))
                    .map(|f| f.round() as i64)
            })
            .ok_or_else(|| ApiV2Err::validation(format!("'{field}' must be an integer, got {n}"))),
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| ApiV2Err::validation(format!("'{field}' must be an integer, got '{s}'"))),
        other => Err(ApiV2Err::validation(format!(
            "'{field}' must be an integer, got {other}"
        ))),
    }
}

fn parse_char_value_for_characteristic(
    char_opt: Option<&Characteristic>,
    raw: &Value,
    char_name: &str,
) -> Result<CharacteristicValue, ApiV2Err> {
    if let Ok(tagged) = serde_json::from_value::<CharacteristicValue>(raw.clone()) {
        return Ok(tagged);
    }
    match (char_opt, raw) {
        (Some(Characteristic::IntRange { .. }), v) => {
            Ok(CharacteristicValue::Int(parse_i64_flex(v, char_name)?))
        }
        (Some(Characteristic::DecimalRange { .. }), v) => {
            let d = decimal_from_json(v)
                .map_err(|e| ApiV2Err::validation(format!("invalid decimal for '{char_name}': {e}")))?;
            Ok(CharacteristicValue::Decimal(d))
        }
        (Some(Characteristic::Bool), Value::Bool(b)) => Ok(CharacteristicValue::Bool(*b)),
        (Some(Characteristic::Bool), Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(CharacteristicValue::Bool(true)),
            "false" | "0" | "no" => Ok(CharacteristicValue::Bool(false)),
            _ => Err(ApiV2Err::validation(format!(
                "characteristic '{char_name}' expects boolean, got '{s}'"
            ))),
        },
        (Some(Characteristic::Enum(_)), Value::String(s)) => {
            Ok(CharacteristicValue::Enum(s.clone()))
        }
        (Some(Characteristic::Enum(_)), Value::Number(n)) => {
            Ok(CharacteristicValue::Enum(n.to_string()))
        }
        (Some(Characteristic::Enum(_)), Value::Bool(b)) => {
            Ok(CharacteristicValue::Enum(b.to_string()))
        }
        (_, Value::Bool(b)) => Ok(CharacteristicValue::Bool(*b)),
        (_, Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(CharacteristicValue::Int(i))
            } else {
                let d = decimal_from_json(raw).map_err(|e| {
                    ApiV2Err::validation(format!("invalid numeric value for '{char_name}': {e}"))
                })?;
                Ok(CharacteristicValue::Decimal(d))
            }
        }
        (_, Value::String(s)) => Ok(CharacteristicValue::Enum(s.clone())),
        (_, other) => Err(ApiV2Err::validation(format!(
            "unsupported value for characteristic '{char_name}': {other}"
        ))),
    }
}

fn build_predicate_from_when_value(
    when_val: &Value,
    char_defs: &BTreeMap<String, Characteristic>,
) -> Result<Predicate, ApiV2Err> {
    if when_val.is_null() {
        return Ok(Predicate::Always);
    }
    if let Ok(native_pred) = serde_json::from_value::<Predicate>(when_val.clone()) {
        return Ok(native_pred);
    }
    let Some(map) = when_val.as_object() else {
        return Err(ApiV2Err::validation(
            "rule condition ('when'/'then') must be an object mapping characteristic codes to values",
        ));
    };
    if map.is_empty() {
        return Ok(Predicate::Always);
    }
    let mut preds: Vec<Predicate> = Vec::with_capacity(map.len());
    for (char_code, raw_val) in map {
        let def = char_defs.get(char_code);
        if let Value::Array(arr) = raw_val {
            if arr.is_empty() {
                return Err(ApiV2Err::validation(format!(
                    "condition value list for characteristic '{char_code}' must not be empty"
                )));
            }
            let mut vals = Vec::with_capacity(arr.len());
            for elem in arr {
                vals.push(parse_char_value_for_characteristic(def, elem, char_code)?);
            }
            if vals.len() == 1 {
                preds.push(Predicate::Equals {
                    characteristic: char_code.clone(),
                    value: vals.remove(0),
                });
            } else {
                preds.push(Predicate::In {
                    characteristic: char_code.clone(),
                    values: vals,
                });
            }
        } else {
            let val = parse_char_value_for_characteristic(def, raw_val, char_code)?;
            preds.push(Predicate::Equals {
                characteristic: char_code.clone(),
                value: val,
            });
        }
    }
    if preds.len() == 1 {
        Ok(preds.remove(0))
    } else {
        Ok(Predicate::And(preds))
    }
}

fn parse_quantity_expr_flex(
    val: Option<&Value>,
    default_val: Decimal,
    field_name: &str,
) -> Result<QuantityExpr, ApiV2Err> {
    match val {
        None | Some(Value::Null) => Ok(QuantityExpr::Fixed(default_val)),
        Some(v) => {
            if let Ok(native) = serde_json::from_value::<QuantityExpr>(v.clone()) {
                return Ok(native);
            }
            let d = decimal_from_json(v)
                .map_err(|e| ApiV2Err::validation(format!("invalid {field_name}: {e}")))?;
            Ok(QuantityExpr::Fixed(d))
        }
    }
}

fn parse_characteristic_def_flex(entry: &Value) -> Result<CharacteristicDef, ApiV2Err> {
    if let Ok(native) = serde_json::from_value::<CharacteristicDef>(entry.clone()) {
        return Ok(native);
    }
    let obj = entry.as_object().ok_or_else(|| {
        ApiV2Err::validation("each characteristic definition must be a JSON object")
    })?;
    let code_opt = obj
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name_opt = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = code_opt
        .or(name_opt)
        .ok_or_else(|| {
            ApiV2Err::validation("characteristic definition requires non-empty 'code' (or 'name')")
        })?
        .to_string();
    let label = obj
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(name_opt)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| name.clone());
    let unit = obj
        .get("unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let required = obj
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let characteristic = if let Some(ch_val) = obj.get("characteristic") {
        if let Ok(native_ch) = serde_json::from_value::<Characteristic>(ch_val.clone()) {
            native_ch
        } else {
            return Err(ApiV2Err::validation(format!(
                "invalid 'characteristic' domain definition for '{name}'"
            )));
        }
    } else {
        let kind_str = obj
            .get("type")
            .or_else(|| obj.get("kind"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        if let Some(arr) = obj
            .get("options")
            .or_else(|| obj.get("values"))
            .or_else(|| obj.get("domain"))
            .and_then(Value::as_array)
            && !matches!(
                kind_str.as_deref(),
                Some("int_range" | "decimal_range" | "bool" | "boolean")
            )
        {
            let opts: Vec<String> = arr
                .iter()
                .filter_map(|v| match v {
                    Value::String(s) => {
                        let t = s.trim();
                        (!t.is_empty()).then(|| t.to_string())
                    }
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect();
            Characteristic::Enum(opts)
        } else if matches!(kind_str.as_deref(), Some("bool" | "boolean")) {
            Characteristic::Bool
        } else if matches!(
            kind_str.as_deref(),
            Some("decimal_range" | "decimal" | "float" | "number")
        ) {
            let min = decimal_from_json(
                obj.get("min").ok_or_else(|| {
                    ApiV2Err::validation(format!("characteristic '{name}' requires 'min'"))
                })?,
            )
            .map_err(|e| ApiV2Err::validation(format!("invalid min for '{name}': {e}")))?;
            let max = decimal_from_json(
                obj.get("max").ok_or_else(|| {
                    ApiV2Err::validation(format!("characteristic '{name}' requires 'max'"))
                })?,
            )
            .map_err(|e| ApiV2Err::validation(format!("invalid max for '{name}': {e}")))?;
            let step = match obj.get("step") {
                Some(v) if !v.is_null() => decimal_from_json(v)
                    .map_err(|e| ApiV2Err::validation(format!("invalid step for '{name}': {e}")))?,
                _ => Decimal::ZERO,
            };
            Characteristic::DecimalRange { min, max, step }
        } else if matches!(kind_str.as_deref(), Some("int_range" | "int" | "integer"))
            || (obj.contains_key("min") && obj.contains_key("max"))
        {
            let min_val = obj.get("min").ok_or_else(|| {
                ApiV2Err::validation(format!("characteristic '{name}' requires 'min'"))
            })?;
            let max_val = obj.get("max").ok_or_else(|| {
                ApiV2Err::validation(format!("characteristic '{name}' requires 'max'"))
            })?;
            let step_val = obj.get("step").filter(|v| !v.is_null());
            if let (Ok(min_i), Ok(max_i)) = (
                parse_i64_flex(min_val, "min"),
                parse_i64_flex(max_val, "max"),
            ) && step_val
                .map(|s| parse_i64_flex(s, "step").is_ok())
                .unwrap_or(true)
            {
                let step_i = match step_val {
                    Some(s) => parse_i64_flex(s, "step")?,
                    None => 1,
                };
                Characteristic::IntRange {
                    min: min_i,
                    max: max_i,
                    step: step_i,
                }
            } else {
                let min = decimal_from_json(min_val)
                    .map_err(|e| ApiV2Err::validation(format!("invalid min for '{name}': {e}")))?;
                let max = decimal_from_json(max_val)
                    .map_err(|e| ApiV2Err::validation(format!("invalid max for '{name}': {e}")))?;
                let step = match step_val {
                    Some(s) => decimal_from_json(s).map_err(|e| {
                        ApiV2Err::validation(format!("invalid step for '{name}': {e}"))
                    })?,
                    None => Decimal::ZERO,
                };
                Characteristic::DecimalRange { min, max, step }
            }
        } else {
            return Err(ApiV2Err::validation(format!(
                "characteristic '{name}' must define 'characteristic' or 'options'/'type'"
            )));
        }
    };

    let default = match obj.get("default") {
        None | Some(Value::Null) => None,
        Some(raw_def) => Some(parse_char_value_for_characteristic(
            Some(&characteristic),
            raw_def,
            &name,
        )?),
    };

    Ok(CharacteristicDef {
        name,
        label,
        unit,
        characteristic,
        required,
        default,
    })
}

fn resolve_item_lead_time_days(
    item: Option<&ItemRecord>,
    plant_id: Option<&PlantId>,
    bom_fallback_days: u32,
) -> u32 {
    let Some(it) = item else {
        return bom_fallback_days;
    };
    let from_mrp = |m: &PlantMrpSettings| -> Option<u32> {
        m.planned_delivery_days
            .filter(|&d| d > 0)
            .or_else(|| m.in_house_production_days.filter(|&d| d > 0))
            .or_else(|| (m.lead_time_days > 0).then_some(m.lead_time_days))
    };
    if let Some(pid) = plant_id
        && let Some(mrp) = it.plant_mrp.get(pid.as_str())
        && let Some(d) = from_mrp(mrp)
    {
        return d;
    }
    for mrp in it.plant_mrp.values() {
        if let Some(d) = from_mrp(mrp) {
            return d;
        }
    }
    bom_fallback_days
}

/// Parses BOTH native `DynamicProductFamily` JSON and clean declarative authoring payloads
/// (`compatibility_rules`, simplified `super_bom`, simplified `super_routing`, `cad_file_id`,
/// `variant_cad_files`) into a validated [`DynamicProductFamily`].
fn parse_custom_family_payload(
    db: &TenantDb,
    company: &CompanyCode,
    payload: Value,
    forced_code: Option<&str>,
) -> Result<DynamicProductFamily, ApiV2Err> {
    let Some(obj) = payload.as_object() else {
        return Err(ApiV2Err::validation(
            "custom family payload must be a JSON object",
        ));
    };

    let has_authoring_shorthand = obj.contains_key("compatibility_rules")
        || obj.contains_key("cad_file_id")
        || obj.contains_key("variant_cad_files")
        || obj.contains_key("base_price")
        || obj.contains_key("plant_id");

    // Fast path for 100% native `DynamicProductFamily` JSON without shorthand fields.
    if !has_authoring_shorthand {
        let mut native_val = payload.clone();
        if let Some(m) = native_val.as_object_mut() {
            m.insert(
                "company".to_string(),
                Value::String(company.as_str().to_string()),
            );
            if let Some(code) = forced_code {
                if let Some(body_code) = m
                    .get("family_code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && !body_code.eq_ignore_ascii_case(code)
                {
                    return Err(ApiV2Err::validation(format!(
                        "payload family_code '{body_code}' does not match path family code '{code}'"
                    )));
                }
                m.insert("family_code".to_string(), Value::String(code.to_string()));
            }
        }
        if let Ok(mut fam) = DynamicProductFamily::from_json_value(native_val) {
            if let Some(fid) = fam
                .metadata
                .get("cad_file_id")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                let verified = validate_tenant_cad_file(db, company, &fid, "cad_file_id")?;
                fam.metadata.insert("cad_file_id".to_string(), verified);
            }
            if let Some(raw_map) = fam.metadata.get("variant_cad_files_json").cloned()
                && !raw_map.trim().is_empty()
            {
                let parsed: BTreeMap<String, String> =
                    serde_json::from_str(&raw_map).map_err(|e| {
                        ApiV2Err::validation(format!("invalid variant_cad_files_json: {e}"))
                    })?;
                let mut verified_map = BTreeMap::new();
                for (k, fid) in parsed {
                    let verified = validate_tenant_cad_file(
                        db,
                        company,
                        &fid,
                        &format!("variant_cad_files['{k}']"),
                    )?;
                    verified_map.insert(k, verified);
                }
                fam.metadata.insert(
                    "variant_cad_files_json".to_string(),
                    serde_json::to_string(&verified_map)
                        .map_err(|e| ApiV2Err::internal(format!("serializing variant CAD map: {e}")))?,
                );
            }
            fam.validate()
                .map_err(|e| ApiV2Err::validation(e.to_string()))?;
            return Ok(fam);
        }
    }

    let body_code = obj
        .get("family_code")
        .or_else(|| obj.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let family_code = match (forced_code, body_code) {
        (Some(fc), Some(bc)) => {
            if !bc.eq_ignore_ascii_case(fc) {
                return Err(ApiV2Err::validation(format!(
                    "payload family_code '{bc}' does not match path family code '{fc}'"
                )));
            }
            fc.to_string()
        }
        (Some(fc), None) => fc.to_string(),
        (None, Some(bc)) => bc,
        (None, None) => {
            return Err(ApiV2Err::validation(
                "custom family requires a non-empty 'family_code'",
            ));
        }
    };

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiV2Err::validation("custom family requires a non-empty 'name'"))?
        .to_string();
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    let plants = list_all_master::<PlantRecord>(db, company)?;
    let plant = obj
        .get("plant")
        .or_else(|| obj.get("plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new("US-01"));

    let revision = obj
        .get("revision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .unwrap_or_else(|| Revision::new("A"));

    let active = obj.get("active").and_then(Value::as_bool).unwrap_or(true);

    // 1. Characteristics
    let raw_chars = obj
        .get("characteristics")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ApiV2Err::validation("custom family requires a 'characteristics' array")
        })?;
    let mut characteristics: Vec<CharacteristicDef> = Vec::with_capacity(raw_chars.len());
    let mut char_defs: BTreeMap<String, Characteristic> = BTreeMap::new();
    for ch_val in raw_chars {
        let def = parse_characteristic_def_flex(ch_val)?;
        char_defs.insert(def.name.clone(), def.characteristic.clone());
        characteristics.push(def);
    }

    // 2. Pricing Schedule (native or top-level base_price/currency)
    let default_ccy = default_company_currency(db, company);
    let mut pricing: PricingSchedule = if let Some(p_val) = obj.get("pricing")
        && !p_val.is_null()
    {
        if let Ok(native_p) = serde_json::from_value::<PricingSchedule>(p_val.clone()) {
            native_p
        } else {
            let p_obj = p_val.as_object().ok_or_else(|| {
                ApiV2Err::validation("'pricing' must be a JSON object")
            })?;
            let ccy = match p_obj
                .get("currency")
                .or_else(|| obj.get("currency"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(s) => Currency::from_str(s).map_err(map_erp_err_v2)?,
                None => default_ccy,
            };
            let base_price = match p_obj.get("base_price").or_else(|| obj.get("base_price")) {
                Some(v) if !v.is_null() => decimal_from_json(v)
                    .map_err(|e| ApiV2Err::validation(format!("invalid pricing.base_price: {e}")))?,
                _ => Decimal::ZERO,
            };
            let rules = match p_obj.get("rules") {
                Some(v) if !v.is_null() => serde_json::from_value::<Vec<PricingRule>>(v.clone())
                    .map_err(|e| ApiV2Err::validation(format!("invalid pricing.rules: {e}")))?,
                _ => Vec::new(),
            };
            PricingSchedule {
                currency: ccy,
                base_price,
                rules,
            }
        }
    } else {
        let ccy = match obj
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => Currency::from_str(s).map_err(map_erp_err_v2)?,
            None => default_ccy,
        };
        let base_price = match obj.get("base_price") {
            Some(v) if !v.is_null() => decimal_from_json(v)
                .map_err(|e| ApiV2Err::validation(format!("invalid base_price: {e}")))?,
            _ => Decimal::ZERO,
        };
        PricingSchedule {
            currency: ccy,
            base_price,
            rules: Vec::new(),
        }
    };

    // 3. Native `rules` + declarative `compatibility_rules`
    let mut rules: Vec<ConstraintRule> = match obj.get("rules") {
        Some(v) if !v.is_null() => serde_json::from_value::<Vec<ConstraintRule>>(v.clone())
            .map_err(|e| ApiV2Err::validation(format!("invalid rules: {e}")))?,
        _ => Vec::new(),
    };
    let mut lead_time_rules: Vec<CustomLeadTimeRule> = Vec::new();
    if let Some(compat_val) = obj.get("compatibility_rules")
        && !compat_val.is_null()
    {
        let compat_list: Vec<AuthoringCompatibilityRule> =
            serde_json::from_value(compat_val.clone()).map_err(|e| {
                ApiV2Err::validation(format!("invalid compatibility_rules: {e}"))
            })?;
        for (idx, r) in compat_list.into_iter().enumerate() {
            let rule_id = normalize_opt_text(r.id).unwrap_or_else(|| format!("CR-{:02}", idx + 1));
            let kind = r.kind.trim().to_ascii_lowercase();
            match kind.as_str() {
                "forbid" | "exclude" | "excludes" => {
                    let when_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let excludes_pred = match r.then.as_ref() {
                        Some(v) if !v.is_null() => build_predicate_from_when_value(v, &char_defs)?,
                        _ => {
                            return Err(ApiV2Err::validation(format!(
                                "forbid rule '{rule_id}' requires a non-empty 'then' object"
                            )));
                        }
                    };
                    let explanation = normalize_opt_text(r.message).unwrap_or_else(|| {
                        format!(
                            "Rule {rule_id}: this combination of configuration options is not allowed."
                        )
                    });
                    rules.push(ConstraintRule::Excludes {
                        id: rule_id,
                        when: when_pred,
                        excludes: excludes_pred,
                        explanation,
                    });
                }
                "require" | "requires" => {
                    let when_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let then_obj = r
                        .then
                        .as_ref()
                        .and_then(Value::as_object)
                        .filter(|m| !m.is_empty())
                        .ok_or_else(|| {
                            ApiV2Err::validation(format!(
                                "require rule '{rule_id}' requires a non-empty 'then' object"
                            ))
                        })?;
                    let explanation = normalize_opt_text(r.message).unwrap_or_else(|| {
                        format!(
                            "Rule {rule_id}: selected options require a compatible dependent option."
                        )
                    });
                    let multi = then_obj.len() > 1;
                    for (k_idx, (target_char, target_raw)) in then_obj.iter().enumerate() {
                        let def = char_defs.get(target_char);
                        let allowed_values: Vec<CharacteristicValue> = match target_raw {
                            Value::Array(arr) => {
                                if arr.is_empty() {
                                    return Err(ApiV2Err::validation(format!(
                                        "require rule '{rule_id}' target '{target_char}' must not be empty"
                                    )));
                                }
                                let mut vals = Vec::with_capacity(arr.len());
                                for elem in arr {
                                    vals.push(parse_char_value_for_characteristic(
                                        def,
                                        elem,
                                        target_char,
                                    )?);
                                }
                                vals
                            }
                            other => vec![parse_char_value_for_characteristic(
                                def,
                                other,
                                target_char,
                            )?],
                        };
                        let sub_id = if multi {
                            format!("{rule_id}-{}", k_idx + 1)
                        } else {
                            rule_id.clone()
                        };
                        rules.push(ConstraintRule::Requires {
                            id: sub_id,
                            when: when_pred.clone(),
                            characteristic: target_char.clone(),
                            allowed_values,
                            explanation: explanation.clone(),
                        });
                    }
                }
                "price_delta" | "price_adder" | "surcharge" => {
                    let cond_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let delta_amount = r.delta_amount.ok_or_else(|| {
                        ApiV2Err::validation(format!(
                            "price_delta rule '{rule_id}' requires 'delta_amount'"
                        ))
                    })?;
                    let description = normalize_opt_text(r.message).unwrap_or_else(|| {
                        format!("Option price adjustment ({rule_id})")
                    });
                    pricing.rules.push(PricingRule::OptionAdder {
                        id: rule_id,
                        description,
                        condition: cond_pred,
                        amount: delta_amount,
                    });
                }
                "lead_time_delta_days" | "lead_time_delta" => {
                    let cond_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let delta_days = r.delta_days.ok_or_else(|| {
                        ApiV2Err::validation(format!(
                            "lead_time_delta_days rule '{rule_id}' requires 'delta_days'"
                        ))
                    })?;
                    let message = normalize_opt_text(r.message).unwrap_or_else(|| {
                        format!("Lead time adjustment ({delta_days:+} days)")
                    });
                    lead_time_rules.push(CustomLeadTimeRule {
                        id: rule_id,
                        condition: cond_pred,
                        delta_days,
                        message,
                    });
                }
                other => {
                    return Err(ApiV2Err::validation(format!(
                        "unsupported compatibility_rule kind '{other}'; expected 'forbid', 'require', 'price_delta', or 'lead_time_delta_days'"
                    )));
                }
            }
        }
    }

    // 4. Super-BOM (supports native `SuperBomItem` AND simplified `{ part_id, description?, qty_per, unit?, when? }`)
    let items = list_all_master::<ItemRecord>(db, company)?;
    let items_by_id: BTreeMap<String, &ItemRecord> = items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i))
        .collect();
    let items_by_sku: BTreeMap<String, &ItemRecord> = items
        .iter()
        .filter(|i| !i.sku.trim().is_empty())
        .map(|i| (i.sku.to_ascii_uppercase(), i))
        .collect();

    let mut super_bom: Vec<SuperBomItem> = Vec::new();
    if let Some(raw_bom) = obj.get("super_bom").and_then(Value::as_array) {
        for (idx, entry) in raw_bom.iter().enumerate() {
            if let Ok(native_item) = serde_json::from_value::<SuperBomItem>(entry.clone()) {
                super_bom.push(native_item);
                continue;
            }
            let b_obj = entry.as_object().ok_or_else(|| {
                ApiV2Err::validation(format!("super_bom[{idx}] must be a JSON object"))
            })?;
            let part_str = b_obj
                .get("part_id")
                .or_else(|| b_obj.get("item_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation(format!(
                        "super_bom[{idx}] requires non-empty 'part_id'"
                    ))
                })?;
            let item_opt = items_by_id
                .get(part_str)
                .or_else(|| items_by_sku.get(&part_str.to_ascii_uppercase()))
                .copied();
            let item_no = b_obj
                .get("item_no")
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .unwrap_or(((idx + 1) as u32) * 10);
            let description = b_obj
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| item_opt.map(|i| i.name.clone()))
                .unwrap_or_else(|| part_str.to_string());
            let category = b_obj
                .get("category")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Component")
                .to_string();
            let unit = match b_obj
                .get("unit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(u) => Unit::from_str(u).map_err(map_erp_err_v2)?,
                None => item_opt.map(|i| i.base_unit).unwrap_or(Unit::Ea),
            };
            let selection = if let Some(w) = b_obj.get("when") {
                build_predicate_from_when_value(w, &char_defs)?
            } else if let Some(s) = b_obj.get("selection") {
                build_predicate_from_when_value(s, &char_defs)?
            } else {
                Predicate::Always
            };
            let quantity = parse_quantity_expr_flex(
                b_obj
                    .get("quantity")
                    .or_else(|| b_obj.get("qty_per"))
                    .or_else(|| b_obj.get("qty")),
                Decimal::ONE,
                &format!("super_bom[{idx}].qty_per"),
            )?;
            let unit_cost = match b_obj.get("unit_cost") {
                Some(v) if !v.is_null() => {
                    if let Ok(m) = serde_json::from_value::<Money>(v.clone()) {
                        Money::new(m.amount, pricing.currency)
                    } else {
                        let d = decimal_from_json(v).map_err(|e| {
                            ApiV2Err::validation(format!("invalid super_bom[{idx}].unit_cost: {e}"))
                        })?;
                        Money::new(d, pricing.currency)
                    }
                }
                _ => Money::new(
                    item_opt
                        .map(|i| i.standard_unit_cost_6dp)
                        .unwrap_or(Decimal::ZERO),
                    pricing.currency,
                ),
            };
            let lead_time_days = b_obj
                .get("lead_time_days")
                .and_then(Value::as_u64)
                .map(|d| d as u32)
                .unwrap_or_else(|| resolve_item_lead_time_days(item_opt, Some(&plant), 0));
            let solid_name = b_obj
                .get("solid_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            super_bom.push(SuperBomItem {
                item_no,
                part_id: PartId::new(part_str),
                description,
                category,
                unit,
                selection,
                quantity,
                unit_cost,
                lead_time_days,
                solid_name,
            });
        }
    }

    // 5. Super-Routing (supports native `SuperRoutingOp` AND simplified `{ op_seq, operation_name, work_center_id, setup_min, run_min_per_unit, when? }`)
    let mut super_routing: Vec<SuperRoutingOp> = Vec::new();
    if let Some(raw_rt) = obj.get("super_routing").and_then(Value::as_array) {
        for (idx, entry) in raw_rt.iter().enumerate() {
            if let Ok(native_op) = serde_json::from_value::<SuperRoutingOp>(entry.clone()) {
                super_routing.push(native_op);
                continue;
            }
            let r_obj = entry.as_object().ok_or_else(|| {
                ApiV2Err::validation(format!("super_routing[{idx}] must be a JSON object"))
            })?;
            let seq = r_obj
                .get("op_seq")
                .or_else(|| r_obj.get("seq"))
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .unwrap_or(((idx + 1) as u32) * 10);
            let wc_str = r_obj
                .get("work_center_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiV2Err::validation(format!(
                        "super_routing[{idx}] requires non-empty 'work_center_id'"
                    ))
                })?;
            let description = r_obj
                .get("operation_name")
                .or_else(|| r_obj.get("description"))
                .or_else(|| r_obj.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Operation {seq}"));
            let selection = if let Some(w) = r_obj.get("when") {
                build_predicate_from_when_value(w, &char_defs)?
            } else if let Some(s) = r_obj.get("selection") {
                build_predicate_from_when_value(s, &char_defs)?
            } else {
                Predicate::Always
            };
            let setup_minutes = parse_quantity_expr_flex(
                r_obj.get("setup_minutes").or_else(|| r_obj.get("setup_min")),
                Decimal::ZERO,
                &format!("super_routing[{idx}].setup_min"),
            )?;
            let run_minutes = parse_quantity_expr_flex(
                r_obj
                    .get("run_minutes")
                    .or_else(|| r_obj.get("run_min_per_unit"))
                    .or_else(|| r_obj.get("run_min")),
                Decimal::ZERO,
                &format!("super_routing[{idx}].run_min_per_unit"),
            )?;
            let queue_minutes = match r_obj
                .get("queue_minutes")
                .or_else(|| r_obj.get("queue_min"))
            {
                Some(v) if !v.is_null() => decimal_from_json(v).map_err(|e| {
                    ApiV2Err::validation(format!("invalid super_routing[{idx}].queue_minutes: {e}"))
                })?,
                _ => Decimal::ZERO,
            };
            let linked_plate_or_guide = r_obj
                .get("linked_plate_or_guide")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            super_routing.push(SuperRoutingOp {
                seq,
                work_center_id: WorkCenterId::new(wc_str),
                description,
                selection,
                setup_minutes,
                run_minutes,
                queue_minutes,
                linked_plate_or_guide,
            });
        }
    }

    // 6. Work centers (preserve explicit entries and auto-hydrate any referenced by `super_routing`)
    let mut work_centers: BTreeMap<WorkCenterId, WorkCenter> = match obj.get("work_centers") {
        Some(v) if !v.is_null() => serde_json::from_value(v.clone())
            .map_err(|e| ApiV2Err::validation(format!("invalid work_centers: {e}")))?,
        _ => BTreeMap::new(),
    };
    if !super_routing.is_empty() {
        let master_wcs = list_all_master::<WorkCenterRecord>(db, company)?;
        let cal = BusinessCalendar::standard_mon_fri(format!("{}-STD", plant.as_str()));
        for op in &super_routing {
            if work_centers.contains_key(&op.work_center_id) {
                continue;
            }
            let wc_id_str = op.work_center_id.as_str();
            let master_match = master_wcs.iter().find(|wc| {
                wc.id.eq_ignore_ascii_case(wc_id_str) || wc.code.eq_ignore_ascii_case(wc_id_str)
            });
            let wc = match master_match {
                Some(rec) => WorkCenter::new(
                    op.work_center_id.clone(),
                    rec.plant_id.clone(),
                    rec.name.clone(),
                    infer_wc_kind(&rec.name),
                    rec.daily_capacity_minutes.max(1),
                    rec.labor_rate_per_hr,
                    rec.machine_overhead_rate_per_hr,
                    cal.clone(),
                )
                .with_currency(pricing.currency),
                None => WorkCenter::new(
                    op.work_center_id.clone(),
                    plant.clone(),
                    wc_id_str.to_string(),
                    infer_wc_kind(wc_id_str),
                    480,
                    Decimal::from(85),
                    Decimal::from(60),
                    cal.clone(),
                )
                .with_currency(pricing.currency),
            };
            work_centers.insert(op.work_center_id.clone(), wc);
        }
    }

    // 7. Optional 3D parametric geometry
    let geometry: Option<DynamicGeometrySpec> = match obj.get("geometry") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|e| ApiV2Err::validation(format!("invalid geometry: {e}")))?,
        ),
    };

    // 8. Metadata, lead-time rules, and validated CAD file links
    let mut metadata: BTreeMap<String, String> = match obj.get("metadata") {
        Some(v) if !v.is_null() => serde_json::from_value(v.clone())
            .map_err(|e| ApiV2Err::validation(format!("invalid metadata: {e}")))?,
        _ => BTreeMap::new(),
    };
    if !lead_time_rules.is_empty() {
        metadata.insert(
            "lead_time_rules_json".to_string(),
            serde_json::to_string(&lead_time_rules)
                .map_err(|e| ApiV2Err::internal(format!("serializing lead time rules: {e}")))?,
        );
    }

    if let Some(cad_val) = obj.get("cad_file_id") {
        if cad_val.is_null() {
            metadata.remove("cad_file_id");
        } else if let Some(s) = cad_val.as_str() {
            if s.trim().is_empty() {
                metadata.remove("cad_file_id");
            } else {
                let verified = validate_tenant_cad_file(db, company, s, "cad_file_id")?;
                metadata.insert("cad_file_id".to_string(), verified);
            }
        } else {
            return Err(ApiV2Err::validation("cad_file_id must be a string"));
        }
    } else if let Some(existing_fid) = metadata
        .get("cad_file_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let verified = validate_tenant_cad_file(db, company, &existing_fid, "cad_file_id")?;
        metadata.insert("cad_file_id".to_string(), verified);
    }

    if let Some(var_val) = obj.get("variant_cad_files") {
        if var_val.is_null() {
            metadata.remove("variant_cad_files_json");
        } else {
            let raw_map: BTreeMap<String, String> =
                serde_json::from_value(var_val.clone()).map_err(|e| {
                    ApiV2Err::validation(format!(
                        "variant_cad_files must be a string-to-file_id map: {e}"
                    ))
                })?;
            let mut verified_map = BTreeMap::new();
            for (k, fid) in raw_map {
                let verified = validate_tenant_cad_file(
                    db,
                    company,
                    &fid,
                    &format!("variant_cad_files['{k}']"),
                )?;
                verified_map.insert(k, verified);
            }
            if verified_map.is_empty() {
                metadata.remove("variant_cad_files_json");
            } else {
                metadata.insert(
                    "variant_cad_files_json".to_string(),
                    serde_json::to_string(&verified_map).map_err(|e| {
                        ApiV2Err::internal(format!("serializing variant CAD map: {e}"))
                    })?,
                );
            }
        }
    } else if let Some(raw_map) = metadata.get("variant_cad_files_json").cloned()
        && !raw_map.trim().is_empty()
    {
        let parsed: BTreeMap<String, String> = serde_json::from_str(&raw_map).map_err(|e| {
            ApiV2Err::validation(format!("invalid metadata.variant_cad_files_json: {e}"))
        })?;
        let mut verified_map = BTreeMap::new();
        for (k, fid) in parsed {
            let verified = validate_tenant_cad_file(
                db,
                company,
                &fid,
                &format!("variant_cad_files['{k}']"),
            )?;
            verified_map.insert(k, verified);
        }
        metadata.insert(
            "variant_cad_files_json".to_string(),
            serde_json::to_string(&verified_map)
                .map_err(|e| ApiV2Err::internal(format!("serializing variant CAD map: {e}")))?,
        );
    }

    let family = DynamicProductFamily {
        company: company.clone(),
        family_code,
        name,
        description,
        plant,
        revision,
        active,
        characteristics,
        rules,
        super_bom,
        super_routing,
        work_centers,
        pricing,
        geometry,
        metadata,
    };

    family
        .validate()
        .map_err(|e| ApiV2Err::validation(e.to_string()))?;
    Ok(family)
}

#[allow(clippy::too_many_arguments)]
fn compute_configurator_component_atp(
    db: &TenantDb,
    company: &CompanyCode,
    bom_lines: &[ExplodedBomLine],
    routing: &Routing,
    qty: Decimal,
    custom_family: Option<&DynamicProductFamily>,
    solved: &SolvedConfiguration,
    base_shop_lead_days: u32,
) -> Result<ConfiguratorComponentAtp, ApiV2Err> {
    let today = Utc::now().date_naive();
    let ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
    let plants = list_all_master::<PlantRecord>(db, company)?;
    let items = list_all_master::<ItemRecord>(db, company)?;

    let mut plant_names: BTreeMap<PlantId, String> = BTreeMap::new();
    for p in &plants {
        plant_names.insert(p.plant_id.clone(), p.name.clone());
    }
    for pos in ledger.positions() {
        plant_names
            .entry(pos.key.plant.clone())
            .or_insert_with(|| pos.key.plant.as_str().to_string());
    }
    if plant_names.is_empty() {
        let fallback_pid = custom_family
            .map(|f| f.plant.clone())
            .unwrap_or_else(|| PlantId::new("US-01"));
        let label = fallback_pid.as_str().to_string();
        plant_names.insert(fallback_pid, label);
    }

    let mut items_by_id: BTreeMap<String, &ItemRecord> = BTreeMap::new();
    let mut items_by_sku: BTreeMap<String, &ItemRecord> = BTreeMap::new();
    for it in &items {
        items_by_id.insert(it.id.as_str().to_string(), it);
        if !it.sku.trim().is_empty() {
            items_by_sku.insert(it.sku.to_ascii_uppercase(), it);
        }
    }

    // Routing hours -> shop lead days (8 hr/day capacity baseline, taking max with model shop lead).
    let total_routing_minutes: Decimal = routing
        .operations
        .iter()
        .map(|op| op.setup_minutes + (op.run_minutes_per_unit * qty) + op.queue_minutes)
        .sum();
    let routing_hours = (total_routing_minutes / Decimal::from(60)).round_dp(2);
    let routing_days: u32 = if total_routing_minutes > Decimal::ZERO {
        (total_routing_minutes / Decimal::from(480))
            .ceil()
            .normalize()
            .to_string()
            .parse::<u32>()
            .unwrap_or(1)
            .max(1)
    } else {
        0
    };
    let shop_lead_time_days = base_shop_lead_days.max(routing_days);

    // Custom lead_time_delta_days rules stored in `family.metadata["lead_time_rules_json"]`.
    let mut custom_lead_time_delta_days: i64 = 0;
    let mut applied_lead_time_rules: Vec<Value> = Vec::new();
    if let Some(fam) = custom_family
        && let Some(raw_rules) = fam.metadata.get("lead_time_rules_json")
        && let Ok(lt_rules) = serde_json::from_str::<Vec<CustomLeadTimeRule>>(raw_rules)
    {
        for rule in lt_rules {
            if rule.condition.eval_complete(&solved.values) {
                custom_lead_time_delta_days += rule.delta_days;
                applied_lead_time_rules.push(json!({
                    "id": rule.id,
                    "delta_days": rule.delta_days,
                    "message": rule.message,
                }));
            }
        }
    }

    // Per-component multi-plant stock + lead time lookup.
    let mut per_component: Vec<ComponentAtpLine> = Vec::with_capacity(bom_lines.len());
    // Track per-plant availability for each BOM line so per_plant_summary stays O(N*P) without duplicate queries.
    let mut plant_avail_matrix: BTreeMap<PlantId, Vec<(Decimal, Decimal, u32)>> = BTreeMap::new();
    for pid in plant_names.keys() {
        plant_avail_matrix.insert(pid.clone(), Vec::with_capacity(bom_lines.len()));
    }

    for line in bom_lines {
        let required_qty = (line.qty.value * qty).normalize();
        let item_opt = items_by_id
            .get(line.part_id.as_str())
            .or_else(|| items_by_sku.get(&line.part_id.as_str().to_ascii_uppercase()))
            .copied();

        let mut stock_by_plant: Vec<ComponentPlantStock> = Vec::with_capacity(plant_names.len());
        let mut total_available = Decimal::ZERO;
        let mut best_plant: Option<(PlantId, Decimal, bool)> = None;

        for pid in plant_names.keys() {
            let sum = ledger.summary_filtered(&line.part_id, Some(pid), None);
            let avail = sum.available.max(Decimal::ZERO);
            let unres = sum.unrestricted.max(Decimal::ZERO);
            total_available += avail;

            let plant_item_lt = resolve_item_lead_time_days(item_opt, Some(pid), line.lead_time_days);
            if let Some(vec) = plant_avail_matrix.get_mut(pid) {
                vec.push((required_qty, avail, plant_item_lt));
            }

            let covers_full = avail >= required_qty;
            let replace_best = match &best_plant {
                None => avail > Decimal::ZERO,
                Some((prev_pid, prev_avail, prev_covers)) => {
                    (covers_full && !*prev_covers)
                        || (covers_full == *prev_covers && avail > *prev_avail)
                        || (covers_full == *prev_covers
                            && avail == *prev_avail
                            && pid.as_str() < prev_pid.as_str())
                }
            };
            if replace_best {
                best_plant = Some((pid.clone(), avail, covers_full));
            }

            stock_by_plant.push(ComponentPlantStock {
                plant_id: pid.as_str().to_string(),
                unrestricted: unres.normalize().to_string(),
                available: avail.normalize().to_string(),
            });
        }

        let best_plant_id = best_plant.as_ref().map(|(pid, _, _)| pid.as_str().to_string());
        let item_lead_time_days = resolve_item_lead_time_days(
            item_opt,
            best_plant.as_ref().map(|(pid, _, _)| pid),
            line.lead_time_days,
        );
        let shortage_qty = (required_qty - total_available)
            .max(Decimal::ZERO)
            .normalize();
        let component_ready = shortage_qty <= Decimal::ZERO;

        per_component.push(ComponentAtpLine {
            part_id: line.part_id.as_str().to_string(),
            description: line.description.clone(),
            required_qty: required_qty.to_string(),
            stock_by_plant,
            best_plant_id,
            total_available: total_available.normalize().to_string(),
            shortage_qty: shortage_qty.to_string(),
            item_lead_time_days,
            component_ready,
        });
    }

    // Per-plant summary
    let mut per_plant_summary: Vec<PlantAtpSummary> = Vec::with_capacity(plant_names.len());
    for (pid, pname) in &plant_names {
        let entries = plant_avail_matrix
            .get(pid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut missing_components_count = 0usize;
        let mut bottleneck_lead_time_days = 0u32;
        for &(req_q, avail_q, lt_days) in entries {
            if avail_q < req_q {
                missing_components_count += 1;
                if lt_days > bottleneck_lead_time_days {
                    bottleneck_lead_time_days = lt_days;
                }
            }
        }
        let all_components_in_stock = missing_components_count == 0;
        let plant_total_days = (i64::from(bottleneck_lead_time_days)
            + i64::from(shop_lead_time_days)
            + custom_lead_time_delta_days)
            .max(0) as u32;
        let estimated_ship_date = (today + Duration::days(i64::from(plant_total_days)))
            .format("%Y-%m-%d")
            .to_string();

        per_plant_summary.push(PlantAtpSummary {
            plant_id: pid.as_str().to_string(),
            plant_name: pname.clone(),
            all_components_in_stock,
            missing_components_count,
            bottleneck_lead_time_days,
            total_lead_time_days: plant_total_days,
            estimated_ship_date,
        });
    }

    // Recommend the plant with the fewest missing components, then shortest total lead time.
    let recommended = per_plant_summary
        .iter()
        .min_by(|a, b| {
            a.missing_components_count
                .cmp(&b.missing_components_count)
                .then_with(|| a.total_lead_time_days.cmp(&b.total_lead_time_days))
                .then_with(|| a.plant_id.cmp(&b.plant_id))
        })
        .cloned();

    let recommended_plant_id = recommended.as_ref().map(|r| r.plant_id.clone());
    let all_components_available = per_component.iter().all(|c| c.component_ready);
    let total_lead_time_days = match &recommended {
        Some(r) => r.total_lead_time_days,
        None => {
            let max_lt = per_component
                .iter()
                .filter(|c| !c.component_ready)
                .map(|c| c.item_lead_time_days)
                .max()
                .unwrap_or(0);
            (i64::from(max_lt) + i64::from(shop_lead_time_days) + custom_lead_time_delta_days)
                .max(0) as u32
        }
    };
    let earliest_ship_date = (today + Duration::days(i64::from(total_lead_time_days)))
        .format("%Y-%m-%d")
        .to_string();

    Ok(ConfiguratorComponentAtp {
        per_component,
        per_plant_summary,
        recommended_plant_id,
        earliest_ship_date,
        all_components_available,
        total_lead_time_days,
        shop_lead_time_days,
        routing_hours: routing_hours.to_string(),
        custom_lead_time_delta_days,
        applied_lead_time_rules,
    })
}

struct LiveConfigurationOutcome {
    family_code: String,
    status: &'static str,
    configured_sku: String,
    quote_id: String,
    unit_price: Decimal,
    extended_price: Decimal,
    extended_cost: Decimal,
    lead_days: u32,
    shop_lead_days: u32,
    file_id: Option<String>,
    mesh_url: Option<String>,
    cad_file_id: Option<String>,
    cad_model_url: Option<String>,
    solid_count: usize,
    triangle_count: usize,
    solved: SolvedConfiguration,
    fit_results: Vec<FitCheckResult>,
    bom: ExplodedBom,
    routing: Routing,
    pricing: QuotePricing,
    violations_json: Vec<Value>,
    geometry_violations: Vec<GeometryViolation>,
    vk11_applied: Option<Vk11ConfiguratorPricing>,
    component_atp: ConfiguratorComponentAtp,
}

impl LiveConfigurationOutcome {
    fn to_response_json(
        &self,
        company: &CompanyCode,
        qty: Decimal,
        customer_id: &Option<String>,
        customer_name: &Option<String>,
    ) -> Value {
        let mut resp = json!({
            "company": company.as_str(),
            "valid": self.status == "verified",
            "status": self.status,
            "family_id": &self.family_code,
            "configured_sku": &self.configured_sku,
            "quote_id": &self.quote_id,
            "qty": qty.to_string(),
            "customer_id": customer_id,
            "customer_name": customer_name,
            "currency": self.pricing.currency,
            "unit_price": self.unit_price.to_string(),
            "extended_price": self.extended_price.to_string(),
            "unit_cost": &self.pricing.total_cost,
            "selling_price": &self.pricing.list_price,
            "extended_cost": self.extended_cost.to_string(),
            "margin_pct": self.pricing.margin_percent.to_string(),
            "lead_days": self.lead_days,
            "shop_lead_days": self.shop_lead_days,
            "file_id": &self.file_id,
            "mesh_url": &self.mesh_url,
            "cad_file_id": &self.cad_file_id,
            "cad_model_url": &self.cad_model_url,
            "solid_count": self.solid_count,
            "triangle_count": self.triangle_count,
            "configuration": &self.solved,
            "fit_results": &self.fit_results,
            "bom": &self.bom,
            "bom_lines": &self.bom.lines,
            "routing": &self.routing,
            "pricing": &self.pricing,
            "component_atp": &self.component_atp,
            "violations": &self.violations_json,
            "geometry_violations": &self.geometry_violations,
            "constraint_violations": Vec::<Value>::new(),
            "error": Value::Null,
        });
        attach_vk11_fields(&mut resp, self.vk11_applied.clone());
        resp
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_live_configuration(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    principal: &AuthenticatedPrincipal,
    catalog: &DynamicFamilyCatalog,
    custom_map: &BTreeMap<String, DynamicProductFamily>,
    canonical_code: &str,
    model: &ProductModel,
    merged_selections: &BTreeMap<String, Value>,
    qty: Decimal,
    customer_opt: Option<&CustomerRecord>,
    customer_id: Option<&str>,
) -> Result<Result<LiveConfigurationOutcome, ConfiguratorError>, ApiV2Err> {
    let input =
        parse_configuration_selections(model, merged_selections).map_err(map_erp_err_v2)?;
    let custom_fam = custom_map.get(canonical_code);
    let custom_without_3d = custom_fam.is_some_and(|fam| fam.geometry.is_none());

    if custom_without_3d {
        return match catalog.solve_and_explode(canonical_code, &input) {
            Ok((solved, mut manufacturing)) => {
                let configured_sku = build_configured_sku(canonical_code, &solved.values);
                let quote_id = format!("CPQ-{}", Utc::now().timestamp_millis());
                let vk11_applied = apply_vk11_pricing_to_configurator(
                    db,
                    company,
                    customer_opt,
                    customer_id,
                    canonical_code,
                    &configured_sku,
                    qty,
                    &mut manufacturing.pricing,
                );
                let component_atp = compute_configurator_component_atp(
                    db,
                    company,
                    &manufacturing.bom.lines,
                    &manufacturing.routing,
                    qty,
                    custom_fam,
                    &solved,
                    manufacturing.shop_lead_days,
                )?;
                let cad_file_id = resolve_family_cad_file(custom_fam, &solved, &configured_sku);
                let cad_model_url = cad_file_id
                    .as_ref()
                    .map(|fid| format!("/api/v2/tenants/{tenant}/cad/models/{fid}"));
                let unit_price = manufacturing.pricing.list_price.amount;
                let unit_cost = manufacturing.pricing.total_cost.amount;
                let extended_price = (unit_price * qty).round_dp(2);
                let extended_cost = (unit_cost * qty).round_dp(2);

                Ok(Ok(LiveConfigurationOutcome {
                    family_code: canonical_code.to_string(),
                    status: "verified",
                    configured_sku,
                    quote_id,
                    unit_price,
                    extended_price,
                    extended_cost,
                    lead_days: component_atp.total_lead_time_days,
                    shop_lead_days: component_atp.shop_lead_time_days,
                    file_id: cad_file_id.clone(),
                    mesh_url: cad_model_url.clone(),
                    cad_file_id,
                    cad_model_url,
                    solid_count: 0,
                    triangle_count: 0,
                    solved,
                    fit_results: Vec::new(),
                    bom: manufacturing.bom,
                    routing: manufacturing.routing,
                    pricing: manufacturing.pricing,
                    violations_json: Vec::new(),
                    geometry_violations: Vec::new(),
                    vk11_applied,
                    component_atp,
                }))
            }
            Err(err) => Ok(Err(err)),
        };
    }

    let engine = ConfiguredQuoteEngine::new();
    match catalog.configure_and_verify(&engine, canonical_code, &input) {
        Ok(mut quote) => {
            let status = match quote.status {
                ConfiguratorQuoteStatus::Verified => "verified",
                ConfiguratorQuoteStatus::BlockedByGeometry => "blocked_by_geometry",
            };
            let quote_id = quote.quote_id.to_string();
            let configured_sku =
                build_configured_sku(&quote.family_code, &quote.configuration.values);

            let (generated_file_id, generated_mesh_url) = if !principal.is_agent {
                match quote.to_mesh_bytes() {
                    Ok(bytes) => {
                        let fid = persist_cpq_mesh_to_tenant_files(
                            state,
                            tenant,
                            db,
                            company,
                            &principal.actor.id,
                            &quote.family_code,
                            &quote_id,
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

            let attached_cad =
                resolve_family_cad_file(custom_fam, &quote.configuration, &configured_sku);
            let cad_file_id = attached_cad.or_else(|| generated_file_id.clone());
            let cad_model_url = cad_file_id
                .as_ref()
                .map(|fid| format!("/api/v2/tenants/{tenant}/cad/models/{fid}"));
            let file_id = generated_file_id.or_else(|| cad_file_id.clone());
            let mesh_url = generated_mesh_url.or_else(|| cad_model_url.clone());

            let vk11_applied = apply_vk11_pricing_to_configurator(
                db,
                company,
                customer_opt,
                customer_id,
                &quote.family_code,
                &configured_sku,
                qty,
                &mut quote.manufacturing.pricing,
            );
            let component_atp = compute_configurator_component_atp(
                db,
                company,
                &quote.manufacturing.bom.lines,
                &quote.manufacturing.routing,
                qty,
                custom_fam,
                &quote.configuration,
                quote.manufacturing.shop_lead_days,
            )?;

            let unit_price = quote.manufacturing.pricing.list_price.amount;
            let unit_cost = quote.manufacturing.pricing.total_cost.amount;
            let extended_price = (unit_price * qty).round_dp(2);
            let extended_cost = (unit_cost * qty).round_dp(2);
            let violations_json: Vec<Value> = quote
                .violations
                .iter()
                .filter_map(|v| serde_json::to_value(v).ok())
                .collect();

            Ok(Ok(LiveConfigurationOutcome {
                family_code: quote.family_code,
                status,
                configured_sku,
                quote_id,
                unit_price,
                extended_price,
                extended_cost,
                lead_days: component_atp.total_lead_time_days,
                shop_lead_days: component_atp.shop_lead_time_days,
                file_id,
                mesh_url,
                cad_file_id,
                cad_model_url,
                solid_count: quote.scene.solids.len(),
                triangle_count: quote.scene.triangle_count(),
                solved: quote.configuration,
                fit_results: quote.fit_results,
                bom: quote.manufacturing.bom,
                routing: quote.manufacturing.routing,
                pricing: quote.manufacturing.pricing,
                violations_json,
                geometry_violations: quote.violations,
                vk11_applied,
                component_atp,
            }))
        }
        Err(err) => Ok(Err(err)),
    }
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

#[derive(Debug, Default, Deserialize)]
pub struct ConfiguratorFamiliesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub include_samples: bool,
}

/// `GET /api/v2/tenants/{tenant}/configurator/families`
///
/// Lists active tenant-defined `DynamicProductFamily` records plus any built-in sample
/// families matching the tenant's industry/catalog (or all samples when `include_samples=true`).
pub async fn get_configurator_families(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ConfiguratorFamiliesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let custom_families = load_custom_families_for_company(&db, &company)?;
    let mut families: Vec<ConfiguratorFamilyInfo> = Vec::new();
    let mut existing_codes: BTreeSet<String> = BTreeSet::new();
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

    let company_name = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.legal_name))
        })
        .ok()
        .flatten();
    let item_codes: Vec<String> = list_all_master::<ItemRecord>(&db, &company)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|item| [item.id.as_str().to_string(), item.sku])
        .filter(|s| !s.trim().is_empty())
        .collect();

    for builtin in list_scoped_configurator_families(
        &tenant,
        company_name.as_deref(),
        &item_codes,
        query.include_samples,
    ) {
        if existing_codes.insert(builtin.family_id.to_ascii_uppercase()) {
            families.push(builtin);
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
/// (aliased at `POST /api/v2/tenants/{tenant}/configurator/evaluate`)
///
/// Runs the live `bomcad-configurator` constraint solver, Super-BOM / Super-Routing explosion,
/// pricing & lead-time engine, live multi-plant `StockLedger` component ATP, 3D CAD file
/// resolution, and parametric 3D `bomcad-fit` clash/clearance check across both built-in and
/// tenant-defined custom product families.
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

    match execute_live_configuration(
        &state,
        &tenant,
        &db,
        &company,
        &principal,
        &catalog,
        &custom_map,
        &canonical_code,
        &model,
        &merged_selections,
        qty,
        customer_opt.as_ref(),
        customer_id.as_deref(),
    )? {
        Ok(outcome) => ok_v2(outcome.to_response_json(&company, qty, &customer_id, &customer_name)),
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
            let plain_summary = conflicts
                .iter()
                .map(|c| c.explanation.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let error_msg = if plain_summary.trim().is_empty() {
                "Configuration rules do not allow this combination of options.".to_string()
            } else {
                plain_summary
            };
            ok_v2(json!({
                "company": company.as_str(),
                "valid": false,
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
                "cad_file_id": Value::Null,
                "cad_model_url": Value::Null,
                "solid_count": Value::Null,
                "triangle_count": Value::Null,
                "configuration": Value::Null,
                "fit_results": Vec::<Value>::new(),
                "bom": Value::Null,
                "bom_lines": Vec::<Value>::new(),
                "routing": Value::Null,
                "pricing": Value::Null,
                "component_atp": Value::Null,
                "violations": &violations_json,
                "geometry_violations": Vec::<Value>::new(),
                "constraint_violations": &conflicts,
                "error": error_msg,
            }))
        }
        other @ (ConfiguratorError::DomainViolation { .. }
        | ConfiguratorError::IncompleteConfiguration(_)
        | ConfiguratorError::UnknownCharacteristic(_, _)) => {
            let msg = other.to_string();
            ok_v2(json!({
                "company": company.as_str(),
                "valid": false,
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
                "cad_file_id": Value::Null,
                "cad_model_url": Value::Null,
                "solid_count": Value::Null,
                "triangle_count": Value::Null,
                "configuration": Value::Null,
                "fit_results": Vec::<Value>::new(),
                "bom": Value::Null,
                "bom_lines": Vec::<Value>::new(),
                "routing": Value::Null,
                "pricing": Value::Null,
                "component_atp": Value::Null,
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
/// Supports both full `DynamicProductFamily` JSON and simplified declarative authoring payloads
/// (`compatibility_rules`, simplified `super_bom`, simplified `super_routing`, `cad_file_id`,
/// `variant_cad_files`).
pub async fn post_configurator_custom_family(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        CUSTOM_FAMILY_WRITE_PERMS,
        "create custom product families",
    )?;
    let payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, CUSTOM_FAMILY_WRITE_PERMS)?;

    let family = parse_custom_family_payload(&db, &company, payload, None)?;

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

    let (cad_file_id, cad_model_url, variant_cad_files) =
        extract_family_cad_metadata(&family, &tenant);

    created_v2(json!({
        "company": company.as_str(),
        "family": &family,
        "summary": summary,
        "cad_file_id": cad_file_id,
        "cad_model_url": cad_model_url,
        "variant_cad_files": variant_cad_files,
    }))
}

/// `GET /api/v2/tenants/{tenant}/configurator/custom-families/{code}`
///
/// Fetches a single persisted tenant-defined custom `DynamicProductFamily` by `family_code`.
pub async fn get_configurator_custom_family(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let trimmed = code.trim();
    let custom_families = load_custom_families_for_company(&db, &company)?;
    let family = custom_families
        .into_iter()
        .find(|f| f.family_code.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("custom product family '{trimmed}' not found"))
        })?;

    let mut catalog = DynamicFamilyCatalog::empty();
    let _ = catalog.register_dynamic(family.clone());
    let summary = catalog.list_families().into_iter().next();
    let (cad_file_id, cad_model_url, variant_cad_files) =
        extract_family_cad_metadata(&family, &tenant);

    ok_v2(json!({
        "company": company.as_str(),
        "family": &family,
        "summary": summary,
        "cad_file_id": cad_file_id,
        "cad_model_url": cad_model_url,
        "variant_cad_files": variant_cad_files,
    }))
}

/// `PUT /api/v2/tenants/{tenant}/configurator/custom-families/{code}`
///
/// Updates an existing tenant-defined custom `DynamicProductFamily` in place, enforcing
/// `family_code == code`, validating any attached CAD file links, and appending `cpq.family_upserted`.
pub async fn put_configurator_custom_family(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        CUSTOM_FAMILY_WRITE_PERMS,
        "update custom product families",
    )?;
    let payload: Value = parse_json_body(&body)?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req_co.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, CUSTOM_FAMILY_WRITE_PERMS)?;

    let trimmed = code.trim();
    let existing = load_custom_families_for_company(&db, &company)?
        .into_iter()
        .find(|f| f.family_code.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("custom product family '{trimmed}' not found"))
        })?;

    let family = parse_custom_family_payload(&db, &company, payload, Some(&existing.family_code))?;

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

    let (cad_file_id, cad_model_url, variant_cad_files) =
        extract_family_cad_metadata(&family, &tenant);

    ok_v2(json!({
        "company": company.as_str(),
        "family": &family,
        "summary": summary,
        "cad_file_id": cad_file_id,
        "cad_model_url": cad_model_url,
        "variant_cad_files": variant_cad_files,
    }))
}

/// `DELETE /api/v2/tenants/{tenant}/configurator/custom-families/{code}`
///
/// Deletes a tenant-defined custom product family by appending a `cpq.family_deleted` event so
/// subsequent reads and configurator lookups cleanly exclude it.
pub async fn delete_configurator_custom_family(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        CUSTOM_FAMILY_WRITE_PERMS,
        "delete custom product families",
    )?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, CUSTOM_FAMILY_WRITE_PERMS)?;

    let trimmed = code.trim();
    let existing = load_custom_families_for_company(&db, &company)?
        .into_iter()
        .find(|f| f.family_code.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("custom product family '{trimmed}' not found"))
        })?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(existing.plant.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "cpq_family",
        &existing.family_code,
        "cpq.family_deleted",
        json!({
            "company": company.as_str(),
            "family_code": &existing.family_code,
            "deleted_by": &principal.actor.id,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "cpq.family_deleted",
            "company": company.as_str(),
            "family_code": &existing.family_code,
            "actor": &principal.actor.id,
        }),
    );

    ok_v2(json!({
        "company": company.as_str(),
        "family_code": &existing.family_code,
        "deleted": true,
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
    pub fulfillment_plant_id: String,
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
    pub owner_role: Option<String>,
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
    pub can_release: bool,
    pub error_count: usize,
    pub warning_count: usize,
}

struct DiagnosticsCompanySnapshot {
    company: CompanyCode,
    company_contact: Option<String>,
    members: Vec<TenantMemberView>,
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
        Self::load_with_members(db, company, Vec::new())
    }

    fn load_with_members(
        db: &TenantDb,
        company: &CompanyCode,
        members: Vec<TenantMemberView>,
    ) -> Result<Self, ApiV2Err> {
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
            members,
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

    fn is_synthetic_local_owner(m: &TenantMemberView) -> bool {
        if m.is_local_owner {
            return true;
        }
        let uid = m.user_id.trim().to_ascii_lowercase();
        let name = m.display_name.trim().to_ascii_lowercase();
        let email = m.email.trim().to_ascii_lowercase();
        uid == "local-owner"
            || uid == "local_owner"
            || name == "workspace owner"
            || name == "local-owner"
            || name == "local_owner"
            || name == "local owner"
            || email.ends_with("@local.test")
            || email.ends_with("@local.bomcad")
            || email.starts_with("local-owner@")
    }

    fn member_is_eligible(&self, m: &TenantMemberView) -> bool {
        m.is_active
            && !m.roles.is_empty()
            && !m.roles.iter().all(|r| *r == Role::Agent)
            && (m.allowed_companies.is_empty()
                || m.allowed_companies.iter().any(|c| c == &self.company))
            && !m.display_name.trim().is_empty()
            && !Self::is_synthetic_local_owner(m)
    }

    fn resolve_member_by_ref(&self, raw: &str) -> Option<&TenantMemberView> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.members.iter().filter(|m| self.member_is_eligible(m)).find(|m| {
            m.user_id.eq_ignore_ascii_case(trimmed)
                || m.email.eq_ignore_ascii_case(trimmed)
                || m.display_name.trim().eq_ignore_ascii_case(trimmed)
        })
    }

    fn resolve_department_member(&self, department: &str) -> Option<&TenantMemberView> {
        let primary_roles: &[Role] = match department {
            "Finance" | "Pricing" => &[Role::Accountant],
            "Engineering" => &[Role::Engineer],
            "Operations" => &[
                Role::Planner,
                Role::WarehouseOperator,
                Role::ShopFloorOperator,
                Role::Buyer,
            ],
            "Sales" => &[Role::SalesRep],
            "Master Data" => &[Role::Admin],
            _ => &[Role::SalesRep],
        };
        for role in primary_roles {
            if let Some(found) = self
                .members
                .iter()
                .filter(|m| self.member_is_eligible(m))
                .find(|m| {
                    m.roles.contains(role)
                        && (!m.roles.contains(&Role::Admin) || *role == Role::Admin)
                })
            {
                return Some(found);
            }
        }
        for role in primary_roles {
            if let Some(found) = self
                .members
                .iter()
                .filter(|m| self.member_is_eligible(m))
                .find(|m| m.roles.contains(role))
            {
                return Some(found);
            }
        }
        self.members
            .iter()
            .filter(|m| self.member_is_eligible(m))
            .find(|m| m.roles.contains(&Role::Admin))
    }

    fn default_owner(&self, department: &str) -> (String, Option<String>) {
        if let Some(member) = self.resolve_department_member(department) {
            let contact = (!member.email.trim().is_empty())
                .then(|| member.email.trim().to_string())
                .or_else(|| self.company_contact.clone());
            return (member.display_name.trim().to_string(), contact);
        }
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
        let (default_owner, default_contact) = snap.default_owner(department);
        let (owner_name, owner_contact) = match owner_override {
            Some(raw) => {
                if let Some(member) = snap.resolve_member_by_ref(&raw) {
                    let email = (!member.email.trim().is_empty())
                        .then(|| member.email.trim().to_string())
                        .or(default_contact);
                    (member.display_name.trim().to_string(), email)
                } else {
                    (raw, default_contact)
                }
            }
            None => (default_owner, default_contact),
        };
        blockers.push(SalesOrderBlocker {
            code: code.to_string(),
            severity: severity.to_string(),
            department: department.to_string(),
            title,
            detail,
            suggested_action,
            owner_name,
            owner_role: Some(default_owner_role(department)),
            owner_contact,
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

    // Date sanity check: order-level requested delivery date must not precede order date.
    if let Some(req_date) = order.requested_date
        && req_date < order.order_date
    {
        push_blocker(
            &mut blockers,
            "INVALID_REQUESTED_DATE",
            "error",
            "Sales",
            format!(
                "Requested delivery date ({}) precedes order date ({})",
                req_date, order.order_date
            ),
            format!(
                "Requested delivery date ({}) precedes order date ({}) on order {}.",
                req_date, order.order_date, order.id
            ),
            format!(
                "Reschedule the requested delivery date on order {} to a valid date on or after {}.",
                order.id, order.order_date
            ),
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
            format!(
                "Order {} has an active delivery block: \"{}\".",
                order.id,
                format_block_reason_label(block)
            ),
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
                format_block_reason_label(block)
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
            format!(
                "Order {} has an active billing block: \"{}\".",
                order.id,
                format_block_reason_label(block)
            ),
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
                payer_label,
                format_block_reason_label(block)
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
    let mut remaining_available_by_part_plant: BTreeMap<(String, String), Decimal> =
        BTreeMap::new();
    let mut allocated_by_part_plant: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut ordered_lines: Vec<&SalesOrderLineRecord> = order.lines.iter().collect();
    ordered_lines.sort_by_key(|l| l.line_no);

    for line in ordered_lines {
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

        // Date sanity check (line level): backorder_requested_date (from configuration_json) or
        // line.requested_date must not precede order.order_date.
        let line_backorder_date = line
            .configuration_json
            .as_ref()
            .and_then(|v| v.get("backorder_requested_date"))
            .and_then(Value::as_str)
            .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok());
        if let Some(bad_line_date) = line_backorder_date
            .filter(|d| *d < order.order_date)
            .or_else(|| line.requested_date.filter(|d| *d < order.order_date))
        {
            push_blocker(
                &mut blockers,
                "INVALID_REQUESTED_DATE",
                "error",
                "Sales",
                format!(
                    "Requested delivery date ({}) precedes order date ({}) on line {}",
                    bad_line_date, order.order_date, line.line_no
                ),
                format!(
                    "Requested delivery date ({}) precedes order date ({}) on line {} ({}).",
                    bad_line_date,
                    order.order_date,
                    line.line_no,
                    line.item_id.as_str()
                ),
                format!(
                    "Reschedule line {} to a valid delivery date on or after {}.",
                    line.line_no, order.order_date
                ),
                None,
                Some("ops.sales"),
                Some(order.id.clone()),
            );
        }

        // V.02 #9: Per-line StockLedger availability (exempting configured MTO, Service, NonInventory),
        // honoring per-line `configuration_json.fulfillment_plant_id` overrides.
        let line_plant = effective_line_plant(order, line);
        let is_non_inventory = stored_item.is_some_and(|s| {
            matches!(s.data.kind, ItemKind::Service | ItemKind::NonInventory)
        });
        let exempt_from_stock = line.is_configured_mto || is_non_inventory;

        let stock_key = (
            line.item_id.as_str().to_string(),
            line_plant.as_str().to_string(),
        );
        let plant_summary =
            snap.ledger
                .summary_filtered(&line.item_id, Some(&line_plant), None);
        let on_hand = plant_summary.total_on_hand;
        let plant_total_available = plant_summary.available.max(Decimal::ZERO);
        let remaining_entry = remaining_available_by_part_plant
            .entry(stock_key.clone())
            .or_insert(plant_total_available);
        let available = *remaining_entry;
        let shortfall = if exempt_from_stock || qty_open <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            (qty_open - available).max(Decimal::ZERO)
        };
        if !exempt_from_stock && qty_open > Decimal::ZERO {
            let consumed = qty_open.min(available);
            *remaining_entry = (available - consumed).max(Decimal::ZERO);
            *allocated_by_part_plant
                .entry(stock_key)
                .or_insert(Decimal::ZERO) += consumed;
        }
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
            fulfillment_plant_id: line_plant.as_str().to_string(),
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
            let all_plants_available = snap
                .ledger
                .part_summary(&line.item_id)
                .available
                .max(Decimal::ZERO);
            let other_plants_allocated: Decimal = allocated_by_part_plant
                .iter()
                .filter(|((part_id, plant_id), _)| {
                    part_id == line.item_id.as_str() && plant_id != line_plant.as_str()
                })
                .map(|(_, qty)| *qty)
                .sum();
            let other_plant_avail = (all_plants_available
                - plant_total_available
                - other_plants_allocated)
                .max(Decimal::ZERO);
            let (suggested_action, target_route) = if other_plant_avail > Decimal::ZERO {
                (
                    format!(
                        "{other_plant_avail} {} available in another plant — run Multi-Plant ATP to stage a rescue stock transfer or switch this line's fulfillment plant for {}.",
                        line.unit,
                        line.item_id.as_str()
                    ),
                    "ops.inventory",
                )
            } else if available > Decimal::ZERO {
                (
                    format!(
                        "Split this line to ship {available} {} now and backorder {shortfall} {}, or expedite purchasing/production.",
                        line.unit, line.unit
                    ),
                    "ops.planning",
                )
            } else {
                (
                    format!(
                        "Check MRP supply, swap to an approved substitute SKU, or receive purchase orders for {} before shipping.",
                        line.item_id.as_str()
                    ),
                    "ops.planning",
                )
            };
            let severity = "error";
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
                    line_plant.as_str(),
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
                .get(line_plant.as_str())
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
                        line_plant.as_str()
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

            if let Some(plant_mrp) = item_env.data.plant_mrp.get(line_plant.as_str())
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
                        line_plant.as_str()
                    ),
                    format!(
                        "Part {} on line {} was discontinued on {} at plant {}.",
                        line.item_id.as_str(),
                        line.line_no,
                        disc_date,
                        line_plant.as_str()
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
        can_release: can_ship,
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

fn evaluate_sales_order_diagnostics_with_members(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &str,
    order: &SalesOrderRecord,
) -> Result<SalesOrderDiagnosticsResult, ApiV2Err> {
    let co = CompanyCode::new(company);
    let members = load_tenant_members_view(state, tenant).unwrap_or_default();
    let snap = DiagnosticsCompanySnapshot::load_with_members(db, &co, members)?;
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

    let diag =
        evaluate_sales_order_diagnostics_with_members(&state, &tenant, &db, company.as_str(), &order)?;
    ok_v2(diag)
}

/// `GET /api/v2/tenants/{tenant}/sales/orders/readiness-summary`
///
/// Batch-evaluates `evaluate_sales_order_diagnostics` for every open Sales Order in one pass
/// so table badges, department chips, and KPI cards stay consistent with order diagnostics.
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

    let members = load_tenant_members_view(&state, &tenant).unwrap_or_default();
    let snap = DiagnosticsCompanySnapshot::load_with_members(&db, &company, members)?;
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
        let mut blocker_departments: Vec<String> = Vec::new();
        for b in &diag.blockers {
            if b.severity == "error" && !blocker_departments.contains(&b.department) {
                blocker_departments.push(b.department.clone());
            }
        }
        for b in &diag.blockers {
            if b.severity != "error" && !blocker_departments.contains(&b.department) {
                blocker_departments.push(b.department.clone());
            }
        }

        by_order.insert(
            order.id.clone(),
            json!({
                "can_ship": diag.can_ship,
                "can_release": diag.can_release,
                "error_count": diag.error_count,
                "warning_count": diag.warning_count,
                "top_blocker_code": top_blocker.map(|b| b.code.as_str()),
                "top_blocker_department": top_blocker.map(|b| b.department.as_str()),
                "top_blocker_title": top_blocker.map(|b| b.title.as_str()),
                "blocker_departments": blocker_departments,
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
    // - Credit holds, billing blocks, and finance/commercial delivery blocks require Finance (`PostJournal` or `ManageFinanceMaster` = Accountant | Admin), NEVER `PostInvoice`.
    // - Engineering delivery blocks (including SAP `"02"`) require Engineering (`ApproveEco` = Engineer | Admin).
    let has_finance_release_perm = principal.actor.has_permission(Permission::PostJournal)
        || principal.actor.has_permission(Permission::ManageFinanceMaster);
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
            Some(val) => change_parts.push(format!(
                "Delivery block set to \"{}\"",
                format_block_reason_label(val)
            )),
            None => change_parts.push("Delivery block cleared".to_string()),
        }
        updated.delivery_block = normalized;
        touched_ops = true;
    }

    if let Some(normalized) = parsed_billing_block {
        match &normalized {
            Some(val) => change_parts.push(format!(
                "Billing block set to \"{}\"",
                format_block_reason_label(val)
            )),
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
// 3b. Executable Order-Rescue Workarounds & In-Place Variant Reconfigure
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct SplitSalesOrderLineRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub line_no: u32,
    #[serde(alias = "quantity", alias = "qty", deserialize_with = "deserialize_decimal_flex")]
    pub ship_now_qty: Decimal,
    #[serde(default)]
    pub backorder_requested_date: Option<String>,
    #[serde(default)]
    pub split_to_new_order: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/split-line`
///
/// Splits a sales order line into a ship-now quantity and a backorder remainder — either as a new
/// schedule line on the same sales order or as a linked child backorder `SalesOrderRecord`
/// (`{id}-BO{n}`) — recalculates totals, records a `so.line_split` audit event, and returns
/// freshly evaluated order diagnostics.
pub async fn post_sales_order_split_line(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        ORDER_RESCUE_WRITE_PERMS,
        "split sales order lines",
    )?;
    let req: SplitSalesOrderLineRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, ORDER_RESCUE_WRITE_PERMS)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        ORDER_RESCUE_WRITE_PERMS,
    )?;

    if stored.data.status == SalesOrderStatus::Cancelled {
        return Err(ApiV2Err::validation(
            "cannot split a line on a cancelled sales order",
        ));
    }

    let backorder_requested_date = parse_optional_date(
        req.backorder_requested_date.as_deref(),
        "backorder_requested_date",
    )?;
    let notes_clean = normalize_opt_text(req.notes);

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == req.line_no)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "line {} not found on sales order '{}'",
                req.line_no, updated.id
            ))
        })?;

    let orig_line = updated.lines[line_idx].clone();
    if req.ship_now_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "ship_now_qty must be greater than zero",
        ));
    }
    if req.ship_now_qty >= orig_line.qty_ordered {
        return Err(ApiV2Err::validation(format!(
            "ship_now_qty ({}) must be strictly less than current line quantity ({})",
            req.ship_now_qty.normalize(),
            orig_line.qty_ordered.normalize()
        )));
    }
    if req.ship_now_qty < orig_line.qty_shipped {
        return Err(ApiV2Err::validation(format!(
            "ship_now_qty ({}) cannot be less than already-shipped quantity ({})",
            req.ship_now_qty.normalize(),
            orig_line.qty_shipped.normalize()
        )));
    }

    let ship_now_qty = req.ship_now_qty.normalize();
    let backorder_qty = (orig_line.qty_ordered - ship_now_qty).normalize();
    if backorder_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "backorder remainder must be greater than zero",
        ));
    }

    let ship_now_line_total = (ship_now_qty * orig_line.unit_price).round_dp(2);
    let backorder_line_total = (backorder_qty * orig_line.unit_price).round_dp(2);
    let now_rfc3339 = Utc::now().to_rfc3339();

    updated.lines[line_idx].qty_ordered = ship_now_qty;

    let mut child_backorder_order: Option<SalesOrderRecord> = None;
    let mut new_schedule_line_no: Option<u32> = None;
    let mut parent_transitioned_to_shipped = false;

    if req.split_to_new_order {
        let child_id = db
            .with_reader(|conn| {
                for n in 1u32..=9999 {
                    let candidate = format!("{}-BO{n}", updated.id);
                    if MasterStore::get::<SalesOrderRecord>(conn, &candidate)?.is_none() {
                        return Ok(candidate);
                    }
                }
                Err(bomcad_erp_core::ErpError::Validation(format!(
                    "exhausted backorder suffixes for sales order '{}'",
                    updated.id
                )))
            })
            .map_err(map_erp_err_v2)?;

        let mut child_line = orig_line.clone();
        child_line.line_no = 1;
        child_line.qty_ordered = backorder_qty;
        child_line.qty_shipped = Decimal::ZERO;
        child_line.requested_date = backorder_requested_date.or(orig_line.requested_date);
        {
            let cfg_map = ensure_line_config_object(&mut child_line);
            cfg_map.insert("parent_order_id".to_string(), json!(&updated.id));
            cfg_map.insert("split_from_line_no".to_string(), json!(req.line_no));
            cfg_map.insert("is_backorder_split".to_string(), json!(true));
            if let Some(d) = backorder_requested_date {
                cfg_map.insert("backorder_requested_date".to_string(), json!(d.to_string()));
            }
            if let Some(ref n) = notes_clean {
                cfg_map.insert("split_notes".to_string(), json!(n));
            }
            cfg_map.insert("split_at".to_string(), json!(&now_rfc3339));
            cfg_map.insert("split_by".to_string(), json!(&principal.actor.id));
        }

        let child_status = if updated.status == SalesOrderStatus::Draft {
            SalesOrderStatus::Draft
        } else {
            SalesOrderStatus::Confirmed
        };
        let mut child_so = SalesOrderRecord {
            id: child_id.clone(),
            company: updated.company.clone(),
            plant_id: updated.plant_id.clone(),
            customer_id: updated.customer_id.clone(),
            customer_po: updated.customer_po.clone(),
            order_date: updated.order_date,
            requested_date: backorder_requested_date.or(updated.requested_date),
            currency: updated.currency,
            payment_terms_days: updated.payment_terms_days,
            bill_to: updated.bill_to.clone(),
            ship_to: updated.ship_to.clone(),
            status: child_status,
            lines: vec![child_line],
            delivery_block: updated.delivery_block.clone(),
            billing_block: updated.billing_block.clone(),
            credit_status: updated.credit_status.clone(),
            partners: updated.partners.clone(),
            notes: Vec::new(),
        };

        let parent_fully_shipped = matches!(
            updated.status,
            SalesOrderStatus::PartiallyShipped
                | SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
        ) && !updated.lines.is_empty()
            && updated
                .lines
                .iter()
                .all(|l| l.qty_shipped > Decimal::ZERO && l.qty_shipped >= l.qty_ordered);
        if parent_fully_shipped {
            updated.status = SalesOrderStatus::Shipped;
            parent_transitioned_to_shipped = true;
        }

        let extra_note = notes_clean
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        let shipped_note = if parent_fully_shipped {
            "; parent order transitioned to shipped"
        } else {
            ""
        };
        append_so_audit_note(
            &db,
            &company,
            &mut child_so,
            &principal,
            "Sales",
            format!(
                "Backorder created from parent order {} line {} ({} {} of {}){}",
                updated.id,
                req.line_no,
                backorder_qty,
                orig_line.unit,
                orig_line.item_id.as_str(),
                extra_note
            ),
        )?;
        append_so_audit_note(
            &db,
            &company,
            &mut updated,
            &principal,
            "Sales",
            format!(
                "Split line {} ({}): ship {} {} now, moved {} {} to backorder {}{}{}",
                req.line_no,
                orig_line.item_id.as_str(),
                ship_now_qty,
                orig_line.unit,
                backorder_qty,
                orig_line.unit,
                child_so.id,
                extra_note,
                shipped_note
            ),
        )?;

        db.with_writer_tx(|tx| {
            MasterStore::update(tx, &updated, stored.version)?;
            MasterStore::create(tx, &child_so)?;
            Ok(())
        })
        .map_err(map_erp_err_v2)?;
        child_backorder_order = Some(child_so);
    } else {
        let next_line_no = updated.lines.iter().map(|l| l.line_no).max().unwrap_or(0) + 1;
        let mut backorder_line = orig_line.clone();
        backorder_line.line_no = next_line_no;
        backorder_line.qty_ordered = backorder_qty;
        backorder_line.qty_shipped = Decimal::ZERO;
        backorder_line.requested_date = backorder_requested_date.or(orig_line.requested_date);
        {
            let cfg_map = ensure_line_config_object(&mut backorder_line);
            cfg_map.insert("split_from_line_no".to_string(), json!(req.line_no));
            cfg_map.insert("is_backorder_split".to_string(), json!(true));
            if let Some(d) = backorder_requested_date {
                cfg_map.insert("backorder_requested_date".to_string(), json!(d.to_string()));
            }
            if let Some(ref n) = notes_clean {
                cfg_map.insert("split_notes".to_string(), json!(n));
            }
            cfg_map.insert("split_at".to_string(), json!(&now_rfc3339));
            cfg_map.insert("split_by".to_string(), json!(&principal.actor.id));
        }
        updated.lines.push(backorder_line);
        new_schedule_line_no = Some(next_line_no);

        let extra_note = notes_clean
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        append_so_audit_note(
            &db,
            &company,
            &mut updated,
            &principal,
            "Sales",
            format!(
                "Split line {} ({}): ship {} {} now, backordered {} {} on schedule line {}{}",
                req.line_no,
                orig_line.item_id.as_str(),
                ship_now_qty,
                orig_line.unit,
                backorder_qty,
                orig_line.unit,
                next_line_no,
                extra_note
            ),
        )?;

        db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
            .map_err(map_erp_err_v2)?;
    }

    sync_sales_order_lines_to_event_store(&db, &company, &updated, &principal.actor.id)?;

    let order_subtotal = sales_order_total_value(&updated).round_dp(2);
    let child_subtotal = child_backorder_order
        .as_ref()
        .map(|c| sales_order_total_value(c).round_dp(2));

    let split_summary = json!({
        "parent_order_id": &updated.id,
        "parent_status": updated.status.as_str(),
        "parent_status_transitioned_to_shipped": parent_transitioned_to_shipped,
        "source_line_no": req.line_no,
        "backorder_line_no": new_schedule_line_no,
        "child_backorder_order_id": child_backorder_order.as_ref().map(|c| c.id.as_str()),
        "item_id": orig_line.item_id.as_str(),
        "original_qty": orig_line.qty_ordered.normalize().to_string(),
        "ship_now_qty": ship_now_qty.to_string(),
        "backorder_qty": backorder_qty.to_string(),
        "ship_now_line_total": ship_now_line_total.to_string(),
        "backorder_line_total": backorder_line_total.to_string(),
        "order_subtotal": order_subtotal.to_string(),
        "order_total": order_subtotal.to_string(),
        "child_order_total": child_subtotal.map(|d| d.to_string()),
        "backorder_requested_date": backorder_requested_date.map(|d| d.to_string()),
        "split_to_new_order": req.split_to_new_order,
        "notes": &notes_clean,
    });

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_split",
        split_summary.clone(),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.line_split",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": req.line_no,
            "ship_now_qty": ship_now_qty.to_string(),
            "backorder_qty": backorder_qty.to_string(),
            "child_backorder_order_id": child_backorder_order.as_ref().map(|c| c.id.as_str()),
            "backorder_line_no": new_schedule_line_no,
            "actor": &principal.actor.id,
        }),
    );

    let diagnostics = evaluate_sales_order_diagnostics_with_members(
        &state,
        &tenant,
        &db,
        company.as_str(),
        &updated,
    )?;

    ok_v2(json!({
        "sales_order": &updated,
        "order": &updated,
        "child_backorder_order": &child_backorder_order,
        "split_summary": split_summary,
        "diagnostics": &diagnostics,
    }))
}

#[derive(Debug, Deserialize)]
pub struct SwapSalesOrderLineSkuRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "item_id", alias = "part_id", alias = "new_item_id")]
    pub substitute_item_id: String,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/swap-sku`
///
/// Replaces a sales order line's part with a validated catalog substitute `ItemRecord`, clears any
/// stale configured SKU metadata, records swap provenance, emits `so.line_sku_swapped`, and returns
/// refreshed order diagnostics.
pub async fn post_sales_order_line_swap_sku(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id, line_no)): AxumPath<(String, String, u32)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        ORDER_RESCUE_WRITE_PERMS,
        "swap sales order line SKUs",
    )?;
    let req: SwapSalesOrderLineSkuRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, ORDER_RESCUE_WRITE_PERMS)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        ORDER_RESCUE_WRITE_PERMS,
    )?;

    let sub_raw = req.substitute_item_id.trim();
    if sub_raw.is_empty() {
        return Err(ApiV2Err::validation(
            "substitute_item_id must not be empty",
        ));
    }
    if let Some(p) = req.unit_price
        && p <= Decimal::ZERO
    {
        return Err(ApiV2Err::validation(
            "unit_price must be greater than zero",
        ));
    }

    let sub_item = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<ItemRecord>(conn, sub_raw)?
                && s.data.company == company
            {
                return Ok(Some(s.data));
            }
            if let Some(s) =
                MasterStore::get_by_code::<ItemRecord>(conn, company.as_str(), sub_raw)?
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "substitute item '{sub_raw}' not found in item catalog for company '{}'",
                company.as_str()
            ))
        })?;

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == line_no)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "line {line_no} not found on sales order '{}'",
                updated.id
            ))
        })?;

    let reason_clean = normalize_opt_text(req.reason);
    let now_rfc3339 = Utc::now().to_rfc3339();
    let swapped_from = updated.lines[line_idx].item_id.as_str().to_string();
    let swapped_to = sub_item.id.as_str().to_string();

    {
        let line = &mut updated.lines[line_idx];
        let prev_sku = line.configured_sku.clone();
        line.item_id = sub_item.id.clone();
        line.unit = sub_item.base_unit;
        line.description = normalize_opt_text(req.description)
            .or_else(|| {
                let n = sub_item.name.trim();
                (!n.is_empty()).then(|| n.to_string())
            })
            .unwrap_or_else(|| swapped_to.clone());
        line.unit_price = match req.unit_price {
            Some(p) => p.round_dp(2),
            None if sub_item.default_sell_price > Decimal::ZERO => {
                sub_item.default_sell_price.round_dp(2)
            }
            None => line.unit_price,
        };
        line.configured_sku = None;
        line.is_configured_mto = false;
        line.configured_bom_json = None;
        line.configured_routing_json = None;
        line.configured_file_id = None;

        let cfg_map = ensure_line_config_object(line);
        for stale_key in [
            "fit_status",
            "status",
            "clashes",
            "clash_count",
            "interference_count",
            "violations",
            "geometry_violations",
            "constraint_violations",
            "fit_results",
        ] {
            cfg_map.remove(stale_key);
        }
        cfg_map.insert("previous_item_id".to_string(), json!(&swapped_from));
        if let Some(sku) = prev_sku {
            cfg_map.insert("previous_configured_sku".to_string(), json!(sku));
        }
        if let Some(ref r) = reason_clean {
            cfg_map.insert("reason".to_string(), json!(r));
            cfg_map.insert("swap_reason".to_string(), json!(r));
        }
        cfg_map.insert("swapped_at".to_string(), json!(&now_rfc3339));
        cfg_map.insert("swapped_by".to_string(), json!(&principal.actor.id));
    }

    let reason_suffix = reason_clean
        .as_deref()
        .map(|r| format!(" — {r}"))
        .unwrap_or_default();
    append_so_audit_note(
        &db,
        &company,
        &mut updated,
        &principal,
        "Sales",
        format!("Swapped line {line_no} SKU from {swapped_from} to {swapped_to}{reason_suffix}"),
    )?;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;
    sync_sales_order_lines_to_event_store(&db, &company, &updated, &principal.actor.id)?;

    let new_unit_price = updated.lines[line_idx].unit_price;
    let new_line_total = (updated.lines[line_idx].qty_ordered * new_unit_price).round_dp(2);
    let order_total = sales_order_total_value(&updated).round_dp(2);

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_sku_swapped",
        json!({
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "swapped_from": &swapped_from,
            "swapped_to": &swapped_to,
            "unit_price": new_unit_price.to_string(),
            "line_total": new_line_total.to_string(),
            "order_total": order_total.to_string(),
            "reason": &reason_clean,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.line_sku_swapped",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "swapped_from": &swapped_from,
            "swapped_to": &swapped_to,
            "actor": &principal.actor.id,
        }),
    );

    let diagnostics = evaluate_sales_order_diagnostics_with_members(
        &state,
        &tenant,
        &db,
        company.as_str(),
        &updated,
    )?;

    ok_v2(json!({
        "sales_order": &updated,
        "order": &updated,
        "line_no": line_no,
        "swapped_from": swapped_from,
        "swapped_to": swapped_to,
        "line_total": new_line_total.to_string(),
        "order_total": order_total.to_string(),
        "diagnostics": &diagnostics,
    }))
}

#[derive(Debug, Deserialize)]
pub struct OverrideSalesOrderLinePlantRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "plant_id", alias = "plant")]
    pub fulfillment_plant_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `PATCH /api/v2/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/plant`
///
/// Overrides the fulfillment plant on a single sales order line (persisted inside
/// `line.configuration_json.fulfillment_plant_id` and honored by `evaluate_sales_order_diagnostics`),
/// evaluates live `StockLedger` ATP at the chosen plant, emits `so.line_plant_overridden`, and
/// returns refreshed diagnostics.
pub async fn patch_sales_order_line_plant(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id, line_no)): AxumPath<(String, String, u32)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        ORDER_RESCUE_WRITE_PERMS,
        "override sales order line fulfillment plant",
    )?;
    let req: OverrideSalesOrderLinePlantRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, ORDER_RESCUE_WRITE_PERMS)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        ORDER_RESCUE_WRITE_PERMS,
    )?;

    let target_plant_raw = req.fulfillment_plant_id.trim();
    if target_plant_raw.is_empty() {
        return Err(ApiV2Err::validation(
            "fulfillment_plant_id must not be empty",
        ));
    }

    let target_plant_rec = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<PlantRecord>(conn, target_plant_raw)?
                && s.data.company == company
            {
                return Ok(Some(s.data));
            }
            if let Some(s) = MasterStore::get_by_code::<PlantRecord>(
                conn,
                company.as_str(),
                target_plant_raw,
            )? {
                return Ok(Some(s.data));
            }
            Ok(None)
        })
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::validation(format!(
                "fulfillment plant '{target_plant_raw}' does not exist in company '{}'",
                company.as_str()
            ))
        })?;

    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&target_plant_rec.plant_id),
        ORDER_RESCUE_WRITE_PERMS,
    )?;

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == line_no)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "line {line_no} not found on sales order '{}'",
                updated.id
            ))
        })?;

    let reason_clean = normalize_opt_text(req.reason);
    let now_rfc3339 = Utc::now().to_rfc3339();
    let target_plant_id = target_plant_rec.plant_id.clone();
    let line_item_id = updated.lines[line_idx].item_id.clone();
    let line_qty_open = (updated.lines[line_idx].qty_ordered - updated.lines[line_idx].qty_shipped)
        .max(Decimal::ZERO);

    {
        let line = &mut updated.lines[line_idx];
        let cfg_map = ensure_line_config_object(line);
        cfg_map.insert(
            "fulfillment_plant_id".to_string(),
            json!(target_plant_id.as_str()),
        );
        if let Some(ref r) = reason_clean {
            cfg_map.insert("plant_override_reason".to_string(), json!(r));
        }
        cfg_map.insert("plant_overridden_at".to_string(), json!(&now_rfc3339));
        cfg_map.insert("plant_overridden_by".to_string(), json!(&principal.actor.id));
    }

    let reason_suffix = reason_clean
        .as_deref()
        .map(|r| format!(" — {r}"))
        .unwrap_or_default();
    append_so_audit_note(
        &db,
        &company,
        &mut updated,
        &principal,
        "Operations",
        format!(
            "Overrode fulfillment plant on line {line_no} ({}) to {}{}",
            line_item_id.as_str(),
            target_plant_id.as_str(),
            reason_suffix
        ),
    )?;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;
    sync_sales_order_lines_to_event_store(&db, &company, &updated, &principal.actor.id)?;

    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let sum = ledger.summary_filtered(&line_item_id, Some(&target_plant_id), None);
    let available_at_plant = sum.available.max(Decimal::ZERO).normalize();
    let shortage_at_plant = (line_qty_open - available_at_plant)
        .max(Decimal::ZERO)
        .normalize();

    let plant_atp = json!({
        "plant_id": target_plant_id.as_str(),
        "plant_name": &target_plant_rec.name,
        "part_id": line_item_id.as_str(),
        "qty_open": line_qty_open.normalize().to_string(),
        "on_hand_at_plant": sum.total_on_hand.normalize().to_string(),
        "unrestricted_at_plant": sum.unrestricted.normalize().to_string(),
        "available_at_plant": available_at_plant.to_string(),
        "shortage_at_plant": shortage_at_plant.to_string(),
        "in_stock": shortage_at_plant <= Decimal::ZERO,
    });

    let ev = EventEnvelope::new(
        company.clone(),
        Some(target_plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_plant_overridden",
        json!({
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "part_id": line_item_id.as_str(),
            "fulfillment_plant_id": target_plant_id.as_str(),
            "available_at_plant": available_at_plant.to_string(),
            "shortage_at_plant": shortage_at_plant.to_string(),
            "reason": &reason_clean,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.line_plant_overridden",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "fulfillment_plant_id": target_plant_id.as_str(),
            "actor": &principal.actor.id,
        }),
    );

    let diagnostics = evaluate_sales_order_diagnostics_with_members(
        &state,
        &tenant,
        &db,
        company.as_str(),
        &updated,
    )?;

    ok_v2(json!({
        "sales_order": &updated,
        "order": &updated,
        "line_no": line_no,
        "fulfillment_plant_id": target_plant_id.as_str(),
        "plant_atp": plant_atp,
        "diagnostics": &diagnostics,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ReconfigureSalesOrderLineRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "family_code")]
    pub family_id: Option<String>,
    #[serde(default)]
    pub selections: BTreeMap<String, Value>,
    #[serde(default)]
    pub options: Option<BTreeMap<String, Value>>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub qty: Option<Decimal>,
    #[serde(default, alias = "fulfillment_plant_id")]
    pub plant_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

fn infer_family_id_for_line(
    requested: Option<String>,
    line: &SalesOrderLineRecord,
    catalog: &DynamicFamilyCatalog,
) -> Option<String> {
    if let Some(explicit) = normalize_opt_text(requested) {
        return Some(explicit);
    }
    if let Some(cfg) = line.configuration_json.as_ref()
        && let Some(fid) = cfg
            .get("family_id")
            .or_else(|| cfg.get("family_code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(fid.to_string());
    }

    let mut family_codes: Vec<String> = catalog
        .list_families()
        .into_iter()
        .map(|s| s.family_code)
        .collect();
    // Longest prefix first so more specific family codes match ahead of shorter ones.
    family_codes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    for candidate in [line.configured_sku.as_deref(), Some(line.item_id.as_str())]
        .into_iter()
        .flatten()
    {
        let upper = candidate.trim().to_ascii_uppercase();
        if upper.is_empty() {
            continue;
        }
        for code in &family_codes {
            let code_upper = code.to_ascii_uppercase();
            if upper == code_upper
                || upper.starts_with(&format!("{code_upper}-"))
                || upper.starts_with(&format!("{code_upper}_"))
            {
                return Some(code.clone());
            }
        }
    }
    None
}

/// `POST /api/v2/tenants/{tenant}/sales/orders/{id}/lines/{line_no}/reconfigure`
///
/// Re-runs the live variant configurator solver, pricing engine, 3D `bomcad-fit` clearance/clash
/// checker, and multi-plant component ATP directly on an existing sales order line so sales and
/// engineering teams can resolve `CONFIGURED_VARIANT_CLASH` blockers in place.
/// Rejects constraint-violating selections with `422` without mutating the sales order.
pub async fn post_sales_order_line_reconfigure(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, so_id, line_no)): AxumPath<(String, String, u32)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_any_permission_early(
        &principal,
        RECONFIGURE_WRITE_PERMS,
        "reconfigure sales order lines",
    )?;
    let req: ReconfigureSalesOrderLineRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write_any(&principal, &company, None, RECONFIGURE_WRITE_PERMS)?;

    let stored = load_sales_order_for_company(&db, &company, &so_id)?;
    enforce_tenant_write_any(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        RECONFIGURE_WRITE_PERMS,
    )?;

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == line_no)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "line {line_no} not found on sales order '{}'",
                updated.id
            ))
        })?;

    if let Some(q) = req.qty {
        if q <= Decimal::ZERO {
            return Err(ApiV2Err::validation("qty must be greater than zero"));
        }
        if q < updated.lines[line_idx].qty_shipped {
            return Err(ApiV2Err::validation(format!(
                "qty ({}) cannot be less than already-shipped quantity ({})",
                q.normalize(),
                updated.lines[line_idx].qty_shipped.normalize()
            )));
        }
    }

    let requested_plant_override = match normalize_opt_text(req.plant_id) {
        None => None,
        Some(raw_p) => {
            let plant_rec = db
                .with_reader(|conn| {
                    if let Some(s) = MasterStore::get::<PlantRecord>(conn, &raw_p)?
                        && s.data.company == company
                    {
                        return Ok(Some(s.data));
                    }
                    if let Some(s) =
                        MasterStore::get_by_code::<PlantRecord>(conn, company.as_str(), &raw_p)?
                    {
                        return Ok(Some(s.data));
                    }
                    Ok(None)
                })
                .map_err(map_erp_err_v2)?
                .ok_or_else(|| {
                    ApiV2Err::validation(format!(
                        "fulfillment plant '{raw_p}' does not exist in company '{}'",
                        company.as_str()
                    ))
                })?;
            enforce_tenant_write_any(
                &principal,
                &company,
                Some(&plant_rec.plant_id),
                RECONFIGURE_WRITE_PERMS,
            )?;
            Some(plant_rec.plant_id.as_str().to_string())
        }
    };

    let (catalog, custom_map) = build_family_catalog_for_company(&db, &company)?;
    let resolved_family_id =
        infer_family_id_for_line(req.family_id, &updated.lines[line_idx], &catalog).ok_or_else(
            || {
                ApiV2Err::validation(
                    "could not determine product family for this line; specify family_id explicitly",
                )
            },
        )?;
    let (canonical_code, model) = resolve_model_from_catalog(&catalog, &resolved_family_id)?;

    let mut merged_selections = req.options.unwrap_or_default();
    merged_selections.extend(req.selections);

    let effective_qty = req.qty.unwrap_or(updated.lines[line_idx].qty_ordered);
    let customer_id_str = updated.customer_id.as_str().to_string();
    let customer_opt = load_customer_for_order(&db, &company, &updated.customer_id)?;
    let customer_name = customer_opt.as_ref().map(|c| c.name.clone());

    let had_clash_before = updated.lines[line_idx]
        .configuration_json
        .as_ref()
        .and_then(configured_variant_clash_reason)
        .is_some();

    let outcome = match execute_live_configuration(
        &state,
        &tenant,
        &db,
        &company,
        &principal,
        &catalog,
        &custom_map,
        &canonical_code,
        &model,
        &merged_selections,
        effective_qty,
        customer_opt.as_ref(),
        Some(customer_id_str.as_str()),
    )? {
        Ok(res) => res,
        Err(ConfiguratorError::ConstraintConflict(conflicts)) => {
            let violations_json: Vec<Value> = conflicts
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            let message = conflicts
                .iter()
                .map(|c| c.explanation.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            return Err(ApiV2Err {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "VALIDATION_ERROR",
                message: if message.trim().is_empty() {
                    "Configuration rules do not allow this combination of options.".to_string()
                } else {
                    message
                },
                details: json!({
                    "family_id": &canonical_code,
                    "status": "invalid_constraints",
                    "violations": violations_json,
                    "constraint_violations": conflicts,
                }),
            });
        }
        Err(other) => {
            let msg = other.to_string();
            return Err(ApiV2Err {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "VALIDATION_ERROR",
                message: msg.clone(),
                details: json!({
                    "family_id": &canonical_code,
                    "status": "invalid_constraints",
                    "violations": vec![json!({ "rule_id": "DOMAIN", "explanation": msg })],
                }),
            });
        }
    };

    let has_clash_after = outcome.status != "verified" || !outcome.geometry_violations.is_empty();
    let clash_resolved = had_clash_before && !has_clash_after;
    let reason_clean = normalize_opt_text(req.reason);
    let now_rfc3339 = Utc::now().to_rfc3339();

    // Preserve existing fulfillment plant & split-line metadata unless overridden.
    let prior_cfg = updated.lines[line_idx].configuration_json.clone();
    let plant_was_overridden = requested_plant_override.is_some();
    let effective_plant_override = requested_plant_override.or_else(|| {
        prior_cfg
            .as_ref()
            .and_then(|v| v.get("fulfillment_plant_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });

    let mut cfg_obj = serde_json::Map::new();
    cfg_obj.insert("family_id".to_string(), json!(&outcome.family_code));
    cfg_obj.insert("configured_sku".to_string(), json!(&outcome.configured_sku));
    cfg_obj.insert("status".to_string(), json!(outcome.status));
    cfg_obj.insert("fit_status".to_string(), json!(outcome.status));
    cfg_obj.insert(
        "clashes".to_string(),
        json!(outcome.geometry_violations.len()),
    );
    cfg_obj.insert("selections".to_string(), json!(&outcome.solved.values));
    cfg_obj.insert("fit_results".to_string(), json!(&outcome.fit_results));
    cfg_obj.insert("violations".to_string(), json!(&outcome.violations_json));
    cfg_obj.insert(
        "geometry_violations".to_string(),
        json!(&outcome.geometry_violations),
    );
    cfg_obj.insert("reconfigured_at".to_string(), json!(&now_rfc3339));
    cfg_obj.insert("reconfigured_by".to_string(), json!(&principal.actor.id));
    if let Some(ref r) = reason_clean {
        cfg_obj.insert("reconfigure_reason".to_string(), json!(r));
    }
    if let Some(ref pid) = effective_plant_override {
        cfg_obj.insert("fulfillment_plant_id".to_string(), json!(pid));
    }
    if let Some(prev_obj) = prior_cfg.as_ref().and_then(Value::as_object) {
        if !plant_was_overridden {
            for plant_key in [
                "plant_override_reason",
                "plant_overridden_at",
                "plant_overridden_by",
            ] {
                if let Some(val) = prev_obj.get(plant_key) {
                    cfg_obj.insert(plant_key.to_string(), val.clone());
                }
            }
        }
        for preserve_key in [
            "backorder_requested_date",
            "split_from_line_no",
            "parent_order_id",
            "is_backorder_split",
        ] {
            if let Some(val) = prev_obj.get(preserve_key) {
                cfg_obj.insert(preserve_key.to_string(), val.clone());
            }
        }
    }

    let effective_file_id = outcome
        .cad_file_id
        .clone()
        .or_else(|| outcome.file_id.clone());

    {
        let line = &mut updated.lines[line_idx];
        line.is_configured_mto = true;
        line.configured_sku = Some(outcome.configured_sku.clone());
        line.unit_price = outcome.unit_price.round_dp(2);
        if let Some(new_qty) = req.qty {
            line.qty_ordered = new_qty.normalize();
        }
        line.configuration_json = Some(Value::Object(cfg_obj));
        line.configured_bom_json = serde_json::to_value(&outcome.bom).ok();
        line.configured_routing_json = serde_json::to_value(&outcome.routing).ok();
        if let Some(ref fid) = effective_file_id {
            line.configured_file_id = Some(fid.clone());
        }
    }

    let reason_suffix = reason_clean
        .as_deref()
        .map(|r| format!(" — {r}"))
        .unwrap_or_default();
    let status_phrase = if clash_resolved {
        "3D geometry clash resolved"
    } else if !has_clash_after {
        "3D geometry verified"
    } else {
        "geometry interference still present"
    };
    append_so_audit_note(
        &db,
        &company,
        &mut updated,
        &principal,
        "Engineering",
        format!(
            "Reconfigured line {line_no} ({}) to {} ({status_phrase}){reason_suffix}",
            outcome.family_code, outcome.configured_sku
        ),
    )?;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))
        .map_err(map_erp_err_v2)?;
    sync_sales_order_lines_to_event_store(&db, &company, &updated, &principal.actor.id)?;

    let order_total = sales_order_total_value(&updated).round_dp(2);
    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_reconfigured",
        json!({
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "family_id": &outcome.family_code,
            "configured_sku": &outcome.configured_sku,
            "status": outcome.status,
            "clash_resolved": clash_resolved,
            "unit_price": outcome.unit_price.to_string(),
            "order_total": order_total.to_string(),
            "configured_file_id": &effective_file_id,
            "reason": &reason_clean,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "so.line_reconfigured",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "family_id": &outcome.family_code,
            "configured_sku": &outcome.configured_sku,
            "status": outcome.status,
            "clash_resolved": clash_resolved,
            "actor": &principal.actor.id,
        }),
    );

    let diagnostics = evaluate_sales_order_diagnostics_with_members(
        &state,
        &tenant,
        &db,
        company.as_str(),
        &updated,
    )?;
    let config_resp = outcome.to_response_json(
        &company,
        effective_qty,
        &Some(customer_id_str),
        &customer_name,
    );

    ok_v2(json!({
        "sales_order": &updated,
        "order": &updated,
        "line_no": line_no,
        "order_total": order_total.to_string(),
        "configuration": config_resp,
        "component_atp": &outcome.component_atp,
        "clash_resolved": clash_resolved,
        "fit_verified": !has_clash_after,
        "diagnostics": &diagnostics,
    }))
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

fn is_uuid_like_str(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn build_member_display_name_map(state: &V2State, tenant: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(members) = load_tenant_members_view(state, tenant) {
        for m in members {
            if !m.is_active {
                continue;
            }
            let dn = m.display_name.trim();
            if !dn.is_empty() && !is_uuid_like_str(dn) {
                map.insert(m.user_id, dn.to_string());
            } else if !m.email.trim().is_empty() {
                map.insert(m.user_id, m.email.trim().to_string());
            }
        }
    }
    map
}

fn resolve_sales_actor_name(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    actor_id: &str,
) -> Option<String> {
    let trimmed = actor_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(name) = member_names.and_then(|m| m.get(trimmed)) {
        let dn = name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if let Ok(Some(user)) = state.auth.store().get_user_by_id(trimmed) {
        let dn = user.display_name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
        let email = user.email.trim();
        if !email.is_empty() {
            return Some(email.to_string());
        }
    }
    if let bomcad_auth::AuthMode::LocalSingleOwner {
        owner_user_id,
        owner_display_name,
        ..
    } = state.auth.mode()
        && trimmed == owner_user_id
    {
        let dn = owner_display_name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if !is_uuid_like_str(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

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
            let matches = inv.customer_id.eq_ignore_ascii_case(customer.id.as_str())
                || (!customer.code.is_empty()
                    && inv.customer_id.eq_ignore_ascii_case(&customer.code))
                || inv.customer_name.eq_ignore_ascii_case(&customer.name);
            if !matches {
                continue;
            }
            if !seen_invoice_ids.insert(inv.invoice_id.clone()) {
                continue;
            }
            if inv.open_amount == Decimal::ZERO {
                continue;
            }
            open_ar += inv.open_amount;
            if inv.open_amount > Decimal::ZERO {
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
            } else {
                open_invoices.push(json!({
                    "invoice_id": inv.invoice_id,
                    "date": inv.date,
                    "due_date": inv.due_date,
                    "subtotal": inv.subtotal.round_dp(2).to_string(),
                    "tax_amount": inv.tax_amount.round_dp(2).to_string(),
                    "grand_total": inv.grand_total.round_dp(2).to_string(),
                    "open_amount": inv.open_amount.round_dp(2).to_string(),
                    "status": inv.status,
                    "days_past_due": 0,
                    "customer_po": inv.customer_po,
                    "kind": "credit_note",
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
            if is_credit_note_doc(&doc) {
                let credit_amt = unapplied_credit_from_doc(&doc);
                if credit_amt <= Decimal::ZERO {
                    continue;
                }
                seen_invoice_ids.insert(doc.doc_id.clone());
                open_ar -= credit_amt;
                open_invoices.push(json!({
                    "invoice_id": doc.doc_id,
                    "date": doc.doc_date,
                    "due_date": doc.due_date,
                    "grand_total": (-credit_amt).round_dp(2).to_string(),
                    "open_amount": (-credit_amt).round_dp(2).to_string(),
                    "status": doc.status,
                    "currency": doc.currency,
                    "days_past_due": 0,
                    "kind": "credit_note",
                }));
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
        .map(|lim| {
            ((total_exposure.max(Decimal::ZERO) * Decimal::from(100)) / lim)
                .round_dp(1)
                .to_string()
        });
    let available_credit = customer
        .credit_limit
        .map(|lim| (lim - total_exposure).round_dp(2).to_string());

    // Credit & order block/audit history from EventStore
    let order_id_set: BTreeSet<String> = orders.iter().map(|o| o.id.clone()).collect();
    let member_names = build_member_display_name_map(&state, &tenant);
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
                    | "ar.credit_note_applied"
                    | "books.invoice_recorded"
                    | "crm.rma_credit_memo_issued"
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
            let actor_name =
                resolve_sales_actor_name(&state, Some(&member_names), &ev.actor_id);
            json!({
                "event_id": ev.id.to_string(),
                "occurred_at": ev.occurred_at.to_rfc3339(),
                "event_type": ev.event_type,
                "actor_id": ev.actor_id,
                "actor_name": actor_name,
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

    async fn send_raw_bytes(
        app: &Router,
        method: axum::http::Method,
        uri: &str,
        headers: &[(&str, &str)],
        raw_body: &'static [u8],
    ) -> (StatusCode, Value) {
        use axum::body::{Body, to_bytes};
        use axum::http::{Request, header};
        use tower::ServiceExt;

        let mut builder = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        if !raw_body.is_empty() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        let resp = app
            .clone()
            .oneshot(builder.body(Body::from(raw_body)).expect("req"))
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
    async fn split_line_same_order_and_child_backorder_refreshes_diagnostics() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3481).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "w2-split-line",
                "legal_name": "Wave2 Split Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_rep, rep_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "rep-split",
                "tenant_slug": "w2-split-line",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "{rep_res}");
        let rep_auth = format!("Bearer {}", rep_res["data"]["token"].as_str().unwrap());

        let db = state.open_tenant_for_master("w2-split-line").expect("open db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Austin Main",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .unwrap();
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-SPL",
            "company": "US01",
            "code": "CSPL",
            "name": "Split Industrial",
            "billing_address": { "street": "1 Main", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" },
            "shipping_address": { "street": "1 Main", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" }
        }))
        .unwrap();
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-SPL-01",
            "company": "US01",
            "sku": "PRT-SPL-01",
            "name": "Hydraulic Actuator",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "50.00",
            "default_sell_price": "100.00"
        }))
        .unwrap();
        let so1: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-SPL-001",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-SPL",
            "order_date": "2026-12-10",
            "requested_date": "2026-12-15",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-SPL-01",
                "description": "Hydraulic Actuator",
                "qty_ordered": "10",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .unwrap();
        let so2: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-SPL-002",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-SPL",
            "order_date": "2026-12-10",
            "requested_date": "2026-12-15",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-SPL-01",
                "description": "Hydraulic Actuator",
                "qty_ordered": "10",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &so1)?;
            MasterStore::create(tx, &so2)?;
            Ok(())
        })
        .expect("seed split records");

        // Receive 4 units at US-01 so orders of qty 10 show partial stock (4 available, 6 short).
        let (st_mvt, mvt_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-split-line/ledger/movements",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "movement_type": "101",
                "plant": "US-01",
                "part_id": "PRT-SPL-01",
                "qty": "4",
                "unit": "ea",
                "unit_cost": "50.00"
            })),
        )
        .await;
        assert_eq!(st_mvt, StatusCode::CREATED, "{mvt_res}");

        // 1. Same-order schedule line split (split_to_new_order = false)
        let (st_s1, s1) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-split-line/sales/orders/SO-SPL-001/split-line",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "line_no": 1,
                "ship_now_qty": "4",
                "backorder_requested_date": "2026-12-22",
                "split_to_new_order": false,
                "notes": "Ship 4 available today"
            })),
        )
        .await;
        assert_eq!(st_s1, StatusCode::OK, "{s1}");
        assert!(s1["data"]["child_backorder_order"].is_null());
        let lines1 = s1["data"]["sales_order"]["lines"].as_array().unwrap();
        assert_eq!(lines1.len(), 2);
        assert_eq!(lines1[0]["qty_ordered"], "4");
        assert_eq!(lines1[1]["line_no"], 2);
        assert_eq!(lines1[1]["qty_ordered"], "6");
        assert_eq!(lines1[1]["configuration_json"]["split_from_line_no"], 1);
        assert_eq!(
            lines1[1]["configuration_json"]["backorder_requested_date"],
            "2026-12-22"
        );
        assert_eq!(s1["data"]["split_summary"]["order_total"], "1000.00");
        assert!(s1["data"]["diagnostics"].is_object());

        // 2. Split into a new child backorder SO (SO-SPL-002-BO1) — parent clears stock shortage!
        let (st_s2, s2) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-split-line/sales/orders/SO-SPL-002/split-line",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "line_no": 1,
                "ship_now_qty": 4,
                "backorder_requested_date": "2026-12-28",
                "split_to_new_order": true,
                "notes": "Move remaining 6 to child backorder"
            })),
        )
        .await;
        assert_eq!(st_s2, StatusCode::OK, "{s2}");
        assert_eq!(s2["data"]["sales_order"]["lines"][0]["qty_ordered"], "4");
        assert_eq!(s2["data"]["child_backorder_order"]["id"], "SO-SPL-002-BO1");
        assert_eq!(
            s2["data"]["child_backorder_order"]["requested_date"],
            "2026-12-28"
        );
        assert_eq!(
            s2["data"]["child_backorder_order"]["lines"][0]["qty_ordered"],
            "6"
        );
        assert_eq!(
            s2["data"]["child_backorder_order"]["lines"][0]["configuration_json"]["parent_order_id"],
            "SO-SPL-002"
        );
        assert_eq!(s2["data"]["split_summary"]["order_total"], "400.00");
        assert_eq!(s2["data"]["split_summary"]["child_order_total"], "600.00");
        assert_eq!(s2["data"]["diagnostics"]["can_ship"], true);
        assert!(
            !s2["data"]["diagnostics"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "STOCK_PARTIAL_SHORTAGE" || b["code"] == "STOCK_SHORTAGE"),
            "parent order reduced to ship_now_qty=4 must have no stock shortage: {s2}"
        );

        let persisted_bo = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-SPL-002-BO1"))
            .expect("read child backorder")
            .expect("child backorder SO persisted");
        assert_eq!(persisted_bo.data.lines[0].qty_ordered, Decimal::from(6));

        let split_events = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                event_type: Some("so.line_split".to_string()),
                ..Default::default()
            })
            .expect("query split events");
        assert_eq!(split_events.len(), 2);
    }

    #[tokio::test]
    async fn swap_sku_and_line_plant_override_honored_in_diagnostics() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3482).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "w2-swap-plant",
                "legal_name": "Wave2 Swap & Plant Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_rep, rep_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "rep-swap",
                "tenant_slug": "w2-swap-plant",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "{rep_res}");
        let rep_auth = format!("Bearer {}", rep_res["data"]["token"].as_str().unwrap());

        let db = state.open_tenant_for_master("w2-swap-plant").expect("open db");
        let plant1: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Austin Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .unwrap();
        let plant2: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-02",
            "company": "US01",
            "name": "Reno Distribution Plant",
            "country_iso2": "US",
            "timezone": "America/Los_Angeles",
            "calendar_code": "STD"
        }))
        .unwrap();
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-SWP",
            "company": "US01",
            "code": "CSWP",
            "name": "Swap Corp",
            "billing_address": { "street": "2 Oak", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" },
            "shipping_address": { "street": "2 Oak", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" }
        }))
        .unwrap();
        let item_obs: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-OBS",
            "company": "US01",
            "sku": "PRT-OBS",
            "name": "Obsolete Seal",
            "kind": ItemKind::Purchased,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "70.00",
            "default_sell_price": "150.00",
            "material_status": "04"
        }))
        .unwrap();
        let item_sub: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-SUB",
            "company": "US01",
            "sku": "PRT-SUB",
            "name": "Upgraded Viton Seal",
            "kind": ItemKind::Purchased,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "90.00",
            "default_sell_price": "175.00"
        }))
        .unwrap();
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-SWP-001",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-SWP",
            "order_date": "2026-12-10",
            "requested_date": "2026-12-18",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-OBS",
                "description": "Obsolete Seal",
                "qty_ordered": "5",
                "unit": Unit::Ea,
                "unit_price": "150.00"
            }]
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant1)?;
            MasterStore::create(tx, &plant2)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item_obs)?;
            MasterStore::create(tx, &item_sub)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed swap & plant records");

        // Stock PRT-SUB ONLY at US-02 (20 units); US-01 has 0.
        let (st_mvt, mvt_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-swap-plant/ledger/movements",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "movement_type": "101",
                "plant": "US-02",
                "part_id": "PRT-SUB",
                "qty": "20",
                "unit": "ea",
                "unit_cost": "90.00"
            })),
        )
        .await;
        assert_eq!(st_mvt, StatusCode::CREATED, "{mvt_res}");

        // Unknown substitute rejected with 404
        let (st_unk, _) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-swap-plant/sales/orders/SO-SWP-001/lines/1/swap-sku",
            &[("Authorization", &rep_auth)],
            Some(&json!({ "substitute_item_id": "PRT-NONEXISTENT" })),
        )
        .await;
        assert_eq!(st_unk, StatusCode::NOT_FOUND);

        // Swap PRT-OBS -> PRT-SUB clears MATERIAL_STATUS_BLOCKED
        let (st_swp, swp) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-swap-plant/sales/orders/SO-SWP-001/lines/1/swap-sku",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "substitute_item_id": "PRT-SUB",
                "reason": "Customer approved Viton substitute"
            })),
        )
        .await;
        assert_eq!(st_swp, StatusCode::OK, "{swp}");
        assert_eq!(swp["data"]["swapped_from"], "PRT-OBS");
        assert_eq!(swp["data"]["swapped_to"], "PRT-SUB");
        assert_eq!(swp["data"]["sales_order"]["lines"][0]["unit_price"], "175.00");
        assert_eq!(
            swp["data"]["sales_order"]["lines"][0]["configuration_json"]["previous_item_id"],
            "PRT-OBS"
        );
        let swp_blockers = swp["data"]["diagnostics"]["blockers"].as_array().unwrap();
        assert!(
            !swp_blockers.iter().any(|b| b["code"] == "MATERIAL_STATUS_BLOCKED"),
            "MATERIAL_STATUS_BLOCKED must clear after swap: {swp_blockers:?}"
        );
        assert!(
            swp_blockers.iter().any(|b| b["code"] == "STOCK_SHORTAGE"),
            "US-01 still has 0 stock before plant override: {swp_blockers:?}"
        );

        // Unknown plant rejected with 422
        let (st_bad_p, _) = send_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/w2-swap-plant/sales/orders/SO-SWP-001/lines/1/plant",
            &[("Authorization", &rep_auth)],
            Some(&json!({ "fulfillment_plant_id": "ZZ-99" })),
        )
        .await;
        assert_eq!(st_bad_p, StatusCode::UNPROCESSABLE_ENTITY);

        // Override line 1 fulfillment plant to US-02 -> honored in diagnostics & clears STOCK_SHORTAGE!
        let (st_pl, pl) = send_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/w2-swap-plant/sales/orders/SO-SWP-001/lines/1/plant",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "fulfillment_plant_id": "US-02",
                "reason": "Ship directly from Reno stock"
            })),
        )
        .await;
        assert_eq!(st_pl, StatusCode::OK, "{pl}");
        assert_eq!(pl["data"]["fulfillment_plant_id"], "US-02");
        assert_eq!(pl["data"]["plant_atp"]["available_at_plant"], "20");
        assert_eq!(pl["data"]["plant_atp"]["shortage_at_plant"], "0");
        assert_eq!(pl["data"]["plant_atp"]["in_stock"], true);
        assert_eq!(pl["data"]["diagnostics"]["can_ship"], true);
        assert_eq!(pl["data"]["diagnostics"]["can_release"], true);
        assert_eq!(
            pl["data"]["diagnostics"]["line_availability"][0]["fulfillment_plant_id"],
            "US-02"
        );
        assert_eq!(
            pl["data"]["diagnostics"]["line_availability"][0]["available"],
            "20"
        );

        // Re-querying GET /diagnostics confirms persisted line plant override is honored
        let (st_diag, diag) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-swap-plant/sales/orders/SO-SWP-001/diagnostics",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_diag, StatusCode::OK, "{diag}");
        assert_eq!(diag["data"]["can_ship"], true);
        assert_eq!(
            diag["data"]["line_availability"][0]["fulfillment_plant_id"],
            "US-02"
        );
    }

    #[tokio::test]
    async fn invalid_requested_date_diagnostics_and_readiness_summary() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3483).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "w2-date-sanity",
                "legal_name": "Wave2 Date Sanity Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state.open_tenant_for_master("w2-date-sanity").expect("open db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Austin Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .unwrap();
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-DT",
            "company": "US01",
            "code": "CDT",
            "name": "Date Check Corp",
            "billing_address": { "street": "3 Pine", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" },
            "shipping_address": { "street": "3 Pine", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" }
        }))
        .unwrap();
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PRT-DT-01",
            "company": "US01",
            "sku": "PRT-DT-01",
            "name": "Precision Spacer",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "10.00",
            "default_sell_price": "25.00"
        }))
        .unwrap();
        let so_header_bad: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-DATE-001",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-DT",
            "order_date": "2026-12-15",
            "requested_date": "2026-12-10",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-DT-01",
                "description": "Precision Spacer",
                "qty_ordered": "2",
                "unit": Unit::Ea,
                "unit_price": "25.00"
            }]
        }))
        .unwrap();
        let so_line_bad: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-DATE-002",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-DT",
            "order_date": "2026-12-15",
            "requested_date": "2026-12-20",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PRT-DT-01",
                "description": "Precision Spacer",
                "qty_ordered": "2",
                "unit": Unit::Ea,
                "unit_price": "25.00",
                "configuration_json": {
                    "backorder_requested_date": "2026-12-12"
                }
            }]
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &so_header_bad)?;
            MasterStore::create(tx, &so_line_bad)?;
            Ok(())
        })
        .expect("seed date orders");

        let (st_mvt, _) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-date-sanity/ledger/movements",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "movement_type": "101",
                "plant": "US-01",
                "part_id": "PRT-DT-01",
                "qty": "50",
                "unit": "ea",
                "unit_cost": "10.00"
            })),
        )
        .await;
        assert_eq!(st_mvt, StatusCode::CREATED);

        // Order-level requested_date < order_date
        let (st_d1, d1) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-date-sanity/sales/orders/SO-DATE-001/diagnostics",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_d1, StatusCode::OK, "{d1}");
        assert_eq!(d1["data"]["can_ship"], false);
        assert_eq!(d1["data"]["can_release"], false);
        let b1 = d1["data"]["blockers"].as_array().unwrap();
        let date_blk = b1
            .iter()
            .find(|b| b["code"] == "INVALID_REQUESTED_DATE")
            .expect("INVALID_REQUESTED_DATE blocker expected");
        assert_eq!(date_blk["owner_role"], "sales_rep");
        assert!(
            date_blk["detail"]
                .as_str()
                .unwrap()
                .contains("Requested delivery date (2026-12-10) precedes order date (2026-12-15)"),
            "{date_blk}"
        );

        // Line-level backorder_requested_date < order_date
        let (st_d2, d2) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-date-sanity/sales/orders/SO-DATE-002/diagnostics",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_d2, StatusCode::OK, "{d2}");
        assert_eq!(d2["data"]["can_ship"], false);
        assert!(
            d2["data"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "INVALID_REQUESTED_DATE"
                    && b["owner_role"] == "sales_rep"
                    && b["detail"].as_str().unwrap().contains("2026-12-12")),
            "{d2}"
        );

        // Readiness summary reflects both as needs_attention, 0 ready_to_ship
        let (st_rs, rs) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-date-sanity/sales/orders/readiness-summary",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_rs, StatusCode::OK, "{rs}");
        assert_eq!(rs["data"]["ready_to_ship"], 0);
        assert_eq!(rs["data"]["needs_attention"], 2);
        assert_eq!(
            rs["data"]["by_order"]["SO-DATE-001"]["top_blocker_code"],
            "INVALID_REQUESTED_DATE"
        );
        assert_eq!(
            rs["data"]["by_order"]["SO-DATE-001"]["can_release"],
            false
        );
    }

    #[tokio::test]
    async fn custom_family_authoring_rules_cad_crud_and_multi_plant_component_atp() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3484).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "w2-custom-cpq",
                "legal_name": "Wave2 Custom CPQ Corp",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_eng, eng_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "eng-cpq",
                "tenant_slug": "w2-custom-cpq",
                "is_agent": false,
                "roles": ["engineer"]
            })),
        )
        .await;
        assert_eq!(st_eng, StatusCode::CREATED, "{eng_res}");
        let eng_auth = format!("Bearer {}", eng_res["data"]["token"].as_str().unwrap());

        let db = state.open_tenant_for_master("w2-custom-cpq").expect("open db");
        let plant_us: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Austin Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .unwrap();
        let plant_de: PlantRecord = serde_json::from_value(json!({
            "plant_id": "DE-01",
            "company": "US01",
            "name": "Munich Plant",
            "country_iso2": "DE",
            "timezone": "Europe/Berlin",
            "calendar_code": "STD"
        }))
        .unwrap();
        let item_body: ItemRecord = serde_json::from_value(json!({
            "id": "PMP-BODY-01",
            "company": "US01",
            "sku": "PMP-BODY-01",
            "name": "Cast Pump Casing",
            "kind": ItemKind::Purchased,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "120.00",
            "default_sell_price": "260.00",
            "plant_mrp": {
                "US-01": { "planned_delivery_days": 7 },
                "DE-01": { "planned_delivery_days": 7 }
            }
        }))
        .unwrap();
        let item_ti: ItemRecord = serde_json::from_value(json!({
            "id": "PMP-IMP-TI",
            "company": "US01",
            "sku": "PMP-IMP-TI",
            "name": "Titanium Impeller",
            "kind": ItemKind::Purchased,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "210.00",
            "default_sell_price": "450.00",
            "plant_mrp": {
                "US-01": { "planned_delivery_days": 14 },
                "DE-01": { "planned_delivery_days": 10 }
            }
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant_us)?;
            MasterStore::create(tx, &plant_de)?;
            MasterStore::create(tx, &item_body)?;
            MasterStore::create(tx, &item_ti)?;
            Ok(())
        })
        .expect("seed plants & items");

        // Seed real CAD files into TenantDb
        for (fid, fname) in [
            ("FILE-PUMP-BASE", "pump-base.mesh"),
            ("FILE-PUMP-MECH", "pump-mech.mesh"),
        ] {
            db.insert_tenant_file(&TenantFileRow {
                file_id: fid.to_string(),
                company: CompanyCode::new("US01"),
                filename: fname.to_string(),
                mime_type: "application/octet-stream".to_string(),
                sha256: format!("sha-{fid}"),
                size_bytes: 128,
                storage_rel_path: format!("files/{fid}"),
                linked_entity_kind: Some("cpq_family".to_string()),
                linked_entity_id: Some("PUMP-PRO".to_string()),
                uploaded_by: "eng-cpq".to_string(),
                created_at: Utc::now().to_rfc3339(),
                doc_number: None,
                revision: None,
                pdm_state: "released".to_string(),
                checked_out_by: None,
                checked_out_at: None,
                supersedes_file_id: None,
                eco_id: None,
            })
            .expect("insert CAD file");
        }

        // Seed multi-plant stock: PMP-BODY-01 in both plants, PMP-IMP-TI ONLY in DE-01!
        for (plant_id, part_id, qty, cost) in [
            ("US-01", "PMP-BODY-01", "10", "120.00"),
            ("DE-01", "PMP-BODY-01", "10", "120.00"),
            ("DE-01", "PMP-IMP-TI", "5", "210.00"),
        ] {
            let (st_m, mr) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/w2-custom-cpq/ledger/movements",
                &[("Authorization", &owner_auth)],
                Some(&json!({
                    "movement_type": "101",
                    "plant": plant_id,
                    "part_id": part_id,
                    "qty": qty,
                    "unit": "ea",
                    "unit_cost": cost
                })),
            )
            .await;
            assert_eq!(st_m, StatusCode::CREATED, "{mr}");
        }

        // Invalid cad_file_id rejected with 422
        let (st_bad_cad, _) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families",
            &[("Authorization", &eng_auth)],
            Some(&json!({
                "family_code": "BAD-CAD",
                "name": "Bad CAD Pump",
                "cad_file_id": "FILE-DOES-NOT-EXIST",
                "characteristics": [{ "name": "size", "options": ["S", "L"] }]
            })),
        )
        .await;
        assert_eq!(st_bad_cad, StatusCode::UNPROCESSABLE_ENTITY);

        // Author custom family with declarative compatibility_rules, simplified super_bom, super_routing & CAD links
        let family_payload = json!({
            "family_code": "PUMP-PRO",
            "name": "Pro Series Centrifugal Pump",
            "description": "Modular custom industrial centrifugal pump",
            "base_price": "1200.00",
            "currency": "USD",
            "cad_file_id": "FILE-PUMP-BASE",
            "variant_cad_files": {
                "seal_type=Mechanical": "FILE-PUMP-MECH"
            },
            "characteristics": [
                {
                    "name": "impeller_material",
                    "label": "Impeller Material",
                    "type": "enum",
                    "options": ["Bronze", "Titanium"],
                    "default": "Bronze"
                },
                {
                    "name": "seal_type",
                    "label": "Shaft Seal",
                    "type": "enum",
                    "options": ["Packing", "Mechanical"],
                    "default": "Packing"
                }
            ],
            "compatibility_rules": [
                {
                    "id": "R-TI-SEAL",
                    "kind": "forbid",
                    "when": { "impeller_material": "Titanium" },
                    "then": { "seal_type": "Packing" },
                    "message": "Titanium impellers cannot use Packing seals; select a Mechanical seal."
                },
                {
                    "id": "R-TI-PRICE",
                    "kind": "price_delta",
                    "when": { "impeller_material": "Titanium" },
                    "delta_amount": "450.00",
                    "message": "Titanium impeller surcharge"
                },
                {
                    "id": "R-TI-LEAD",
                    "kind": "lead_time_delta_days",
                    "when": { "impeller_material": "Titanium" },
                    "delta_days": 5,
                    "message": "Titanium casting & heat-treat lead time"
                }
            ],
            "super_bom": [
                { "part_id": "PMP-BODY-01", "qty_per": 1, "unit": "ea" },
                { "part_id": "PMP-IMP-TI", "qty_per": "1", "when": { "impeller_material": "Titanium" } }
            ],
            "super_routing": [
                { "op_seq": 10, "operation_name": "CNC Casing Bore", "work_center_id": "WC-CNC-01", "setup_min": 30, "run_min_per_unit": 45 },
                { "op_seq": 20, "operation_name": "Hydrostatic Seal Test", "work_center_id": "WC-TEST-01", "setup_min": 15, "run_min_per_unit": 20, "when": { "seal_type": "Mechanical" } }
            ]
        });

        let (st_create, created_fam) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families",
            &[("Authorization", &eng_auth)],
            Some(&family_payload),
        )
        .await;
        assert_eq!(st_create, StatusCode::CREATED, "{created_fam}");
        assert_eq!(created_fam["data"]["cad_file_id"], "FILE-PUMP-BASE");
        assert_eq!(
            created_fam["data"]["cad_model_url"],
            "/api/v2/tenants/w2-custom-cpq/cad/models/FILE-PUMP-BASE"
        );

        // GET /custom-families/{code}
        let (st_get, got_fam) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families/PUMP-PRO",
            &[("Authorization", &eng_auth)],
            None,
        )
        .await;
        assert_eq!(st_get, StatusCode::OK, "{got_fam}");
        assert_eq!(got_fam["data"]["family"]["family_code"], "PUMP-PRO");

        // POST /configurator/evaluate (alias) with forbidden Titanium + Packing
        let (st_bad, bad_eval) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-custom-cpq/configurator/evaluate",
            &[("Authorization", &eng_auth)],
            Some(&json!({
                "family_id": "PUMP-PRO",
                "selections": {
                    "impeller_material": "Titanium",
                    "seal_type": "Packing"
                }
            })),
        )
        .await;
        assert_eq!(st_bad, StatusCode::OK, "{bad_eval}");
        assert_eq!(bad_eval["data"]["valid"], false);
        assert_eq!(bad_eval["data"]["status"], "invalid_constraints");
        assert!(
            bad_eval["data"]["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["rule_id"] == "R-TI-SEAL"),
            "{bad_eval}"
        );

        // Valid Titanium + Mechanical configuration -> price_delta, lead_time_delta_days, variant CAD, multi-plant ATP!
        let (st_ok, ok_eval) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-custom-cpq/configurator/configure",
            &[("Authorization", &eng_auth)],
            Some(&json!({
                "family_id": "PUMP-PRO",
                "selections": {
                    "impeller_material": "Titanium",
                    "seal_type": "Mechanical"
                }
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{ok_eval}");
        assert_eq!(ok_eval["data"]["valid"], true);
        assert_eq!(ok_eval["data"]["status"], "verified");
        assert_eq!(ok_eval["data"]["unit_price"], "1650.00");
        assert_eq!(ok_eval["data"]["cad_file_id"], "FILE-PUMP-MECH");
        assert_eq!(
            ok_eval["data"]["cad_model_url"],
            "/api/v2/tenants/w2-custom-cpq/cad/models/FILE-PUMP-MECH"
        );
        let atp = &ok_eval["data"]["component_atp"];
        assert_eq!(atp["recommended_plant_id"], "DE-01");
        assert_eq!(atp["all_components_available"], true);
        assert_eq!(atp["custom_lead_time_delta_days"], 5);
        assert_eq!(atp["total_lead_time_days"], 6);
        let us_sum = atp["per_plant_summary"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["plant_id"] == "US-01")
            .unwrap();
        assert_eq!(us_sum["missing_components_count"], 1);
        assert_eq!(us_sum["bottleneck_lead_time_days"], 14);
        assert_eq!(us_sum["total_lead_time_days"], 20);

        // PUT /custom-families/PUMP-PRO updates in place
        let mut updated_payload = family_payload.clone();
        updated_payload["name"] = json!("Pro Series Pump Rev 2");
        updated_payload["base_price"] = json!("1300.00");
        let (st_put, put_res) = send_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families/PUMP-PRO",
            &[("Authorization", &eng_auth)],
            Some(&updated_payload),
        )
        .await;
        assert_eq!(st_put, StatusCode::OK, "{put_res}");
        assert_eq!(put_res["data"]["family"]["name"], "Pro Series Pump Rev 2");

        // DELETE /custom-families/PUMP-PRO excludes family from subsequent reads
        let (st_del, del_res) = send_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families/PUMP-PRO",
            &[("Authorization", &eng_auth)],
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::OK, "{del_res}");
        assert_eq!(del_res["data"]["deleted"], true);

        let (st_after_get, _) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families/PUMP-PRO",
            &[("Authorization", &eng_auth)],
            None,
        )
        .await;
        assert_eq!(st_after_get, StatusCode::NOT_FOUND);

        let (st_list, list_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-custom-cpq/configurator/custom-families",
            &[("Authorization", &eng_auth)],
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        assert_eq!(list_res["data"]["count"], 0);
    }

    #[tokio::test]
    async fn reconfigure_resolves_configured_variant_clash_and_rejects_invalid_constraints() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3485).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "w2-reconfig",
                "legal_name": "Wave2 Reconfigure Corp",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_rep, rep_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "rep-reconfig",
                "tenant_slug": "w2-reconfig",
                "is_agent": false,
                "roles": ["sales_rep"]
            })),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "{rep_res}");
        let rep_auth = format!("Bearer {}", rep_res["data"]["token"].as_str().unwrap());

        let db = state.open_tenant_for_master("w2-reconfig").expect("open db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Austin Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .unwrap();
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-RCFG",
            "company": "US01",
            "code": "CRCFG",
            "name": "Reconfig Customer",
            "billing_address": { "street": "4 Elm", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" },
            "shipping_address": { "street": "4 Elm", "city": "Austin", "state": "TX", "postal_code": "78701", "country_iso2": "US" }
        }))
        .unwrap();
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-RCFG-001",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-RCFG",
            "order_date": "2026-12-10",
            "requested_date": "2026-12-20",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "VT-MCR-CLASH",
                "description": "VoltTrack Cable Reel",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "5000.00",
                "is_configured_mto": true,
                "configured_sku": "VT-MCR-CLASH",
                "configuration_json": {
                    "fit_status": "blocked",
                    "clashes": 2
                }
            }]
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed reconfig records");

        // 1. Initial diagnostics blocks shipment on CONFIGURED_VARIANT_CLASH
        let (st_d0, d0) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/w2-reconfig/sales/orders/SO-RCFG-001/diagnostics",
            &[("Authorization", &rep_auth)],
            None,
        )
        .await;
        assert_eq!(st_d0, StatusCode::OK, "{d0}");
        assert_eq!(d0["data"]["can_ship"], false);
        assert!(
            d0["data"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "CONFIGURED_VARIANT_CLASH")
        );

        // 2. Constraint-violating selection (ATEX Zone1 + 230V) returns 422 WITHOUT mutating SO
        let (st_bad, bad_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-reconfig/sales/orders/SO-RCFG-001/lines/1/reconfigure",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "selections": {
                    "drum_diameter_mm": 600,
                    "motor_frame": "IEC100",
                    "bracket_profile": "Standard",
                    "travel_length_m": 60,
                    "voltage": "230V",
                    "slip_ring_poles": 4,
                    "atex_zone": "Zone1"
                }
            })),
        )
        .await;
        assert_eq!(st_bad, StatusCode::UNPROCESSABLE_ENTITY, "{bad_res}");
        let untouched = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-RCFG-001"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(
            untouched.lines[0].configured_sku.as_deref(),
            Some("VT-MCR-CLASH")
        );

        // 3. Valid non-clashing selections resolve CONFIGURED_VARIANT_CLASH in place!
        let (st_ok, ok_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/w2-reconfig/sales/orders/SO-RCFG-001/lines/1/reconfigure",
            &[("Authorization", &rep_auth)],
            Some(&json!({
                "selections": {
                    "drum_diameter_mm": 600,
                    "motor_frame": "IEC132",
                    "bracket_profile": "Standard",
                    "travel_length_m": 100,
                    "voltage": "400V",
                    "slip_ring_poles": 8,
                    "atex_zone": "None"
                },
                "reason": "Switched to Standard bracket and 600mm drum for motor clearance"
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{ok_res}");
        assert_eq!(ok_res["data"]["clash_resolved"], true);
        assert_eq!(ok_res["data"]["fit_verified"], true);
        assert_eq!(ok_res["data"]["diagnostics"]["can_ship"], true);
        assert!(
            !ok_res["data"]["diagnostics"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["code"] == "CONFIGURED_VARIANT_CLASH"),
            "CONFIGURED_VARIANT_CLASH must clear after valid reconfigure: {ok_res}"
        );
        assert!(ok_res["data"]["component_atp"].is_object());
        assert!(ok_res["data"]["sales_order"]["lines"][0]["configured_bom_json"].is_object());
        assert!(ok_res["data"]["sales_order"]["lines"][0]["configured_routing_json"].is_object());
        assert!(ok_res["data"]["sales_order"]["lines"][0]["configured_file_id"].is_string());

        let reconf_events = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                event_type: Some("so.line_reconfigured".to_string()),
                ..Default::default()
            })
            .expect("query reconfigured events");
        assert_eq!(reconf_events.len(), 1);
    }

    #[tokio::test]
    async fn order_rescue_and_custom_family_rbac_403_before_body_parse() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3486).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "w2-rbac-guard",
                "legal_name": "Wave2 RBAC Guard Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_ag, ag_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "agent-bot",
                "tenant_slug": "w2-rbac-guard",
                "is_agent": true,
                "roles": ["agent"]
            })),
        )
        .await;
        assert_eq!(st_ag, StatusCode::CREATED, "{ag_res}");
        let agent_auth = format!("Bearer {}", ag_res["data"]["token"].as_str().unwrap());

        let (st_aud, aud_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "name": "external-auditor",
                "tenant_slug": "w2-rbac-guard",
                "is_agent": false,
                "roles": ["auditor"]
            })),
        )
        .await;
        assert_eq!(st_aud, StatusCode::CREATED, "{aud_res}");
        let auditor_auth = format!("Bearer {}", aud_res["data"]["token"].as_str().unwrap());

        let cases: &[(Method, &str, &'static [u8])] = &[
            (
                Method::POST,
                "/api/v2/tenants/w2-rbac-guard/sales/orders/SO-ANY/split-line",
                b"{malformed-json",
            ),
            (
                Method::POST,
                "/api/v2/tenants/w2-rbac-guard/sales/orders/SO-ANY/lines/1/swap-sku",
                b"{malformed-json",
            ),
            (
                Method::PATCH,
                "/api/v2/tenants/w2-rbac-guard/sales/orders/SO-ANY/lines/1/plant",
                b"{malformed-json",
            ),
            (
                Method::POST,
                "/api/v2/tenants/w2-rbac-guard/sales/orders/SO-ANY/lines/1/reconfigure",
                b"{malformed-json",
            ),
            (
                Method::POST,
                "/api/v2/tenants/w2-rbac-guard/configurator/custom-families",
                b"{malformed-json",
            ),
            (
                Method::PUT,
                "/api/v2/tenants/w2-rbac-guard/configurator/custom-families/ANY",
                b"{malformed-json",
            ),
            (
                Method::DELETE,
                "/api/v2/tenants/w2-rbac-guard/configurator/custom-families/ANY",
                b"",
            ),
        ];

        for (label, auth) in [("agent", &agent_auth), ("auditor", &auditor_auth)] {
            for (method, uri, raw_body) in cases {
                let (status, body) = send_raw_bytes(
                    &app,
                    method.clone(),
                    uri,
                    &[("Authorization", auth.as_str())],
                    raw_body,
                )
                .await;
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{label} calling {method} {uri} with malformed body must return 403 BEFORE body parse, got {status}: {body}"
                );
            }
        }
    }

    #[tokio::test]
    async fn readiness_summary_reports_all_blocker_departments_partial_shortage_error_and_member_contacts() {
        use axum::http::Method;
        use bomcad_auth::AuthMode;
        use crate::v2::v2_router;

        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3488).expect("open V2State"),
        );
        let admin = state
            .auth
            .register_user("dana@mhc.example", "Dana Admin", "AdminPass!2026")
            .expect("register admin");
        let diane = state
            .auth
            .register_user("diane@mhc.example", "Diane Accountant", "AcctPass!2026")
            .expect("register accountant");
        let alan = state
            .auth
            .register_user("alan@mhc.example", "Alan Engineer", "EngPass!2026")
            .expect("register engineer");
        let pat = state
            .auth
            .register_user("pat@mhc.example", "Pat Planner", "PlanPass!2026")
            .expect("register planner");
        let admin_sess = state
            .auth
            .authenticate_password("dana@mhc.example", "AdminPass!2026")
            .expect("login admin");
        let admin_cookie = format!("bomcad_session={}", admin_sess.raw_token);
        let app = v2_router(state.clone());

        let (st_t, t_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Cookie", &admin_cookie)],
            Some(&json!({
                "slug": "mhc-readiness",
                "legal_name": "Midwest Hydraulic Components Inc.",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_res}");
        let _ = &admin;

        for (uid, role) in [
            (&diane.user_id, Role::Accountant),
            (&alan.user_id, Role::Engineer),
            (&pat.user_id, Role::Planner),
        ] {
            state
                .auth
                .grant_membership(uid, "mhc-readiness", vec![role], vec![], vec![])
                .expect("grant membership");
        }

        let db = state
            .open_tenant_for_master("mhc-readiness")
            .expect("open tenant db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Milwaukee Hydraulic Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-MULTI",
            "company": "US01",
            "code": "MULTI1",
            "name": "Northstar Heavy Equipment",
            "credit_hold": true,
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            },
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "MHC-VALVE-900",
            "company": "US01",
            "sku": "MHC-VALVE-900",
            "name": "Proportional Control Valve",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "150.00",
            "default_sell_price": "400.00"
        }))
        .expect("item");
        let eco: EcoRecord = serde_json::from_value(json!({
            "eco_id": "ECO-MULTI-1",
            "company": "US01",
            "part_id": "MHC-VALVE-900",
            "from_rev": "A",
            "to_rev": "B",
            "title": "Tighten Spool Clearance",
            "status": "in_review"
        }))
        .expect("eco");
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-MULTI-01",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-MULTI",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "MHC-VALVE-900",
                "description": "Proportional Control Valve",
                "qty_ordered": "10",
                "unit": Unit::Ea,
                "unit_price": "400.00"
            }]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::upsert_eco(tx, &eco)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed order");

        // Receive 4 of 10 units so line 1 triggers STOCK_PARTIAL_SHORTAGE.
        let (st_gr, gr_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mhc-readiness/ledger/movements",
            &[("Cookie", &admin_cookie)],
            Some(&json!({
                "movement_type": "101",
                "plant": "US-01",
                "part_id": "MHC-VALVE-900",
                "qty": "4",
                "unit": "ea",
                "unit_cost": "150.00"
            })),
        )
        .await;
        assert_eq!(st_gr, StatusCode::CREATED, "{gr_res}");

        let (st_diag, diag_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mhc-readiness/sales/orders/SO-MULTI-01/diagnostics",
            &[("Cookie", &admin_cookie)],
            None,
        )
        .await;
        assert_eq!(st_diag, StatusCode::OK, "{diag_res}");
        let blockers = diag_res["data"]["blockers"].as_array().unwrap();
        let partial = blockers
            .iter()
            .find(|b| b["code"] == "STOCK_PARTIAL_SHORTAGE")
            .expect("STOCK_PARTIAL_SHORTAGE blocker present");
        assert_eq!(partial["severity"], "error");
        assert_eq!(partial["owner_name"], "Pat Planner");
        assert_eq!(partial["owner_contact"], "pat@mhc.example");

        let credit = blockers
            .iter()
            .find(|b| b["department"] == "Finance")
            .expect("Finance blocker present");
        assert_eq!(credit["owner_name"], "Diane Accountant");
        assert_eq!(credit["owner_contact"], "diane@mhc.example");

        let eng = blockers
            .iter()
            .find(|b| b["department"] == "Engineering")
            .expect("Engineering blocker present");
        assert_eq!(eng["owner_name"], "Alan Engineer");
        assert_eq!(eng["owner_contact"], "alan@mhc.example");

        let (st_sum, sum_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mhc-readiness/sales/orders/readiness-summary",
            &[("Cookie", &admin_cookie)],
            None,
        )
        .await;
        assert_eq!(st_sum, StatusCode::OK, "{sum_res}");
        let entry = &sum_res["data"]["by_order"]["SO-MULTI-01"];
        assert_eq!(entry["can_ship"], false);
        let depts: Vec<&str> = entry["blocker_departments"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(depts.contains(&"Finance"), "expected Finance in {depts:?}");
        assert!(
            depts.contains(&"Operations"),
            "expected Operations in {depts:?}"
        );
        assert!(
            depts.contains(&"Engineering"),
            "expected Engineering in {depts:?}"
        );
    }

    #[tokio::test]
    async fn configurator_families_scope_built_ins_to_tenant_industry_and_support_sample_opt_in() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3489).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        for (slug, legal_name, profile) in [
            ("midwest-hydraulics", "Midwest Hydraulic Components Inc.", "enterprise_mfg"),
            ("volttrack-demo", "VoltTrack Industrial Reels", "enterprise_mfg"),
            ("homesodamachine", "HomeSodaMachine Co.", "hardware_d2c"),
        ] {
            let (st, body) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants",
                &[("Authorization", &owner_auth)],
                Some(&json!({
                    "slug": slug,
                    "legal_name": legal_name,
                    "company_code": "US01",
                    "business_profile": profile
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{body}");
        }

        // Midwest Hydraulics receives no unrelated VT-MCR or HSM-CFG sample families by default.
        let (st_mhc, mhc_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/midwest-hydraulics/configurator/families",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_mhc, StatusCode::OK, "{mhc_res}");
        let mhc_ids: Vec<&str> = mhc_res["data"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["family_id"].as_str())
            .collect();
        assert!(!mhc_ids.contains(&"VT-MCR"), "{mhc_ids:?}");
        assert!(!mhc_ids.contains(&"HSM-CFG"), "{mhc_ids:?}");

        // Explicit opt-in returns built-in samples on demand.
        let (st_opt, opt_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/midwest-hydraulics/configurator/families?include_samples=true",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_opt, StatusCode::OK, "{opt_res}");
        let opt_ids: Vec<&str> = opt_res["data"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["family_id"].as_str())
            .collect();
        assert!(opt_ids.contains(&"VT-MCR"), "{opt_ids:?}");
        assert!(opt_ids.contains(&"HSM-CFG"), "{opt_ids:?}");

        // VoltTrack tenant sees VT-MCR only; HomeSodaMachine sees HSM-CFG only.
        let (st_vt, vt_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/volttrack-demo/configurator/families",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_vt, StatusCode::OK, "{vt_res}");
        let vt_ids: Vec<&str> = vt_res["data"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["family_id"].as_str())
            .collect();
        assert!(vt_ids.contains(&"VT-MCR"), "{vt_ids:?}");
        assert!(!vt_ids.contains(&"HSM-CFG"), "{vt_ids:?}");

        let (st_hsm, hsm_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/homesodamachine/configurator/families",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_hsm, StatusCode::OK, "{hsm_res}");
        let hsm_ids: Vec<&str> = hsm_res["data"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["family_id"].as_str())
            .collect();
        assert!(hsm_ids.contains(&"HSM-CFG"), "{hsm_ids:?}");
        assert!(!hsm_ids.contains(&"VT-MCR"), "{hsm_ids:?}");
    }

    #[tokio::test]
    async fn customer_360_resolves_audit_actor_names_and_diagnostics_humanizes_delivery_blocks() {
        use axum::http::Method;
        use bomcad_auth::AuthMode;
        use crate::v2::v2_router;

        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3490).expect("open V2State"),
        );
        let _admin = state
            .auth
            .register_user("dana@c360.example", "Dana Admin", "AdminPass!2026")
            .expect("register admin");
        let diane = state
            .auth
            .register_user("diane@c360.example", "Diane Accountant", "AcctPass!2026")
            .expect("register accountant");
        let shari = state
            .auth
            .register_user("shari@c360.example", "Shari Sales", "SalesPass!2026")
            .expect("register sales");
        let admin_sess = state
            .auth
            .authenticate_password("dana@c360.example", "AdminPass!2026")
            .expect("login admin");
        let admin_cookie = format!("bomcad_session={}", admin_sess.raw_token);
        let app = v2_router(state.clone());

        let (st_t, t_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Cookie", &admin_cookie)],
            Some(&json!({
                "slug": "mhc-c360",
                "legal_name": "Midwest Hydraulic Components Inc.",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_res}");

        state
            .auth
            .grant_membership(&diane.user_id, "mhc-c360", vec![Role::Accountant], vec![], vec![])
            .expect("grant accountant");
        state
            .auth
            .grant_membership(&shari.user_id, "mhc-c360", vec![Role::SalesRep], vec![], vec![])
            .expect("grant sales");

        let db = state
            .open_tenant_for_master("mhc-c360")
            .expect("open tenant db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "US-01",
            "company": "US01",
            "name": "Milwaukee Hydraulic Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-C360",
            "company": "US01",
            "code": "C360",
            "name": "Northstar Heavy Equipment",
            "delivery_block": "credit_blocked",
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            },
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-C360-01",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-C360",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "credit_hold",
            "lines": [{
                "line_no": 1,
                "item_id": "MHC-VALVE-900",
                "description": "Proportional Control Valve",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "400.00"
            }]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed records");

        let unknown_uuid = "01944b5e-1111-7000-8000-000000000099";
        let evs = vec![
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                &diane.user_id,
                SALES_WORKBENCH_WRITER_ID,
                "so",
                "SO-C360-01",
                "so.blocks_updated",
                json!({
                    "sales_order_id": "SO-C360-01",
                    "summary": "Credit block reviewed"
                }),
            ),
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                unknown_uuid,
                SALES_WORKBENCH_WRITER_ID,
                "so",
                "SO-C360-01",
                "so.note_added",
                json!({
                    "sales_order_id": "SO-C360-01",
                    "summary": "Orphaned actor note"
                }),
            ),
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                "Shari Chen",
                SALES_WORKBENCH_WRITER_ID,
                "so",
                "SO-C360-01",
                "so.note_resolved",
                json!({
                    "sales_order_id": "SO-C360-01",
                    "summary": "Follow-up completed"
                }),
            ),
        ];
        db.append(&evs).expect("append audit events");

        let shari_sess = state
            .auth
            .authenticate_password("shari@c360.example", "SalesPass!2026")
            .expect("login sales");
        let shari_cookie = format!("bomcad_session={}", shari_sess.raw_token);

        let (st_360, c360_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mhc-c360/sales/customers/CUST-C360/360",
            &[("Cookie", &shari_cookie)],
            None,
        )
        .await;
        assert_eq!(st_360, StatusCode::OK, "{c360_res}");
        let history = c360_res["data"]["credit_history"]
            .as_array()
            .expect("credit_history array");

        let diane_ev = history
            .iter()
            .find(|e| e["actor_id"] == diane.user_id)
            .expect("diane event");
        assert_eq!(diane_ev["actor_name"], "Diane Accountant");

        let orphan_ev = history
            .iter()
            .find(|e| e["actor_id"] == unknown_uuid)
            .expect("unknown uuid event");
        assert!(orphan_ev["actor_name"].is_null());

        let human_ev = history
            .iter()
            .find(|e| e["actor_id"] == "Shari Chen")
            .expect("human fallback event");
        assert_eq!(human_ev["actor_name"], "Shari Chen");

        // LocalSingleOwner resolution falls back to the configured owner display name.
        let local_state = V2State::open_in_temp(3491).expect("open local V2State");
        if let AuthMode::LocalSingleOwner {
            owner_user_id,
            owner_display_name,
            ..
        } = local_state.auth.mode()
        {
            assert_eq!(
                resolve_sales_actor_name(&local_state, None, owner_user_id),
                Some(owner_display_name.clone())
            );
        }

        let (st_diag, diag_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mhc-c360/sales/orders/SO-C360-01/diagnostics",
            &[("Cookie", &shari_cookie)],
            None,
        )
        .await;
        assert_eq!(st_diag, StatusCode::OK, "{diag_res}");
        let blockers = diag_res["data"]["blockers"]
            .as_array()
            .expect("blockers array");
        let order_del = blockers
            .iter()
            .find(|b| b["code"] == "ORDER_DELIVERY_BLOCK")
            .expect("ORDER_DELIVERY_BLOCK");
        let order_detail = order_del["detail"].as_str().expect("order detail");
        assert!(order_detail.contains("\"Credit Hold\""), "{order_detail}");
        assert!(!order_detail.contains("credit_hold"), "{order_detail}");

        let cust_del = blockers
            .iter()
            .find(|b| b["code"] == "CUSTOMER_DELIVERY_BLOCK")
            .expect("CUSTOMER_DELIVERY_BLOCK");
        let cust_detail = cust_del["detail"].as_str().expect("customer detail");
        assert!(cust_detail.contains("\"Credit Hold\""), "{cust_detail}");
        assert!(!cust_detail.contains("credit_blocked"), "{cust_detail}");
    }

    #[tokio::test]
    async fn split_line_tracks_cumulative_stock_and_child_backorder_inherits_holds() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3492).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "split-cumul-holds",
                "legal_name": "Cumulative Split Hydraulics LLC",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state
            .open_tenant_for_master("split-cumul-holds")
            .expect("open tenant db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Milwaukee Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-CUMUL",
            "company": "US01",
            "code": "CUMUL",
            "name": "Northstar Heavy Equipment",
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            },
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-VALVE-30",
            "company": "US01",
            "sku": "PART-VALVE-30",
            "name": "4-Way Hydraulic Valve",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "250.00"
        }))
        .expect("item");
        let so_cumul: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-CUMUL-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-CUMUL",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-VALVE-30",
                "description": "4-Way Hydraulic Valve",
                "qty_ordered": "30",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }))
        .expect("so_cumul");
        let so_held: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-HELD-2",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-CUMUL",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "engineering_hold",
            "billing_block": "pricing_hold",
            "credit_status": "blocked",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-VALVE-30",
                "description": "4-Way Hydraulic Valve",
                "qty_ordered": "30",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }))
        .expect("so_held");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &so_cumul)?;
            MasterStore::create(tx, &so_held)?;
            Ok(())
        })
        .expect("seed records");

        let (st_mvt, mvt_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-cumul-holds/ledger/movements",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "movement_type": "101",
                "plant": "P100",
                "part_id": "PART-VALVE-30",
                "qty": "14",
                "unit": "ea",
                "unit_cost": "100.00"
            })),
        )
        .await;
        assert_eq!(st_mvt, StatusCode::CREATED, "{mvt_res}");

        let (st_s1, s1) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-cumul-holds/sales/orders/SO-CUMUL-1/split-line",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "line_no": 1,
                "ship_now_qty": "14",
                "backorder_requested_date": "2026-07-05",
                "split_to_new_order": false
            })),
        )
        .await;
        assert_eq!(st_s1, StatusCode::OK, "{s1}");

        let avail = s1["data"]["diagnostics"]["line_availability"]
            .as_array()
            .expect("line_availability array");
        assert_eq!(avail.len(), 2);
        assert_eq!(avail[0]["line_no"], 1);
        assert_eq!(avail[0]["qty_open"], "14");
        assert_eq!(avail[0]["available"], "14");
        assert_eq!(avail[0]["shortfall"], "0");
        assert_eq!(avail[0]["status"], "available");
        assert_eq!(avail[1]["line_no"], 2);
        assert_eq!(avail[1]["qty_open"], "16");
        assert_eq!(avail[1]["available"], "0");
        assert_eq!(avail[1]["shortfall"], "16");
        assert_eq!(avail[1]["status"], "short");

        let blockers = s1["data"]["diagnostics"]["blockers"]
            .as_array()
            .expect("blockers array");
        let stock_blockers: Vec<&Value> = blockers
            .iter()
            .filter(|b| b["code"] == "STOCK_SHORTAGE" || b["code"] == "STOCK_PARTIAL_SHORTAGE")
            .collect();
        assert_eq!(stock_blockers.len(), 1, "{blockers:?}");
        assert_eq!(stock_blockers[0]["code"], "STOCK_SHORTAGE");
        assert_eq!(stock_blockers[0]["severity"], "error");
        let detail = stock_blockers[0]["detail"].as_str().expect("detail");
        assert!(detail.contains("Line 2"), "{detail}");
        let action = stock_blockers[0]["suggested_action"]
            .as_str()
            .expect("suggested_action");
        assert!(!action.contains("another plant"), "{action}");

        let (st_s2, s2) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-cumul-holds/sales/orders/SO-HELD-2/split-line",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "line_no": 1,
                "ship_now_qty": "14",
                "backorder_requested_date": "2026-07-05",
                "split_to_new_order": true
            })),
        )
        .await;
        assert_eq!(st_s2, StatusCode::OK, "{s2}");
        assert_eq!(s2["data"]["child_backorder_order"]["id"], "SO-HELD-2-BO1");
        assert_eq!(
            s2["data"]["child_backorder_order"]["delivery_block"],
            "engineering_hold"
        );
        assert_eq!(
            s2["data"]["child_backorder_order"]["billing_block"],
            "pricing_hold"
        );
        assert_eq!(
            s2["data"]["child_backorder_order"]["credit_status"],
            "blocked"
        );

        let persisted_child = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-HELD-2-BO1"))
            .expect("read child order")
            .expect("child order persisted");
        assert_eq!(
            persisted_child.data.delivery_block.as_deref(),
            Some("engineering_hold")
        );
        assert_eq!(
            persisted_child.data.billing_block.as_deref(),
            Some("pricing_hold")
        );
        assert_eq!(
            persisted_child.data.credit_status.as_deref(),
            Some("blocked")
        );
    }

    #[tokio::test]
    async fn split_line_transitions_fully_shipped_parent_syncs_event_store_and_excludes_synthetic_owner() {
        use axum::http::Method;
        use crate::v2::v2_router;

        let state = Arc::new(V2State::open_in_temp(3493).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "slug": "split-sync-owner",
                "legal_name": "Midwest Hydraulics Co.",
                "company_code": "US01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state
            .open_tenant_for_master("split-sync-owner")
            .expect("open tenant db");
        let company = CompanyCode::new("US01");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Milwaukee Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-SYNC",
            "company": "US01",
            "code": "SYNC1",
            "name": "Northstar Heavy Equipment",
            "credit_hold": true,
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            },
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item_a: ItemRecord = serde_json::from_value(json!({
            "id": "PART-A-100",
            "company": "US01",
            "sku": "PART-A-100",
            "name": "Hydraulic Valve A",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "250.00"
        }))
        .expect("item_a");
        let item_b: ItemRecord = serde_json::from_value(json!({
            "id": "PART-B-200",
            "company": "US01",
            "sku": "PART-B-200",
            "name": "Hydraulic Valve B Substitute",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "110.00",
            "default_sell_price": "275.00"
        }))
        .expect("item_b");
        let so_partial: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-PARTIAL-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-SYNC",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::PartiallyShipped,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-A-100",
                "description": "Hydraulic Valve A",
                "qty_ordered": "10",
                "qty_shipped": "5",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }))
        .expect("so_partial");
        let so_swap: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-SWAP-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-SYNC",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-A-100",
                "description": "Hydraulic Valve A",
                "qty_ordered": "4",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }))
        .expect("so_swap");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item_a)?;
            MasterStore::create(tx, &item_b)?;
            MasterStore::create(tx, &so_partial)?;
            MasterStore::create(tx, &so_swap)?;
            Ok(())
        })
        .expect("seed records");

        // Verify Finance blocker falls back to Credit & Finance Team instead of synthetic local owner.
        let (st_diag, diag) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/split-sync-owner/sales/orders/SO-SWAP-1/diagnostics",
            &[("Authorization", &owner_auth)],
            None,
        )
        .await;
        assert_eq!(st_diag, StatusCode::OK, "{diag}");
        let fin_blocker = diag["data"]["blockers"]
            .as_array()
            .expect("blockers")
            .iter()
            .find(|b| b["department"] == "Finance")
            .expect("finance blocker");
        assert_eq!(fin_blocker["owner_name"], "Credit & Finance Team");
        let fin_contact = fin_blocker["owner_contact"].as_str().unwrap_or("");
        assert!(!fin_contact.contains("@local.test"), "{fin_contact}");
        assert!(!fin_contact.contains("@local.bomcad"), "{fin_contact}");

        let synthetic_members = vec![
            TenantMemberView {
                user_id: "usr-local-1".to_string(),
                email: "owner@local.test".to_string(),
                display_name: "Workspace Owner".to_string(),
                is_active: true,
                created_at: "2026-06-01T00:00:00Z".to_string(),
                roles: vec![Role::Admin],
                allowed_companies: Vec::new(),
                allowed_plants: Vec::new(),
                is_local_owner: true,
            },
            TenantMemberView {
                user_id: "usr-local-2".to_string(),
                email: "owner@local.test".to_string(),
                display_name: "Workspace Owner".to_string(),
                is_active: true,
                created_at: "2026-06-01T00:00:00Z".to_string(),
                roles: vec![Role::Admin],
                allowed_companies: Vec::new(),
                allowed_plants: Vec::new(),
                is_local_owner: false,
            },
        ];
        let snap = DiagnosticsCompanySnapshot::load_with_members(&db, &company, synthetic_members)
            .expect("load snapshot");
        let (owner_name, owner_contact) = snap.default_owner("Finance");
        assert_eq!(owner_name, "Credit & Finance Team");
        assert!(owner_contact.as_deref() != Some("owner@local.test"));

        // Seed both orders in EventStore (with 5 shipped on SO-PARTIAL-1) to verify immediate sync.
        let sys_actor = bomcad_erp_core::Actor::system_admin("test-seeder");
        let ship_date = NaiveDate::from_ymd_opt(2026, 6, 12).unwrap();
        let mut policy = bomcad_ledger::LedgerPolicy::new(Currency::USD)
            .with_writer("test-seeder")
            .with_company_currency("US01", Currency::USD);
        policy.register_part(bomcad_ledger::PartValuationConfig::new(
            PartId::new("PART-A-100"),
            Unit::Ea,
            bomcad_ledger::ValuationMethod::Fifo,
            bomcad_ledger::InventoryClass::FinishedGoods,
            Currency::USD,
        ));
        bomcad_ledger::LedgerService::post_movement(
            db.as_ref(),
            &sys_actor,
            &policy,
            bomcad_ledger::MovementRequest::goods_receipt_po(
                "US01",
                "P100",
                "MAIN",
                PartId::new("PART-A-100"),
                Qty::each(20),
                Decimal::from(100),
                ship_date,
                "GR-SYNC-1",
            ),
        )
        .expect("receive PART-A-100");

        let mut ev_partial = bomcad_sales::SalesOrder::create(
            "SO-PARTIAL-1",
            company.clone(),
            PlantId::new("P100"),
            CustomerId::new("CUST-SYNC"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            ship_date,
            ship_date,
            vec![bomcad_sales::SalesOrderLine {
                line_no: 1,
                part_id: PartId::new("PART-A-100"),
                description: "Hydraulic Valve A".to_string(),
                ordered_qty: Decimal::from(10),
                allocated_qty: Decimal::from(10),
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                list_unit_price: Decimal::from(250),
                discount_pct: Decimal::ZERO,
                net_unit_price: Decimal::from(250),
                line_total: Decimal::from(2500),
                commodity_code: None,
                wbs_id: None,
                source_plant: Some(PlantId::new("P100")),
                fulfillment_path: None,
                promised_date: Some(ship_date),
            }],
            None,
            &sys_actor,
            db.as_ref(),
            "test-seeder",
        )
        .expect("create ev_partial");
        bomcad_sales::ship_sales_order(
            &mut ev_partial,
            bomcad_sales::ShipmentRequest {
                shipment_id: "SHP-P1".to_string(),
                ship_date,
                ship_from_plant: Some(PlantId::new("P100")),
                carrier: "Freight".to_string(),
                tracking_no: None,
                lines: vec![bomcad_sales::ShipmentLineInput {
                    so_line_no: 1,
                    quantity: Decimal::from(5),
                    storage_location: bomcad_erp_core::StorageLocation::new("MAIN"),
                    lot_id: None,
                    serial_nos: Vec::new(),
                    source_bucket: None,
                    consume_reservation: false,
                }],
            },
            &policy,
            &sys_actor,
            db.as_ref(),
            "test-seeder",
        )
        .expect("ship 5 of 10");

        bomcad_sales::SalesOrder::create(
            "SO-SWAP-1",
            company.clone(),
            PlantId::new("P100"),
            CustomerId::new("CUST-SYNC"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            ship_date,
            ship_date,
            vec![bomcad_sales::SalesOrderLine {
                line_no: 1,
                part_id: PartId::new("PART-A-100"),
                description: "Hydraulic Valve A".to_string(),
                ordered_qty: Decimal::from(4),
                allocated_qty: Decimal::from(4),
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                list_unit_price: Decimal::from(250),
                discount_pct: Decimal::ZERO,
                net_unit_price: Decimal::from(250),
                line_total: Decimal::from(1000),
                commodity_code: None,
                wbs_id: None,
                source_plant: Some(PlantId::new("P100")),
                fulfillment_path: None,
                promised_date: Some(ship_date),
            }],
            None,
            &sys_actor,
            db.as_ref(),
            "test-seeder",
        )
        .expect("create ev_swap");

        // Split remaining 5 unshipped units off SO-PARTIAL-1 into -BO1.
        let (st_sp, sp_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-sync-owner/sales/orders/SO-PARTIAL-1/split-line",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "line_no": 1,
                "ship_now_qty": "5",
                "split_to_new_order": true
            })),
        )
        .await;
        assert_eq!(st_sp, StatusCode::OK, "{sp_res}");
        assert_eq!(sp_res["data"]["sales_order"]["status"], "shipped");
        assert_eq!(sp_res["data"]["child_backorder_order"]["id"], "SO-PARTIAL-1-BO1");
        assert_eq!(
            sp_res["data"]["split_summary"]["parent_status_transitioned_to_shipped"],
            true
        );

        let persisted_parent = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-PARTIAL-1"))
            .expect("read parent")
            .expect("parent exists")
            .data;
        assert_eq!(persisted_parent.status, SalesOrderStatus::Shipped);

        let replayed_parent = bomcad_sales::SalesOrder::replay_from_store_for_company(
            db.as_ref(),
            &company,
            "SO-PARTIAL-1",
        )
        .expect("replay parent from EventStore");
        assert_eq!(replayed_parent.status, bomcad_sales::SalesOrderStatus::Shipped);
        assert_eq!(replayed_parent.lines[0].ordered_qty, Decimal::from(5));
        assert_eq!(replayed_parent.lines[0].shipped_qty, Decimal::from(5));

        // Swap SKU on SO-SWAP-1 and verify EventStore syncs immediately.
        let (st_sw, sw_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/split-sync-owner/sales/orders/SO-SWAP-1/lines/1/swap-sku",
            &[("Authorization", &owner_auth)],
            Some(&json!({
                "substitute_item_id": "PART-B-200",
                "reason": "Direct substitute"
            })),
        )
        .await;
        assert_eq!(st_sw, StatusCode::OK, "{sw_res}");
        let replayed_swap = bomcad_sales::SalesOrder::replay_from_store_for_company(
            db.as_ref(),
            &company,
            "SO-SWAP-1",
        )
        .expect("replay swapped order from EventStore");
        assert_eq!(replayed_swap.lines[0].part_id, PartId::new("PART-B-200"));
        assert_eq!(replayed_swap.lines[0].allocated_qty, Decimal::ZERO);
        assert_eq!(replayed_swap.lines[0].net_unit_price, Decimal::from(275));
    }
}
