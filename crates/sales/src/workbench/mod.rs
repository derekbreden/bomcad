//! Sales workbench and 3D variant configurator domain services.
//!
//! Covers product family authoring and live 3D configuration, sales order diagnostics and
//! readiness checks, credit and block release workflows, order rescue operations, cross-department
//! notes and escalations, B2B customer 360 summaries, multi-plant ATP/CTP, and tiered price lists.

pub mod atp;
pub mod blocks;
pub mod configurator;
pub mod custom_families;
pub mod customer_360;
pub mod diagnostics;
pub mod notes;
pub mod pricing;
mod production;
pub mod rescue;
mod supply;

use std::path::Path;
use std::str::FromStr;

use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, CustomerId, ErpError, Money, PartyTaxInfo,
    Permission, PlantId, Role,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ListQuery, MasterEntity, MasterStore, PostalAddress,
    SalesOrderLineRecord, SalesOrderNoteRecord, SalesOrderRecord, SalesOrderStatus, StoredEntity,
    has_master_schema,
};
use bomcad_ops::WorkCenterKind;
use bomcad_platform_db::{DocumentRow, TenantDb};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use thiserror::Error;

use crate::master::{CustomerMaster, CustomerTier};

pub use atp::{
    SalesAtpRequest, StageRescueStoOutcome, StageRescueStoRequest, evaluate_sales_atp, evaluate_sales_atp_on,
    stage_rescue_sto,
};
pub use blocks::{
    BlocksUpdateOutcome, PricingApprovalOutcome, RequestPricingApprovalRequest,
    UpdateSalesOrderBlocksRequest, request_pricing_approval, update_sales_order_blocks,
};
pub use configurator::{
    ComponentAtpLine, ComponentPlantStock, ConfiguratorComponentAtp, ConfiguratorDomainsRequest,
    ConfiguratorFamiliesQuery, ConfigureVariantRequest, FlattenedPrunedOption,
    configure_variant, evaluate_domains, list_families,
};
pub use custom_families::{
    CustomFamilyMutationOutcome, create_custom_family, delete_custom_family, get_custom_family,
    list_custom_families, update_custom_family,
};
pub use customer_360::get_customer_360;
pub use diagnostics::{
    SalesOrderBlocker, SalesOrderCustomerSummary, SalesOrderDiagnosticsResult,
    SalesOrderLineAvailability, evaluate_sales_order_diagnostics,
    evaluate_sales_order_diagnostics_with_members, get_sales_order_diagnostics,
    get_sales_orders_readiness_summary,
};
pub use notes::{
    AddSalesOrderNoteRequest, NoteMutationOutcome, PatchSalesOrderNoteRequest,
    ResolveSalesOrderNoteRequest, SalesEscalationQueueItem, SalesEscalationsQuery,
    add_sales_order_note, list_sales_escalations, patch_sales_order_note, resolve_sales_order_note,
};
pub use pricing::{
    DiscountRuleInput, PriceListUpsertOutcome, PriceLookupRequest, UpsertPriceListRequest,
    list_price_lists, lookup_price, upsert_price_list,
};
pub use rescue::{
    OverrideSalesOrderLinePlantRequest, PlantOverrideOutcome, ReconfigureLineOutcome,
    ReconfigureSalesOrderLineRequest, SplitLineOutcome, SplitSalesOrderLineRequest,
    SwapSalesOrderLineSkuRequest, SwapSkuOutcome, override_sales_order_line_plant,
    reconfigure_sales_order_line, split_sales_order_line, swap_sales_order_line_sku,
    sync_sales_order_lines_to_event_store,
};

pub const SALES_WORKBENCH_WRITER_ID: &str = "sales-workbench";

pub const PERMS_CONFIGURE_QUOTE: &[Permission] = &[Permission::ConfigureQuote];

pub const PERMS_CUSTOM_FAMILY_WRITE: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::Admin,
];

pub const PERMS_ORDER_RESCUE_WRITE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

pub const PERMS_RECONFIGURE_WRITE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ConfigureQuote,
    Permission::Admin,
];

pub const PERMS_PRICE_LIST_WRITE: &[Permission] = &[
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
    Permission::Admin,
];

/// Error returned by sales workbench and configurator service operations.
#[derive(Debug, Error)]
pub enum WorkbenchError {
    #[error("{0}")]
    Validation(String),
    #[error("{message}")]
    ValidationWithDetails { message: String, details: Value },
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type WorkbenchResult<T> = Result<T, WorkbenchError>;

/// Metadata for a proposal staged by a sales workbench approval workflow.
#[derive(Debug, Clone)]
pub struct StagedProposalSummary {
    pub id: String,
    pub area: String,
    pub kind: String,
    pub company: String,
    pub status: String,
    pub proposal_json: Value,
    pub verification_json: Value,
    pub deep_link_json: Value,
}

/// Summary row for an open customer AR invoice from Books.
#[derive(Debug, Clone)]
pub struct BooksCustomerInvoiceRow {
    pub invoice_id: String,
    pub customer_id: String,
    pub customer_name: String,
    pub date: NaiveDate,
    pub due_date: NaiveDate,
    pub subtotal: Decimal,
    pub tax_amount: Decimal,
    pub grand_total: Decimal,
    pub open_amount: Decimal,
    pub status: String,
    pub days_past_due: i64,
    pub customer_po: Option<String>,
}

/// Request payload passed to [`SalesWorkbenchHooks::stage_proposal`].
#[derive(Debug, Clone)]
pub struct SalesProposalStageInput {
    pub area: WorkspaceArea,
    pub kind: String,
    pub company: CompanyCode,
    pub plant: Option<PlantId>,
    pub title: String,
    pub summary: String,
    pub source: ProposalSource,
    pub required_roles: Vec<Role>,
    pub payload: Value,
    pub tenant_slug: String,
}

/// Integration bridge allowing sales workbench operations to stage governed proposals and read
/// Books AR invoices without introducing circular crate dependencies.
pub trait SalesWorkbenchHooks: Send + Sync {
    fn stage_proposal(
        &self,
        db: &TenantDb,
        actor: &Actor,
        input: SalesProposalStageInput,
    ) -> WorkbenchResult<StagedProposalSummary>;

    fn list_customer_ar_invoices(
        &self,
        db: &std::sync::Arc<TenantDb>,
        tenant_slug: &str,
        tenant_dir: &Path,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> Vec<BooksCustomerInvoiceRow>;
}

/// Tenant member profile used to assign real owner names and emails to order blockers.
#[derive(Debug, Clone)]
pub struct WorkbenchMember {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub roles: Vec<Role>,
    pub allowed_companies: Vec<CompanyCode>,
    pub is_active: bool,
    pub is_local_owner: bool,
}

/// Caller identity metadata passed into workbench operations.
#[derive(Debug, Clone)]
pub struct WorkbenchCaller<'a> {
    pub actor: &'a Actor,
    pub display_name: &'a str,
    pub is_agent: bool,
}

impl<'a> WorkbenchCaller<'a> {
    pub fn display_label(&self) -> String {
        let name = self.display_name.trim();
        if !name.is_empty() {
            name.to_string()
        } else {
            self.actor.id.clone()
        }
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct CompanyQuery {
    #[serde(default)]
    pub company: Option<String>,
}

pub(crate) fn default_true_bool() -> bool {
    true
}

/// Distinguishes omitted JSON keys (`None`), explicit `null` (`Some(None)`), and strings (`Some(Some(s))`).
pub fn deserialize_tri_state_opt_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

pub(crate) fn normalize_opt_text(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn parse_optional_date(
    raw: Option<&str>,
    field: &str,
) -> WorkbenchResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                WorkbenchError::Validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

pub fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> WorkbenchResult<CompanyCode> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(raw));
    }
    if actor.allowed_companies.len() == 1 {
        return Ok(actor.allowed_companies[0].clone());
    }
    let stored = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(Vec::new());
            }
            let page = MasterStore::list::<CompanyRecord>(
                conn,
                &ListQuery {
                    include_archived: false,
                    limit: Some(16),
                    ..Default::default()
                },
            )?;
            Ok(page.items)
        })
        .unwrap_or_default();
    if let Some(rec) = stored.into_iter().find(|c| {
        actor.allowed_companies.is_empty()
            || actor
                .allowed_companies
                .iter()
                .any(|allowed| allowed == &c.data.company_code)
    }) {
        return Ok(rec.data.company_code);
    }
    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }
    Ok(CompanyCode::new("US01"))
}

pub(crate) fn check_permission(
    actor: &Actor,
    permission: Permission,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> WorkbenchResult<()> {
    Authorizer::check(actor, permission, company, plant).map_err(|err| match err {
        ErpError::Unauthorized { .. } => WorkbenchError::Forbidden(err.to_string()),
        other => WorkbenchError::Erp(other),
    })
}

pub(crate) fn check_any_permission(
    actor: &Actor,
    permissions: &[Permission],
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> WorkbenchResult<()> {
    Authorizer::check_any(actor, permissions, company, plant).map_err(|err| match err {
        ErpError::Unauthorized { .. } => WorkbenchError::Forbidden(err.to_string()),
        other => WorkbenchError::Erp(other),
    })
}

pub(crate) fn ensure_human_actor(caller: &WorkbenchCaller<'_>, context: &str) -> WorkbenchResult<()> {
    if caller.is_agent
        || caller.actor.roles.is_empty()
        || caller.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        return Err(WorkbenchError::Forbidden(format!(
            "automated agents cannot {context}; human authorization is required"
        )));
    }
    Ok(())
}

pub(crate) fn ensure_line_config_object(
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
        _ => unreachable!("line.configuration_json initialized as an object"),
    }
}

pub(crate) fn effective_line_plant(
    order: &SalesOrderRecord,
    line: &SalesOrderLineRecord,
) -> PlantId {
    line.configuration_json
        .as_ref()
        .and_then(|v| v.get("fulfillment_plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .unwrap_or_else(|| order.plant_id.clone())
}

pub(crate) fn default_owner_role(department: &str) -> String {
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

pub(crate) fn append_so_audit_note(
    db: &TenantDb,
    company: &CompanyCode,
    order: &mut SalesOrderRecord,
    caller: &WorkbenchCaller<'_>,
    department: &str,
    body: String,
) -> WorkbenchResult<SalesOrderNoteRecord> {
    let note_seq = db.next_sequence(&format!("NOTE-{}", company.as_str()))?;
    let note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: caller.display_label(),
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

pub(crate) fn list_all_master_stored<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
    include_archived: bool,
) -> WorkbenchResult<Vec<StoredEntity<T>>> {
    db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(Vec::new());
        }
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
    .map_err(WorkbenchError::Erp)
}

pub(crate) fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> WorkbenchResult<Vec<T>> {
    Ok(list_all_master_stored::<T>(db, company, false)?
        .into_iter()
        .map(|s| s.data)
        .collect())
}

pub(crate) fn load_sales_order_for_company(
    db: &TenantDb,
    company: &CompanyCode,
    so_id: &str,
) -> WorkbenchResult<StoredEntity<SalesOrderRecord>> {
    let stored = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<SalesOrderRecord>(conn, so_id)
        })?
        .ok_or_else(|| WorkbenchError::NotFound(format!("sales order '{so_id}' not found")))?;
    if &stored.data.company != company {
        return Err(WorkbenchError::NotFound(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    if stored.status.eq_ignore_ascii_case("archived") {
        return Err(WorkbenchError::NotFound(format!(
            "sales order '{so_id}' is archived"
        )));
    }
    Ok(stored)
}

pub(crate) fn load_customer_for_order(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &CustomerId,
) -> WorkbenchResult<Option<CustomerRecord>> {
    db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        if let Some(stored) = MasterStore::get::<CustomerRecord>(conn, customer_id.as_str())?
            && &stored.data.company == company
        {
            return Ok(Some(stored.data));
        }
        if let Some(stored) = MasterStore::get_by_code::<CustomerRecord>(
            conn,
            company.as_str(),
            customer_id.as_str(),
        )? {
            return Ok(Some(stored.data));
        }
        Ok(None)
    })
    .map_err(WorkbenchError::Erp)
}

pub(crate) fn is_address_populated(addr: Option<&PostalAddress>) -> bool {
    let Some(a) = addr else {
        return false;
    };
    !a.street.trim().is_empty() || !a.city.trim().is_empty()
}

pub(crate) fn is_open_sales_order_status(status: SalesOrderStatus) -> bool {
    !matches!(
        status,
        SalesOrderStatus::Closed
            | SalesOrderStatus::Cancelled
            | SalesOrderStatus::Invoiced
            | SalesOrderStatus::Shipped
    )
}

pub(crate) fn ensure_sales_order_editable(
    so: &SalesOrderRecord,
    action: &str,
) -> WorkbenchResult<()> {
    if !is_open_sales_order_status(so.status) {
        return Err(WorkbenchError::Validation(format!(
            "Cannot {action} on sales order '{}' because its status is '{}'.",
            so.id,
            so.status.as_str()
        )));
    }
    Ok(())
}

pub(crate) fn sales_order_open_value(order: &SalesOrderRecord) -> Decimal {
    order
        .lines
        .iter()
        .map(|l| {
            let open_qty = (l.qty_ordered - l.qty_shipped).max(Decimal::ZERO);
            (open_qty * l.unit_price).round_dp(2)
        })
        .sum()
}

pub(crate) fn sales_order_total_value(order: &SalesOrderRecord) -> Decimal {
    order
        .lines
        .iter()
        .map(|l| (l.qty_ordered * l.unit_price).round_dp(2))
        .sum()
}

pub(crate) fn resolved_payer_id(order: &SalesOrderRecord) -> CustomerId {
    order
        .partners
        .as_ref()
        .and_then(|p| p.payer_customer_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CustomerId::new)
        .unwrap_or_else(|| order.customer_id.clone())
}

pub(crate) fn document_matches_customer(
    doc: &DocumentRow,
    cust_id: &str,
    cust_code: Option<&str>,
    cust_name: Option<&str>,
) -> bool {
    if let Some(ref pid) = doc.party_id
        && (pid.eq_ignore_ascii_case(cust_id)
            || cust_code.is_some_and(|code| pid.eq_ignore_ascii_case(code))
            || cust_name.is_some_and(|name| pid.eq_ignore_ascii_case(name)))
    {
        return true;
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

pub(crate) fn is_credit_note_doc(doc: &DocumentRow) -> bool {
    serde_json::from_str::<Value>(&doc.payload_json)
        .ok()
        .and_then(|v| {
            v.get("kind")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .is_some_and(|k| matches!(k.as_str(), "credit_note" | "creditnote" | "credit_memo"))
}

pub(crate) fn unapplied_credit_from_doc(doc: &DocumentRow) -> Decimal {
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

pub(crate) fn open_ar_from_documents(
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

pub(crate) fn parse_customer_tier(raw: Option<&str>) -> CustomerTier {
    raw.map(CustomerTier::parse)
        .unwrap_or(CustomerTier::Standard)
        .canonical()
}

pub(crate) fn default_company_currency(db: &TenantDb, company: &CompanyCode) -> Currency {
    db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        Ok(
            MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency),
        )
    })
    .ok()
    .flatten()
    .unwrap_or(Currency::USD)
}

pub(crate) fn customer_master_adapter(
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
        payment_terms: bomcad_docs_pdf::payment_terms_label(
            customer.map(|c| c.payment_terms_days).unwrap_or(30),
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

pub(crate) fn infer_wc_kind(name: &str) -> WorkCenterKind {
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

pub(crate) fn format_currency_amount(amount: Decimal, currency: &str) -> String {
    let rounded = amount.round_dp(2);
    let negative = rounded.is_sign_negative() && !rounded.is_zero();
    let abs_str = format!("{:.2}", rounded.abs());
    let (int_part, frac_part) = abs_str.split_once('.').unwrap_or((&abs_str, "00"));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (int_part.len() - idx).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let sign = if negative { "-" } else { "" };
    let code = currency.trim().to_ascii_uppercase();
    match code.as_str() {
        "USD" => format!("{sign}${grouped}.{frac_part}"),
        "EUR" => format!("{sign}\u{20ac}{grouped}.{frac_part}"),
        "GBP" => format!("{sign}\u{00a3}{grouped}.{frac_part}"),
        "CAD" => format!("{sign}CA${grouped}.{frac_part}"),
        other if !other.is_empty() => format!("{sign}{grouped}.{frac_part} {other}"),
        _ => format!("{sign}{grouped}.{frac_part}"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn price_list_write_requires_finance_or_admin_while_lookup_stays_open_for_sales_rep() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let sales_rep = Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        };
        let accountant = Actor {
            id: "carlos".to_string(),
            display_name: "Carlos Accountant".to_string(),
            roles: vec![Role::Accountant],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        };
        let req = UpsertPriceListRequest {
            company: Some("US01".to_string()),
            id: "PL-2026".to_string(),
            name: "Standard 2026".to_string(),
            currency: Some("USD".to_string()),
            valid_from: None,
            valid_to: None,
            entries: json!([{
                "part_id": "PART-01",
                "base_unit_price": "200.00",
                "max_discount_pct": "15"
            }]),
            discount_rules: Vec::new(),
        };

        let rep_caller = WorkbenchCaller {
            actor: &sales_rep,
            display_name: "Shari Sales",
            is_agent: false,
        };
        let err = upsert_price_list(&db, &rep_caller, req.clone())
            .expect_err("sales rep cannot modify price lists");
        assert!(matches!(err, WorkbenchError::Forbidden(_)), "{err:?}");

        let acct_caller = WorkbenchCaller {
            actor: &accountant,
            display_name: "Carlos Accountant",
            is_agent: false,
        };
        let ok = upsert_price_list(&db, &acct_caller, req).expect("accountant can upsert list");
        assert_eq!(ok.payload["price_list"]["id"], "PL-2026");

        let lists = list_price_lists(&db, &rep_caller, Some("US01"))
            .expect("sales rep can list price lists");
        assert_eq!(lists["count"], 1);

        let lookup = lookup_price(
            &db,
            &rep_caller,
            PriceLookupRequest {
                company: Some("US01".to_string()),
                customer_id: None,
                part_id: "PART-01".to_string(),
                qty: Decimal::ONE,
                proposed_unit_price: Some(Decimal::from(150)),
                price_list_id: Some("PL-2026".to_string()),
                as_of: None,
            },
        )
        .expect("sales rep can perform price lookup");
        assert_eq!(lookup["below_margin_floor"], true);
    }

    #[test]
    fn custom_family_write_excludes_configure_quote_and_requires_engineer_or_admin() {
        assert!(!PERMS_CUSTOM_FAMILY_WRITE.contains(&Permission::ConfigureQuote));
        assert!(PERMS_CUSTOM_FAMILY_WRITE.contains(&Permission::EditEngineeringMaster));
        assert!(PERMS_CUSTOM_FAMILY_WRITE.contains(&Permission::Admin));

        let company = CompanyCode::new("US01");
        let sales_rep = Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![company.clone()],
            allowed_plants: Vec::new(),
        };
        let engineer = Actor {
            id: "elena".to_string(),
            display_name: "Elena Engineer".to_string(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: Vec::new(),
        };
        let admin = Actor::system_admin("admin-1");

        assert!(matches!(
            check_any_permission(&sales_rep, PERMS_CUSTOM_FAMILY_WRITE, &company, None),
            Err(WorkbenchError::Forbidden(_))
        ));
        assert!(check_any_permission(&engineer, PERMS_CUSTOM_FAMILY_WRITE, &company, None).is_ok());
        assert!(check_any_permission(&admin, PERMS_CUSTOM_FAMILY_WRITE, &company, None).is_ok());
        assert!(check_any_permission(&sales_rep, PERMS_CONFIGURE_QUOTE, &company, None).is_ok());
    }

    #[test]
    fn archived_sales_orders_and_archived_or_blocked_substitute_skus_are_rejected() {
        use bomcad_erp_core::Unit;
        use bomcad_master::{EntityKind, ItemRecord};

        use crate::orders_service::fulfillment::{ShipSalesOrderRequest, ship_order};
        use crate::orders_service::{
            SalesOrdersCaller, SalesOrdersError, ensure_so_in_event_store,
            lookup_so_scope_readonly,
        };

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let company = CompanyCode::new("US01");
        let admin = Actor::system_admin("admin-1");

        let archived_so: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-ARCH-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-ORIG",
                "description": "Valve",
                "qty_ordered": "5",
                "qty_shipped": "0",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("archived order");
        let active_so: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-SWAP-GUARD-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-ORIG",
                "description": "Valve",
                "qty_ordered": "5",
                "qty_shipped": "0",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("active order");
        let archived_item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-ARCH",
            "company": "US01",
            "sku": "SKU-ARCH",
            "name": "Archived Valve",
            "kind": "purchased",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "40.000000",
            "default_sell_price": "95.00"
        }))
        .expect("archived item");
        let blocked_item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-BLOCKED",
            "company": "US01",
            "sku": "SKU-BLK",
            "name": "Blocked Valve",
            "kind": "purchased",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "40.000000",
            "default_sell_price": "95.00",
            "material_status": "04"
        }))
        .expect("blocked item");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let arch_so_stored = MasterStore::create(tx, &archived_so)?;
            MasterStore::archive(tx, EntityKind::SalesOrder, "SO-ARCH-1", arch_so_stored.version)?;
            MasterStore::create(tx, &active_so)?;
            let arch_item_stored = MasterStore::create(tx, &archived_item)?;
            MasterStore::archive(tx, EntityKind::Item, "PART-ARCH", arch_item_stored.version)?;
            MasterStore::create(tx, &blocked_item)?;
            Ok(())
        })
        .expect("seed archived records");

        let wb_err = load_sales_order_for_company(&db, &company, "SO-ARCH-1")
            .expect_err("archived SO cannot be loaded");
        assert!(matches!(wb_err, WorkbenchError::NotFound(_)), "{wb_err:?}");

        let scope_err = lookup_so_scope_readonly(&db, &company, "SO-ARCH-1")
            .expect_err("archived SO fails readonly scope lookup");
        assert!(
            matches!(scope_err, SalesOrdersError::NotFound(_)),
            "{scope_err:?}"
        );

        let sync_err = ensure_so_in_event_store(&db, &db, &admin, &company, "SO-ARCH-1")
            .expect_err("archived SO fails event store hydration");
        assert!(
            matches!(sync_err, SalesOrdersError::NotFound(_)),
            "{sync_err:?}"
        );

        let ship_err = ship_order(
            &db,
            SalesOrdersCaller {
                actor: &admin,
                is_agent: false,
            },
            "SO-ARCH-1",
            ShipSalesOrderRequest {
                company: Some("US01".to_string()),
                shipment_id: None,
                posting_date: None,
                storage_location: None,
                carrier: None,
                tracking_no: None,
                lines: Vec::new(),
            },
        )
        .expect_err("archived SO cannot be shipped");
        assert!(
            matches!(ship_err, SalesOrdersError::NotFound(_)),
            "{ship_err:?}"
        );

        let wb_caller = WorkbenchCaller {
            actor: &admin,
            display_name: "Admin",
            is_agent: false,
        };
        let arch_swap_err = swap_sales_order_line_sku(
            &db,
            &wb_caller,
            "SO-SWAP-GUARD-1",
            1,
            SwapSalesOrderLineSkuRequest {
                company: Some("US01".to_string()),
                substitute_item_id: "PART-ARCH".to_string(),
                unit_price: None,
                description: None,
                reason: Some("Try archived SKU".to_string()),
            },
            Vec::new(),
        )
        .expect_err("archived substitute SKU must be rejected");
        assert!(
            matches!(arch_swap_err, WorkbenchError::Validation(ref m) if m.contains("archived")),
            "{arch_swap_err:?}"
        );

        let blocked_swap_err = swap_sales_order_line_sku(
            &db,
            &wb_caller,
            "SO-SWAP-GUARD-1",
            1,
            SwapSalesOrderLineSkuRequest {
                company: Some("US01".to_string()),
                substitute_item_id: "PART-BLOCKED".to_string(),
                unit_price: None,
                description: None,
                reason: Some("Try MMSTA 04 SKU".to_string()),
            },
            Vec::new(),
        )
        .expect_err("sales-blocked substitute SKU must be rejected");
        assert!(
            matches!(blocked_swap_err, WorkbenchError::Validation(ref m) if m.contains("sales-blocked")),
            "{blocked_swap_err:?}"
        );
    }

    #[test]
    fn format_currency_amount_formats_symbols_and_thousands_separators() {
        let dec = |s: &str| Decimal::from_str(s).expect("valid decimal");
        assert_eq!(format_currency_amount(dec("17700.00"), "USD"), "$17,700.00");
        assert_eq!(format_currency_amount(dec("-1234.50"), "USD"), "-$1,234.50");
        assert_eq!(format_currency_amount(dec("950"), "EUR"), "€950.00");
        assert_eq!(format_currency_amount(dec("42.1"), "GBP"), "£42.10");
        assert_eq!(format_currency_amount(dec("17700"), "CAD"), "CA$17,700.00");
        assert_eq!(format_currency_amount(dec("1250"), "CHF"), "1,250.00 CHF");
        assert_eq!(format_currency_amount(dec("-1250"), "CHF"), "-1,250.00 CHF");
        assert_eq!(format_currency_amount(dec("-0.001"), "USD"), "$0.00");
        assert_eq!(
            format_currency_amount(dec("1000000"), " usd "),
            "$1,000,000.00"
        );
    }

    #[test]
    fn credit_blocker_diagnostics_format_currency_amounts() {
        use bomcad_erp_core::Unit;

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-FMT",
            "company": "US01",
            "code": "FMT1",
            "name": "Redwood Pumps Inc.",
            "credit_limit": "10000.00"
        }))
        .expect("customer");
        let blocked_order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-FMT-BLK",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-FMT",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "credit_status": "blocked",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-PUMP",
                "description": "Pump Assembly",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "17700.00"
            }]
        }))
        .expect("blocked order");
        let over_limit_order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-FMT-LIM",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-FMT",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-PUMP",
                "description": "Pump Assembly",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "17700.00"
            }]
        }))
        .expect("over-limit order");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &blocked_order)?;
            Ok(())
        })
        .expect("seed blocked order");

        let blocked_diag =
            evaluate_sales_order_diagnostics(&db, "US01", &blocked_order).expect("blocked diag");
        let credit_blocked = blocked_diag
            .blockers
            .iter()
            .find(|b| b.code == "CREDIT_BLOCKED")
            .expect("CREDIT_BLOCKED");
        assert!(
            credit_blocked.detail.contains("$17,700.00"),
            "{}",
            credit_blocked.detail
        );
        assert!(
            !credit_blocked.detail.contains("17700.00 USD"),
            "{}",
            credit_blocked.detail
        );

        let limit_diag = evaluate_sales_order_diagnostics(&db, "US01", &over_limit_order)
            .expect("over-limit diag");
        let over_limit = limit_diag
            .blockers
            .iter()
            .find(|b| b.code == "CREDIT_LIMIT_EXCEEDED")
            .expect("CREDIT_LIMIT_EXCEEDED");
        assert!(over_limit.detail.contains("$17,700.00"), "{}", over_limit.detail);
        assert!(over_limit.detail.contains("$10,000.00"), "{}", over_limit.detail);
        assert!(
            !over_limit.detail.contains("17700.00 USD"),
            "{}",
            over_limit.detail
        );
    }
}
