//! Single-source-of-truth sales order diagnostics and batch readiness evaluation.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{CompanyCode, CustomerId, EventFilter, EventStore, Permission, Role};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    CompanyRecord, CustomerRecord, EcoRecord, ItemKind, ItemRecord, MasterStore,
    SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus, StoredEntity, has_master_schema,
};
use bomcad_platform_db::{DocumentRow, TenantDb};
use chrono::{NaiveDate, Utc};
use super::production::{ExpectedReceipt, awaiting_production_until, stock_issue};
use super::supply::{OrderCoverage, Supply};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Value, json};

use crate::master::{PriceList, SalesMasterCatalog};
use crate::workbench::{
    WorkbenchCaller, WorkbenchError, WorkbenchMember, WorkbenchResult, check_permission,
    default_owner_role, effective_line_plant, is_address_populated, is_open_sales_order_status,
    list_all_master, list_all_master_stored, load_sales_order_for_company, open_ar_from_documents,
    resolve_company_code, resolved_payer_id, sales_order_open_value, sales_order_total_value,
};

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
    pub this_order_open_value: String,
    pub other_open_so_backlog: String,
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
    #[serde(with = "rust_decimal::serde::str")]
    pub available: Decimal,
    pub shortfall: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub short_by_date: Decimal,
    pub expected_receipts: Vec<ExpectedReceipt>,
    pub status: String,
    pub is_configured_mto: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesOrderBlocker {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_request: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_no: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<NaiveDate>,
    pub code: String,
    pub severity: String,
    pub department: String,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup: Option<crate::orders_service::pickup::PickupOffer>,
    pub company: String,
    pub order: SalesOrderRecord,
    pub customer: SalesOrderCustomerSummary,
    pub line_availability: Vec<SalesOrderLineAvailability>,
    pub blockers: Vec<SalesOrderBlocker>,
    pub awaiting_production_until: Option<NaiveDate>,
    pub price_pending: bool,
    pub can_ship: bool,
    pub can_release: bool,
    pub error_count: usize,
    pub warning_count: usize,
}

struct DiagnosticsCompanySnapshot {
    company: CompanyCode,
    company_contact: Option<String>,
    members: Vec<WorkbenchMember>,
    ledger: StockLedger,
    ecos: Vec<EcoRecord>,
    customers_by_id: BTreeMap<String, CustomerRecord>,
    customers_by_code: BTreeMap<String, CustomerRecord>,
    items_by_id: BTreeMap<String, StoredEntity<ItemRecord>>,
    items_by_sku: BTreeMap<String, StoredEntity<ItemRecord>>,
    all_orders: Vec<SalesOrderRecord>,
    coverage: OrderCoverage,
    visits: BTreeMap<String, BTreeMap<u32, bomcad_books::RouteVisit>>,
    invoice_docs: Vec<DocumentRow>,
    price_catalog: SalesMasterCatalog,
    pricing_approved_lines: BTreeMap<(String, u32, String), (Decimal, Value)>,
    pending_prices: BTreeMap<String, Value>,
}

impl DiagnosticsCompanySnapshot {
    fn load(
        db: &TenantDb,
        company: &CompanyCode,
        members: Vec<WorkbenchMember>,
        preview: Option<&SalesOrderRecord>,
    ) -> WorkbenchResult<Self> {
        let company_contact = db
            .with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                    .and_then(|s| s.data.email))
            })
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());

        let ledger = StockLedger::project(db, company)?;
        let ecos: Vec<EcoRecord> = db
            .with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(Vec::new());
                }
                MasterStore::list_ecos(conn, company.as_str())
            })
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
        let work_orders = list_all_master(db, company)?;
        let coverage = Supply::new(&ledger, &work_orders, Vec::new(), Utc::now().date_naive())
            .for_orders(&all_orders, preview);
        let invoice_docs = db
            .query_documents(company, Some("invoice"), None)
            .unwrap_or_default();
        let price_catalog =
            SalesMasterCatalog::rebuild_from_store(db, Some(company)).unwrap_or_default();
        let mut pricing_approved_lines = BTreeMap::new();
        for ev in db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("so".to_string()),
                event_type: Some("so.pricing_approved".to_string()),
                ..Default::default()
            })
            .unwrap_or_default()
        {
            let order_id = ev
                .payload
                .get("sales_order_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ev.aggregate_id.trim());
            if order_id.is_empty() {
                continue;
            }
            let line_no = ev
                .payload
                .get("line_no")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let item_id = ev
                .payload
                .get("item_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let unit_price = ev.payload.get("approved_unit_price").and_then(|v| match v {
                Value::String(s) => s.trim().parse::<Decimal>().ok(),
                Value::Number(n) => n.to_string().parse::<Decimal>().ok(),
                _ => None,
            });
            if let (Some(ln), Some(item), Some(price)) = (line_no, item_id, unit_price) {
                pricing_approved_lines.insert(
                    (order_id.to_string(), ln, item.to_ascii_uppercase()),
                    (price, ev.payload["terms"].clone()),
                );
            }
        }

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
            coverage,
            visits: bomcad_books::order_visits(db, company)?,
            invoice_docs,
            price_catalog,
            pricing_approved_lines,
            pending_prices: SalesOrderRecord::pending_prices(db, company)?,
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

    fn is_synthetic_local_owner(m: &WorkbenchMember) -> bool {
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

    fn member_is_eligible(&self, m: &WorkbenchMember) -> bool {
        m.is_active
            && !m.roles.is_empty()
            && !m.roles.iter().all(|r| *r == Role::Agent)
            && (m.allowed_companies.is_empty()
                || m.allowed_companies.iter().any(|c| c == &self.company))
            && !m.display_name.trim().is_empty()
            && !Self::is_synthetic_local_owner(m)
    }

    fn resolve_member_by_ref(&self, raw: &str) -> Option<&WorkbenchMember> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.members
            .iter()
            .filter(|m| self.member_is_eligible(m))
            .find(|m| {
                m.user_id.eq_ignore_ascii_case(trimmed)
                    || m.email.eq_ignore_ascii_case(trimmed)
                    || m.display_name.trim().eq_ignore_ascii_case(trimmed)
            })
    }

    fn resolve_department_member(&self, department: &str) -> Option<&WorkbenchMember> {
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

pub(crate) fn is_blocking_material_status(raw: &str) -> bool {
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

pub(crate) fn is_engineering_block_text(text: &str) -> bool {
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

pub(crate) fn is_finance_delivery_block_text(text: &str) -> bool {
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

/// Formats a delivery or billing block code into readable Title Case prose.
pub fn format_block_reason_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = trimmed
        .to_ascii_lowercase()
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    match normalized.as_str() {
        "credit_hold" | "credit_blocked" | "on_credit_hold" | "credit_block" => {
            return "Credit Hold".to_string();
        }
        "credit_review" | "credit_check" => return "Credit Review".to_string(),
        "credit_exceeded" | "credit_limit_exceeded" => return "Credit Limit Exceeded".to_string(),
        "billing_hold" | "billing_block" => return "Billing Hold".to_string(),
        "delivery_hold" | "delivery_block" => return "Delivery Hold".to_string(),
        "engineering_hold" | "eng_hold" => return "Engineering Hold".to_string(),
        "quality_hold" | "qa_hold" | "qc_hold" => return "Quality Hold".to_string(),
        "pricing_hold" | "price_hold" => return "Pricing Hold".to_string(),
        "pending_review" => return "Pending Review".to_string(),
        _ => {}
    }

    let is_snake_or_kebab = trimmed.contains('_')
        || (trimmed.contains('-')
            && !trimmed.contains(' ')
            && trimmed == trimmed.to_ascii_lowercase());
    let is_all_lower_alpha =
        trimmed == trimmed.to_ascii_lowercase() && trimmed.chars().any(|c| c.is_ascii_alphabetic());

    if is_snake_or_kebab || is_all_lower_alpha {
        return trimmed
            .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
            .filter(|w| !w.is_empty())
            .map(title_case_block_word)
            .collect::<Vec<_>>()
            .join(" ");
    }

    trimmed.to_string()
}

fn title_case_block_word(word: &str) -> String {
    let lower = word.to_ascii_lowercase();
    match lower.as_str() {
        "ar" | "ap" | "bom" | "cad" | "eco" | "po" | "qa" | "qc" | "rma" | "so" | "sto" => {
            lower.to_ascii_uppercase()
        }
        _ => {
            let mut chars = lower.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

pub(crate) fn configured_variant_clash_reason(cfg: &Value) -> Option<String> {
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

    let payer_credit_hold = payer_customer.is_some_and(|c| c.credit_hold);
    let payer_credit_limit = payer_customer.and_then(|c| c.credit_limit);
    let payer_label = payer_customer
        .map(|c| c.name.as_str())
        .unwrap_or(payer_id.as_str());
    let all_lines_shipped = !order.lines.is_empty()
        && order
            .lines
            .iter()
            .all(|l| l.qty_ordered > Decimal::ZERO && l.qty_shipped >= l.qty_ordered);
    let is_fulfilled = matches!(
        order.status,
        SalesOrderStatus::Shipped | SalesOrderStatus::Invoiced | SalesOrderStatus::Closed
    ) || (order.status != SalesOrderStatus::Cancelled && all_lines_shipped);

    let customer_summary = SalesOrderCustomerSummary {
        id: order.customer_id.as_str().to_string(),
        name: customer
            .map(|c| c.name.clone())
            .unwrap_or_else(|| order.customer_id.as_str().to_string()),
        payer_id: payer_id.as_str().to_string(),
        payer_name: payer_label.to_string(),
        credit_limit: payer_credit_limit.map(|d| d.round_dp(2).to_string()),
        credit_hold: !is_fulfilled && payer_credit_hold,
        open_ar_estimate: open_ar_estimate.to_string(),
        open_so_backlog: open_so_backlog.to_string(),
        this_order_open_value: this_order_open_value.to_string(),
        other_open_so_backlog: other_open_so_backlog.to_string(),
        order_total: order_total.to_string(),
        total_exposure: total_exposure.to_string(),
        delivery_block: if is_fulfilled {
            None
        } else {
            customer
                .and_then(|c| c.delivery_block.clone())
                .filter(|s| !s.trim().is_empty())
        },
        billing_block: if is_fulfilled {
            None
        } else {
            payer_customer
                .and_then(|c| c.billing_block.clone())
                .filter(|s| !s.trim().is_empty())
        },
        tax_exempt: customer.is_some_and(|c| c.tax_exempt)
            || payer_customer.is_some_and(|c| c.tax_exempt),
        exemption_cert_no: customer
            .and_then(|c| c.exemption_cert_no.clone())
            .or_else(|| payer_customer.and_then(|c| c.exemption_cert_no.clone()))
            .filter(|s| !s.trim().is_empty()),
    };

    let mut line_availability = Vec::with_capacity(order.lines.len());
    let mut blockers: Vec<SalesOrderBlocker> = Vec::new();

    if is_fulfilled {
        let mut ordered_lines: Vec<&SalesOrderLineRecord> = order.lines.iter().collect();
        ordered_lines.sort_by_key(|l| l.line_no);
        for line in ordered_lines {
            let line_plant = effective_line_plant(order, line);
            let plant_summary =
                snap.ledger
                    .summary_filtered(&line.item_id, Some(&line_plant), None);
            line_availability.push(SalesOrderLineAvailability {
                line_no: line.line_no,
                item_id: line.item_id.as_str().to_string(),
                part_id: line.item_id.as_str().to_string(),
                description: line.description.clone(),
                unit: line.unit.to_string(),
                fulfillment_plant_id: line_plant.as_str().to_string(),
                qty_ordered: line.qty_ordered.to_string(),
                qty_shipped: line.qty_shipped.to_string(),
                qty_open: Decimal::ZERO.to_string(),
                on_hand: plant_summary.total_on_hand.to_string(),
                available: plant_summary.available.max(Decimal::ZERO),
                shortfall: Decimal::ZERO.to_string(),
                short_by_date: Decimal::ZERO,
                expected_receipts: Vec::new(),
                status: "available".to_string(),
                is_configured_mto: line.is_configured_mto,
            });
        }
        return SalesOrderDiagnosticsResult {
            pickup: None,
            company: snap.company.as_str().to_string(),
            order: order.clone(),
            customer: customer_summary,
            line_availability,
            blockers,
            awaiting_production_until: None,
            price_pending: false,
            can_ship: true,
            can_release: true,
            error_count: 0,
            warning_count: 0,
        };
    }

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
            price_request: None,
            line_no: None,
            scheduled_for: None,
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

    // Payer credit checks: account hold, order credit block, and credit limit vs total exposure.
    let order_credit_status = order
        .credit_status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    if order_credit_status.as_deref() == Some("blocked") {
        push_blocker(
            &mut blockers,
            "CREDIT_BLOCKED",
            "error",
            "Finance",
            "Credit hold active on order".to_string(),
            format!(
                "Order {} is currently marked credit-blocked (order total {}, open receivables {}, open order backlog {}).",
                order.id,
                super::format_currency_amount(order_total, order.currency.as_str()),
                super::format_currency_amount(open_ar_estimate, order.currency.as_str()),
                super::format_currency_amount(open_so_backlog, order.currency.as_str()),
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
                    "Payer {} has {} in open receivables plus {} in open sales orders (including this {} order), bringing total exposure to {} — {} above the {} credit limit.",
                    payer_label,
                    super::format_currency_amount(open_ar_estimate, order.currency.as_str()),
                    super::format_currency_amount(open_so_backlog, order.currency.as_str()),
                    super::format_currency_amount(order_total, order.currency.as_str()),
                    super::format_currency_amount(total_exposure, order.currency.as_str()),
                    super::format_currency_amount(over_by, order.currency.as_str()),
                    super::format_currency_amount(limit, order.currency.as_str()),
                ),
                "Request a deposit, collect open invoices, or route a credit release request to Finance Approvals."
                    .to_string(),
                None,
                Some("ops.review"),
                Some(order.id.clone()),
            );
        }
    }

    // Tax-exempt customer with blank exemption certificate number.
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

    // Delivery and billing blocks at order and customer levels.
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
        let (dept, target_route) = if is_engineering_block_text(block) {
            ("Engineering", "eng.eco")
        } else {
            ("Finance", "ops.review")
        };
        push_blocker(
            &mut blockers,
            "CUSTOMER_DELIVERY_BLOCK",
            "error",
            dept,
            "Delivery block on customer account".to_string(),
            format!(
                "Customer {} has an account-wide delivery block: \"{}\".",
                customer
                    .map(|c| c.name.as_str())
                    .unwrap_or(order.customer_id.as_str()),
                format_block_reason_label(block)
            ),
            format!(
                "Review the customer account with {dept} and lift the account delivery block."
            ),
            None,
            Some(target_route),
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

    // Order completeness checks (line items, ship-to, bill-to).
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
    let non_stock = |item: Option<&StoredEntity<ItemRecord>>| {
        item.is_some_and(|s| matches!(s.data.kind, ItemKind::Service | ItemKind::NonInventory))
    };
    let needs_shipping = order.lines.iter().any(|line| {
        line.qty_shipped < line.qty_ordered && !non_stock(snap.resolve_item(line.item_id.as_str()))
    });
    let pickup = order.is_pickup_hold();
    if !pickup && needs_shipping && !is_address_populated(effective_ship_to) {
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
    if !pickup && !is_address_populated(effective_bill_to) {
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

    let coverage = snap.coverage.get(&order.id);
    let mut seen_eco_holds: BTreeSet<(String, String)> = BTreeSet::new();
    let mut seen_item_blocks: BTreeSet<String> = BTreeSet::new();
    let mut ordered_lines: Vec<&SalesOrderLineRecord> = order.lines.iter().collect();
    ordered_lines.sort_by_key(|l| l.line_no);

    for line in ordered_lines {
        let qty_open = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
        let stored_item = snap.resolve_item(line.item_id.as_str());

        if qty_open > Decimal::ZERO
            && let Some(visit) = snap.visits.get(&order.id).and_then(|lines| lines.get(&line.line_no))
            && visit.status != bomcad_books::VisitStatus::Completed
        {
            push_blocker(
                &mut blockers,
                "SERVICE_VISIT",
                "error",
                "Operations",
                format!("{} · Job {} is scheduled for {}", line.description, visit.visit_id, visit.visit_date),
                format!("Complete the visit before recording delivery of line {}.", line.line_no),
                "Open the job to check the appointment, crew and any open tickets.".into(),
                visit.crew_id.clone(),
                Some("work.jobs"),
                Some(visit.visit_id.clone()),
            );
            if let Some(issue) = blockers.last_mut() {
                issue.line_no = Some(line.line_no);
            }
        }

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
                    "Line {} ({}) has unit price {}, which must be greater than zero.",
                    line.line_no,
                    line.item_id.as_str(),
                    super::format_currency_amount(line.unit_price, order.currency.as_str()),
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
                let line_pricing_approved = snap
                    .pricing_approved_lines
                    .get(&(
                        order.id.clone(),
                        line.line_no,
                        line.item_id.as_str().to_ascii_uppercase(),
                    ))
                    .is_some_and(|(price, terms)| line.unit_price >= *price && order.price_terms(line) == *terms);
                if line_pricing_approved {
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
                            "Finance approved a margin-floor override for line {} ({} vs floor {} on price list '{}').",
                            line.line_no,
                            super::format_currency_amount(line.unit_price, order.currency.as_str()),
                            super::format_currency_amount(floor_price, order.currency.as_str()),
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
                            "Line {} unit price ({}) is below the minimum allowed price of {} (max discount {}% off {} on price list '{}').",
                            line.line_no,
                            super::format_currency_amount(line.unit_price, order.currency.as_str()),
                            super::format_currency_amount(floor_price, order.currency.as_str()),
                            entry.max_discount_pct,
                            super::format_currency_amount(tier_list_price, pl.currency.as_str()),
                            pl.name
                        ),
                        "Raise the line unit price to meet the price-list floor or request commercial pricing approval."
                            .to_string(),
                        None,
                        Some("ops.sales"),
                        Some(order.id.clone()),
                    );
                    if let Some(blocker) = blockers.last_mut() {
                        blocker.line_no = Some(line.line_no);
                        blocker.price_request = order.notes.iter().find_map(|note| {
                            let id = note.proposal_id.as_ref()?;
                            let payload = snap.pending_prices.get(id)?;
                            (payload["terms"]["line"] == line.line_no && order.awaiting_price(id, payload))
                                .then(|| id.clone())
                        });
                        if blocker.price_request.is_some() {
                            blocker.suggested_action = "Waiting for Finance to approve this price.".into();
                        }
                    }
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
                    "Line {} unit price ({}) is below standard unit cost ({}).",
                    line.line_no,
                    super::format_currency_amount(line.unit_price, order.currency.as_str()),
                    super::format_currency_amount(
                        item_env.data.standard_unit_cost_6dp,
                        order.currency.as_str(),
                    ),
                ),
                "Review selling price and margin with Pricing before shipping.".to_string(),
                None,
                Some("ops.sales"),
                Some(order.id.clone()),
            );
        }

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

        let line_plant = effective_line_plant(order, line);
        let exempt_from_stock = non_stock(stored_item);

        let supply = coverage
            .and_then(|lines| lines.get(&line.line_no))
            .cloned()
            .unwrap_or_default();
        let on_hand = supply.on_hand;
        let available = supply.available;
        let shortfall = if exempt_from_stock {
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

        let expected_receipts = supply.expected;
        let scheduled: Decimal = expected_receipts.iter().map(|receipt| receipt.qty).sum();
        let short_by_date = (shortfall - scheduled).max(Decimal::ZERO).normalize();
        let availability = SalesOrderLineAvailability {
            expected_receipts,
            short_by_date,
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
            available,
            shortfall: shortfall.to_string(),
            status: status.to_string(),
            is_configured_mto: line.is_configured_mto,
        };

        if !exempt_from_stock && shortfall > Decimal::ZERO {
            let issue = stock_issue(
                &availability,
                line.requested_date.or(order.requested_date),
                supply.other_plants,
                supply.taken,
            );
            push_blocker(
                &mut blockers,
                if available > Decimal::ZERO { "STOCK_PARTIAL_SHORTAGE" } else { "STOCK_SHORTAGE" },
                "error",
                "Operations",
                issue.title,
                issue.detail,
                issue.action,
                None,
                Some(issue.route),
                Some(line.item_id.as_str().to_string()),
            );
            if let Some(issue) = blockers.last_mut() {
                issue.line_no = Some(line.line_no);
                if availability.short_by_date.is_zero() {
                    issue.scheduled_for = availability.expected_receipts.last().map(|wo| wo.due_date);
                }
            }
        }
        line_availability.push(availability);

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
                format!(
                    "Open engineering change {} on {}",
                    eco.eco_id,
                    eco.part_id.as_str()
                ),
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

    blockers.sort_by_key(|b| {
        (b.scheduled_for.is_some(), matches!(b.code.as_str(), "STOCK_SHORTAGE" | "STOCK_PARTIAL_SHORTAGE"))
    });
    let error_count = blockers.iter().filter(|b| b.severity == "error").count();
    let warning_count = blockers.iter().filter(|b| b.severity == "warning").count();
    let can_ship = error_count == 0;

    SalesOrderDiagnosticsResult {
        pickup: None,
        company: snap.company.as_str().to_string(),
        order: order.clone(),
        customer: customer_summary,
        awaiting_production_until: awaiting_production_until(&blockers),
        price_pending: blockers.iter().any(|b| b.severity == "error"
            && matches!(b.code.as_str(), "BELOW_MARGIN_FLOOR" | "INVALID_UNIT_PRICE")),
        line_availability,
        blockers,
        can_ship,
        can_release: can_ship,
        error_count,
        warning_count,
    }
}

/// Evaluates all readiness blockers and line availability for one sales order.
pub fn evaluate_sales_order_diagnostics(
    db: &TenantDb,
    company: &str,
    order: &SalesOrderRecord,
) -> WorkbenchResult<SalesOrderDiagnosticsResult> {
    let co = CompanyCode::new(company);
    let snap = DiagnosticsCompanySnapshot::load(db, &co, Vec::new(), Some(order))?;
    Ok(evaluate_order_with_snapshot(&snap, order))
}

/// Evaluates readiness blockers for one sales order while resolving blocker owners against
/// active tenant members.
pub fn evaluate_sales_order_diagnostics_with_members(
    db: &TenantDb,
    company: &str,
    order: &SalesOrderRecord,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<SalesOrderDiagnosticsResult> {
    let co = CompanyCode::new(company);
    let snap = DiagnosticsCompanySnapshot::load(db, &co, members, Some(order))?;
    Ok(evaluate_order_with_snapshot(&snap, order))
}

/// Evaluates readiness diagnostics for one sales order after checking caller company and plant scope.
pub fn get_sales_order_diagnostics(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    company_opt: Option<&str>,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<SalesOrderDiagnosticsResult> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    let order = stored.data;
    if !caller.actor.can_access_scope(&company, Some(&order.plant_id)) {
        return Err(WorkbenchError::Forbidden(format!(
            "plant '{}' is outside caller scope",
            order.plant_id.as_str()
        )));
    }

    let mut result = evaluate_sales_order_diagnostics_with_members(db, company.as_str(), &order, members)?;
    let sales = crate::orders_service::SalesOrdersCaller { actor: caller.actor, is_agent: caller.is_agent };
    result.pickup = crate::orders_service::pickup::offer(
        db, sales, &result, stored.version, chrono::Local::now().date_naive(),
    ).ok().map(|(offer, _)| offer);
    Ok(result)
}

/// Batch-evaluates sales order readiness across all open sales orders visible to the caller.
pub fn get_sales_orders_readiness_summary(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    company_opt: Option<&str>,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let snap = DiagnosticsCompanySnapshot::load(db, &company, members, None)?;
    let mut open_orders = 0usize;
    let mut ready_to_ship = 0usize;
    let mut needs_attention = 0usize;
    let mut open_order_value = Decimal::ZERO;
    let mut by_order: BTreeMap<String, Value> = BTreeMap::new();

    let visible = snap.all_orders.iter()
        .filter(|order| caller.actor.can_access_scope(&company, Some(&order.plant_id)));
    let receipts = crate::orders_service::pickup::pickup_receipts(visible.clone(), &snap.invoice_docs);
    for order in visible.filter(|order| is_open_sales_order_status(order.status)) {
        open_orders += 1;
        open_order_value += sales_order_open_value(order);

        let diag = evaluate_order_with_snapshot(&snap, order);
        if diag.can_ship {
            ready_to_ship += 1;
        } else {
            needs_attention += 1;
        }
        let holds: Vec<_> = diag
            .blockers
            .iter()
            .filter(|b| b.severity == "error")
            .collect();
        let top_blocker = holds.first().copied().or_else(|| diag.blockers.first());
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
                "tax_exempt": diag.customer.tax_exempt,
                "price_pending": diag.price_pending,
                "awaiting_production_until": diag.awaiting_production_until,
                "can_release": diag.can_release,
                "error_count": diag.error_count,
                "scheduled_count": holds.iter().filter(|b| b.scheduled_for.is_some()).count(),
                "shipment_holds": holds.iter().map(|b| json!({
                    "line_no": b.line_no,
                    "title": b.title,
                    "scheduled_for": b.scheduled_for,
                })).collect::<Vec<_>>(),
                "warning_count": diag.warning_count,
                "top_blocker_code": top_blocker.map(|b| b.code.as_str()),
                "top_blocker_department": top_blocker.map(|b| b.department.as_str()),
                "top_blocker_title": top_blocker.map(|b| b.title.as_str()),
                "blocker_departments": blocker_departments,
            }),
        );
    }

    Ok(json!({
        "company": company.as_str(),
        "open_orders": open_orders,
        "ready_to_ship": ready_to_ship,
        "needs_attention": needs_attention,
        "open_order_value": open_order_value.round_dp(2).to_string(),
        "pickup_receipts": receipts,
        "by_order": by_order,
    }))
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{Currency, Unit};

    use super::*;

    #[test]
    fn format_block_reason_label_humanizes_snake_case_tokens_and_preserves_sap_codes() {
        assert_eq!(format_block_reason_label("credit_hold"), "Credit Hold");
        assert_eq!(format_block_reason_label("credit_blocked"), "Credit Hold");
        assert_eq!(format_block_reason_label("on_credit_hold"), "Credit Hold");
        assert_eq!(format_block_reason_label("CREDIT_HOLD"), "Credit Hold");
        assert_eq!(format_block_reason_label("credit-blocked"), "Credit Hold");
        assert_eq!(
            format_block_reason_label("awaiting_po_approval"),
            "Awaiting PO Approval"
        );
        assert_eq!(
            format_block_reason_label("eco_review_pending"),
            "ECO Review Pending"
        );
        assert_eq!(format_block_reason_label("02"), "02");
        assert_eq!(format_block_reason_label("Z1"), "Z1");
        assert_eq!(format_block_reason_label("01 Credit Hold"), "01 Credit Hold");
        assert_eq!(
            format_block_reason_label("02 - Engineering Hold"),
            "02 - Engineering Hold"
        );
    }

    #[test]
    fn diagnostics_humanizes_delivery_and_billing_block_tokens_in_prose() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-BLK",
            "company": "US01",
            "code": "BLK1",
            "name": "Northstar Heavy Equipment",
            "delivery_block": "credit_blocked",
            "billing_block": "pricing_hold",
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
            "id": "SO-BLK-01",
            "company": "US01",
            "plant_id": "US-01",
            "customer_id": "CUST-BLK",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "credit_hold",
            "billing_block": "pending_review",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-01",
                "description": "Control Valve",
                "qty_ordered": "1",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("sales order");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed customer and order");

        let diag = evaluate_sales_order_diagnostics(&db, "US01", &order).expect("diagnostics");
        let order_del = diag
            .blockers
            .iter()
            .find(|b| b.code == "ORDER_DELIVERY_BLOCK")
            .expect("ORDER_DELIVERY_BLOCK");
        assert_eq!(order_del.department, "Finance");
        assert_eq!(
            order_del.detail,
            "Order SO-BLK-01 has an active delivery block: \"Credit Hold\"."
        );
        assert!(!order_del.detail.contains("credit_hold"));

        let cust_del = diag
            .blockers
            .iter()
            .find(|b| b.code == "CUSTOMER_DELIVERY_BLOCK")
            .expect("CUSTOMER_DELIVERY_BLOCK");
        assert_eq!(cust_del.department, "Finance");
        assert_eq!(cust_del.target_route.as_deref(), Some("ops.review"));
        assert_eq!(
            cust_del.detail,
            "Customer Northstar Heavy Equipment has an account-wide delivery block: \"Credit Hold\"."
        );
        assert!(!cust_del.detail.contains("credit_blocked"));

        let order_bill = diag
            .blockers
            .iter()
            .find(|b| b.code == "ORDER_BILLING_BLOCK")
            .expect("ORDER_BILLING_BLOCK");
        assert_eq!(
            order_bill.detail,
            "Order SO-BLK-01 has an active billing block: \"Pending Review\"."
        );

        let cust_bill = diag
            .blockers
            .iter()
            .find(|b| b.code == "CUSTOMER_BILLING_BLOCK")
            .expect("CUSTOMER_BILLING_BLOCK");
        assert_eq!(
            cust_bill.detail,
            "Customer Northstar Heavy Equipment has an account-wide billing block: \"Pricing Hold\"."
        );
    }

    #[test]
    fn customer_delivery_block_routes_engineering_vs_finance() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        for (cid, blk, expected_dept, expected_route) in [
            ("CUST-ENG-BLK", "eco_drawing_spec_hold", "Engineering", "eng.eco"),
            ("CUST-FIN-BLK", "manual_account_hold", "Finance", "ops.review"),
        ] {
            let customer: CustomerRecord = serde_json::from_value(json!({
                "id": cid, "company": "US01", "code": cid, "name": cid, "delivery_block": blk
            }))
            .expect("customer");
            let order: SalesOrderRecord = serde_json::from_value(json!({
                "id": format!("SO-{cid}"), "company": "US01", "plant_id": "US-01",
                "customer_id": cid, "order_date": "2026-06-10", "requested_date": "2026-06-25",
                "currency": Currency::USD, "status": SalesOrderStatus::Confirmed,
                "lines": [{"line_no": 1, "item_id": "PART-01", "description": "Valve", "qty_ordered": "1", "unit": Unit::Ea, "unit_price": "100.00"}]
            }))
            .expect("order");
            db.with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::create(tx, &customer)?;
                MasterStore::create(tx, &order)?;
                Ok(())
            })
            .expect("seed");
            let diag = evaluate_sales_order_diagnostics(&db, "US01", &order).expect("diag");
            let b = diag
                .blockers
                .iter()
                .find(|b| b.code == "CUSTOMER_DELIVERY_BLOCK")
                .expect("CUSTOMER_DELIVERY_BLOCK");
            assert_eq!(b.department, expected_dept);
            assert_eq!(b.target_route.as_deref(), Some(expected_route));
        }
    }
}
