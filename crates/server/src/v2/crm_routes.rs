//! Real CRM Depth routes under `/api/v2/tenants/{tenant}/crm/*`.
//!
//! Covers all 6 core commercial workflows backed by append-only `TenantDb` `EventStore`
//! projections plus live `MasterStore`, `StockLedger`, and `Books` / GL integration:
//! 1. Opportunities, Pipeline Stages & Weighted Sales Forecast
//! 2. Customer Activity Log (calls/emails/meetings/notes) & Overdue Follow-ups with `mailto:`/`tel:` links
//! 3. Validated Account Owner Assignment & Multiple Ship-To Locations (synced to `CustomerRecord`)
//! 4. Blanket POs / Scheduling Agreements with Real `SalesOrderRecord` Releases
//! 5. Quote Revision Lifecycle (`Draft -> Sent -> Accepted / Expired / Superseded`)
//! 6. RMA / Customer Returns with Real `StockLedger` Receipts & Balanced AR Credit Memo GL Journals

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, patch, post, put};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_books::{
    AccountRole, BooksWorkspace, ManualJournalLineInput, PostManualJournalRequest, de_decimal_flex,
    de_opt_decimal_flex, list_customer_invoices, load_accounts_catalog, post_manual_journal,
};
use bomcad_erp_core::{
    AccountCode, AccountType, Actor, CompanyCode, Currency, CustomerId, DimensionTags,
    EventEnvelope, EventFilter, EventStore, InvoiceKind, LotId, PartId, Permission, PlantId, Qty,
    Role, StorageLocation, Unit, accounts,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemKind, ItemRecord, ListQuery, MasterStore, PlantRecord,
    PostalAddress, QuoteEstimateRecord, QuoteLineRecord, QuoteMode, QuoteStatus,
    SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus, StoredEntity,
};
use bomcad_platform_db::{DocumentRow, TenantDb};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::v2::auth_routes::{
    TenantMemberView, format_friendly_role, load_tenant_members_view,
};
use crate::v2::finance_routes::{
    enforce_tenant_read, open_synced_books_workspace, principal_sign_off, resolve_company_code,
    sync_books_events_to_tenant_db,
};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

const CRM_WRITER_ID: &str = "v2-crm";

const AGG_OPPORTUNITY: &str = "crm_opportunity";
const EV_OPP_CREATED: &str = "crm.opportunity_created";
const EV_OPP_UPDATED: &str = "crm.opportunity_updated";

const AGG_ACTIVITY: &str = "crm_activity";
const EV_ACT_LOGGED: &str = "crm.activity_logged";
const EV_ACT_UPDATED: &str = "crm.activity_updated";

const AGG_CUSTOMER_OWNER: &str = "crm_customer_owner";
const EV_OWNER_ASSIGNED: &str = "crm.customer_owner_assigned";

const AGG_SHIP_TO: &str = "crm_ship_to";
const EV_SHIP_TO_UPSERTED: &str = "crm.ship_to_upserted";
const EV_SHIP_TO_DELETED: &str = "crm.ship_to_deleted";

const AGG_BLANKET: &str = "crm_blanket_order";
const EV_BLANKET_CREATED: &str = "crm.blanket_order_created";
const EV_BLANKET_RELEASED: &str = "crm.blanket_order_released";

const AGG_QUOTE_LIFECYCLE: &str = "crm_quote_lifecycle";
const EV_QUOTE_REVISED: &str = "crm.quote_revised";
const EV_QUOTE_LIFECYCLE_CHANGED: &str = "crm.quote_lifecycle_changed";

const AGG_RMA: &str = "crm_rma";
const EV_RMA_CREATED: &str = "crm.rma_created";
const EV_RMA_RECEIVED: &str = "crm.rma_received";
const EV_RMA_CREDITED: &str = "crm.rma_credit_memo_issued";

const PERMS_SALES_WRITE: &[Permission] = &[Permission::WriteSales, Permission::Admin];
const PERMS_CUSTOMER_ADMIN: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];
const PERMS_QUOTE_REVISE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ConfigureQuote,
    Permission::Admin,
];
const PERMS_RMA_CREATE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageQuality,
    Permission::Admin,
];
const PERMS_RMA_RECEIVE: &[Permission] = &[
    Permission::PostStock,
    Permission::ManageQuality,
    Permission::Admin,
];
const PERMS_RMA_CREDIT: &[Permission] = &[
    Permission::PostJournal,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

const OPPORTUNITY_STAGES: &[&str] = &[
    "lead",
    "qualified",
    "proposal",
    "negotiation",
    "closed_won",
    "closed_lost",
];

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        // 1. Opportunities & Forecast
        .route(
            "/tenants/{tenant}/crm/opportunities",
            get(list_opportunities).post(create_opportunity),
        )
        .route(
            "/tenants/{tenant}/crm/opportunities/{id}",
            get(get_opportunity).patch(patch_opportunity),
        )
        .route("/tenants/{tenant}/crm/forecast", get(get_forecast))
        // 2. Customer Activities & Follow-ups
        .route(
            "/tenants/{tenant}/crm/customers/{id}/activities",
            get(list_customer_activities).post(create_customer_activity),
        )
        .route(
            "/tenants/{tenant}/crm/activities/{id}",
            patch(patch_activity),
        )
        .route("/tenants/{tenant}/crm/follow-ups", get(list_follow_ups))
        // 3. Account Owner & Multiple Ship-To Locations
        .route(
            "/tenants/{tenant}/crm/customers/{id}/owner",
            get(get_customer_owner).patch(patch_customer_owner),
        )
        .route(
            "/tenants/{tenant}/crm/customers/{id}/ship-to",
            get(list_customer_ship_to).post(create_customer_ship_to),
        )
        .route(
            "/tenants/{tenant}/crm/customers/{id}/ship-to/{loc_id}",
            put(update_customer_ship_to).delete(delete_customer_ship_to),
        )
        // 4. Blanket POs / Scheduling Agreements
        .route(
            "/tenants/{tenant}/crm/blanket-orders",
            get(list_blanket_orders).post(create_blanket_order),
        )
        .route(
            "/tenants/{tenant}/crm/blanket-orders/{id}",
            get(get_blanket_order),
        )
        .route(
            "/tenants/{tenant}/crm/blanket-orders/{id}/releases",
            post(create_blanket_order_release),
        )
        // 5. Quote Revision Lifecycle
        .route(
            "/tenants/{tenant}/crm/quotes/{id}/revisions",
            get(get_quote_revisions),
        )
        .route(
            "/tenants/{tenant}/crm/quotes/{id}/revise",
            post(post_quote_revise),
        )
        .route(
            "/tenants/{tenant}/crm/quotes/{id}/send",
            post(post_quote_send),
        )
        .route(
            "/tenants/{tenant}/crm/quotes/{id}/accept",
            post(post_quote_accept),
        )
        .route(
            "/tenants/{tenant}/crm/quotes/{id}/expire",
            post(post_quote_expire),
        )
        // 6. RMA / Returns & Credit Memo
        .route(
            "/tenants/{tenant}/crm/rmas",
            get(list_rmas).post(create_rma),
        )
        .route("/tenants/{tenant}/crm/rmas/{id}", get(get_rma))
        .route(
            "/tenants/{tenant}/crm/rmas/{id}/receive",
            post(receive_rma),
        )
        .route(
            "/tenants/{tenant}/crm/rmas/{id}/credit-memo",
            post(issue_rma_credit_memo),
        )
}

// ============================================================================
// Shared Auth, Validation, Formatting & Master Lookup Helpers
// ============================================================================

/// Enforces non-agent human permission BEFORE parsing any JSON request body so unauthorized
/// roles and AI agent tokens always fail closed with `403 FORBIDDEN`, never `422`.
fn enforce_crm_human_perms(
    principal: &AuthenticatedPrincipal,
    perms: &[Permission],
    action_desc: &str,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "Agent tokens cannot modify CRM records; a human team member must perform this action",
        ));
    }
    if !perms.iter().any(|p| principal.actor.has_permission(*p)) {
        return Err(ApiV2Err::forbidden(format!(
            "Your role does not have permission to {action_desc}"
        )));
    }
    Ok(())
}

fn enforce_crm_scope(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    plant: Option<&PlantId>,
) -> Result<(), ApiV2Err> {
    if !principal.actor.can_access_scope(company, plant) {
        return Err(ApiV2Err::forbidden(format!(
            "Your account does not have access to company '{}'",
            company.as_str()
        )));
    }
    Ok(())
}

fn parse_optional_json_body<T: Default + DeserializeOwned>(body: &[u8]) -> Result<T, ApiV2Err> {
    if body.is_empty() {
        Ok(T::default())
    } else {
        parse_json_body(body)
    }
}

fn de_double_option_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

fn trim_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn today_utc() -> NaiveDate {
    Utc::now().date_naive()
}

fn round_2dp(d: Decimal) -> Decimal {
    let r = d.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    if r.is_zero() { Decimal::ZERO } else { r }
}

fn fmt_2dp(d: Decimal) -> String {
    format!("{:.2}", round_2dp(d))
}

fn parse_naive_date(raw: &str, field: &str) -> Result<NaiveDate, ApiV2Err> {
    let trimmed = raw.trim();
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Ok(d);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.date_naive());
    }
    Err(ApiV2Err::validation(format!(
        "Invalid date '{trimmed}' for '{field}'; expected YYYY-MM-DD"
    )))
}

fn parse_datetime_utc(raw: &str, field: &str) -> Result<DateTime<Utc>, ApiV2Err> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = d.and_hms_opt(12, 0, 0)
    {
        return Ok(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
    }
    Err(ApiV2Err::validation(format!(
        "Invalid timestamp '{trimmed}' for '{field}'; expected ISO-8601 or YYYY-MM-DD"
    )))
}

fn looks_like_raw_uuid(raw: &str) -> bool {
    uuid::Uuid::parse_str(raw.trim()).is_ok()
}

fn find_active_member<'a>(
    members: &'a [TenantMemberView],
    query: &str,
) -> Result<&'a TenantMemberView, ApiV2Err> {
    let trimmed = query.trim();
    let found = members
        .iter()
        .find(|m| m.user_id == trimmed || m.email.eq_ignore_ascii_case(trimmed));
    match found {
        Some(m) if m.is_active => Ok(m),
        Some(m) => Err(ApiV2Err::validation(format!(
            "Team member '{}' is inactive and cannot be assigned",
            m.display_name
        ))),
        None => Err(ApiV2Err::validation(
            "Selected owner is not an active member of this workspace",
        )),
    }
}

fn resolve_member_display(
    members: &[TenantMemberView],
    user_id: &str,
    fallback_name: Option<&str>,
) -> (String, Option<String>) {
    if let Some(m) = members
        .iter()
        .find(|m| m.user_id == user_id || m.email.eq_ignore_ascii_case(user_id))
    {
        let name = if !m.display_name.trim().is_empty() && !looks_like_raw_uuid(&m.display_name) {
            m.display_name.clone()
        } else if !m.email.trim().is_empty() {
            m.email.clone()
        } else {
            "Team Member".to_string()
        };
        return (name, Some(m.email.clone()));
    }
    if let Some(fb) = fallback_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !looks_like_raw_uuid(s))
    {
        return (fb.to_string(), None);
    }
    if !user_id.trim().is_empty() && !looks_like_raw_uuid(user_id) {
        return (user_id.trim().to_string(), None);
    }
    ("Team Member".to_string(), None)
}

fn build_mailto_href(email: Option<&str>) -> Option<String> {
    let e = email.map(str::trim).filter(|s| !s.is_empty() && s.contains('@'))?;
    Some(format!("mailto:{e}"))
}

fn build_tel_href(phone: Option<&str>) -> Option<String> {
    let raw = phone.map(str::trim).filter(|s| !s.is_empty())?;
    let mut cleaned = String::with_capacity(raw.len());
    for (idx, ch) in raw.chars().enumerate() {
        if ch.is_ascii_digit() || (ch == '+' && idx == 0) {
            cleaned.push(ch);
        }
    }
    let digit_count = cleaned.chars().filter(|c| c.is_ascii_digit()).count();
    if digit_count >= 3 {
        Some(format!("tel:{cleaned}"))
    } else {
        None
    }
}

fn customer_best_email(cust: &CustomerRecord) -> Option<String> {
    if let Some(e) = trim_opt(cust.email.as_deref()) {
        return Some(e);
    }
    if let Some(primary) = cust
        .contacts
        .iter()
        .find(|c| c.is_primary && trim_opt(c.email.as_deref()).is_some())
    {
        return trim_opt(primary.email.as_deref());
    }
    cust.contacts
        .iter()
        .find_map(|c| trim_opt(c.email.as_deref()))
}

fn customer_best_phone(cust: &CustomerRecord) -> Option<String> {
    if let Some(p) = trim_opt(cust.phone.as_deref()) {
        return Some(p);
    }
    if let Some(primary) = cust
        .contacts
        .iter()
        .find(|c| c.is_primary && trim_opt(c.phone.as_deref()).is_some())
    {
        return trim_opt(primary.phone.as_deref());
    }
    cust.contacts
        .iter()
        .find_map(|c| trim_opt(c.phone.as_deref()))
}

fn load_customer_for_company(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
    not_found_as_validation: bool,
) -> Result<StoredEntity<CustomerRecord>, ApiV2Err> {
    let trimmed = customer_id.trim();
    let found = db
        .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, trimmed))
        .map_err(map_erp_err_v2)?
        .filter(|c| c.data.company == *company);
    match found {
        Some(c) => Ok(c),
        None if not_found_as_validation => Err(ApiV2Err::validation(format!(
            "Customer '{trimmed}' was not found in company '{}'",
            company.as_str()
        ))),
        None => Err(ApiV2Err::not_found(format!(
            "Customer '{trimmed}' was not found"
        ))),
    }
}

fn load_customers_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, CustomerRecord>, ApiV2Err> {
    let items = db
        .with_reader(|conn| {
            let page = MasterStore::list::<CustomerRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            Ok(page.items)
        })
        .map_err(map_erp_err_v2)?;
    Ok(items
        .into_iter()
        .map(|s| (s.data.id.as_str().to_string(), s.data))
        .collect())
}

fn load_company_currency(db: &TenantDb, company: &CompanyCode) -> Currency {
    db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
            .map(|c| c.data.base_currency))
    })
    .ok()
    .flatten()
    .unwrap_or(Currency::USD)
}

fn resolve_default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> Result<PlantId, ApiV2Err> {
    if let Some(p) = trim_opt(requested) {
        return Ok(PlantId::new(p));
    }
    let first = db
        .with_reader(|conn| {
            let page = MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(1),
                    ..Default::default()
                },
            )?;
            Ok(page.items.into_iter().next().map(|p| p.data.plant_id))
        })
        .map_err(map_erp_err_v2)?;
    Ok(first.unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

fn load_items_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, ItemRecord>, ApiV2Err> {
    let items = db
        .with_reader(|conn| {
            let page = MasterStore::list::<ItemRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            Ok(page.items)
        })
        .map_err(map_erp_err_v2)?;
    Ok(items
        .into_iter()
        .map(|s| (s.data.id.as_str().to_string(), s.data))
        .collect())
}

#[derive(Debug, Default, Deserialize)]
struct CompanyOnlyQuery {
    #[serde(default)]
    company: Option<String>,
}

// ============================================================================
// 1. Opportunities / Pipeline & Forecast
// ============================================================================

fn parse_stage(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lead" => Ok("lead"),
        "qualified" => Ok("qualified"),
        "proposal" => Ok("proposal"),
        "negotiation" => Ok("negotiation"),
        "closed_won" => Ok("closed_won"),
        "closed_lost" => Ok("closed_lost"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported opportunity stage '{other}'. Choose one of: lead, qualified, proposal, negotiation, closed_won, closed_lost."
        ))),
    }
}

fn default_probability_for_stage(stage: &str) -> u8 {
    match stage {
        "lead" => 15,
        "qualified" => 35,
        "proposal" => 60,
        "negotiation" => 80,
        "closed_won" => 100,
        "closed_lost" => 0,
        _ => 15,
    }
}

fn is_closed_stage(stage: &str) -> bool {
    matches!(stage, "closed_won" | "closed_lost")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpportunityCreatedPayload {
    id: String,
    title: String,
    customer_id: String,
    stage: String,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    currency: String,
    probability_pct: u8,
    expected_close_date: NaiveDate,
    owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loss_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpportunityUpdatedPayload {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    probability_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_close_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    #[serde(default)]
    quote_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_id: Option<String>,
    #[serde(default)]
    sales_order_id_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    #[serde(default)]
    next_step_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_step: Option<String>,
    #[serde(default)]
    loss_reason_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loss_reason: Option<String>,
    #[serde(default)]
    notes_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct OpportunityState {
    id: String,
    company: CompanyCode,
    title: String,
    customer_id: String,
    stage: String,
    amount: Decimal,
    currency: String,
    probability_pct: u8,
    expected_close_date: NaiveDate,
    owner_user_id: String,
    owner_display_name: Option<String>,
    quote_id: Option<String>,
    sales_order_id: Option<String>,
    next_step: Option<String>,
    loss_reason: Option<String>,
    notes: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
}

impl OpportunityState {
    fn weighted_amount(&self) -> Decimal {
        round_2dp(self.amount * Decimal::from(self.probability_pct) / Decimal::from(100))
    }
}

fn replay_opportunities(events: Vec<EventEnvelope>) -> BTreeMap<String, OpportunityState> {
    let mut map = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_OPP_CREATED => {
                if let Ok(p) = serde_json::from_value::<OpportunityCreatedPayload>(ev.payload) {
                    let closed_at = if is_closed_stage(&p.stage) {
                        Some(p.created_at)
                    } else {
                        None
                    };
                    map.insert(
                        p.id.clone(),
                        OpportunityState {
                            id: p.id,
                            company: ev.company,
                            title: p.title,
                            customer_id: p.customer_id,
                            stage: p.stage,
                            amount: round_2dp(p.amount),
                            currency: p.currency,
                            probability_pct: p.probability_pct,
                            expected_close_date: p.expected_close_date,
                            owner_user_id: p.owner_user_id,
                            owner_display_name: p.owner_display_name,
                            quote_id: p.quote_id,
                            sales_order_id: p.sales_order_id,
                            next_step: p.next_step,
                            loss_reason: p.loss_reason,
                            notes: p.notes,
                            created_by: p.created_by,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                            closed_at,
                        },
                    );
                }
            }
            EV_OPP_UPDATED => {
                if let Ok(p) = serde_json::from_value::<OpportunityUpdatedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.id)
                {
                    if let Some(t) = p.title {
                        st.title = t;
                    }
                    if let Some(s) = p.stage {
                        if is_closed_stage(&s) && st.closed_at.is_none() {
                            st.closed_at = Some(p.updated_at);
                        } else if !is_closed_stage(&s) {
                            st.closed_at = None;
                        }
                        st.stage = s;
                    }
                    if let Some(a) = p.amount {
                        st.amount = round_2dp(a);
                    }
                    if let Some(prob) = p.probability_pct {
                        st.probability_pct = prob;
                    }
                    if let Some(dt) = p.expected_close_date {
                        st.expected_close_date = dt;
                    }
                    if let Some(owner) = p.owner_user_id {
                        st.owner_user_id = owner;
                        st.owner_display_name = p.owner_display_name;
                    }
                    if p.quote_id_changed {
                        st.quote_id = p.quote_id;
                    }
                    if p.sales_order_id_changed {
                        st.sales_order_id = p.sales_order_id;
                    }
                    if p.next_step_changed {
                        st.next_step = p.next_step;
                    }
                    if p.loss_reason_changed {
                        st.loss_reason = p.loss_reason;
                    }
                    if p.notes_changed {
                        st.notes = p.notes;
                    }
                    st.updated_at = p.updated_at;
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_opportunities(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, OpportunityState>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_OPPORTUNITY.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    Ok(replay_opportunities(events))
}

fn load_single_opportunity(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested_company: Option<&str>,
    id: &str,
) -> Result<OpportunityState, ApiV2Err> {
    let trimmed = id.trim();
    let preferred = resolve_company_code(db, principal, requested_company)?;
    let evs = db
        .query(&EventFilter {
            company: Some(preferred),
            aggregate_type: Some(AGG_OPPORTUNITY.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    if let Some(opp) = replay_opportunities(evs).remove(trimmed) {
        enforce_crm_scope(principal, &opp.company, None)?;
        return Ok(opp);
    }
    if requested_company.is_none() {
        let all = db
            .query(&EventFilter {
                aggregate_type: Some(AGG_OPPORTUNITY.to_string()),
                aggregate_id: Some(trimmed.to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        if let Some(opp) = replay_opportunities(all).remove(trimmed) {
            enforce_crm_scope(principal, &opp.company, None)?;
            return Ok(opp);
        }
    }
    Err(ApiV2Err::not_found(format!(
        "Opportunity '{trimmed}' was not found"
    )))
}

fn hydrate_opportunity_json(
    opp: &OpportunityState,
    customers: &BTreeMap<String, CustomerRecord>,
    members: &[TenantMemberView],
) -> Value {
    let (owner_name, owner_email) = resolve_member_display(
        members,
        &opp.owner_user_id,
        opp.owner_display_name.as_deref(),
    );
    let customer_name = customers
        .get(&opp.customer_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| opp.customer_id.clone());
    json!({
        "id": opp.id,
        "company": opp.company.as_str(),
        "title": opp.title,
        "customer_id": opp.customer_id,
        "customer_name": customer_name,
        "stage": opp.stage,
        "is_closed": is_closed_stage(&opp.stage),
        "amount": fmt_2dp(opp.amount),
        "weighted_amount": fmt_2dp(opp.weighted_amount()),
        "currency": opp.currency,
        "probability_pct": opp.probability_pct,
        "expected_close_date": opp.expected_close_date,
        "owner_user_id": opp.owner_user_id,
        "owner_name": owner_name,
        "owner_email": owner_email,
        "quote_id": opp.quote_id,
        "sales_order_id": opp.sales_order_id,
        "next_step": opp.next_step,
        "loss_reason": opp.loss_reason,
        "notes": opp.notes,
        "created_by": opp.created_by,
        "created_at": opp.created_at,
        "updated_at": opp.updated_at,
        "closed_at": opp.closed_at,
    })
}

#[derive(Debug, Default, Deserialize)]
struct ListOpportunitiesQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default)]
    owner_user_id: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    include_closed: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct CreateOpportunityBody {
    #[serde(default)]
    company: Option<String>,
    title: String,
    customer_id: String,
    #[serde(default)]
    stage: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    amount: Decimal,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    probability_pct: Option<i32>,
    #[serde(default)]
    expected_close_date: Option<String>,
    #[serde(default)]
    owner_user_id: Option<String>,
    #[serde(default)]
    quote_id: Option<String>,
    #[serde(default)]
    sales_order_id: Option<String>,
    #[serde(default)]
    next_step: Option<String>,
    #[serde(default)]
    loss_reason: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PatchOpportunityBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    amount: Option<Decimal>,
    #[serde(default)]
    probability_pct: Option<i32>,
    #[serde(default)]
    expected_close_date: Option<String>,
    #[serde(default)]
    owner_user_id: Option<String>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    quote_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    sales_order_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    next_step: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    loss_reason: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    notes: Option<Option<String>>,
}

async fn list_opportunities(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListOpportunitiesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let stage_filter = match trim_opt(query.stage.as_deref()) {
        Some(raw) => Some(parse_stage(&raw)?),
        None => None,
    };
    let owner_filter = trim_opt(query.owner_user_id.as_deref());
    let customer_filter = trim_opt(query.customer_id.as_deref());
    let include_closed = query.include_closed.unwrap_or(true);

    let customers = load_customers_map(&db, &company)?;
    let members = load_tenant_members_view(&state, &tenant)?;
    let mut opps: Vec<OpportunityState> = load_company_opportunities(&db, &company)?
        .into_values()
        .filter(|o| stage_filter.is_none_or(|s| o.stage == s))
        .filter(|o| {
            owner_filter
                .as_deref()
                .is_none_or(|uid| o.owner_user_id == uid)
        })
        .filter(|o| {
            customer_filter
                .as_deref()
                .is_none_or(|cid| o.customer_id == cid)
        })
        .filter(|o| {
            include_closed || stage_filter.is_some() || !is_closed_stage(&o.stage)
        })
        .collect();
    opps.sort_by(|a, b| {
        a.expected_close_date
            .cmp(&b.expected_close_date)
            .then(b.updated_at.cmp(&a.updated_at))
    });

    let total_unweighted: Decimal = opps.iter().map(|o| o.amount).sum();
    let total_weighted: Decimal = opps.iter().map(OpportunityState::weighted_amount).sum();
    let rows: Vec<Value> = opps
        .iter()
        .map(|o| hydrate_opportunity_json(o, &customers, &members))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "total": rows.len(),
        "total_unweighted": fmt_2dp(total_unweighted),
        "total_weighted": fmt_2dp(total_weighted),
        "opportunities": rows,
    }))
}

async fn get_opportunity(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let opp = load_single_opportunity(&db, &principal, query.company.as_deref(), &id)?;
    enforce_tenant_read(&principal, &opp.company)?;

    let customers = load_customers_map(&db, &opp.company)?;
    let members = load_tenant_members_view(&state, &tenant)?;
    ok_v2(hydrate_opportunity_json(&opp, &customers, &members))
}

async fn create_opportunity(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "create sales opportunities")?;

    let req: CreateOpportunityBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err(ApiV2Err::validation("Opportunity title must not be empty"));
    }
    let customer = load_customer_for_company(&db, &company, &req.customer_id, true)?;

    let stage = match trim_opt(req.stage.as_deref()) {
        Some(raw) => parse_stage(&raw)?,
        None => "lead",
    };
    if req.amount < Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Opportunity amount must be zero or positive",
        ));
    }
    let amount = round_2dp(req.amount);

    let probability_pct: u8 = match req.probability_pct {
        Some(p) if (0..=100).contains(&p) => p as u8,
        Some(_) => {
            return Err(ApiV2Err::validation(
                "Probability percentage must be between 0 and 100",
            ));
        }
        None => default_probability_for_stage(stage),
    };

    let expected_close_date = match trim_opt(req.expected_close_date.as_deref()) {
        Some(raw) => parse_naive_date(&raw, "expected_close_date")?,
        None => today_utc() + Duration::days(30),
    };

    let currency = match trim_opt(req.currency.as_deref()) {
        Some(raw) => Currency::new(&raw)
            .map_err(map_erp_err_v2)?
            .as_str()
            .to_string(),
        None => load_company_currency(&db, &company).as_str().to_string(),
    };

    let members = load_tenant_members_view(&state, &tenant)?;
    let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
        Some(raw) => {
            let m = find_active_member(&members, &raw)?;
            (m.user_id.clone(), Some(m.display_name.clone()))
        }
        None => (principal.actor.id.clone(), Some(principal.display_name.clone())),
    };

    let seq = db
        .next_sequence(&format!("OPP-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let id = format!("OPP-{seq:05}");
    let now = Utc::now();

    let payload = OpportunityCreatedPayload {
        id: id.clone(),
        title,
        customer_id: customer.data.id.as_str().to_string(),
        stage: stage.to_string(),
        amount,
        currency,
        probability_pct,
        expected_close_date,
        owner_user_id,
        owner_display_name,
        quote_id: trim_opt(req.quote_id.as_deref()),
        sales_order_id: trim_opt(req.sales_order_id.as_deref()),
        next_step: trim_opt(req.next_step.as_deref()),
        loss_reason: trim_opt(req.loss_reason.as_deref()),
        notes: trim_opt(req.notes.as_deref()),
        created_by: principal.actor.id.clone(),
        created_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_OPPORTUNITY,
        &id,
        EV_OPP_CREATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing opportunity: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_OPP_CREATED,
            "company": company.as_str(),
            "opportunity_id": id,
            "stage": stage,
            "actor": principal.actor.id,
        }),
    );

    let opp = load_single_opportunity(&db, &principal, Some(company.as_str()), &id)?;
    let customers = load_customers_map(&db, &company)?;
    created_v2(hydrate_opportunity_json(&opp, &customers, &members))
}

async fn patch_opportunity(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "update sales opportunities")?;

    let req: PatchOpportunityBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let existing = load_single_opportunity(&db, &principal, req.company.as_deref(), &id)?;
    let company = existing.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    let title = match req.title {
        Some(t) => {
            let trimmed = t.trim().to_string();
            if trimmed.is_empty() {
                return Err(ApiV2Err::validation("Opportunity title must not be empty"));
            }
            Some(trimmed)
        }
        None => None,
    };

    let stage = match trim_opt(req.stage.as_deref()) {
        Some(raw) => Some(parse_stage(&raw)?.to_string()),
        None => None,
    };

    let amount = match req.amount {
        Some(a) if a < Decimal::ZERO => {
            return Err(ApiV2Err::validation(
                "Opportunity amount must be zero or positive",
            ));
        }
        Some(a) => Some(round_2dp(a)),
        None => None,
    };

    let probability_pct = match req.probability_pct {
        Some(p) if (0..=100).contains(&p) => Some(p as u8),
        Some(_) => {
            return Err(ApiV2Err::validation(
                "Probability percentage must be between 0 and 100",
            ));
        }
        None => stage.as_deref().map(default_probability_for_stage),
    };

    let expected_close_date = match trim_opt(req.expected_close_date.as_deref()) {
        Some(raw) => Some(parse_naive_date(&raw, "expected_close_date")?),
        None => None,
    };

    let members = load_tenant_members_view(&state, &tenant)?;
    let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
        Some(raw) => {
            let m = find_active_member(&members, &raw)?;
            (Some(m.user_id.clone()), Some(m.display_name.clone()))
        }
        None => (None, None),
    };

    let (quote_id_changed, quote_id) = match req.quote_id {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    };
    let (sales_order_id_changed, sales_order_id) = match req.sales_order_id {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    };
    let (next_step_changed, next_step) = match req.next_step {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    };
    let (loss_reason_changed, loss_reason) = match req.loss_reason {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    };
    let (notes_changed, notes) = match req.notes {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    };

    let payload = OpportunityUpdatedPayload {
        id: existing.id.clone(),
        title,
        stage,
        amount,
        probability_pct,
        expected_close_date,
        owner_user_id,
        owner_display_name,
        quote_id_changed,
        quote_id,
        sales_order_id_changed,
        sales_order_id,
        next_step_changed,
        next_step,
        loss_reason_changed,
        loss_reason,
        notes_changed,
        notes,
        updated_by: principal.actor.id.clone(),
        updated_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_OPPORTUNITY,
        &existing.id,
        EV_OPP_UPDATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing opportunity update: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_OPP_UPDATED,
            "company": company.as_str(),
            "opportunity_id": existing.id,
            "actor": principal.actor.id,
        }),
    );

    let updated = load_single_opportunity(&db, &principal, Some(company.as_str()), &existing.id)?;
    let customers = load_customers_map(&db, &company)?;
    ok_v2(hydrate_opportunity_json(&updated, &customers, &members))
}

async fn get_forecast(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let members = load_tenant_members_view(&state, &tenant)?;
    let opps: Vec<OpportunityState> = load_company_opportunities(&db, &company)?
        .into_values()
        .collect();

    let mut total_unweighted = Decimal::ZERO;
    let mut total_weighted = Decimal::ZERO;
    let mut closed_won_total = Decimal::ZERO;
    let mut closed_lost_total = Decimal::ZERO;
    let mut open_count = 0usize;

    let mut stage_agg: BTreeMap<String, (usize, Decimal, Decimal)> = BTreeMap::new();
    for &s in OPPORTUNITY_STAGES {
        stage_agg.insert(s.to_string(), (0, Decimal::ZERO, Decimal::ZERO));
    }
    let mut month_agg: BTreeMap<String, (usize, Decimal, Decimal, Decimal)> = BTreeMap::new();
    let mut owner_agg: BTreeMap<String, (Option<String>, usize, Decimal, Decimal, Decimal)> =
        BTreeMap::new();

    for opp in &opps {
        let weighted = opp.weighted_amount();
        let entry_s = stage_agg
            .entry(opp.stage.clone())
            .or_insert((0, Decimal::ZERO, Decimal::ZERO));
        entry_s.0 += 1;
        entry_s.1 += opp.amount;
        entry_s.2 += weighted;

        let month_key = opp.expected_close_date.format("%Y-%m").to_string();
        let entry_m = month_agg
            .entry(month_key)
            .or_insert((0, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
        let entry_o = owner_agg
            .entry(opp.owner_user_id.clone())
            .or_insert((opp.owner_display_name.clone(), 0, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));

        if opp.stage == "closed_won" {
            closed_won_total += opp.amount;
            entry_m.3 += opp.amount;
            entry_o.4 += opp.amount;
        } else if opp.stage == "closed_lost" {
            closed_lost_total += opp.amount;
        } else {
            open_count += 1;
            total_unweighted += opp.amount;
            total_weighted += weighted;
            entry_m.0 += 1;
            entry_m.1 += opp.amount;
            entry_m.2 += weighted;
            entry_o.1 += 1;
            entry_o.2 += opp.amount;
            entry_o.3 += weighted;
        }
    }

    let by_stage: Vec<Value> = OPPORTUNITY_STAGES
        .iter()
        .map(|&s| {
            let (count, unw, w) = stage_agg
                .get(s)
                .copied()
                .unwrap_or((0, Decimal::ZERO, Decimal::ZERO));
            json!({
                "stage": s,
                "count": count,
                "unweighted_total": fmt_2dp(unw),
                "weighted_total": fmt_2dp(w),
            })
        })
        .collect();

    let by_month: Vec<Value> = month_agg
        .into_iter()
        .map(|(month, (open_cnt, unw, w, won))| {
            json!({
                "month": month,
                "open_count": open_cnt,
                "unweighted_total": fmt_2dp(unw),
                "weighted_total": fmt_2dp(w),
                "closed_won_total": fmt_2dp(won),
            })
        })
        .collect();

    let by_owner: Vec<Value> = owner_agg
        .into_iter()
        .map(|(uid, (fallback_name, open_cnt, unw, w, won))| {
            let (owner_name, owner_email) =
                resolve_member_display(&members, &uid, fallback_name.as_deref());
            json!({
                "owner_user_id": uid,
                "owner_name": owner_name,
                "owner_email": owner_email,
                "open_count": open_cnt,
                "unweighted_total": fmt_2dp(unw),
                "weighted_total": fmt_2dp(w),
                "closed_won_total": fmt_2dp(won),
            })
        })
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "open_count": open_count,
        "total_count": opps.len(),
        "total_unweighted": fmt_2dp(total_unweighted),
        "total_weighted": fmt_2dp(total_weighted),
        "closed_won_total": fmt_2dp(closed_won_total),
        "closed_lost_total": fmt_2dp(closed_lost_total),
        "by_stage": by_stage,
        "by_month": by_month,
        "by_owner": by_owner,
    }))
}

// ============================================================================
// 2. Customer Activity Log & Follow-ups
// ============================================================================

fn parse_activity_kind(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "call" => Ok("call"),
        "email" => Ok("email"),
        "meeting" => Ok("meeting"),
        "note" => Ok("note"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported activity kind '{other}'. Choose one of: call, email, meeting, note."
        ))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActivityLoggedPayload {
    id: String,
    customer_id: String,
    kind: String,
    subject: String,
    #[serde(default)]
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact_phone: Option<String>,
    occurred_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_up_due_date: Option<NaiveDate>,
    #[serde(default)]
    follow_up_completed: bool,
    owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opportunity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActivityUpdatedPayload {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(default)]
    outcome_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    #[serde(default)]
    follow_up_due_date_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_up_due_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_up_completed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_display_name: Option<String>,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct ActivityState {
    id: String,
    company: CompanyCode,
    customer_id: String,
    kind: String,
    subject: String,
    summary: String,
    outcome: Option<String>,
    contact_name: Option<String>,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    occurred_at: DateTime<Utc>,
    follow_up_due_date: Option<NaiveDate>,
    follow_up_completed: bool,
    follow_up_completed_at: Option<DateTime<Utc>>,
    owner_user_id: String,
    owner_display_name: Option<String>,
    opportunity_id: Option<String>,
    sales_order_id: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn replay_activities(events: Vec<EventEnvelope>) -> BTreeMap<String, ActivityState> {
    let mut map = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_ACT_LOGGED => {
                if let Ok(p) = serde_json::from_value::<ActivityLoggedPayload>(ev.payload) {
                    map.insert(
                        p.id.clone(),
                        ActivityState {
                            id: p.id,
                            company: ev.company,
                            customer_id: p.customer_id,
                            kind: p.kind,
                            subject: p.subject,
                            summary: p.summary,
                            outcome: p.outcome,
                            contact_name: p.contact_name,
                            contact_email: p.contact_email,
                            contact_phone: p.contact_phone,
                            occurred_at: p.occurred_at,
                            follow_up_due_date: p.follow_up_due_date,
                            follow_up_completed: p.follow_up_completed,
                            follow_up_completed_at: None,
                            owner_user_id: p.owner_user_id,
                            owner_display_name: p.owner_display_name,
                            opportunity_id: p.opportunity_id,
                            sales_order_id: p.sales_order_id,
                            created_by: p.created_by,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                        },
                    );
                }
            }
            EV_ACT_UPDATED => {
                if let Ok(p) = serde_json::from_value::<ActivityUpdatedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.id)
                {
                    if let Some(s) = p.subject {
                        st.subject = s;
                    }
                    if let Some(s) = p.summary {
                        st.summary = s;
                    }
                    if p.outcome_changed {
                        st.outcome = p.outcome;
                    }
                    if p.follow_up_due_date_changed {
                        st.follow_up_due_date = p.follow_up_due_date;
                    }
                    if let Some(done) = p.follow_up_completed {
                        st.follow_up_completed = done;
                        st.follow_up_completed_at = if done { Some(p.updated_at) } else { None };
                    }
                    if let Some(uid) = p.owner_user_id {
                        st.owner_user_id = uid;
                        st.owner_display_name = p.owner_display_name;
                    }
                    st.updated_at = p.updated_at;
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_activities(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, ActivityState>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_ACTIVITY.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    Ok(replay_activities(events))
}

fn load_single_activity(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested_company: Option<&str>,
    id: &str,
) -> Result<ActivityState, ApiV2Err> {
    let trimmed = id.trim();
    let preferred = resolve_company_code(db, principal, requested_company)?;
    let evs = db
        .query(&EventFilter {
            company: Some(preferred),
            aggregate_type: Some(AGG_ACTIVITY.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    if let Some(act) = replay_activities(evs).remove(trimmed) {
        enforce_crm_scope(principal, &act.company, None)?;
        return Ok(act);
    }
    if requested_company.is_none() {
        let all = db
            .query(&EventFilter {
                aggregate_type: Some(AGG_ACTIVITY.to_string()),
                aggregate_id: Some(trimmed.to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        if let Some(act) = replay_activities(all).remove(trimmed) {
            enforce_crm_scope(principal, &act.company, None)?;
            return Ok(act);
        }
    }
    Err(ApiV2Err::not_found(format!(
        "Activity '{trimmed}' was not found"
    )))
}

fn hydrate_activity_json(
    act: &ActivityState,
    customer: Option<&CustomerRecord>,
    members: &[TenantMemberView],
    today: NaiveDate,
) -> Value {
    let (owner_name, owner_email) = resolve_member_display(
        members,
        &act.owner_user_id,
        act.owner_display_name.as_deref(),
    );
    let eff_email = act
        .contact_email
        .clone()
        .or_else(|| customer.and_then(customer_best_email));
    let eff_phone = act
        .contact_phone
        .clone()
        .or_else(|| customer.and_then(customer_best_phone));
    let is_overdue = act
        .follow_up_due_date
        .is_some_and(|due| !act.follow_up_completed && due < today);

    json!({
        "id": act.id,
        "company": act.company.as_str(),
        "customer_id": act.customer_id,
        "customer_name": customer.map(|c| c.name.clone()).unwrap_or_else(|| act.customer_id.clone()),
        "kind": act.kind,
        "subject": act.subject,
        "summary": act.summary,
        "outcome": act.outcome,
        "contact_name": act.contact_name,
        "contact_email": eff_email,
        "contact_phone": eff_phone,
        "mailto_href": build_mailto_href(eff_email.as_deref()),
        "tel_href": build_tel_href(eff_phone.as_deref()),
        "occurred_at": act.occurred_at,
        "follow_up_due_date": act.follow_up_due_date,
        "follow_up_completed": act.follow_up_completed,
        "follow_up_completed_at": act.follow_up_completed_at,
        "is_overdue": is_overdue,
        "owner_user_id": act.owner_user_id,
        "owner_name": owner_name,
        "owner_email": owner_email,
        "opportunity_id": act.opportunity_id,
        "sales_order_id": act.sales_order_id,
        "created_by": act.created_by,
        "created_at": act.created_at,
        "updated_at": act.updated_at,
    })
}

#[derive(Debug, Deserialize)]
struct CreateActivityBody {
    #[serde(default)]
    company: Option<String>,
    kind: String,
    subject: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    contact_name: Option<String>,
    #[serde(default)]
    contact_email: Option<String>,
    #[serde(default)]
    contact_phone: Option<String>,
    #[serde(default)]
    occurred_at: Option<String>,
    #[serde(default)]
    follow_up_due_date: Option<String>,
    #[serde(default)]
    owner_user_id: Option<String>,
    #[serde(default)]
    opportunity_id: Option<String>,
    #[serde(default)]
    sales_order_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PatchActivityBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    outcome: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    follow_up_due_date: Option<Option<String>>,
    #[serde(default)]
    follow_up_completed: Option<bool>,
    #[serde(default)]
    owner_user_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ListFollowUpsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    owner_user_id: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    include_completed: bool,
    #[serde(default)]
    overdue_only: bool,
}

async fn list_customer_activities(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let members = load_tenant_members_view(&state, &tenant)?;
    let today = today_utc();

    let mut list: Vec<ActivityState> = load_company_activities(&db, &company)?
        .into_values()
        .filter(|a| a.customer_id == cust.id.as_str())
        .collect();
    list.sort_by(|a, b| b.occurred_at.cmp(&a.occurred_at).then(b.id.cmp(&a.id)));

    let open_follow_up_count = list
        .iter()
        .filter(|a| a.follow_up_due_date.is_some() && !a.follow_up_completed)
        .count();
    let activities: Vec<Value> = list
        .iter()
        .map(|a| hydrate_activity_json(a, Some(&cust), &members, today))
        .collect();

    let cust_email = customer_best_email(&cust);
    let cust_phone = customer_best_phone(&cust);
    let owner = load_customer_owner_state(&db, &company, cust.id.as_str())?;
    let owner_json = owner.map(|o| hydrate_owner_json(&company, &cust, &o, &members));

    ok_v2(json!({
        "company": company.as_str(),
        "customer_id": cust.id.as_str(),
        "customer_name": cust.name,
        "customer_email": cust_email,
        "customer_phone": cust_phone,
        "mailto_href": build_mailto_href(cust_email.as_deref()),
        "tel_href": build_tel_href(cust_phone.as_deref()),
        "account_owner": owner_json,
        "open_follow_up_count": open_follow_up_count,
        "total": activities.len(),
        "activities": activities,
    }))
}

async fn create_customer_activity(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "log customer activities")?;

    let req: CreateActivityBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let kind = parse_activity_kind(&req.kind)?;
    let subject = req.subject.trim().to_string();
    if subject.is_empty() {
        return Err(ApiV2Err::validation("Activity subject must not be empty"));
    }

    let now = Utc::now();
    let occurred_at = match trim_opt(req.occurred_at.as_deref()) {
        Some(raw) => parse_datetime_utc(&raw, "occurred_at")?,
        None => now,
    };
    let follow_up_due_date = match trim_opt(req.follow_up_due_date.as_deref()) {
        Some(raw) => Some(parse_naive_date(&raw, "follow_up_due_date")?),
        None => None,
    };

    let members = load_tenant_members_view(&state, &tenant)?;
    let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
        Some(raw) => {
            let m = find_active_member(&members, &raw)?;
            (m.user_id.clone(), Some(m.display_name.clone()))
        }
        None => (principal.actor.id.clone(), Some(principal.display_name.clone())),
    };

    let seq = db
        .next_sequence(&format!("ACT-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let id = format!("ACT-{seq:05}");

    let payload = ActivityLoggedPayload {
        id: id.clone(),
        customer_id: cust.id.as_str().to_string(),
        kind: kind.to_string(),
        subject,
        summary: req.summary.trim().to_string(),
        outcome: trim_opt(req.outcome.as_deref()),
        contact_name: trim_opt(req.contact_name.as_deref()),
        contact_email: trim_opt(req.contact_email.as_deref()),
        contact_phone: trim_opt(req.contact_phone.as_deref()),
        occurred_at,
        follow_up_due_date,
        follow_up_completed: false,
        owner_user_id,
        owner_display_name,
        opportunity_id: trim_opt(req.opportunity_id.as_deref()),
        sales_order_id: trim_opt(req.sales_order_id.as_deref()),
        created_by: principal.actor.id.clone(),
        created_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_ACTIVITY,
        &id,
        EV_ACT_LOGGED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing activity: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_ACT_LOGGED,
            "company": company.as_str(),
            "activity_id": id,
            "customer_id": cust.id.as_str(),
            "actor": principal.actor.id,
        }),
    );

    let saved = load_single_activity(&db, &principal, Some(company.as_str()), &id)?;
    created_v2(hydrate_activity_json(&saved, Some(&cust), &members, today_utc()))
}

async fn patch_activity(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "update customer activities")?;

    let req: PatchActivityBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let existing = load_single_activity(&db, &principal, req.company.as_deref(), &id)?;
    let company = existing.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    let subject = match req.subject {
        Some(s) => {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                return Err(ApiV2Err::validation("Activity subject must not be empty"));
            }
            Some(trimmed)
        }
        None => None,
    };
    let summary = req.summary.map(|s| s.trim().to_string());
    let (outcome_changed, outcome) = match req.outcome {
        None => (false, None),
        Some(inner) => (true, trim_opt(inner.as_deref())),
    };
    let (follow_up_due_date_changed, follow_up_due_date) = match req.follow_up_due_date {
        None => (false, None),
        Some(None) => (true, None),
        Some(Some(raw)) if raw.trim().is_empty() => (true, None),
        Some(Some(raw)) => (true, Some(parse_naive_date(&raw, "follow_up_due_date")?)),
    };

    let members = load_tenant_members_view(&state, &tenant)?;
    let (owner_user_id, owner_display_name) = match trim_opt(req.owner_user_id.as_deref()) {
        Some(raw) => {
            let m = find_active_member(&members, &raw)?;
            (Some(m.user_id.clone()), Some(m.display_name.clone()))
        }
        None => (None, None),
    };

    let payload = ActivityUpdatedPayload {
        id: existing.id.clone(),
        subject,
        summary,
        outcome_changed,
        outcome,
        follow_up_due_date_changed,
        follow_up_due_date,
        follow_up_completed: req.follow_up_completed,
        owner_user_id,
        owner_display_name,
        updated_by: principal.actor.id.clone(),
        updated_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_ACTIVITY,
        &existing.id,
        EV_ACT_UPDATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing activity update: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_ACT_UPDATED,
            "company": company.as_str(),
            "activity_id": existing.id,
            "actor": principal.actor.id,
        }),
    );

    let updated = load_single_activity(&db, &principal, Some(company.as_str()), &existing.id)?;
    let cust = db
        .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, &updated.customer_id))
        .ok()
        .flatten()
        .map(|s| s.data);
    ok_v2(hydrate_activity_json(
        &updated,
        cust.as_ref(),
        &members,
        today_utc(),
    ))
}

async fn list_follow_ups(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListFollowUpsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let owner_filter = trim_opt(query.owner_user_id.as_deref());
    let customer_filter = trim_opt(query.customer_id.as_deref());
    let today = today_utc();

    let customers = load_customers_map(&db, &company)?;
    let members = load_tenant_members_view(&state, &tenant)?;

    let mut items: Vec<ActivityState> = load_company_activities(&db, &company)?
        .into_values()
        .filter(|a| a.follow_up_due_date.is_some())
        .filter(|a| query.include_completed || !a.follow_up_completed)
        .filter(|a| {
            owner_filter
                .as_deref()
                .is_none_or(|uid| a.owner_user_id == uid)
        })
        .filter(|a| {
            customer_filter
                .as_deref()
                .is_none_or(|cid| a.customer_id == cid)
        })
        .filter(|a| {
            if !query.overdue_only {
                return true;
            }
            a.follow_up_due_date
                .is_some_and(|d| !a.follow_up_completed && d < today)
        })
        .collect();

    items.sort_by(|a, b| {
        a.follow_up_due_date
            .cmp(&b.follow_up_due_date)
            .then(a.created_at.cmp(&b.created_at))
    });

    let overdue_count = items
        .iter()
        .filter(|a| {
            a.follow_up_due_date
                .is_some_and(|d| !a.follow_up_completed && d < today)
        })
        .count();

    let follow_ups: Vec<Value> = items
        .iter()
        .map(|a| hydrate_activity_json(a, customers.get(&a.customer_id), &members, today))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "total": follow_ups.len(),
        "overdue_count": overdue_count,
        "follow_ups": follow_ups,
    }))
}

// ============================================================================
// 3. Account Owner & Multiple Ship-To Locations
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CustomerOwnerAssignedPayload {
    customer_id: String,
    owner_user_id: String,
    owner_display_name: String,
    owner_email: String,
    assigned_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assigned_by_display_name: Option<String>,
    assigned_at: DateTime<Utc>,
}

fn load_customer_owner_state(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
) -> Result<Option<CustomerOwnerAssignedPayload>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_CUSTOMER_OWNER.to_string()),
            aggregate_id: Some(customer_id.to_string()),
            event_type: Some(EV_OWNER_ASSIGNED.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut latest = None;
    for ev in events {
        if let Ok(p) = serde_json::from_value::<CustomerOwnerAssignedPayload>(ev.payload) {
            latest = Some(p);
        }
    }
    Ok(latest)
}

fn hydrate_owner_json(
    company: &CompanyCode,
    customer: &CustomerRecord,
    owner: &CustomerOwnerAssignedPayload,
    members: &[TenantMemberView],
) -> Value {
    let member_opt = members.iter().find(|m| m.user_id == owner.owner_user_id);
    let (owner_name, owner_email) =
        resolve_member_display(members, &owner.owner_user_id, Some(&owner.owner_display_name));
    let (assigned_by_name, _) = resolve_member_display(
        members,
        &owner.assigned_by,
        owner.assigned_by_display_name.as_deref(),
    );
    let role_labels: Vec<&'static str> = member_opt
        .map(|m| m.roles.iter().copied().map(format_friendly_role).collect())
        .unwrap_or_default();
    let primary_role = role_labels.first().copied();

    json!({
        "company": company.as_str(),
        "customer_id": customer.id.as_str(),
        "customer_name": customer.name,
        "owner_user_id": owner.owner_user_id,
        "owner_name": owner_name,
        "owner_email": owner_email.unwrap_or_else(|| owner.owner_email.clone()),
        "owner_role": primary_role,
        "owner_role_labels": role_labels,
        "assigned_by": owner.assigned_by,
        "assigned_by_name": assigned_by_name,
        "assigned_at": owner.assigned_at,
    })
}

#[derive(Debug, Deserialize)]
struct PatchCustomerOwnerBody {
    #[serde(default)]
    company: Option<String>,
    owner_user_id: String,
}

async fn get_customer_owner(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let members = load_tenant_members_view(&state, &tenant)?;
    let owner = load_customer_owner_state(&db, &company, cust.id.as_str())?;

    match owner {
        Some(o) => ok_v2(hydrate_owner_json(&company, &cust, &o, &members)),
        None => ok_v2(json!({
            "company": company.as_str(),
            "customer_id": cust.id.as_str(),
            "customer_name": cust.name,
            "owner_user_id": Value::Null,
            "owner_name": Value::Null,
            "owner_email": Value::Null,
        })),
    }
}

async fn patch_customer_owner(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(
        &principal,
        PERMS_CUSTOMER_ADMIN,
        "assign customer account owners",
    )?;

    let req: PatchCustomerOwnerBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    if req.owner_user_id.trim().is_empty() {
        return Err(ApiV2Err::validation("owner_user_id must not be empty"));
    }
    let members = load_tenant_members_view(&state, &tenant)?;
    let member = find_active_member(&members, &req.owner_user_id)?;

    let payload = CustomerOwnerAssignedPayload {
        customer_id: cust.id.as_str().to_string(),
        owner_user_id: member.user_id.clone(),
        owner_display_name: member.display_name.clone(),
        owner_email: member.email.clone(),
        assigned_by: principal.actor.id.clone(),
        assigned_by_display_name: Some(principal.display_name.clone()),
        assigned_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_CUSTOMER_OWNER,
        cust.id.as_str(),
        EV_OWNER_ASSIGNED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing owner assignment: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_OWNER_ASSIGNED,
            "company": company.as_str(),
            "customer_id": cust.id.as_str(),
            "owner_user_id": member.user_id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(hydrate_owner_json(&company, &cust, &payload, &members))
}

// ---- Multiple Ship-To Locations ----

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ShipToRecord {
    id: String,
    customer_id: String,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipient_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    address: PostalAddress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_instructions: Option<String>,
    #[serde(default)]
    is_default: bool,
    #[serde(default)]
    seeded_from_master: bool,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ShipToDeletedPayload {
    id: String,
    customer_id: String,
    deleted_by: String,
    deleted_at: DateTime<Utc>,
}

#[derive(Debug, Default, Deserialize)]
struct FlexAddressInput {
    #[serde(default, alias = "line1")]
    street: Option<String>,
    #[serde(default, alias = "line2")]
    street2: Option<String>,
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default, alias = "zip")]
    postal_code: Option<String>,
    #[serde(default, alias = "country")]
    country_iso2: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpsertShipToBody {
    #[serde(default)]
    company: Option<String>,
    label: String,
    #[serde(default)]
    recipient_name: Option<String>,
    #[serde(default)]
    phone: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    address: Option<FlexAddressInput>,
    #[serde(default, alias = "line1")]
    street: Option<String>,
    #[serde(default, alias = "line2")]
    street2: Option<String>,
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default, alias = "zip")]
    postal_code: Option<String>,
    #[serde(default, alias = "country")]
    country_iso2: Option<String>,
    #[serde(default)]
    delivery_instructions: Option<String>,
    #[serde(default)]
    is_default: Option<bool>,
}

fn resolve_postal_address(req: &UpsertShipToBody) -> Result<PostalAddress, ApiV2Err> {
    let nested = req.address.as_ref();
    let street = trim_opt(
        nested
            .and_then(|a| a.street.as_deref())
            .or(req.street.as_deref()),
    )
    .unwrap_or_default();
    let street2 = trim_opt(
        nested
            .and_then(|a| a.street2.as_deref())
            .or(req.street2.as_deref()),
    );
    let city = trim_opt(
        nested
            .and_then(|a| a.city.as_deref())
            .or(req.city.as_deref()),
    )
    .unwrap_or_default();
    let state = trim_opt(
        nested
            .and_then(|a| a.state.as_deref())
            .or(req.state.as_deref()),
    )
    .unwrap_or_default();
    let postal_code = trim_opt(
        nested
            .and_then(|a| a.postal_code.as_deref())
            .or(req.postal_code.as_deref()),
    )
    .unwrap_or_default();
    let country_iso2 = trim_opt(
        nested
            .and_then(|a| a.country_iso2.as_deref())
            .or(req.country_iso2.as_deref()),
    )
    .unwrap_or_else(|| "US".to_string());

    if street.is_empty() || city.is_empty() {
        return Err(ApiV2Err::validation(
            "Ship-to address requires at least a street (line1) and city",
        ));
    }

    Ok(PostalAddress {
        street,
        street2,
        city,
        state,
        postal_code,
        country_iso2,
    })
}

fn address_has_content(addr: &PostalAddress) -> bool {
    !addr.street.trim().is_empty() || !addr.city.trim().is_empty()
}

fn load_customer_ship_to_locations(
    db: &TenantDb,
    company: &CompanyCode,
    customer: &CustomerRecord,
) -> Result<(Vec<ShipToRecord>, bool), ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_SHIP_TO.to_string()),
            aggregate_id: Some(customer.id.as_str().to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;

    let has_events = !events.is_empty();
    let mut map: BTreeMap<String, ShipToRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_SHIP_TO_UPSERTED => {
                if let Ok(rec) = serde_json::from_value::<ShipToRecord>(ev.payload) {
                    if rec.is_default {
                        for existing in map.values_mut() {
                            existing.is_default = false;
                        }
                    }
                    map.insert(rec.id.clone(), rec);
                }
            }
            EV_SHIP_TO_DELETED => {
                if let Ok(p) = serde_json::from_value::<ShipToDeletedPayload>(ev.payload) {
                    map.remove(&p.id);
                }
            }
            _ => {}
        }
    }

    if !has_events
        && let Some(ref addr) = customer.shipping_address
        && address_has_content(addr)
    {
        map.insert(
            "PRIMARY".to_string(),
            ShipToRecord {
                id: "PRIMARY".to_string(),
                customer_id: customer.id.as_str().to_string(),
                label: "Primary Shipping Address".to_string(),
                recipient_name: Some(customer.name.clone()),
                phone: customer.phone.clone(),
                email: customer.email.clone(),
                address: addr.clone(),
                delivery_instructions: None,
                is_default: true,
                seeded_from_master: true,
                updated_at: Utc::now(),
            },
        );
    }

    let mut list: Vec<ShipToRecord> = map.into_values().collect();
    list.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.id.cmp(&b.id)));
    Ok((list, has_events))
}

fn sync_customer_default_shipping_address(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
    new_addr: Option<PostalAddress>,
) -> Result<(), ApiV2Err> {
    db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<CustomerRecord>(tx, customer_id)?
            && stored.data.company == *company
        {
            stored.data.shipping_address = new_addr;
            let _ = MasterStore::update(tx, &stored.data, stored.version)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)
}

async fn list_customer_ship_to(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let (locations, _) = load_customer_ship_to_locations(&db, &company, &cust)?;
    let members = load_tenant_members_view(&state, &tenant)?;
    let owner = load_customer_owner_state(&db, &company, cust.id.as_str())?
        .map(|o| hydrate_owner_json(&company, &cust, &o, &members));

    ok_v2(json!({
        "company": company.as_str(),
        "customer_id": cust.id.as_str(),
        "customer_name": cust.name,
        "account_owner": owner,
        "total": locations.len(),
        "locations": locations,
    }))
}

async fn create_customer_ship_to(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(
        &principal,
        PERMS_CUSTOMER_ADMIN,
        "manage customer ship-to locations",
    )?;

    let req: UpsertShipToBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let label = req.label.trim().to_string();
    if label.is_empty() {
        return Err(ApiV2Err::validation("Ship-to label must not be empty"));
    }
    let address = resolve_postal_address(&req)?;

    let (existing_locs, has_events) = load_customer_ship_to_locations(&db, &company, &cust)?;
    let is_default = req.is_default.unwrap_or(existing_locs.is_empty());

    let now = Utc::now();
    let mut events_to_append: Vec<EventEnvelope> = Vec::new();

    // Preserve any master-seeded primary shipping address when adding the first managed ship-to.
    if !has_events
        && let Some(seeded) = existing_locs.first()
        && seeded.seeded_from_master
    {
        let mut materialized = seeded.clone();
        materialized.seeded_from_master = false;
        if is_default {
            materialized.is_default = false;
        }
        materialized.updated_at = now;
        events_to_append.push(EventEnvelope::new(
            company.clone(),
            None,
            &principal.actor.id,
            CRM_WRITER_ID,
            AGG_SHIP_TO,
            cust.id.as_str(),
            EV_SHIP_TO_UPSERTED,
            serde_json::to_value(&materialized)
                .map_err(|e| ApiV2Err::internal(format!("serializing primary ship-to: {e}")))?,
        ));
    }

    let seq = db
        .next_sequence(&format!("SHIPTO-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let loc_id = format!("LOC-{seq:05}");

    let record = ShipToRecord {
        id: loc_id.clone(),
        customer_id: cust.id.as_str().to_string(),
        label,
        recipient_name: trim_opt(req.recipient_name.as_deref()),
        phone: trim_opt(req.phone.as_deref()),
        email: trim_opt(req.email.as_deref()),
        address: address.clone(),
        delivery_instructions: trim_opt(req.delivery_instructions.as_deref()),
        is_default,
        seeded_from_master: false,
        updated_at: now,
    };

    events_to_append.push(EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_SHIP_TO,
        cust.id.as_str(),
        EV_SHIP_TO_UPSERTED,
        serde_json::to_value(&record)
            .map_err(|e| ApiV2Err::internal(format!("serializing ship-to: {e}")))?,
    ));
    db.append(&events_to_append).map_err(map_erp_err_v2)?;

    if is_default {
        sync_customer_default_shipping_address(&db, &company, cust.id.as_str(), Some(address))?;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_SHIP_TO_UPSERTED,
            "company": company.as_str(),
            "customer_id": cust.id.as_str(),
            "location_id": loc_id,
            "actor": principal.actor.id,
        }),
    );

    let updated_cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let (locations, _) = load_customer_ship_to_locations(&db, &company, &updated_cust)?;
    created_v2(json!({
        "location": record,
        "locations": locations,
    }))
}

async fn update_customer_ship_to(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id, loc_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(
        &principal,
        PERMS_CUSTOMER_ADMIN,
        "update customer ship-to locations",
    )?;

    let req: UpsertShipToBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let (existing_locs, _) = load_customer_ship_to_locations(&db, &company, &cust)?;
    let prev = existing_locs
        .iter()
        .find(|l| l.id == loc_id.trim())
        .cloned()
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Ship-to location '{}' was not found for customer '{}'",
                loc_id.trim(),
                cust.id.as_str()
            ))
        })?;

    let label = req.label.trim().to_string();
    if label.is_empty() {
        return Err(ApiV2Err::validation("Ship-to label must not be empty"));
    }
    let address = resolve_postal_address(&req)?;
    let is_default = req.is_default.unwrap_or(prev.is_default);

    let updated_rec = ShipToRecord {
        id: prev.id.clone(),
        customer_id: cust.id.as_str().to_string(),
        label,
        recipient_name: trim_opt(req.recipient_name.as_deref()),
        phone: trim_opt(req.phone.as_deref()),
        email: trim_opt(req.email.as_deref()),
        address: address.clone(),
        delivery_instructions: trim_opt(req.delivery_instructions.as_deref()),
        is_default,
        seeded_from_master: false,
        updated_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_SHIP_TO,
        cust.id.as_str(),
        EV_SHIP_TO_UPSERTED,
        serde_json::to_value(&updated_rec)
            .map_err(|e| ApiV2Err::internal(format!("serializing ship-to update: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    if is_default {
        sync_customer_default_shipping_address(&db, &company, cust.id.as_str(), Some(address))?;
    }

    let updated_cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let (locations, _) = load_customer_ship_to_locations(&db, &company, &updated_cust)?;
    ok_v2(json!({
        "location": updated_rec,
        "locations": locations,
    }))
}

async fn delete_customer_ship_to(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, customer_id, loc_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(
        &principal,
        PERMS_CUSTOMER_ADMIN,
        "delete customer ship-to locations",
    )?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let (existing_locs, _) = load_customer_ship_to_locations(&db, &company, &cust)?;
    let target = existing_locs
        .iter()
        .find(|l| l.id == loc_id.trim())
        .cloned()
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "Ship-to location '{}' was not found for customer '{}'",
                loc_id.trim(),
                cust.id.as_str()
            ))
        })?;

    let now = Utc::now();
    let del_payload = ShipToDeletedPayload {
        id: target.id.clone(),
        customer_id: cust.id.as_str().to_string(),
        deleted_by: principal.actor.id.clone(),
        deleted_at: now,
    };

    let mut events = vec![EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_SHIP_TO,
        cust.id.as_str(),
        EV_SHIP_TO_DELETED,
        serde_json::to_value(&del_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing ship-to delete: {e}")))?,
    )];

    // If we deleted the default address, promote the next remaining location (if any) and sync MasterStore.
    if target.is_default {
        if let Some(mut next_default) = existing_locs
            .into_iter()
            .find(|l| l.id != target.id)
        {
            next_default.is_default = true;
            next_default.seeded_from_master = false;
            next_default.updated_at = now;
            let new_addr = next_default.address.clone();
            events.push(EventEnvelope::new(
                company.clone(),
                None,
                &principal.actor.id,
                CRM_WRITER_ID,
                AGG_SHIP_TO,
                cust.id.as_str(),
                EV_SHIP_TO_UPSERTED,
                serde_json::to_value(&next_default)
                    .map_err(|e| ApiV2Err::internal(format!("serializing default promotion: {e}")))?,
            ));
            db.append(&events).map_err(map_erp_err_v2)?;
            sync_customer_default_shipping_address(
                &db,
                &company,
                cust.id.as_str(),
                Some(new_addr),
            )?;
        } else {
            db.append(&events).map_err(map_erp_err_v2)?;
            sync_customer_default_shipping_address(&db, &company, cust.id.as_str(), None)?;
        }
    } else {
        db.append(&events).map_err(map_erp_err_v2)?;
    }

    let updated_cust = load_customer_for_company(&db, &company, &customer_id, false)?.data;
    let (locations, _) = load_customer_ship_to_locations(&db, &company, &updated_cust)?;
    ok_v2(json!({
        "deleted_id": target.id,
        "locations": locations,
    }))
}

// ============================================================================
// 4. Blanket POs / Scheduling Agreements
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BlanketLinePayload {
    line_no: u32,
    item_id: String,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    agreed_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_price: Decimal,
    unit: Unit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BlanketCreatedPayload {
    id: String,
    customer_id: String,
    blanket_po_number: String,
    plant_id: String,
    valid_from: NaiveDate,
    valid_until: NaiveDate,
    currency: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    max_value: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    lines: Vec<BlanketLinePayload>,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BlanketReleaseLinePayload {
    line_no: u32,
    item_id: String,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    release_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    line_value: Decimal,
    unit: Unit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BlanketReleasePayload {
    release_id: String,
    blanket_order_id: String,
    release_seq: u32,
    sales_order_id: String,
    customer_po_number: String,
    requested_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ship_to_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    lines: Vec<BlanketReleaseLinePayload>,
    #[serde(with = "rust_decimal::serde::str")]
    release_value: Decimal,
    released_by: String,
    released_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct BlanketOrderState {
    id: String,
    company: CompanyCode,
    customer_id: CustomerId,
    blanket_po_number: String,
    plant_id: PlantId,
    valid_from: NaiveDate,
    valid_until: NaiveDate,
    currency: Currency,
    max_value: Option<Decimal>,
    ship_to_id: Option<String>,
    notes: Option<String>,
    lines: Vec<BlanketLinePayload>,
    released_by_line: BTreeMap<u32, Decimal>,
    releases: Vec<BlanketReleasePayload>,
    created_by: String,
    created_at: DateTime<Utc>,
}

impl BlanketOrderState {
    fn agreed_qty_total(&self) -> Decimal {
        self.lines.iter().map(|l| l.agreed_qty).sum()
    }

    fn released_qty_total(&self) -> Decimal {
        self.released_by_line.values().copied().sum()
    }

    fn remaining_qty_total(&self) -> Decimal {
        (self.agreed_qty_total() - self.released_qty_total()).max(Decimal::ZERO)
    }

    fn agreed_value_total(&self) -> Decimal {
        let sum: Decimal = self
            .lines
            .iter()
            .map(|l| round_2dp(l.agreed_qty * l.unit_price))
            .sum();
        self.max_value.unwrap_or(sum)
    }

    fn released_value_total(&self) -> Decimal {
        round_2dp(self.releases.iter().map(|r| r.release_value).sum())
    }

    fn remaining_value_total(&self) -> Decimal {
        round_2dp((self.agreed_value_total() - self.released_value_total()).max(Decimal::ZERO))
    }

    fn remaining_qty_for_line(&self, line: &BlanketLinePayload) -> Decimal {
        let rel = self
            .released_by_line
            .get(&line.line_no)
            .copied()
            .unwrap_or(Decimal::ZERO);
        (line.agreed_qty - rel).max(Decimal::ZERO)
    }

    fn status(&self, today: NaiveDate) -> &'static str {
        let all_lines_done = self
            .lines
            .iter()
            .all(|l| self.remaining_qty_for_line(l) <= Decimal::ZERO);
        let max_reached = self
            .max_value
            .is_some_and(|max_v| self.released_value_total() >= max_v);
        if all_lines_done || max_reached {
            "completed"
        } else if today > self.valid_until {
            "expired"
        } else {
            "active"
        }
    }
}

fn replay_blanket_orders(events: Vec<EventEnvelope>) -> BTreeMap<String, BlanketOrderState> {
    let mut map: BTreeMap<String, BlanketOrderState> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_BLANKET_CREATED => {
                if let Ok(p) = serde_json::from_value::<BlanketCreatedPayload>(ev.payload) {
                    let ccy = Currency::new(&p.currency).unwrap_or(Currency::USD);
                    map.insert(
                        p.id.clone(),
                        BlanketOrderState {
                            id: p.id,
                            company: ev.company,
                            customer_id: CustomerId::new(p.customer_id),
                            blanket_po_number: p.blanket_po_number,
                            plant_id: PlantId::new(p.plant_id),
                            valid_from: p.valid_from,
                            valid_until: p.valid_until,
                            currency: ccy,
                            max_value: p.max_value.map(round_2dp),
                            ship_to_id: p.ship_to_id,
                            notes: p.notes,
                            lines: p.lines,
                            released_by_line: BTreeMap::new(),
                            releases: Vec::new(),
                            created_by: p.created_by,
                            created_at: p.created_at,
                        },
                    );
                }
            }
            EV_BLANKET_RELEASED => {
                if let Ok(p) = serde_json::from_value::<BlanketReleasePayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.blanket_order_id)
                {
                    for rl in &p.lines {
                        *st.released_by_line.entry(rl.line_no).or_insert(Decimal::ZERO) +=
                            rl.release_qty;
                    }
                    st.releases.push(p);
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_blanket_orders(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, BlanketOrderState>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_BLANKET.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    Ok(replay_blanket_orders(events))
}

fn load_single_blanket_order(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested_company: Option<&str>,
    id: &str,
) -> Result<BlanketOrderState, ApiV2Err> {
    let trimmed = id.trim();
    let preferred = resolve_company_code(db, principal, requested_company)?;
    let evs = db
        .query(&EventFilter {
            company: Some(preferred),
            aggregate_type: Some(AGG_BLANKET.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    if let Some(b) = replay_blanket_orders(evs).remove(trimmed) {
        enforce_crm_scope(principal, &b.company, None)?;
        return Ok(b);
    }
    if requested_company.is_none() {
        let all = db
            .query(&EventFilter {
                aggregate_type: Some(AGG_BLANKET.to_string()),
                aggregate_id: Some(trimmed.to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        if let Some(b) = replay_blanket_orders(all).remove(trimmed) {
            enforce_crm_scope(principal, &b.company, None)?;
            return Ok(b);
        }
    }
    Err(ApiV2Err::not_found(format!(
        "Blanket order '{trimmed}' was not found"
    )))
}

fn hydrate_blanket_json(
    b: &BlanketOrderState,
    customers: &BTreeMap<String, CustomerRecord>,
    today: NaiveDate,
) -> Value {
    let customer_name = customers
        .get(b.customer_id.as_str())
        .map(|c| c.name.clone())
        .unwrap_or_else(|| b.customer_id.as_str().to_string());
    let lines_json: Vec<Value> = b
        .lines
        .iter()
        .map(|l| {
            let released = b
                .released_by_line
                .get(&l.line_no)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let remaining = (l.agreed_qty - released).max(Decimal::ZERO);
            json!({
                "line_no": l.line_no,
                "item_id": l.item_id,
                "description": l.description,
                "agreed_qty": l.agreed_qty.normalize().to_string(),
                "released_qty": released.normalize().to_string(),
                "remaining_qty": remaining.normalize().to_string(),
                "unit_price": fmt_2dp(l.unit_price),
                "unit": l.unit,
            })
        })
        .collect();

    json!({
        "id": b.id,
        "company": b.company.as_str(),
        "customer_id": b.customer_id.as_str(),
        "customer_name": customer_name,
        "blanket_po_number": b.blanket_po_number,
        "plant_id": b.plant_id.as_str(),
        "valid_from": b.valid_from,
        "valid_until": b.valid_until,
        "currency": b.currency.as_str(),
        "max_value": b.max_value.map(fmt_2dp),
        "ship_to_id": b.ship_to_id,
        "notes": b.notes,
        "status": b.status(today),
        "agreed_qty": b.agreed_qty_total().normalize().to_string(),
        "released_qty": b.released_qty_total().normalize().to_string(),
        "remaining_qty": b.remaining_qty_total().normalize().to_string(),
        "agreed_value": fmt_2dp(b.agreed_value_total()),
        "released_value": fmt_2dp(b.released_value_total()),
        "remaining_value": fmt_2dp(b.remaining_value_total()),
        "release_count": b.releases.len(),
        "lines": lines_json,
        "releases": b.releases,
        "created_by": b.created_by,
        "created_at": b.created_at,
    })
}

#[derive(Debug, Deserialize)]
struct BlanketLineInput {
    item_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    agreed_qty: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    unit_price: Decimal,
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateBlanketOrderBody {
    #[serde(default)]
    company: Option<String>,
    customer_id: String,
    blanket_po_number: String,
    valid_from: String,
    valid_until: String,
    #[serde(default)]
    plant_id: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    max_value: Option<Decimal>,
    #[serde(default)]
    ship_to_id: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    lines: Vec<BlanketLineInput>,
}

#[derive(Debug, Deserialize)]
struct BlanketReleaseLineInput {
    #[serde(default)]
    line_no: Option<u32>,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    release_qty: Decimal,
}

#[derive(Debug, Deserialize)]
struct CreateBlanketReleaseBody {
    #[serde(default)]
    company: Option<String>,
    requested_date: String,
    #[serde(default)]
    ship_to_id: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    lines: Vec<BlanketReleaseLineInput>,
}

async fn list_blanket_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let customers = load_customers_map(&db, &company)?;
    let today = today_utc();
    let mut orders: Vec<BlanketOrderState> = load_company_blanket_orders(&db, &company)?
        .into_values()
        .collect();
    orders.sort_by(|a, b| b.created_at.cmp(&a.created_at));

    let rows: Vec<Value> = orders
        .iter()
        .map(|b| hydrate_blanket_json(b, &customers, today))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "total": rows.len(),
        "blanket_orders": rows,
    }))
}

async fn get_blanket_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let order = load_single_blanket_order(&db, &principal, query.company.as_deref(), &id)?;
    enforce_tenant_read(&principal, &order.company)?;

    let customers = load_customers_map(&db, &order.company)?;
    ok_v2(hydrate_blanket_json(&order, &customers, today_utc()))
}

async fn create_blanket_order(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "create blanket purchase orders")?;

    let req: CreateBlanketOrderBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let customer = load_customer_for_company(&db, &company, &req.customer_id, true)?;
    let blanket_po_number = req.blanket_po_number.trim().to_string();
    if blanket_po_number.is_empty() {
        return Err(ApiV2Err::validation(
            "blanket_po_number must not be empty",
        ));
    }

    let valid_from = parse_naive_date(&req.valid_from, "valid_from")?;
    let valid_until = parse_naive_date(&req.valid_until, "valid_until")?;
    if valid_until < valid_from {
        return Err(ApiV2Err::validation(
            "valid_until must be on or after valid_from",
        ));
    }

    let plant_id = resolve_default_plant(&db, &company, req.plant_id.as_deref())?;
    enforce_crm_scope(&principal, &company, Some(&plant_id))?;

    if let Some(mv) = req.max_value
        && mv <= Decimal::ZERO
    {
        return Err(ApiV2Err::validation(
            "max_value must be greater than zero when provided",
        ));
    }
    if req.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "Blanket order requires at least one line item",
        ));
    }

    let items_map = load_items_map(&db, &company)?;
    let mut lines = Vec::with_capacity(req.lines.len());
    for (idx, line) in req.lines.into_iter().enumerate() {
        let item_id = line.item_id.trim().to_string();
        if item_id.is_empty() {
            return Err(ApiV2Err::validation(format!(
                "Line {} item_id must not be empty",
                idx + 1
            )));
        }
        if line.agreed_qty <= Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "Line {} agreed_qty must be greater than zero",
                idx + 1
            )));
        }
        if line.unit_price < Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "Line {} unit_price cannot be negative",
                idx + 1
            )));
        }
        let master_item = items_map.get(&item_id);
        let description = trim_opt(line.description.as_deref())
            .or_else(|| master_item.map(|i| i.name.clone()))
            .unwrap_or_else(|| item_id.clone());
        let unit = match trim_opt(line.unit.as_deref()) {
            Some(raw) => Unit::parse(&raw).map_err(map_erp_err_v2)?,
            None => master_item.map(|i| i.base_unit).unwrap_or(Unit::Ea),
        };
        lines.push(BlanketLinePayload {
            line_no: (idx as u32) + 1,
            item_id,
            description,
            agreed_qty: line.agreed_qty,
            unit_price: round_2dp(line.unit_price),
            unit,
        });
    }

    let currency = match trim_opt(req.currency.as_deref()) {
        Some(raw) => Currency::new(&raw)
            .map_err(map_erp_err_v2)?
            .as_str()
            .to_string(),
        None => load_company_currency(&db, &company).as_str().to_string(),
    };

    let seq = db
        .next_sequence(&format!("BPO-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let id = format!("BPO-{seq:05}");

    let payload = BlanketCreatedPayload {
        id: id.clone(),
        customer_id: customer.data.id.as_str().to_string(),
        blanket_po_number,
        plant_id: plant_id.as_str().to_string(),
        valid_from,
        valid_until,
        currency,
        max_value: req.max_value.map(round_2dp),
        ship_to_id: trim_opt(req.ship_to_id.as_deref()),
        notes: trim_opt(req.notes.as_deref()),
        lines,
        created_by: principal.actor.id.clone(),
        created_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant_id),
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_BLANKET,
        &id,
        EV_BLANKET_CREATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing blanket order: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_BLANKET_CREATED,
            "company": company.as_str(),
            "blanket_order_id": id,
            "actor": principal.actor.id,
        }),
    );

    let saved = load_single_blanket_order(&db, &principal, Some(company.as_str()), &id)?;
    let customers = load_customers_map(&db, &company)?;
    created_v2(hydrate_blanket_json(&saved, &customers, today_utc()))
}

async fn create_blanket_order_release(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "release blanket order deliveries")?;

    let req: CreateBlanketReleaseBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let blanket = load_single_blanket_order(&db, &principal, req.company.as_deref(), &id)?;
    let company = blanket.company.clone();
    enforce_crm_scope(&principal, &company, Some(&blanket.plant_id))?;

    let today = today_utc();
    let status = blanket.status(today);
    if status != "active" {
        return Err(ApiV2Err::validation(format!(
            "Blanket order '{}' is '{}' and cannot accept new releases",
            blanket.id, status
        )));
    }

    let requested_date = parse_naive_date(&req.requested_date, "requested_date")?;
    if requested_date < blanket.valid_from || requested_date > blanket.valid_until {
        return Err(ApiV2Err::validation(format!(
            "Requested delivery date {} falls outside blanket validity window {} to {}",
            requested_date, blanket.valid_from, blanket.valid_until
        )));
    }

    if req.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "Release requires at least one line item",
        ));
    }

    let mut seen_line_nos = BTreeSet::new();
    let mut release_lines = Vec::with_capacity(req.lines.len());
    let mut so_lines = Vec::with_capacity(req.lines.len());
    let mut release_value = Decimal::ZERO;

    for (idx, rl) in req.lines.into_iter().enumerate() {
        if rl.release_qty <= Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "Release line {} quantity must be greater than zero",
                idx + 1
            )));
        }

        let matched_line = if let Some(ln) = rl.line_no {
            blanket.lines.iter().find(|l| l.line_no == ln)
        } else if let Some(ref iid) = trim_opt(rl.item_id.as_deref()) {
            blanket.lines.iter().find(|l| &l.item_id == iid)
        } else {
            return Err(ApiV2Err::validation(format!(
                "Release line {} must specify line_no or item_id",
                idx + 1
            )));
        };

        let Some(b_line) = matched_line else {
            return Err(ApiV2Err::validation(format!(
                "Release line {} does not match any line on blanket order '{}'",
                idx + 1,
                blanket.id
            )));
        };
        if !seen_line_nos.insert(b_line.line_no) {
            return Err(ApiV2Err::validation(format!(
                "Duplicate release for blanket line {}",
                b_line.line_no
            )));
        }

        let remaining = blanket.remaining_qty_for_line(b_line);
        if rl.release_qty > remaining {
            return Err(ApiV2Err::validation(format!(
                "Release quantity {} for item '{}' exceeds remaining blanket quantity {}",
                rl.release_qty.normalize(),
                b_line.item_id,
                remaining.normalize()
            )));
        }

        let line_value = round_2dp(rl.release_qty * b_line.unit_price);
        release_value += line_value;

        release_lines.push(BlanketReleaseLinePayload {
            line_no: b_line.line_no,
            item_id: b_line.item_id.clone(),
            description: b_line.description.clone(),
            release_qty: rl.release_qty,
            unit_price: b_line.unit_price,
            line_value,
            unit: b_line.unit,
        });

        so_lines.push(SalesOrderLineRecord {
            line_no: (idx as u32) + 1,
            item_id: PartId::new(&b_line.item_id),
            description: b_line.description.clone(),
            qty_ordered: rl.release_qty,
            qty_shipped: Decimal::ZERO,
            unit: b_line.unit,
            unit_price: b_line.unit_price,
            requested_date: Some(requested_date),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        });
    }

    release_value = round_2dp(release_value);
    if let Some(max_v) = blanket.max_value
        && blanket.released_value_total() + release_value > max_v
    {
        return Err(ApiV2Err::validation(format!(
            "Release value {} would exceed blanket order maximum value {}",
            fmt_2dp(release_value),
            fmt_2dp(max_v)
        )));
    }

    let customer = load_customer_for_company(&db, &company, blanket.customer_id.as_str(), false)?.data;
    let effective_ship_to_id = trim_opt(req.ship_to_id.as_deref()).or(blanket.ship_to_id.clone());
    let resolved_ship_to_addr = if let Some(ref sid) = effective_ship_to_id {
        let (locs, _) = load_customer_ship_to_locations(&db, &company, &customer)?;
        locs.into_iter()
            .find(|l| &l.id == sid)
            .map(|l| l.address)
            .or_else(|| customer.shipping_address.clone())
    } else {
        customer.shipping_address.clone()
    };

    let release_seq = (blanket.releases.len() as u32) + 1;
    let customer_po_number = format!("{}-REL{:02}", blanket.blanket_po_number, release_seq);

    // Create a REAL SalesOrderRecord in MasterStore!
    let sales_order = db
        .with_writer_tx(|tx| {
            let so_id = MasterStore::next_number(tx, company.as_str(), "SO")?;
            let so = SalesOrderRecord {
                id: so_id,
                company: company.clone(),
                plant_id: blanket.plant_id.clone(),
                customer_id: blanket.customer_id.clone(),
                customer_po: Some(customer_po_number.clone()),
                order_date: today,
                requested_date: Some(requested_date),
                currency: blanket.currency,
                payment_terms_days: customer.payment_terms_days,
                bill_to: customer.billing_address.clone(),
                ship_to: resolved_ship_to_addr,
                status: SalesOrderStatus::Confirmed,
                lines: so_lines,
                delivery_block: None,
                billing_block: None,
                credit_status: None,
                partners: None,
                notes: Vec::new(),
            };
            let stored = MasterStore::create(tx, &so)?;
            Ok(stored.data)
        })
        .map_err(map_erp_err_v2)?;

    let rseq = db
        .next_sequence(&format!("BPOREL-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let release_id = format!("REL-{rseq:05}");

    let release_payload = BlanketReleasePayload {
        release_id: release_id.clone(),
        blanket_order_id: blanket.id.clone(),
        release_seq,
        sales_order_id: sales_order.id.clone(),
        customer_po_number: customer_po_number.clone(),
        requested_date,
        ship_to_id: effective_ship_to_id,
        notes: trim_opt(req.notes.as_deref()),
        lines: release_lines,
        release_value,
        released_by: principal.actor.id.clone(),
        released_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(blanket.plant_id.clone()),
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_BLANKET,
        &blanket.id,
        EV_BLANKET_RELEASED,
        serde_json::to_value(&release_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing blanket release: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_BLANKET_RELEASED,
            "company": company.as_str(),
            "blanket_order_id": blanket.id,
            "release_id": release_id,
            "sales_order_id": sales_order.id,
            "actor": principal.actor.id,
        }),
    );

    let updated = load_single_blanket_order(&db, &principal, Some(company.as_str()), &blanket.id)?;
    let customers = load_customers_map(&db, &company)?;

    created_v2(json!({
        "release": release_payload,
        "sales_order": sales_order,
        "blanket_order": hydrate_blanket_json(&updated, &customers, today_utc()),
    }))
}

// ============================================================================
// 5. Quote Revision Lifecycle (Draft -> Sent -> Accepted / Expired / Superseded)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QuoteRevisedEventPayload {
    base_quote_id: String,
    previous_quote_id: String,
    new_quote_id: String,
    revision_number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    revised_by: String,
    revised_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QuoteLifecycleEventPayload {
    quote_id: String,
    from_status: String,
    to_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipient_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    actor_id: String,
    occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
struct QuoteLifecycleMeta {
    lifecycle_status: Option<String>,
    revision_number: Option<u32>,
    base_quote_id: Option<String>,
    parent_quote_id: Option<String>,
    superseded_by_quote_id: Option<String>,
    sent_at: Option<DateTime<Utc>>,
    recipient_email: Option<String>,
    accepted_at: Option<DateTime<Utc>>,
    expired_at: Option<DateTime<Utc>>,
    superseded_at: Option<DateTime<Utc>>,
    last_actor: Option<String>,
    last_note: Option<String>,
}

fn split_quote_revision(id: &str) -> (String, u32) {
    let trimmed = id.trim();
    if let Some(pos) = trimmed.rfind("-R") {
        let base = &trimmed[..pos];
        let rev_part = &trimmed[pos + 2..];
        if !base.is_empty()
            && !rev_part.is_empty()
            && rev_part.chars().all(|c| c.is_ascii_digit())
            && let Ok(n) = rev_part.parse::<u32>()
            && n >= 1
        {
            return (base.to_string(), n);
        }
    }
    (trimmed.to_string(), 1)
}

fn fallback_lifecycle_status(status: QuoteStatus) -> &'static str {
    match status {
        QuoteStatus::Draft => "draft",
        QuoteStatus::Sent => "sent",
        QuoteStatus::Approved | QuoteStatus::Converted => "accepted",
        QuoteStatus::Declined => "expired",
    }
}

fn quote_subtotal(q: &QuoteEstimateRecord) -> Decimal {
    match q.mode {
        QuoteMode::MutuallyExclusiveQtyBreaks if !q.qty_options.is_empty() => q
            .qty_options
            .iter()
            .find(|o| o.selected)
            .or_else(|| q.qty_options.first())
            .map(|o| round_2dp(o.total_price))
            .unwrap_or(Decimal::ZERO),
        _ => round_2dp(q.lines.iter().map(|l| l.line_total).sum()),
    }
}

fn load_quote_lifecycle_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, QuoteLifecycleMeta>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_QUOTE_LIFECYCLE.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut map: BTreeMap<String, QuoteLifecycleMeta> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_QUOTE_REVISED => {
                if let Ok(p) = serde_json::from_value::<QuoteRevisedEventPayload>(ev.payload) {
                    let prev = map.entry(p.previous_quote_id.clone()).or_default();
                    prev.lifecycle_status = Some("superseded".to_string());
                    prev.superseded_by_quote_id = Some(p.new_quote_id.clone());
                    prev.superseded_at = Some(p.revised_at);
                    if prev.base_quote_id.is_none() {
                        prev.base_quote_id = Some(p.base_quote_id.clone());
                    }

                    let next = map.entry(p.new_quote_id).or_default();
                    next.lifecycle_status = Some("draft".to_string());
                    next.revision_number = Some(p.revision_number);
                    next.base_quote_id = Some(p.base_quote_id);
                    next.parent_quote_id = Some(p.previous_quote_id);
                    next.last_actor = Some(p.revised_by);
                    next.last_note = p.reason;
                }
            }
            EV_QUOTE_LIFECYCLE_CHANGED => {
                if let Ok(p) = serde_json::from_value::<QuoteLifecycleEventPayload>(ev.payload) {
                    let entry = map.entry(p.quote_id).or_default();
                    entry.lifecycle_status = Some(p.to_status.clone());
                    entry.last_actor = Some(p.actor_id);
                    entry.last_note = p.notes;
                    match p.to_status.as_str() {
                        "sent" => {
                            entry.sent_at = Some(p.occurred_at);
                            if p.recipient_email.is_some() {
                                entry.recipient_email = p.recipient_email;
                            }
                        }
                        "accepted" => {
                            entry.accepted_at = Some(p.occurred_at);
                        }
                        "expired" => {
                            entry.expired_at = Some(p.occurred_at);
                        }
                        "superseded" => {
                            entry.superseded_at = Some(p.occurred_at);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(map)
}

fn effective_quote_lifecycle_status<'a>(
    q: &QuoteEstimateRecord,
    meta: Option<&'a QuoteLifecycleMeta>,
) -> &'a str {
    meta.and_then(|m| m.lifecycle_status.as_deref())
        .unwrap_or_else(|| fallback_lifecycle_status(q.status))
}

fn load_quote_stored(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested_company: Option<&str>,
    quote_id: &str,
) -> Result<StoredEntity<QuoteEstimateRecord>, ApiV2Err> {
    let trimmed = quote_id.trim();
    let stored = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, trimmed))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("Quote '{trimmed}' was not found")))?;

    if let Some(req_co) = trim_opt(requested_company)
        && stored.data.company.as_str() != req_co
    {
        return Err(ApiV2Err::not_found(format!(
            "Quote '{trimmed}' was not found in company '{req_co}'"
        )));
    }
    enforce_crm_scope(principal, &stored.data.company, None)?;
    Ok(stored)
}

#[derive(Debug, Deserialize)]
struct QuoteLineOverrideInput {
    #[serde(default)]
    item_id: Option<String>,
    description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    qty: Decimal,
    #[serde(default)]
    unit: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    unit_price: Decimal,
    #[serde(default)]
    taxable: bool,
}

#[derive(Debug, Default, Deserialize)]
struct ReviseQuoteBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    valid_until: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    tax_amount: Option<Decimal>,
    #[serde(default)]
    lines: Option<Vec<QuoteLineOverrideInput>>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct QuoteActionBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    recipient_email: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

async fn get_quote_revisions(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let target = load_quote_stored(&db, &principal, query.company.as_deref(), &quote_id)?;
    let company = target.data.company.clone();
    enforce_tenant_read(&principal, &company)?;

    let lifecycle_map = load_quote_lifecycle_map(&db, &company)?;
    let (inferred_base, _) = split_quote_revision(&target.data.id);
    let base_id = lifecycle_map
        .get(&target.data.id)
        .and_then(|m| m.base_quote_id.clone())
        .unwrap_or(inferred_base);

    let all_quotes = db
        .with_reader(|conn| {
            let page = MasterStore::list::<QuoteEstimateRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            Ok(page.items)
        })
        .map_err(map_erp_err_v2)?;

    let mut chain: Vec<(u32, QuoteEstimateRecord)> = Vec::new();
    for stored in all_quotes {
        let q = stored.data;
        let (q_base, q_rev) = split_quote_revision(&q.id);
        let meta = lifecycle_map.get(&q.id);
        let eff_base = meta
            .and_then(|m| m.base_quote_id.as_deref())
            .unwrap_or(q_base.as_str());
        if eff_base == base_id {
            let rev_no = meta.and_then(|m| m.revision_number).unwrap_or(q_rev);
            chain.push((rev_no, q));
        }
    }
    chain.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.id.cmp(&b.1.id)));

    let latest_revision_id = chain.last().map(|(_, q)| q.id.clone());
    let active_revision_id = chain
        .iter()
        .rev()
        .find(|(_, q)| effective_quote_lifecycle_status(q, lifecycle_map.get(&q.id)) != "superseded")
        .map(|(_, q)| q.id.clone());

    let revisions: Vec<Value> = chain
        .iter()
        .map(|(rev_no, q)| {
            let meta = lifecycle_map.get(&q.id);
            let lc_status = effective_quote_lifecycle_status(q, meta);
            let subtotal = quote_subtotal(q);
            let grand_total = round_2dp(subtotal + q.tax_amount);
            json!({
                "quote_id": q.id,
                "revision_number": rev_no,
                "title": q.title,
                "customer_id": q.customer_id.as_str(),
                "quote_date": q.quote_date,
                "valid_until": q.valid_until,
                "master_status": q.status.as_str(),
                "lifecycle_status": lc_status,
                "subtotal": fmt_2dp(subtotal),
                "tax_amount": fmt_2dp(q.tax_amount),
                "grand_total": fmt_2dp(grand_total),
                "parent_quote_id": meta.and_then(|m| m.parent_quote_id.as_deref()),
                "superseded_by_quote_id": meta.and_then(|m| m.superseded_by_quote_id.as_deref()),
                "sent_at": meta.and_then(|m| m.sent_at),
                "recipient_email": meta.and_then(|m| m.recipient_email.as_deref()),
                "accepted_at": meta.and_then(|m| m.accepted_at).or(q.approved_at),
                "expired_at": meta.and_then(|m| m.expired_at),
                "superseded_at": meta.and_then(|m| m.superseded_at),
                "notes": q.notes,
            })
        })
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "base_quote_id": base_id,
        "requested_quote_id": target.data.id,
        "latest_revision_id": latest_revision_id,
        "active_revision_id": active_revision_id,
        "total": revisions.len(),
        "revisions": revisions,
    }))
}

async fn post_quote_revise(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_QUOTE_REVISE, "revise customer quotes")?;

    let req: ReviseQuoteBody = parse_optional_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let source = load_quote_stored(&db, &principal, req.company.as_deref(), &quote_id)?;
    let company = source.data.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    let lifecycle_map = load_quote_lifecycle_map(&db, &company)?;
    let current_status =
        effective_quote_lifecycle_status(&source.data, lifecycle_map.get(&source.data.id));
    if current_status == "accepted" {
        return Err(ApiV2Err::validation(
            "Accepted quotes are finalized and cannot be revised",
        ));
    }
    if current_status == "superseded" {
        return Err(ApiV2Err::validation(
            "This quote revision has already been superseded; revise the latest active revision instead",
        ));
    }

    let (inferred_base, source_rev) = split_quote_revision(&source.data.id);
    let base_id = lifecycle_map
        .get(&source.data.id)
        .and_then(|m| m.base_quote_id.clone())
        .unwrap_or(inferred_base);

    let all_quotes = db
        .with_reader(|conn| {
            let page = MasterStore::list::<QuoteEstimateRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(500),
                    ..Default::default()
                },
            )?;
            Ok(page.items)
        })
        .map_err(map_erp_err_v2)?;

    let mut max_rev = source_rev;
    for s in &all_quotes {
        let (qb, qr) = split_quote_revision(&s.data.id);
        let eff_base = lifecycle_map
            .get(&s.data.id)
            .and_then(|m| m.base_quote_id.as_deref())
            .unwrap_or(qb.as_str());
        if eff_base == base_id {
            let r = lifecycle_map
                .get(&s.data.id)
                .and_then(|m| m.revision_number)
                .unwrap_or(qr);
            if r > max_rev {
                max_rev = r;
            }
        }
    }
    let next_rev = max_rev + 1;
    let new_quote_id = format!("{base_id}-R{next_rev}");

    let mut new_quote = source.data.clone();
    new_quote.id = new_quote_id.clone();
    new_quote.status = QuoteStatus::Draft;
    new_quote.quote_date = today_utc();
    new_quote.approved_at = None;
    new_quote.converted_so_id = None;
    new_quote.converted_invoice_ids.clear();

    if let Some(title) = trim_opt(req.title.as_deref()) {
        new_quote.title = title;
    }
    if let Some(notes) = req.notes {
        new_quote.notes = trim_opt(Some(&notes));
    }
    if let Some(vu_raw) = trim_opt(req.valid_until.as_deref()) {
        new_quote.valid_until = Some(parse_naive_date(&vu_raw, "valid_until")?);
    }
    if let Some(tax) = req.tax_amount {
        if tax < Decimal::ZERO {
            return Err(ApiV2Err::validation("tax_amount cannot be negative"));
        }
        new_quote.tax_amount = round_2dp(tax);
    }
    if let Some(line_overrides) = req.lines {
        if line_overrides.is_empty() {
            return Err(ApiV2Err::validation(
                "Quote lines override must contain at least one line",
            ));
        }
        let mut rebuilt = Vec::with_capacity(line_overrides.len());
        for (idx, l) in line_overrides.into_iter().enumerate() {
            if l.qty <= Decimal::ZERO {
                return Err(ApiV2Err::validation(format!(
                    "Line {} qty must be greater than zero",
                    idx + 1
                )));
            }
            if l.unit_price < Decimal::ZERO {
                return Err(ApiV2Err::validation(format!(
                    "Line {} unit_price cannot be negative",
                    idx + 1
                )));
            }
            let unit = match trim_opt(l.unit.as_deref()) {
                Some(raw) => Unit::parse(&raw).map_err(map_erp_err_v2)?,
                None => Unit::Ea,
            };
            let line_total = round_2dp(l.qty * l.unit_price);
            rebuilt.push(QuoteLineRecord {
                line_no: (idx as u32) + 1,
                item_id: trim_opt(l.item_id.as_deref()).map(PartId::new),
                description: l.description.trim().to_string(),
                qty: l.qty,
                unit,
                unit_price: round_2dp(l.unit_price),
                line_total,
                taxable: l.taxable,
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            });
        }
        new_quote.lines = rebuilt;
    }

    let mut prior_quote = source.data.clone();
    prior_quote.status = QuoteStatus::Declined;

    let saved_new = db
        .with_writer_tx(|tx| {
            MasterStore::update(tx, &prior_quote, source.version)?;
            let created = MasterStore::create(tx, &new_quote)?;
            Ok(created.data)
        })
        .map_err(map_erp_err_v2)?;

    let now = Utc::now();
    let rev_payload = QuoteRevisedEventPayload {
        base_quote_id: base_id.clone(),
        previous_quote_id: source.data.id.clone(),
        new_quote_id: saved_new.id.clone(),
        revision_number: next_rev,
        reason: trim_opt(req.reason.as_deref()),
        revised_by: principal.actor.id.clone(),
        revised_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_QUOTE_LIFECYCLE,
        &base_id,
        EV_QUOTE_REVISED,
        serde_json::to_value(&rev_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing quote revision: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_QUOTE_REVISED,
            "company": company.as_str(),
            "previous_quote_id": source.data.id,
            "new_quote_id": saved_new.id,
            "revision_number": next_rev,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "previous_quote_id": source.data.id,
        "previous_lifecycle_status": "superseded",
        "revision_number": next_rev,
        "lifecycle_status": "draft",
        "quote": saved_new,
    }))
}

async fn post_quote_send(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "send customer quotes")?;

    let req: QuoteActionBody = parse_optional_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let stored = load_quote_stored(&db, &principal, req.company.as_deref(), &quote_id)?;
    let company = stored.data.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    let lifecycle_map = load_quote_lifecycle_map(&db, &company)?;
    let current = effective_quote_lifecycle_status(&stored.data, lifecycle_map.get(&stored.data.id));
    if current != "draft" {
        return Err(ApiV2Err::validation(format!(
            "Only Draft quotes can be sent (quote '{}' is currently '{}')",
            stored.data.id, current
        )));
    }

    let mut updated = stored.data.clone();
    updated.status = QuoteStatus::Sent;
    let saved = db
        .with_writer_tx(|tx| Ok(MasterStore::update(tx, &updated, stored.version)?.data))
        .map_err(map_erp_err_v2)?;

    let now = Utc::now();
    let recipient_email = trim_opt(req.recipient_email.as_deref());
    let payload = QuoteLifecycleEventPayload {
        quote_id: saved.id.clone(),
        from_status: current.to_string(),
        to_status: "sent".to_string(),
        recipient_email: recipient_email.clone(),
        notes: trim_opt(req.notes.as_deref()),
        actor_id: principal.actor.id.clone(),
        occurred_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_QUOTE_LIFECYCLE,
        &saved.id,
        EV_QUOTE_LIFECYCLE_CHANGED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing quote send: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_QUOTE_LIFECYCLE_CHANGED,
            "company": company.as_str(),
            "quote_id": saved.id,
            "lifecycle_status": "sent",
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "quote_id": saved.id,
        "lifecycle_status": "sent",
        "sent_at": now,
        "recipient_email": recipient_email,
        "quote": saved,
    }))
}

async fn post_quote_accept(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "accept customer quotes")?;

    let req: QuoteActionBody = parse_optional_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let stored = load_quote_stored(&db, &principal, req.company.as_deref(), &quote_id)?;
    let company = stored.data.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    let lifecycle_map = load_quote_lifecycle_map(&db, &company)?;
    let current = effective_quote_lifecycle_status(&stored.data, lifecycle_map.get(&stored.data.id));
    if current != "sent" {
        return Err(ApiV2Err::validation(format!(
            "Only Sent quotes can be accepted (quote '{}' is currently '{}')",
            stored.data.id, current
        )));
    }
    if let Some(valid_until) = stored.data.valid_until
        && valid_until < today_utc()
    {
        return Err(ApiV2Err::validation(format!(
            "Quote '{}' expired on {} and cannot be accepted; create a new revision instead",
            stored.data.id, valid_until
        )));
    }

    let now = Utc::now();
    let mut updated = stored.data.clone();
    updated.status = QuoteStatus::Approved;
    updated.approved_at = Some(now);
    let saved = db
        .with_writer_tx(|tx| Ok(MasterStore::update(tx, &updated, stored.version)?.data))
        .map_err(map_erp_err_v2)?;

    let payload = QuoteLifecycleEventPayload {
        quote_id: saved.id.clone(),
        from_status: current.to_string(),
        to_status: "accepted".to_string(),
        recipient_email: None,
        notes: trim_opt(req.notes.as_deref()),
        actor_id: principal.actor.id.clone(),
        occurred_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_QUOTE_LIFECYCLE,
        &saved.id,
        EV_QUOTE_LIFECYCLE_CHANGED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing quote accept: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_QUOTE_LIFECYCLE_CHANGED,
            "company": company.as_str(),
            "quote_id": saved.id,
            "lifecycle_status": "accepted",
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "quote_id": saved.id,
        "lifecycle_status": "accepted",
        "accepted_at": now,
        "quote": saved,
    }))
}

async fn post_quote_expire(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, quote_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_SALES_WRITE, "expire customer quotes")?;

    let req: QuoteActionBody = parse_optional_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let stored = load_quote_stored(&db, &principal, req.company.as_deref(), &quote_id)?;
    let company = stored.data.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    let lifecycle_map = load_quote_lifecycle_map(&db, &company)?;
    let current = effective_quote_lifecycle_status(&stored.data, lifecycle_map.get(&stored.data.id));
    if !matches!(current, "draft" | "sent") {
        return Err(ApiV2Err::validation(format!(
            "Only Draft or Sent quotes can be expired (quote '{}' is currently '{}')",
            stored.data.id, current
        )));
    }

    let mut updated = stored.data.clone();
    updated.status = QuoteStatus::Declined;
    let saved = db
        .with_writer_tx(|tx| Ok(MasterStore::update(tx, &updated, stored.version)?.data))
        .map_err(map_erp_err_v2)?;

    let now = Utc::now();
    let payload = QuoteLifecycleEventPayload {
        quote_id: saved.id.clone(),
        from_status: current.to_string(),
        to_status: "expired".to_string(),
        recipient_email: None,
        notes: trim_opt(req.reason.as_deref()).or_else(|| trim_opt(req.notes.as_deref())),
        actor_id: principal.actor.id.clone(),
        occurred_at: now,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_QUOTE_LIFECYCLE,
        &saved.id,
        EV_QUOTE_LIFECYCLE_CHANGED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing quote expire: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_QUOTE_LIFECYCLE_CHANGED,
            "company": company.as_str(),
            "quote_id": saved.id,
            "lifecycle_status": "expired",
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "quote_id": saved.id,
        "lifecycle_status": "expired",
        "expired_at": now,
        "quote": saved,
    }))
}

// ============================================================================
// 6. RMA / Returns & Credit Memo (Real StockLedger + Balanced GL Journal)
// ============================================================================

fn parse_rma_disposition(raw: &str) -> Result<&'static str, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "quarantine" => Ok("quarantine"),
        "restock" => Ok("restock"),
        "scrap" => Ok("scrap"),
        other => Err(ApiV2Err::validation(format!(
            "Unsupported RMA disposition '{other}'. Choose one of: quarantine, restock, scrap."
        ))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaLinePayload {
    line_no: u32,
    item_id: String,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    qty_authorized: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_cost: Decimal,
    unit: Unit,
    disposition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaCreatedPayload {
    id: String,
    customer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    plant_id: String,
    currency: String,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    lines: Vec<RmaLinePayload>,
    created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaReceiptLineRecord {
    item_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    qty_received: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lot_id: Option<String>,
    stock_event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    journal_entry_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    valuation_total: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaReceivedPayload {
    rma_id: String,
    plant_id: String,
    storage_location: String,
    bucket: String,
    posting_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inspection_notes: Option<String>,
    lines: Vec<RmaReceiptLineRecord>,
    received_by: String,
    received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaCreditMemoPayload {
    rma_id: String,
    credit_memo_id: String,
    journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    credit_total: Decimal,
    currency: String,
    revenue_account: String,
    ar_account: String,
    posting_date: NaiveDate,
    memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adjustment_reason: Option<String>,
    issued_by: String,
    issued_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct RmaState {
    id: String,
    company: CompanyCode,
    customer_id: CustomerId,
    sales_order_id: Option<String>,
    plant_id: PlantId,
    currency: Currency,
    status: String,
    reason: String,
    notes: Option<String>,
    lines: Vec<RmaLinePayload>,
    received_by_item: BTreeMap<String, Decimal>,
    receipts: Vec<RmaReceivedPayload>,
    credit_memo: Option<RmaCreditMemoPayload>,
    created_by: String,
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl RmaState {
    fn qty_received_for(&self, item_id: &str) -> Decimal {
        self.received_by_item
            .get(item_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    fn total_authorized_value(&self) -> Decimal {
        round_2dp(
            self.lines
                .iter()
                .map(|l| round_2dp(l.qty_authorized * l.unit_price))
                .sum(),
        )
    }

    fn total_received_qty(&self) -> Decimal {
        self.received_by_item.values().copied().sum()
    }

    fn total_received_value(&self) -> Decimal {
        round_2dp(
            self.lines
                .iter()
                .map(|l| round_2dp(self.qty_received_for(&l.item_id) * l.unit_price))
                .sum(),
        )
    }
}

fn replay_rmas(events: Vec<EventEnvelope>) -> BTreeMap<String, RmaState> {
    let mut map: BTreeMap<String, RmaState> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_RMA_CREATED => {
                if let Ok(p) = serde_json::from_value::<RmaCreatedPayload>(ev.payload) {
                    let ccy = Currency::new(&p.currency).unwrap_or(Currency::USD);
                    map.insert(
                        p.id.clone(),
                        RmaState {
                            id: p.id,
                            company: ev.company,
                            customer_id: CustomerId::new(p.customer_id),
                            sales_order_id: p.sales_order_id,
                            plant_id: PlantId::new(p.plant_id),
                            currency: ccy,
                            status: "authorized".to_string(),
                            reason: p.reason,
                            notes: p.notes,
                            lines: p.lines,
                            received_by_item: BTreeMap::new(),
                            receipts: Vec::new(),
                            credit_memo: None,
                            created_by: p.created_by,
                            created_by_display_name: p.created_by_display_name,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                        },
                    );
                }
            }
            EV_RMA_RECEIVED => {
                if let Ok(p) = serde_json::from_value::<RmaReceivedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.rma_id)
                {
                    for rl in &p.lines {
                        *st.received_by_item
                            .entry(rl.item_id.clone())
                            .or_insert(Decimal::ZERO) += rl.qty_received;
                    }
                    if st.status != "credited" {
                        st.status = "received".to_string();
                    }
                    st.updated_at = p.received_at;
                    st.receipts.push(p);
                }
            }
            EV_RMA_CREDITED => {
                if let Ok(p) = serde_json::from_value::<RmaCreditMemoPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.rma_id)
                {
                    st.status = "credited".to_string();
                    st.updated_at = p.issued_at;
                    st.credit_memo = Some(p);
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_rmas(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, RmaState>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some(AGG_RMA.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    Ok(replay_rmas(events))
}

fn load_single_rma(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested_company: Option<&str>,
    id: &str,
) -> Result<RmaState, ApiV2Err> {
    let trimmed = id.trim();
    let preferred = resolve_company_code(db, principal, requested_company)?;
    let evs = db
        .query(&EventFilter {
            company: Some(preferred),
            aggregate_type: Some(AGG_RMA.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    if let Some(r) = replay_rmas(evs).remove(trimmed) {
        enforce_crm_scope(principal, &r.company, None)?;
        return Ok(r);
    }
    if requested_company.is_none() {
        let all = db
            .query(&EventFilter {
                aggregate_type: Some(AGG_RMA.to_string()),
                aggregate_id: Some(trimmed.to_string()),
                ..Default::default()
            })
            .map_err(map_erp_err_v2)?;
        if let Some(r) = replay_rmas(all).remove(trimmed) {
            enforce_crm_scope(principal, &r.company, None)?;
            return Ok(r);
        }
    }
    Err(ApiV2Err::not_found(format!("RMA '{trimmed}' was not found")))
}

fn hydrate_credit_memo_json(cm: &RmaCreditMemoPayload) -> Value {
    json!({
        "rma_id": cm.rma_id,
        "credit_memo_id": cm.credit_memo_id,
        "journal_entry_id": cm.journal_entry_id,
        "credit_total": fmt_2dp(cm.credit_total),
        "currency": cm.currency,
        "revenue_account": cm.revenue_account,
        "ar_account": cm.ar_account,
        "posting_date": cm.posting_date,
        "memo": cm.memo,
        "adjustment_reason": cm.adjustment_reason,
        "issued_by": cm.issued_by,
        "issued_at": cm.issued_at,
    })
}

fn hydrate_rma_json(
    rma: &RmaState,
    customers: &BTreeMap<String, CustomerRecord>,
    members: &[TenantMemberView],
) -> Value {
    let customer_name = customers
        .get(rma.customer_id.as_str())
        .map(|c| c.name.clone())
        .unwrap_or_else(|| rma.customer_id.as_str().to_string());
    let (created_by_name, _) = resolve_member_display(
        members,
        &rma.created_by,
        rma.created_by_display_name.as_deref(),
    );
    let lines_json: Vec<Value> = rma
        .lines
        .iter()
        .map(|l| {
            let received = rma.qty_received_for(&l.item_id);
            let remaining = (l.qty_authorized - received).max(Decimal::ZERO);
            json!({
                "line_no": l.line_no,
                "item_id": l.item_id,
                "description": l.description,
                "qty_authorized": l.qty_authorized.normalize().to_string(),
                "qty_received": received.normalize().to_string(),
                "qty_remaining": remaining.normalize().to_string(),
                "unit_price": fmt_2dp(l.unit_price),
                "unit_cost": l.unit_cost.normalize().to_string(),
                "unit": l.unit,
                "disposition": l.disposition,
            })
        })
        .collect();

    json!({
        "id": rma.id,
        "company": rma.company.as_str(),
        "customer_id": rma.customer_id.as_str(),
        "customer_name": customer_name,
        "sales_order_id": rma.sales_order_id,
        "plant_id": rma.plant_id.as_str(),
        "currency": rma.currency.as_str(),
        "status": rma.status,
        "reason": rma.reason,
        "notes": rma.notes,
        "authorized_total": fmt_2dp(rma.total_authorized_value()),
        "received_total": fmt_2dp(rma.total_received_value()),
        "lines": lines_json,
        "receipts": rma.receipts,
        "credit_memo": rma.credit_memo.as_ref().map(hydrate_credit_memo_json),
        "credit_memo_id": rma.credit_memo.as_ref().map(|c| c.credit_memo_id.as_str()),
        "journal_entry_id": rma.credit_memo.as_ref().map(|c| c.journal_entry_id.as_str()),
        "created_by": rma.created_by,
        "created_by_name": created_by_name,
        "created_at": rma.created_at,
        "updated_at": rma.updated_at,
    })
}

#[derive(Debug, Deserialize)]
struct CreateRmaLineInput {
    #[serde(default)]
    line_no: Option<u32>,
    item_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    qty_authorized: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    unit_price: Option<Decimal>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    disposition: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateRmaBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    sales_order_id: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    plant_id: Option<String>,
    reason: String,
    #[serde(default)]
    notes: Option<String>,
    lines: Vec<CreateRmaLineInput>,
}

#[derive(Debug, Deserialize)]
struct ReceiveRmaLineInput {
    item_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    qty_received: Decimal,
    #[serde(default)]
    lot_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    unit_cost: Option<Decimal>,
}

#[derive(Debug, Deserialize)]
struct ReceiveRmaBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant_id: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
    #[serde(default)]
    bucket: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    inspection_notes: Option<String>,
    lines: Vec<ReceiveRmaLineInput>,
}

#[derive(Debug, Default, Deserialize)]
struct IssueCreditMemoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    posting_date: Option<String>,
    #[serde(default)]
    revenue_account: Option<String>,
    #[serde(default)]
    ar_account: Option<String>,
    #[serde(default)]
    memo: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    amount: Option<Decimal>,
    #[serde(default)]
    allow_without_receipt: bool,
    #[serde(default)]
    adjustment_reason: Option<String>,
}

async fn list_rmas(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let customers = load_customers_map(&db, &company)?;
    let members = load_tenant_members_view(&state, &tenant)?;
    let mut rmas: Vec<RmaState> = load_company_rmas(&db, &company)?.into_values().collect();
    rmas.sort_by(|a, b| b.created_at.cmp(&a.created_at));

    let rows: Vec<Value> = rmas
        .iter()
        .map(|r| hydrate_rma_json(r, &customers, &members))
        .collect();
    ok_v2(json!({
        "company": company.as_str(),
        "total": rows.len(),
        "rmas": rows,
    }))
}

async fn get_rma(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let rma = load_single_rma(&db, &principal, query.company.as_deref(), &id)?;
    enforce_tenant_read(&principal, &rma.company)?;

    let customers = load_customers_map(&db, &rma.company)?;
    let members = load_tenant_members_view(&state, &tenant)?;
    ok_v2(hydrate_rma_json(&rma, &customers, &members))
}

async fn create_rma(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_RMA_CREATE, "authorize customer RMAs")?;

    let req: CreateRmaBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_crm_scope(&principal, &company, None)?;

    let so_opt = if let Some(so_id) = trim_opt(req.sales_order_id.as_deref()) {
        let found = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))
            .map_err(map_erp_err_v2)?
            .filter(|s| s.data.company == company)
            .ok_or_else(|| {
                ApiV2Err::validation(format!(
                    "Sales order '{so_id}' was not found in company '{}'",
                    company.as_str()
                ))
            })?;
        Some(found.data)
    } else {
        None
    };

    let resolved_customer_id = trim_opt(req.customer_id.as_deref())
        .or_else(|| so_opt.as_ref().map(|so| so.customer_id.as_str().to_string()))
        .ok_or_else(|| {
            ApiV2Err::validation("Provide either 'sales_order_id' or 'customer_id' to open an RMA")
        })?;
    let customer = load_customer_for_company(&db, &company, &resolved_customer_id, true)?.data;

    let reason = req.reason.trim().to_string();
    if reason.is_empty() {
        return Err(ApiV2Err::validation("RMA reason must not be empty"));
    }
    if req.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "RMA requires at least one authorized return line",
        ));
    }

    let plant_id = match trim_opt(req.plant_id.as_deref()) {
        Some(p) => PlantId::new(p),
        None => match so_opt.as_ref().map(|so| so.plant_id.clone()) {
            Some(p) => p,
            None => resolve_default_plant(&db, &company, None)?,
        },
    };
    let currency = so_opt
        .as_ref()
        .map(|so| so.currency)
        .unwrap_or_else(|| load_company_currency(&db, &company));

    let items_map = load_items_map(&db, &company)?;
    let mut lines = Vec::with_capacity(req.lines.len());
    for (idx, line) in req.lines.into_iter().enumerate() {
        let item_id = line.item_id.trim().to_string();
        if item_id.is_empty() {
            return Err(ApiV2Err::validation(format!(
                "RMA line {} item_id must not be empty",
                idx + 1
            )));
        }
        if line.qty_authorized <= Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "RMA line {} qty_authorized must be greater than zero",
                idx + 1
            )));
        }
        let disposition = match trim_opt(line.disposition.as_deref()) {
            Some(raw) => parse_rma_disposition(&raw)?,
            None => "quarantine",
        };
        let so_line = so_opt
            .as_ref()
            .and_then(|so| so.lines.iter().find(|sl| sl.item_id.as_str() == item_id));
        let master_item = items_map.get(&item_id);

        let unit_price = line
            .unit_price
            .or_else(|| so_line.map(|sl| sl.unit_price))
            .or_else(|| master_item.map(|i| i.default_sell_price))
            .unwrap_or(Decimal::ZERO);
        if unit_price < Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "RMA line {} unit_price cannot be negative",
                idx + 1
            )));
        }

        let unit_cost = master_item
            .map(|i| i.standard_unit_cost_6dp)
            .filter(|c| *c > Decimal::ZERO)
            .unwrap_or(unit_price);

        let description = trim_opt(line.description.as_deref())
            .or_else(|| so_line.map(|sl| sl.description.clone()))
            .or_else(|| master_item.map(|i| i.name.clone()))
            .unwrap_or_else(|| item_id.clone());

        let unit = match trim_opt(line.unit.as_deref()) {
            Some(raw) => Unit::parse(&raw).map_err(map_erp_err_v2)?,
            None => so_line
                .map(|sl| sl.unit)
                .or_else(|| master_item.map(|i| i.base_unit))
                .unwrap_or(Unit::Ea),
        };

        lines.push(RmaLinePayload {
            line_no: line.line_no.unwrap_or((idx as u32) + 1),
            item_id,
            description,
            qty_authorized: line.qty_authorized,
            unit_price: round_2dp(unit_price),
            unit_cost,
            unit,
            disposition: disposition.to_string(),
        });
    }

    let seq = db
        .next_sequence(&format!("RMA-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let id = format!("RMA-{seq:05}");

    let payload = RmaCreatedPayload {
        id: id.clone(),
        customer_id: customer.id.as_str().to_string(),
        sales_order_id: so_opt.map(|so| so.id),
        plant_id: plant_id.as_str().to_string(),
        currency: currency.as_str().to_string(),
        reason,
        notes: trim_opt(req.notes.as_deref()),
        lines,
        created_by: principal.actor.id.clone(),
        created_by_display_name: Some(principal.display_name.clone()),
        created_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant_id),
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_RMA,
        &id,
        EV_RMA_CREATED,
        serde_json::to_value(&payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing RMA: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_RMA_CREATED,
            "company": company.as_str(),
            "rma_id": id,
            "customer_id": customer.id.as_str(),
            "actor": principal.actor.id,
        }),
    );

    let saved = load_single_rma(&db, &principal, Some(company.as_str()), &id)?;
    let customers = load_customers_map(&db, &company)?;
    let members = load_tenant_members_view(&state, &tenant)?;
    created_v2(hydrate_rma_json(&saved, &customers, &members))
}

fn build_rma_ledger_policy(
    db: &TenantDb,
    company: &CompanyCode,
    currency: Currency,
    items_map: &BTreeMap<String, ItemRecord>,
    rma_lines: &[RmaLinePayload],
) -> Result<LedgerPolicy, ApiV2Err> {
    let existing_ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
    let mut policy = LedgerPolicy::new(currency)
        .with_writer(CRM_WRITER_ID)
        .with_company_currency(company.clone(), currency);

    // Match any already-on-hand part valuation method to prevent valuation family conflicts.
    let mut existing_part_cfg: BTreeMap<PartId, (Unit, ValuationMethod, InventoryClass)> =
        BTreeMap::new();
    for pos in existing_ledger.positions() {
        if pos.on_hand > Decimal::ZERO {
            existing_part_cfg.entry(pos.key.part_id.clone()).or_insert((
                pos.base_unit,
                pos.valuation_method,
                pos.inventory_class,
            ));
        }
    }

    for item in items_map.values() {
        let (base_unit, method, inv_class) =
            if let Some((u, m, c)) = existing_part_cfg.get(&item.id) {
                (*u, *m, *c)
            } else {
                let class = match item.kind {
                    ItemKind::Manufactured => InventoryClass::FinishedGoods,
                    _ => InventoryClass::Raw,
                };
                (item.base_unit, ValuationMethod::Fifo, class)
            };
        let mut cfg = PartValuationConfig::new(item.id.clone(), base_unit, method, inv_class, currency);
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }

    for line in rma_lines {
        let pid = PartId::new(&line.item_id);
        if !items_map.contains_key(&line.item_id) {
            let (base_unit, method, inv_class) =
                if let Some((u, m, c)) = existing_part_cfg.get(&pid) {
                    (*u, *m, *c)
                } else {
                    (line.unit, ValuationMethod::Fifo, InventoryClass::FinishedGoods)
                };
            let cfg = PartValuationConfig::new(pid, base_unit, method, inv_class, currency);
            policy.register_company_part(company.clone(), cfg);
        }
    }

    Ok(policy)
}

async fn receive_rma(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(&principal, PERMS_RMA_RECEIVE, "receive returned RMA stock")?;

    let req: ReceiveRmaBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let rma = load_single_rma(&db, &principal, req.company.as_deref(), &id)?;
    let company = rma.company.clone();

    let plant = match trim_opt(req.plant_id.as_deref()) {
        Some(p) => PlantId::new(p),
        None => rma.plant_id.clone(),
    };
    enforce_crm_scope(&principal, &company, Some(&plant))?;

    if rma.status == "credited" || rma.status == "closed" {
        return Err(ApiV2Err::validation(format!(
            "RMA '{}' is already '{}' and cannot accept additional stock receipts",
            rma.id, rma.status
        )));
    }
    if req.lines.is_empty() {
        return Err(ApiV2Err::validation(
            "Provide at least one received line to post RMA receipt",
        ));
    }

    let bucket_str = match trim_opt(req.bucket.as_deref()) {
        None => "quarantine",
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "quarantine" => "quarantine",
            "unrestricted" => "unrestricted",
            other => {
                return Err(ApiV2Err::validation(format!(
                    "Unsupported receipt stock bucket '{other}'. Choose 'quarantine' or 'unrestricted'."
                )));
            }
        },
    };
    let stock_bucket = if bucket_str == "unrestricted" {
        StockBucket::Unrestricted
    } else {
        StockBucket::Quarantine
    };

    let sloc = StorageLocation::new(
        trim_opt(req.storage_location.as_deref()).unwrap_or_else(|| {
            if bucket_str == "quarantine" {
                "RMA-QUAR".to_string()
            } else {
                "WH-MAIN".to_string()
            }
        }),
    );
    let posting_date = match trim_opt(req.posting_date.as_deref()) {
        Some(raw) => parse_naive_date(&raw, "posting_date")?,
        None => today_utc(),
    };

    // Validate every line before posting any StockLedger movements!
    let mut pending_qty_by_item: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut validated_lines: Vec<(&RmaLinePayload, Decimal, Option<LotId>, Decimal)> =
        Vec::with_capacity(req.lines.len());
    for (idx, rl) in req.lines.iter().enumerate() {
        let item_id = rl.item_id.trim();
        if rl.qty_received <= Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "Receipt line {} qty_received must be greater than zero",
                idx + 1
            )));
        }
        let Some(auth_line) = rma.lines.iter().find(|l| l.item_id == item_id) else {
            return Err(ApiV2Err::validation(format!(
                "Item '{item_id}' is not authorized on RMA '{}'",
                rma.id
            )));
        };
        let prior = rma.qty_received_for(item_id);
        let in_batch = pending_qty_by_item
            .get(item_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let remaining = auth_line.qty_authorized - prior - in_batch;
        if rl.qty_received > remaining {
            return Err(ApiV2Err::validation(format!(
                "Receipt quantity {} for item '{item_id}' exceeds remaining authorized quantity {}",
                rl.qty_received.normalize(),
                remaining.max(Decimal::ZERO).normalize()
            )));
        }
        *pending_qty_by_item
            .entry(item_id.to_string())
            .or_insert(Decimal::ZERO) += rl.qty_received;

        let unit_cost = match rl.unit_cost {
            Some(c) if c < Decimal::ZERO => {
                return Err(ApiV2Err::validation("unit_cost cannot be negative"));
            }
            Some(c) => c,
            None => auth_line.unit_cost,
        };
        let lot = trim_opt(rl.lot_id.as_deref()).map(LotId::new);
        validated_lines.push((auth_line, rl.qty_received, lot, unit_cost));
    }

    let items_map = load_items_map(&db, &company)?;
    let policy =
        build_rma_ledger_policy(db.as_ref(), &company, rma.currency, &items_map, &rma.lines)?;

    // Route-level RBAC already verified non-agent human `PostStock | ManageQuality | Admin`
    // and company/plant scope; allow QA inspectors to post RMA receipts into Quarantine while
    // preserving their authentic human `actor.id` on every event.
    let ledger_actor = if principal.actor.has_permission(Permission::PostStock) {
        principal.actor.clone()
    } else {
        Actor {
            id: principal.actor.id.clone(),
            display_name: principal.display_name.clone(),
            roles: vec![Role::WarehouseOperator, Role::QualityInspector],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![plant.clone()],
        }
    };

    let mut receipt_lines = Vec::with_capacity(validated_lines.len());
    let mut movements_json = Vec::with_capacity(validated_lines.len());

    for (auth_line, qty_received, lot, unit_cost) in validated_lines {
        let mut mvt = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            sloc.clone(),
            PartId::new(&auth_line.item_id),
            Qty::new(qty_received, auth_line.unit),
            unit_cost,
            posting_date,
            format!("{}-RCV", rma.id),
        )
        .with_bucket(stock_bucket.clone())
        .with_order_id(rma.id.clone())
        .with_reason(format!("Customer RMA {} return receipt", rma.id));
        if let Some(ref lot_id) = lot {
            mvt = mvt.with_lot(lot_id.clone());
        }

        let posted = LedgerService::post_movement(db.as_ref(), &ledger_actor, &policy, mvt)
            .map_err(map_erp_err_v2)?;
        let je_id = posted.journal_entry.as_ref().map(|j| j.id.clone());
        let val_total = round_2dp(posted.total_value.amount);

        receipt_lines.push(RmaReceiptLineRecord {
            item_id: auth_line.item_id.clone(),
            qty_received,
            lot_id: lot.as_ref().map(|l| l.as_str().to_string()),
            stock_event_id: posted.stock_event_id.to_string(),
            journal_entry_id: je_id.clone(),
            valuation_total: val_total,
        });
        movements_json.push(json!({
            "stock_event_id": posted.stock_event_id.to_string(),
            "journal_entry_id": je_id,
            "part_id": auth_line.item_id,
            "plant_id": plant.as_str(),
            "storage_location": sloc.as_str(),
            "bucket": bucket_str,
            "qty": posted.base_qty.value.normalize().to_string(),
            "unit": posted.base_qty.unit,
            "total_value": fmt_2dp(val_total),
            "currency": posted.total_value.currency.as_str(),
            "lot_id": lot.as_ref().map(|l| l.as_str()),
        }));
    }

    let recv_payload = RmaReceivedPayload {
        rma_id: rma.id.clone(),
        plant_id: plant.as_str().to_string(),
        storage_location: sloc.as_str().to_string(),
        bucket: bucket_str.to_string(),
        posting_date,
        inspection_notes: trim_opt(req.inspection_notes.as_deref()),
        lines: receipt_lines,
        received_by: principal.actor.id.clone(),
        received_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant),
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_RMA,
        &rma.id,
        EV_RMA_RECEIVED,
        serde_json::to_value(&recv_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing RMA receipt: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_RMA_RECEIVED,
            "company": company.as_str(),
            "rma_id": rma.id,
            "bucket": bucket_str,
            "actor": principal.actor.id,
        }),
    );

    let updated = load_single_rma(&db, &principal, Some(company.as_str()), &rma.id)?;
    let customers = load_customers_map(&db, &company)?;
    let members = load_tenant_members_view(&state, &tenant)?;

    ok_v2(json!({
        "rma": hydrate_rma_json(&updated, &customers, &members),
        "stock_movements": movements_json,
    }))
}

async fn issue_rma_credit_memo(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_crm_human_perms(
        &principal,
        PERMS_RMA_CREDIT,
        "issue RMA credit memos and post AR journals",
    )?;

    let req: IssueCreditMemoBody = parse_optional_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let rma = load_single_rma(&db, &principal, req.company.as_deref(), &id)?;
    let company = rma.company.clone();
    enforce_crm_scope(&principal, &company, None)?;

    if let Some(ref existing_cm) = rma.credit_memo {
        return Err(ApiV2Err::conflict_with_details(
            format!(
                "Credit memo '{}' has already been issued for RMA '{}'",
                existing_cm.credit_memo_id, rma.id
            ),
            json!({
                "credit_memo_id": existing_cm.credit_memo_id,
                "journal_entry_id": existing_cm.journal_entry_id,
            }),
        ));
    }

    let has_physical_receipt =
        rma.status == "received" || rma.total_received_qty() > Decimal::ZERO;
    let adjustment_reason = trim_opt(req.adjustment_reason.as_deref());
    if !has_physical_receipt {
        if !req.allow_without_receipt {
            return Err(ApiV2Err::validation(format!(
                "RMA '{}' cannot be credited before returned goods are physically received. Record a return receipt first, or pass allow_without_receipt with an adjustment_reason for a non-return price concession.",
                rma.id
            )));
        }
        if adjustment_reason.is_none() {
            return Err(ApiV2Err::validation(
                "Crediting an unreceived RMA with allow_without_receipt requires a non-empty adjustment_reason",
            ));
        }
    }

    let credit_total = match req.amount {
        Some(a) => {
            if a <= Decimal::ZERO {
                return Err(ApiV2Err::validation(
                    "Credit memo amount must be greater than zero",
                ));
            }
            round_2dp(a)
        }
        None => {
            let received_val = rma.total_received_value();
            if received_val > Decimal::ZERO {
                received_val
            } else {
                rma.total_authorized_value()
            }
        }
    };
    if credit_total <= Decimal::ZERO {
        return Err(ApiV2Err::validation(
            "Credit memo total must be greater than zero; supply unit prices on RMA lines or an explicit amount",
        ));
    }

    let posting_date = match trim_opt(req.posting_date.as_deref()) {
        Some(raw) => parse_naive_date(&raw, "posting_date")?,
        None => today_utc(),
    };

    let ws = open_synced_books_workspace(&state, &tenant, &db, &company)?;
    let catalog = load_accounts_catalog(&ws).map_err(map_erp_err_v2)?;

    let revenue_account = match trim_opt(req.revenue_account.as_deref()) {
        Some(code) => code,
        None => {
            if catalog
                .get(&AccountCode::from(accounts::PRODUCT_REVENUE))
                .is_some_and(|a| a.active)
            {
                accounts::PRODUCT_REVENUE.to_string()
            } else {
                catalog
                    .values()
                    .find(|a| {
                        a.active
                            && (a.role == AccountRole::Revenue
                                || a.account_type == AccountType::Revenue)
                    })
                    .map(|a| a.code.as_str().to_string())
                    .unwrap_or_else(|| accounts::PRODUCT_REVENUE.to_string())
            }
        }
    };

    let ar_account = match trim_opt(req.ar_account.as_deref()) {
        Some(code) => code,
        None => {
            if catalog
                .get(&AccountCode::from(accounts::ACCOUNTS_RECEIVABLE))
                .is_some_and(|a| a.active)
            {
                accounts::ACCOUNTS_RECEIVABLE.to_string()
            } else {
                catalog
                    .values()
                    .find(|a| a.active && a.role == AccountRole::Receivable)
                    .map(|a| a.code.as_str().to_string())
                    .unwrap_or_else(|| accounts::ACCOUNTS_RECEIVABLE.to_string())
            }
        }
    };

    let seq = db
        .next_sequence(&format!("CM-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let credit_memo_id = format!("CM-{seq:05}");
    let journal_entry_id = format!("JE-CM-{seq:05}");

    let memo_text = trim_opt(req.memo.as_deref()).unwrap_or_else(|| {
        let base = match rma.sales_order_id.as_deref() {
            Some(so) => format!(
                "AR Credit Memo {credit_memo_id} for RMA {} (SO {so}, Customer {})",
                rma.id,
                rma.customer_id.as_str()
            ),
            None => format!(
                "AR Credit Memo {credit_memo_id} for RMA {} (Customer {})",
                rma.id,
                rma.customer_id.as_str()
            ),
        };
        match adjustment_reason.as_deref() {
            Some(reason) => format!("{base} — Concession: {reason}"),
            None => base,
        }
    });

    let mut dims = DimensionTags::new();
    dims.doc_type = Some("DG".to_string());
    dims.custom
        .insert("customer_id".to_string(), rma.customer_id.as_str().to_string());
    dims.custom.insert("rma_id".to_string(), rma.id.clone());
    dims.custom
        .insert("credit_memo_id".to_string(), credit_memo_id.clone());
    if let Some(ref so_id) = rma.sales_order_id {
        dims.custom
            .insert("sales_order_id".to_string(), so_id.clone());
    }
    if let Some(ref reason) = adjustment_reason {
        dims.custom
            .insert("adjustment_reason".to_string(), reason.clone());
    }

    let je_req = PostManualJournalRequest {
        entry_id: journal_entry_id.clone(),
        date: posting_date,
        reference: format!("{credit_memo_id} / {}", rma.id),
        memo: memo_text.clone(),
        period_13_adjustment: false,
        lines: vec![
            ManualJournalLineInput {
                account: revenue_account.clone(),
                debit: Some(credit_total),
                credit: None,
                memo: format!("Sales return credit {credit_memo_id} ({})", rma.id),
                dimensions: Some(dims.clone()),
                cost_center: None,
                wbs: None,
            },
            ManualJournalLineInput {
                account: ar_account.clone(),
                debit: None,
                credit: Some(credit_total),
                memo: format!(
                    "AR credit memo {credit_memo_id} for customer {}",
                    rma.customer_id.as_str()
                ),
                dimensions: Some(dims),
                cost_center: None,
                wbs: None,
            },
        ],
        sign_off: principal_sign_off(&principal),
    };

    let posted_je = post_manual_journal(&ws, je_req).map_err(map_erp_err_v2)?;
    sync_books_events_to_tenant_db(&ws, &db)?;

    let (applied_invoices, unapplied_credit) = sync_rma_credit_memo_ar_subledger(
        &db,
        &ws,
        &company,
        &rma,
        &principal.actor.id,
        CRM_WRITER_ID,
        &credit_memo_id,
        &posted_je.entry.id,
        &ar_account,
        credit_total,
        posting_date,
    )?;

    let cm_payload = RmaCreditMemoPayload {
        rma_id: rma.id.clone(),
        credit_memo_id: credit_memo_id.clone(),
        journal_entry_id: posted_je.entry.id.clone(),
        credit_total,
        currency: rma.currency.as_str().to_string(),
        revenue_account,
        ar_account,
        posting_date,
        memo: memo_text,
        adjustment_reason,
        issued_by: principal.actor.id.clone(),
        issued_at: Utc::now(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(rma.plant_id.clone()),
        &principal.actor.id,
        CRM_WRITER_ID,
        AGG_RMA,
        &rma.id,
        EV_RMA_CREDITED,
        serde_json::to_value(&cm_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing RMA credit memo: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": EV_RMA_CREDITED,
            "company": company.as_str(),
            "rma_id": rma.id,
            "credit_memo_id": credit_memo_id,
            "journal_entry_id": posted_je.entry.id,
            "actor": principal.actor.id,
        }),
    );

    let updated = load_single_rma(&db, &principal, Some(company.as_str()), &rma.id)?;
    let customers = load_customers_map(&db, &company)?;
    let members = load_tenant_members_view(&state, &tenant)?;

    created_v2(json!({
        "credit_memo": hydrate_credit_memo_json(&cm_payload),
        "journal_entry": posted_je.entry,
        "rma": hydrate_rma_json(&updated, &customers, &members),
        "applied_invoices": applied_invoices,
        "unapplied_credit": fmt_2dp(unapplied_credit),
    }))
}

struct OpenArCandidate {
    invoice_id: String,
    open_amount: Decimal,
    issue_date: NaiveDate,
    due_date: NaiveDate,
    in_finance_subledger: bool,
    priority_rank: u8,
}

fn rma_doc_is_credit_note(doc: &DocumentRow) -> bool {
    serde_json::from_str::<Value>(&doc.payload_json)
        .ok()
        .and_then(|v| {
            v.get("kind")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .is_some_and(|k| matches!(k.as_str(), "credit_note" | "creditnote" | "credit_memo"))
}

fn rma_doc_matches_customer(
    doc: &DocumentRow,
    cust_id: &str,
    cust_code: Option<&str>,
    cust_name: &str,
) -> bool {
    if let Some(ref pid) = doc.party_id
        && (pid.eq_ignore_ascii_case(cust_id)
            || cust_code.is_some_and(|c| pid.eq_ignore_ascii_case(c))
            || pid.eq_ignore_ascii_case(cust_name))
    {
        return true;
    }
    if let Ok(val) = serde_json::from_str::<Value>(&doc.payload_json) {
        for key in ["customer_id", "counterparty_id", "party_id", "counterparty_tax_id"] {
            if let Some(s) = val.get(key).and_then(Value::as_str)
                && (s.eq_ignore_ascii_case(cust_id)
                    || cust_code.is_some_and(|c| s.eq_ignore_ascii_case(c)))
            {
                return true;
            }
        }
        for key in ["customer_name", "counterparty_name"] {
            if let Some(s) = val.get(key).and_then(Value::as_str)
                && s.eq_ignore_ascii_case(cust_name)
            {
                return true;
            }
        }
    }
    false
}

fn rma_doc_matches_sales_order(
    doc: &DocumentRow,
    rma_so_id: Option<&str>,
    so_customer_po: Option<&str>,
) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(&doc.payload_json) else {
        return false;
    };
    if let Some(so_id) = rma_so_id {
        for key in ["sales_order_id", "reference_so", "so_id"] {
            if val
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(so_id))
            {
                return true;
            }
        }
    }
    if let Some(po) = so_customer_po
        && val
            .get("customer_po")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case(po))
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn sync_rma_credit_memo_ar_subledger(
    db: &TenantDb,
    ws: &BooksWorkspace,
    company: &CompanyCode,
    rma: &RmaState,
    actor_id: &str,
    writer_id: &str,
    credit_memo_id: &str,
    journal_entry_id: &str,
    ar_account: &str,
    credit_total: Decimal,
    posting_date: NaiveDate,
) -> Result<(Vec<Value>, Decimal), ApiV2Err> {
    let customer_opt = db
        .with_reader(|conn| {
            Ok(
                MasterStore::get::<CustomerRecord>(conn, rma.customer_id.as_str())?
                    .filter(|s| s.data.company == *company)
                    .map(|s| s.data),
            )
        })
        .ok()
        .flatten();
    let cust_id = rma.customer_id.as_str();
    let cust_code = customer_opt
        .as_ref()
        .map(|c| c.code.trim().to_string())
        .filter(|s| !s.is_empty());
    let cust_name = customer_opt
        .as_ref()
        .map(|c| c.name.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cust_id.to_string());

    let so_customer_po = rma
        .sales_order_id
        .as_deref()
        .and_then(|so_id| {
            db.with_reader(|conn| {
                Ok(MasterStore::get::<SalesOrderRecord>(conn, so_id)?
                    .filter(|s| s.data.company == *company)
                    .and_then(|s| s.data.customer_po))
            })
            .ok()
            .flatten()
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let proj_docs = db
        .query_documents(company, Some("invoice"), None)
        .unwrap_or_default();
    let docs_by_id: BTreeMap<String, DocumentRow> = proj_docs
        .into_iter()
        .map(|d| (d.doc_id.clone(), d))
        .collect();

    let mut candidates: BTreeMap<String, OpenArCandidate> = BTreeMap::new();
    if ws.currency() == rma.currency
        && let Ok(report) = list_customer_invoices(ws, NaiveDate::MAX)
    {
        for inv in report.invoices {
            if inv.open_amount <= Decimal::ZERO {
                continue;
            }
            let matches_cust = inv.customer_id.eq_ignore_ascii_case(cust_id)
                || cust_code
                    .as_deref()
                    .is_some_and(|c| inv.customer_id.eq_ignore_ascii_case(c))
                || inv.customer_name.eq_ignore_ascii_case(&cust_name);
            if !matches_cust {
                continue;
            }
            let matches_so = so_customer_po
                .as_deref()
                .zip(inv.customer_po.as_deref())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b.trim()))
                || docs_by_id.get(&inv.invoice_id).is_some_and(|doc| {
                    rma_doc_matches_sales_order(
                        doc,
                        rma.sales_order_id.as_deref(),
                        so_customer_po.as_deref(),
                    )
                });
            candidates.insert(
                inv.invoice_id.clone(),
                OpenArCandidate {
                    invoice_id: inv.invoice_id,
                    open_amount: inv.open_amount.round_dp(2),
                    issue_date: inv.date,
                    due_date: inv.due_date,
                    in_finance_subledger: true,
                    priority_rank: if matches_so { 0 } else { 1 },
                },
            );
        }
    }

    for doc in docs_by_id.values() {
        if candidates.contains_key(&doc.doc_id) {
            continue;
        }
        let st = doc.status.trim().to_ascii_lowercase();
        if matches!(st.as_str(), "paid" | "voided" | "cancelled" | "credited") {
            continue;
        }
        if rma_doc_is_credit_note(doc) {
            continue;
        }
        if !doc.currency.trim().is_empty()
            && !doc.currency.trim().eq_ignore_ascii_case(rma.currency.as_str())
        {
            continue;
        }
        if !rma_doc_matches_customer(doc, cust_id, cust_code.as_deref(), &cust_name) {
            continue;
        }
        let bal = Decimal::from_str(doc.balance_str.trim()).unwrap_or(Decimal::ZERO);
        if bal <= Decimal::ZERO {
            continue;
        }
        let issue_date = doc
            .doc_date
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok())
            .unwrap_or(posting_date);
        let due_date = doc
            .due_date
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok())
            .unwrap_or(issue_date);
        let matches_so = rma_doc_matches_sales_order(
            doc,
            rma.sales_order_id.as_deref(),
            so_customer_po.as_deref(),
        );
        candidates.insert(
            doc.doc_id.clone(),
            OpenArCandidate {
                invoice_id: doc.doc_id.clone(),
                open_amount: bal.round_dp(2),
                issue_date,
                due_date,
                in_finance_subledger: false,
                priority_rank: if matches_so { 0 } else { 1 },
            },
        );
    }

    let mut sorted_candidates: Vec<OpenArCandidate> = candidates.into_values().collect();
    sorted_candidates.sort_by(|a, b| {
        a.priority_rank
            .cmp(&b.priority_rank)
            .then(a.due_date.cmp(&b.due_date))
            .then(a.issue_date.cmp(&b.issue_date))
            .then(a.invoice_id.cmp(&b.invoice_id))
    });

    let mut applied_entries: Vec<(OpenArCandidate, Decimal)> = Vec::new();
    let mut applied_to_finance = Decimal::ZERO;
    let mut applied_total = Decimal::ZERO;
    let mut remaining = credit_total;
    for cand in sorted_candidates {
        if remaining <= Decimal::ZERO {
            break;
        }
        let apply_amt = remaining.min(cand.open_amount).round_dp(2);
        if apply_amt <= Decimal::ZERO {
            continue;
        }
        if cand.in_finance_subledger {
            applied_to_finance = (applied_to_finance + apply_amt).round_dp(2);
        }
        applied_total = (applied_total + apply_amt).round_dp(2);
        remaining = (remaining - apply_amt).round_dp(2);
        applied_entries.push((cand, apply_amt));
    }

    let unapplied_credit = remaining.max(Decimal::ZERO).round_dp(2);
    let finance_cn_amount = (applied_to_finance + unapplied_credit).round_dp(2);
    let mut sync_events: Vec<EventEnvelope> = Vec::new();

    if finance_cn_amount > Decimal::ZERO {
        let cn_status = if unapplied_credit <= Decimal::ZERO {
            "credited"
        } else {
            "credit_open"
        };
        let cn_payload = json!({
            "invoice_id": credit_memo_id,
            "journal_entry_id": journal_entry_id,
            "kind": InvoiceKind::CreditNote,
            "posting_date": posting_date,
            "due_date": posting_date,
            "counterparty_name": cust_name,
            "counterparty_tax_id": cust_id,
            "partner_company": Value::Null,
            "control_account": ar_account,
            "currency": rma.currency,
            "functional_currency": ws.currency(),
            "booking_fx_rate": "1",
            "grand_total": fmt_2dp(finance_cn_amount),
            "functional_grand_total": fmt_2dp(finance_cn_amount),
            "customer_id": cust_id,
            "customer_name": cust_name,
            "rma_id": rma.id,
            "sales_order_id": rma.sales_order_id,
            "status": cn_status,
            "applied_amount": fmt_2dp(applied_total),
            "unapplied_credit": fmt_2dp(unapplied_credit),
        });
        sync_events.push(EventEnvelope::new(
            company.clone(),
            Some(rma.plant_id.clone()),
            actor_id,
            writer_id,
            "ar",
            credit_memo_id,
            "ar.invoice_posted",
            cn_payload,
        ));
    }

    let mut applied_json: Vec<Value> = Vec::with_capacity(applied_entries.len());
    for (idx, (cand, apply_amt)) in applied_entries.into_iter().enumerate() {
        let apply_date = posting_date.max(cand.issue_date);
        let amt_str = fmt_2dp(apply_amt);
        let app_payload = json!({
            "application_id": format!("CN-APP-{credit_memo_id}-{}-{}", cand.invoice_id, idx + 1),
            "credit_note_id": credit_memo_id,
            "target_invoice_id": cand.invoice_id,
            "invoice_id": cand.invoice_id,
            "journal_entry_id": Value::Null,
            "apply_date": apply_date,
            "currency": rma.currency,
            "functional_currency": ws.currency(),
            "amount": amt_str,
            "functional_amount": amt_str,
            "target_functional_amount": amt_str,
            "credit_note_functional_amount": amt_str,
            "revaluation_delta_cleared": "0",
            "credit_note_revaluation_delta_cleared": "0",
            "customer_id": cust_id,
            "rma_id": rma.id,
            "sales_order_id": rma.sales_order_id,
        });
        sync_events.push(EventEnvelope::new(
            company.clone(),
            Some(rma.plant_id.clone()),
            actor_id,
            writer_id,
            "ar",
            &cand.invoice_id,
            "ar.credit_note_applied",
            app_payload,
        ));
        let remaining_bal = (cand.open_amount - apply_amt).max(Decimal::ZERO).round_dp(2);
        applied_json.push(json!({
            "invoice_id": cand.invoice_id,
            "applied_amount": amt_str,
            "remaining_balance": fmt_2dp(remaining_bal),
        }));
    }

    if !sync_events.is_empty() {
        db.append(&sync_events).map_err(map_erp_err_v2)?;
    }

    Ok((applied_json, unapplied_credit))
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn req_json_cookie(
        app: &Router,
        method: Method,
        uri: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, cookie);
        let req_body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn req_raw_bearer(
        app: &Router,
        method: Method,
        uri: &str,
        bearer: &str,
        raw_body: &str,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(raw_body.as_bytes().to_vec()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn full_crm_depth_opportunities_activities_shipto_blanket_quotes_rma_and_rbac() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@crm.example", "Dana Admin", "AdminPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sara@crm.example", "Sara Sales", "SalesPass!2026")
            .unwrap();
        let qa = state
            .auth
            .register_user("quinn@crm.example", "Quinn Quality", "QaPass!2026")
            .unwrap();
        let acct = state
            .auth
            .register_user("acct@crm.example", "Art Accountant", "AcctPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("aud@crm.example", "Owen Auditor", "AudPass!2026")
            .unwrap();

        let admin_sess = state
            .auth
            .authenticate_password("admin@crm.example", "AdminPass!2026")
            .unwrap();
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);
        let app = v2_router(state.clone());

        let (st_t, t_json) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "crm-co",
                "legal_name": "Apex Precision Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_json}");

        state
            .auth
            .grant_membership(&sales.user_id, "crm-co", vec![Role::SalesRep], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(
                &qa.user_id,
                "crm-co",
                vec![Role::QualityInspector],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(
                &acct.user_id,
                "crm-co",
                vec![Role::Accountant],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(&auditor.user_id, "crm-co", vec![Role::Auditor], vec![], vec![])
            .unwrap();
        let agent_tok = state
            .auth
            .mint_agent_token(&admin.user_id, "crm-co", "crm-agent", vec![], vec![], None)
            .unwrap();

        let sales_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("sara@crm.example", "SalesPass!2026")
                .unwrap()
                .raw_token
        );
        let qa_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("quinn@crm.example", "QaPass!2026")
                .unwrap()
                .raw_token
        );
        let acct_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("acct@crm.example", "AcctPass!2026")
                .unwrap()
                .raw_token
        );
        let aud_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("aud@crm.example", "AudPass!2026")
                .unwrap()
                .raw_token
        );

        // Seed MasterStore: Plant, Customer, Item, Quote.
        let db = state.open_tenant_for_master("crm-co").unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("US-01"),
                    company: CompanyCode::new("US01"),
                    name: "Main CNC Plant".to_string(),
                    address: PostalAddress::default(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-100"),
                    company: CompanyCode::new("US01"),
                    code: "ORBITAL".to_string(),
                    name: "Orbital Robotics".to_string(),
                    email: Some("buyer@orbital.example".to_string()),
                    phone: Some("+1 (555) 234-5678".to_string()),
                    sms_opt_in: false,
                    billing_address: Some(PostalAddress {
                        street: "100 Main St".to_string(),
                        street2: None,
                        city: "Austin".to_string(),
                        state: "TX".to_string(),
                        postal_code: "78701".to_string(),
                        country_iso2: "US".to_string(),
                    }),
                    shipping_address: Some(PostalAddress {
                        street: "200 Dock Rd".to_string(),
                        street2: None,
                        city: "Austin".to_string(),
                        state: "TX".to_string(),
                        postal_code: "78702".to_string(),
                        country_iso2: "US".to_string(),
                    }),
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(100_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: Some("Gold".to_string()),
                    price_list_id: None,
                },
            )?;
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("PART-HOUSING-01"),
                    company: CompanyCode::new("US01"),
                    sku: "HSG-01".to_string(),
                    name: "5-Axis Gimbal Housing".to_string(),
                    description: "7075-T6 billet housing".to_string(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::new(12000, 2),
                    default_sell_price: Decimal::new(25000, 2),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: BTreeMap::new(),
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            MasterStore::create(
                tx,
                &QuoteEstimateRecord {
                    id: "QT-1001".to_string(),
                    company: CompanyCode::new("US01"),
                    customer_id: CustomerId::new("CUST-100"),
                    quote_date: today_utc(),
                    valid_until: Some(today_utc() + Duration::days(30)),
                    title: "Gimbal Housing Production Run".to_string(),
                    mode: QuoteMode::StandardLines,
                    lines: vec![QuoteLineRecord {
                        line_no: 1,
                        item_id: Some(PartId::new("PART-HOUSING-01")),
                        description: "5-Axis Gimbal Housing".to_string(),
                        qty: Decimal::from(10),
                        unit: Unit::Ea,
                        unit_price: Decimal::from(250),
                        line_total: Decimal::from(2500),
                        taxable: false,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    qty_options: vec![],
                    tax_amount: Decimal::ZERO,
                    status: QuoteStatus::Draft,
                    converted_invoice_ids: vec![],
                    converted_so_id: None,
                    approval_token: None,
                    approved_at: None,
                    notes: Some("Initial rev".to_string()),
                },
            )?;
            Ok(())
        })
        .unwrap();

        // 0. RBAC BEFORE parse: Agent & Auditor get 403 on malformed JSON.
        let (st_agent, _) = req_raw_bearer(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/opportunities",
            &agent_tok.raw_token,
            "{bad-json",
        )
        .await;
        assert_eq!(st_agent, StatusCode::FORBIDDEN);

        let aud_bad = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/tenants/crm-co/crm/blanket-orders")
            .header(header::COOKIE, &aud_cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{bad-json"))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(aud_bad).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // 1. Opportunities & Forecast
        let (st_opp1, opp1) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/opportunities",
            &sales_cookie,
            Some(json!({
                "title": "Q3 Gimbal Housing Blanket",
                "customer_id": "CUST-100",
                "stage": "proposal",
                "amount": 50000,
                "expected_close_date": "2026-08-15",
                "next_step": "Review DFM tolerances"
            })),
        )
        .await;
        assert_eq!(st_opp1, StatusCode::CREATED, "{opp1}");
        let opp1_id = opp1["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(opp1["data"]["probability_pct"], 60);
        assert_eq!(opp1["data"]["weighted_amount"], "30000.00");
        assert_eq!(opp1["data"]["owner_name"], "Sara Sales");

        let (st_opp2, opp2) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/opportunities",
            &sales_cookie,
            Some(json!({
                "title": "Prototype Batch",
                "customer_id": "CUST-100",
                "stage": "closed_won",
                "amount": "12000.00",
                "expected_close_date": "2026-08-20"
            })),
        )
        .await;
        assert_eq!(st_opp2, StatusCode::CREATED, "{opp2}");

        let (st_fc, fc) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/crm-co/crm/forecast",
            &aud_cookie,
            None,
        )
        .await;
        assert_eq!(st_fc, StatusCode::OK, "{fc}");
        assert_eq!(fc["data"]["open_count"], 1);
        assert_eq!(fc["data"]["total_unweighted"], "50000.00");
        assert_eq!(fc["data"]["total_weighted"], "30000.00");
        assert_eq!(fc["data"]["closed_won_total"], "12000.00");

        let (st_patch_opp, patched_opp) = req_json_cookie(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/crm-co/crm/opportunities/{opp1_id}"),
            &sales_cookie,
            Some(json!({ "stage": "negotiation" })),
        )
        .await;
        assert_eq!(st_patch_opp, StatusCode::OK, "{patched_opp}");
        assert_eq!(patched_opp["data"]["probability_pct"], 80);
        assert_eq!(patched_opp["data"]["weighted_amount"], "40000.00");

        // 2. Customer Activities & Follow-ups (with mailto: & tel: hydration)
        let yesterday = (today_utc() - Duration::days(1)).format("%Y-%m-%d").to_string();
        let (st_act, act_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/customers/CUST-100/activities",
            &sales_cookie,
            Some(json!({
                "kind": "call",
                "subject": "Kickoff pricing call",
                "summary": "Discussed annual volume breaks",
                "follow_up_due_date": yesterday
            })),
        )
        .await;
        assert_eq!(st_act, StatusCode::CREATED, "{act_res}");
        let act_id = act_res["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(act_res["data"]["mailto_href"], "mailto:buyer@orbital.example");
        assert_eq!(act_res["data"]["tel_href"], "tel:+15552345678");
        assert_eq!(act_res["data"]["is_overdue"], true);

        let (st_fu, fu_res) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/crm-co/crm/follow-ups?overdue_only=true",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_fu, StatusCode::OK, "{fu_res}");
        assert_eq!(fu_res["data"]["overdue_count"], 1);

        let (st_act_done, act_done) = req_json_cookie(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/crm-co/crm/activities/{act_id}"),
            &sales_cookie,
            Some(json!({ "follow_up_completed": true, "outcome": "Sent revised quote" })),
        )
        .await;
        assert_eq!(st_act_done, StatusCode::OK, "{act_done}");
        assert_eq!(act_done["data"]["follow_up_completed"], true);
        assert_eq!(act_done["data"]["is_overdue"], false);

        // 3. Account Owner & Multiple Ship-To Locations (synced to MasterStore)
        let (st_own, own_res) = req_json_cookie(
            &app,
            Method::PATCH,
            "/api/v2/tenants/crm-co/crm/customers/CUST-100/owner",
            &sales_cookie,
            Some(json!({ "owner_user_id": "sara@crm.example" })),
        )
        .await;
        assert_eq!(st_own, StatusCode::OK, "{own_res}");
        assert_eq!(own_res["data"]["owner_name"], "Sara Sales");

        let (st_st_get, st_get_res) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/crm-co/crm/customers/CUST-100/ship-to",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_st_get, StatusCode::OK, "{st_get_res}");
        assert_eq!(st_get_res["data"]["total"], 1);
        assert_eq!(st_get_res["data"]["locations"][0]["id"], "PRIMARY");

        let (st_st_add, st_add_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/customers/CUST-100/ship-to",
            &sales_cookie,
            Some(json!({
                "label": "East Coast Assembly Dock",
                "line1": "900 Harbor Blvd",
                "city": "Boston",
                "state": "MA",
                "postal_code": "02110",
                "country": "US",
                "is_default": true
            })),
        )
        .await;
        assert_eq!(st_st_add, StatusCode::CREATED, "{st_add_res}");
        let new_loc_id = st_add_res["data"]["location"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(st_add_res["data"]["locations"].as_array().unwrap().len(), 2);

        // Verify CustomerRecord.shipping_address updated in MasterStore!
        let master_cust = db
            .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, "CUST-100"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(
            master_cust.shipping_address.as_ref().unwrap().city,
            "Boston"
        );

        // Update ship-to via PUT and verify deletion of default promotes PRIMARY back into MasterStore.
        let (st_st_put, st_put_res) = req_json_cookie(
            &app,
            Method::PUT,
            &format!("/api/v2/tenants/crm-co/crm/customers/CUST-100/ship-to/{new_loc_id}"),
            &sales_cookie,
            Some(json!({
                "label": "Boston Harbor Dock B",
                "line1": "902 Harbor Blvd",
                "city": "Boston",
                "state": "MA",
                "postal_code": "02110",
                "country": "US",
                "is_default": true
            })),
        )
        .await;
        assert_eq!(st_st_put, StatusCode::OK, "{st_put_res}");
        assert_eq!(st_put_res["data"]["location"]["label"], "Boston Harbor Dock B");

        let (st_st_del, _) = req_json_cookie(
            &app,
            Method::DELETE,
            &format!("/api/v2/tenants/crm-co/crm/customers/CUST-100/ship-to/{new_loc_id}"),
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_st_del, StatusCode::OK);
        let reverted_cust = db
            .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, "CUST-100"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(
            reverted_cust.shipping_address.as_ref().unwrap().city,
            "Austin"
        );

        // Re-add Boston location for blanket order ship_to reference.
        let (st_st_add2, st_add2_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/customers/CUST-100/ship-to",
            &sales_cookie,
            Some(json!({
                "label": "East Coast Assembly Dock",
                "line1": "900 Harbor Blvd",
                "city": "Boston",
                "state": "MA",
                "postal_code": "02110",
                "country": "US",
                "is_default": false
            })),
        )
        .await;
        assert_eq!(st_st_add2, StatusCode::CREATED, "{st_add2_res}");
        let new_loc_id = st_add2_res["data"]["location"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 4. Blanket PO + Real SalesOrder Creation on Release
        let vf = (today_utc() - Duration::days(5)).format("%Y-%m-%d").to_string();
        let vu = (today_utc() + Duration::days(90)).format("%Y-%m-%d").to_string();
        let req_date = (today_utc() + Duration::days(14)).format("%Y-%m-%d").to_string();

        let (st_bpo, bpo_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/blanket-orders",
            &sales_cookie,
            Some(json!({
                "customer_id": "CUST-100",
                "blanket_po_number": "BPO-ORBITAL-2026",
                "valid_from": vf,
                "valid_until": vu,
                "plant_id": "US-01",
                "ship_to_id": new_loc_id,
                "lines": [{
                    "item_id": "PART-HOUSING-01",
                    "agreed_qty": 100,
                    "unit_price": 240
                }]
            })),
        )
        .await;
        assert_eq!(st_bpo, StatusCode::CREATED, "{bpo_res}");
        let bpo_id = bpo_res["data"]["id"].as_str().unwrap().to_string();

        // Reject release exceeding agreed qty.
        let (st_over_rel, _) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/blanket-orders/{bpo_id}/releases"),
            &sales_cookie,
            Some(json!({
                "requested_date": req_date,
                "lines": [{ "item_id": "PART-HOUSING-01", "release_qty": 101 }]
            })),
        )
        .await;
        assert_eq!(st_over_rel, StatusCode::UNPROCESSABLE_ENTITY);

        let (st_rel, rel_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/blanket-orders/{bpo_id}/releases"),
            &sales_cookie,
            Some(json!({
                "requested_date": req_date,
                "lines": [{ "item_id": "PART-HOUSING-01", "release_qty": 25 }]
            })),
        )
        .await;
        assert_eq!(st_rel, StatusCode::CREATED, "{rel_res}");
        let so_id = rel_res["data"]["sales_order"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            rel_res["data"]["sales_order"]["customer_po"],
            "BPO-ORBITAL-2026-REL01"
        );
        assert_eq!(rel_res["data"]["blanket_order"]["remaining_qty"], "75");

        // Verify REAL SalesOrderRecord persisted in MasterStore!
        let persisted_so = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))
            .unwrap()
            .expect("SO persisted in MasterStore");
        assert_eq!(
            persisted_so.data.customer_po.as_deref(),
            Some("BPO-ORBITAL-2026-REL01")
        );

        // 5. Quote Revision Lifecycle: Draft -> Revise (R2, R1 superseded) -> Send -> Accept
        let (st_rev, rev_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/quotes/QT-1001/revise",
            &sales_cookie,
            Some(json!({
                "notes": "Volume discount applied",
                "lines": [{
                    "item_id": "PART-HOUSING-01",
                    "description": "5-Axis Gimbal Housing",
                    "qty": 10,
                    "unit_price": 235
                }]
            })),
        )
        .await;
        assert_eq!(st_rev, StatusCode::CREATED, "{rev_res}");
        assert_eq!(rev_res["data"]["quote"]["id"], "QT-1001-R2");
        assert_eq!(rev_res["data"]["revision_number"], 2);
        assert_eq!(rev_res["data"]["previous_lifecycle_status"], "superseded");

        // Cannot accept Draft or Superseded quote -> 422
        let (st_acc_draft, _) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/quotes/QT-1001-R2/accept",
            &sales_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_acc_draft, StatusCode::UNPROCESSABLE_ENTITY);

        let (st_send, send_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/quotes/QT-1001-R2/send",
            &sales_cookie,
            Some(json!({ "recipient_email": "buyer@orbital.example" })),
        )
        .await;
        assert_eq!(st_send, StatusCode::OK, "{send_res}");
        assert_eq!(send_res["data"]["lifecycle_status"], "sent");

        let (st_acc, acc_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/quotes/QT-1001-R2/accept",
            &sales_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_acc, StatusCode::OK, "{acc_res}");
        assert_eq!(acc_res["data"]["lifecycle_status"], "accepted");

        let (st_revs, revs_res) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/crm-co/crm/quotes/QT-1001/revisions",
            &aud_cookie,
            None,
        )
        .await;
        assert_eq!(st_revs, StatusCode::OK, "{revs_res}");
        assert_eq!(revs_res["data"]["total"], 2);
        assert_eq!(revs_res["data"]["revisions"][0]["lifecycle_status"], "superseded");
        assert_eq!(revs_res["data"]["revisions"][1]["lifecycle_status"], "accepted");

        // 6. RMA -> QA Receive into Real StockLedger Quarantine -> Accountant Credit Memo GL JE
        let (st_rma, rma_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/crm-co/crm/rmas",
            &sales_cookie,
            Some(json!({
                "sales_order_id": so_id,
                "reason": "Cosmetic anodize blemish on 2 units",
                "lines": [{
                    "item_id": "PART-HOUSING-01",
                    "qty_authorized": 2,
                    "disposition": "quarantine"
                }]
            })),
        )
        .await;
        assert_eq!(st_rma, StatusCode::CREATED, "{rma_res}");
        let rma_id = rma_res["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(rma_res["data"]["status"], "authorized");

        // SalesRep does NOT have PostStock | ManageQuality -> 403 on /receive BEFORE parse!
        let (st_sales_rcv, _) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/rmas/{rma_id}/receive"),
            &sales_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_sales_rcv, StatusCode::FORBIDDEN);

        // QA Inspector receives 2 units into Quarantine via real StockLedger!
        let (st_rcv, rcv_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/rmas/{rma_id}/receive"),
            &qa_cookie,
            Some(json!({
                "bucket": "quarantine",
                "inspection_notes": "Confirmed anodize scratch on 2 housings",
                "lines": [{
                    "item_id": "PART-HOUSING-01",
                    "qty_received": 2,
                    "lot_id": "LOT-RMA-01"
                }]
            })),
        )
        .await;
        assert_eq!(st_rcv, StatusCode::OK, "{rcv_res}");
        assert_eq!(rcv_res["data"]["rma"]["status"], "received");
        assert_eq!(rcv_res["data"]["stock_movements"].as_array().unwrap().len(), 1);

        // Verify real StockLedger Quarantine stock position exists!
        let ledger = StockLedger::project(db.as_ref(), &CompanyCode::new("US01")).unwrap();
        let quar_qty: Decimal = ledger
            .positions()
            .filter(|p| {
                p.key.part_id.as_str() == "PART-HOUSING-01"
                    && p.key.bucket == StockBucket::Quarantine
            })
            .map(|p| p.on_hand)
            .sum();
        assert_eq!(quar_qty, Decimal::from(2));

        // QA cannot issue Credit Memo -> 403!
        let (st_qa_cm, _) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/rmas/{rma_id}/credit-memo"),
            &qa_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_qa_cm, StatusCode::FORBIDDEN);

        // Accountant issues balanced GL Credit Memo (DR 4000 / CR 1200 for $480.00)!
        let (st_cm, cm_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/rmas/{rma_id}/credit-memo"),
            &acct_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_cm, StatusCode::CREATED, "{cm_res}");
        assert_eq!(cm_res["data"]["rma"]["status"], "credited");
        assert_eq!(cm_res["data"]["credit_memo"]["credit_total"], "480.00");
        assert_eq!(cm_res["data"]["credit_memo"]["revenue_account"], "4000");
        assert_eq!(cm_res["data"]["credit_memo"]["ar_account"], "1200");

        // Double credit memo guard -> 409 CONFLICT!
        let (st_cm_dup, _) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/crm-co/crm/rmas/{rma_id}/credit-memo"),
            &acct_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_cm_dup, StatusCode::CONFLICT);

        // Verify Trial Balance in TenantDb is balanced and contains DR 4000 / CR 1200!
        let bals = db
            .query_gl_balances(&CompanyCode::new("US01"), None)
            .unwrap();
        let total_dr: i64 = bals.iter().map(|b| b.debit_cents).sum();
        let total_cr: i64 = bals.iter().map(|b| b.credit_cents).sum();
        assert_eq!(total_dr, total_cr, "GL must remain perfectly balanced");
        let rev_dr: i64 = bals
            .iter()
            .filter(|b| b.account_code == "4000")
            .map(|b| b.debit_cents)
            .sum();
        let ar_cr: i64 = bals
            .iter()
            .filter(|b| b.account_code == "1200")
            .map(|b| b.credit_cents)
            .sum();
        assert_eq!(rev_dr, 48_000);
        assert_eq!(ar_cr, 48_000);
    }

    #[tokio::test]
    async fn rma_credit_memo_enforces_finance_sod_and_physical_receipt_guard() {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@sod.example", "Dana Admin", "AdminPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sales@sod.example", "Shari Sales", "SalesPass!2026")
            .unwrap();
        let wh = state
            .auth
            .register_user("wh@sod.example", "Wes Warehouse", "WhPass!2026")
            .unwrap();
        let acct = state
            .auth
            .register_user("acct@sod.example", "Art Accountant", "AcctPass!2026")
            .unwrap();

        let login = |email: &str, pw: &str| {
            let sess = state.auth.authenticate_password(email, pw).unwrap();
            format!("{SESSION_COOKIE_NAME}={}", sess.raw_token)
        };
        let admin_cookie = login("admin@sod.example", "AdminPass!2026");
        let app = v2_router(state.clone());

        let (st_t, r_t) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "rma-sod-co",
                "legal_name": "RMA SoD Test Mfg",
                "company_code": "US01",
                "business_profile": "cnc_job_shop",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        for (uid, role) in [
            (&sales.user_id, Role::SalesRep),
            (&wh.user_id, Role::WarehouseOperator),
            (&acct.user_id, Role::Accountant),
        ] {
            state
                .auth
                .grant_membership(uid, "rma-sod-co", vec![role], vec![], vec![])
                .unwrap();
        }
        let _ = &admin;

        let sales_cookie = login("sales@sod.example", "SalesPass!2026");
        let wh_cookie = login("wh@sod.example", "WhPass!2026");
        let acct_cookie = login("acct@sod.example", "AcctPass!2026");

        let db = state.open_tenant_for_master("rma-sod-co").unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("US-01"),
                    company: CompanyCode::new("US01"),
                    name: "Primary Plant".to_string(),
                    address: PostalAddress::default(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            MasterStore::create(
                tx,
                &CustomerRecord {
                    id: CustomerId::new("CUST-SOD"),
                    company: CompanyCode::new("US01"),
                    code: "SODCUST".to_string(),
                    name: "Cascade Instruments".to_string(),
                    email: Some("ap@cascade.example".to_string()),
                    phone: None,
                    sms_opt_in: false,
                    billing_address: None,
                    shipping_address: None,
                    payment_terms_days: 30,
                    credit_limit: Some(Decimal::from(50_000)),
                    tax_exempt: false,
                    exemption_cert_no: None,
                    saved_payment_ref: None,
                    properties: vec![],
                    credit_hold: false,
                    delivery_block: None,
                    billing_block: None,
                    contacts: vec![],
                    customer_tier: None,
                    price_list_id: None,
                },
            )?;
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("PART-SOD-1"),
                    company: CompanyCode::new("US01"),
                    sku: "SOD-1".to_string(),
                    name: "Precision Bracket".to_string(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(50),
                    default_sell_price: Decimal::from(125),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: BTreeMap::new(),
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
            Ok(())
        })
        .unwrap();

        // SalesRep authorizes two RMAs.
        let mut rma_ids = Vec::new();
        for reason in ["Returned bent bracket", "Cosmetic price concession"] {
            let (st, r) = req_json_cookie(
                &app,
                Method::POST,
                "/api/v2/tenants/rma-sod-co/crm/rmas",
                &sales_cookie,
                Some(json!({
                    "customer_id": "CUST-SOD",
                    "reason": reason,
                    "lines": [{
                        "item_id": "PART-SOD-1",
                        "qty_authorized": 2,
                        "unit_price": "125.00"
                    }]
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{r}");
            rma_ids.push(r["data"]["id"].as_str().unwrap().to_string());
        }
        let rma_return = &rma_ids[0];
        let rma_concession = &rma_ids[1];

        // SalesRep receives 403 on credit-memo posting before body parsing.
        let req_sales_bad = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v2/tenants/rma-sod-co/crm/rmas/{rma_return}/credit-memo"))
            .header(header::COOKIE, &sales_cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{invalid json"))
            .unwrap();
        let resp_sales = app.clone().oneshot(req_sales_bad).await.unwrap();
        assert_eq!(resp_sales.status(), StatusCode::FORBIDDEN);

        // Accountant cannot credit an unreceived RMA without an explicit concession override.
        let (st_unrecv, r_unrecv) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-sod-co/crm/rmas/{rma_return}/credit-memo"),
            &acct_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_unrecv, StatusCode::UNPROCESSABLE_ENTITY, "{r_unrecv}");

        // allow_without_receipt requires a non-empty adjustment_reason.
        let (st_blank_reason, r_blank) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-sod-co/crm/rmas/{rma_concession}/credit-memo"),
            &acct_cookie,
            Some(json!({
                "allow_without_receipt": true,
                "adjustment_reason": "   "
            })),
        )
        .await;
        assert_eq!(st_blank_reason, StatusCode::UNPROCESSABLE_ENTITY, "{r_blank}");

        // Accountant posts a non-return price concession with explicit reason.
        let (st_conc, r_conc) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-sod-co/crm/rmas/{rma_concession}/credit-memo"),
            &acct_cookie,
            Some(json!({
                "allow_without_receipt": true,
                "adjustment_reason": "Agreed cosmetic discount without physical return",
                "amount": "50.00"
            })),
        )
        .await;
        assert_eq!(st_conc, StatusCode::CREATED, "{r_conc}");
        assert_eq!(r_conc["data"]["credit_memo"]["credit_total"], "50.00");
        assert_eq!(
            r_conc["data"]["credit_memo"]["adjustment_reason"],
            "Agreed cosmetic discount without physical return"
        );

        // WarehouseOperator receives the first RMA, then Accountant credits it cleanly.
        let (st_rcv, r_rcv) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-sod-co/crm/rmas/{rma_return}/receive"),
            &wh_cookie,
            Some(json!({
                "bucket": "quarantine",
                "lines": [{ "item_id": "PART-SOD-1", "qty_received": 2 }]
            })),
        )
        .await;
        assert_eq!(st_rcv, StatusCode::OK, "{r_rcv}");

        let (st_cm, r_cm) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-sod-co/crm/rmas/{rma_return}/credit-memo"),
            &acct_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_cm, StatusCode::CREATED, "{r_cm}");
        assert_eq!(r_cm["data"]["rma"]["status"], "credited");
        assert_eq!(r_cm["data"]["credit_memo"]["credit_total"], "250.00");
    }

    #[tokio::test]
    async fn rma_credit_memo_syncs_ar_documents_and_drops_customer_360_open_ar_and_exposure() {
        use bomcad_books::{ActionSignOff, CreateInvoiceRequest, InvoiceLineInput, create_customer_invoice};

        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3481).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@c360.example", "Dana Admin", "AdminPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sales@c360.example", "Shari Sales", "SalesPass!2026")
            .unwrap();
        let wh = state
            .auth
            .register_user("wh@c360.example", "Wes Warehouse", "WhPass!2026")
            .unwrap();
        let acct = state
            .auth
            .register_user("acct@c360.example", "Diane Accountant", "AcctPass!2026")
            .unwrap();

        let login = |email: &str, pw: &str| {
            let sess = state.auth.authenticate_password(email, pw).unwrap();
            format!("{SESSION_COOKIE_NAME}={}", sess.raw_token)
        };
        let admin_cookie = login("admin@c360.example", "AdminPass!2026");
        let app = v2_router(state.clone());

        let (st_t, r_t) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "rma-c360-co",
                "legal_name": "Midwest Hydraulic Components Inc.",
                "company_code": "US01",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");
        let _ = &admin;

        for (uid, role) in [
            (&sales.user_id, Role::SalesRep),
            (&wh.user_id, Role::WarehouseOperator),
            (&acct.user_id, Role::Accountant),
        ] {
            state
                .auth
                .grant_membership(uid, "rma-c360-co", vec![role], vec![], vec![])
                .unwrap();
        }
        let sales_cookie = login("sales@c360.example", "SalesPass!2026");
        let wh_cookie = login("wh@c360.example", "WhPass!2026");
        let acct_cookie = login("acct@c360.example", "AcctPass!2026");

        let db = state.open_tenant_for_master("rma-c360-co").unwrap();
        let company = CompanyCode::new("US01");
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("US-01"),
                    company: company.clone(),
                    name: "Milwaukee Plant".to_string(),
                    address: PostalAddress::default(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "STD".to_string(),
                },
            )?;
            let cust: CustomerRecord = serde_json::from_value(json!({
                "id": "CUST-C360",
                "company": "US01",
                "code": "NORTHSTAR",
                "name": "Northstar Heavy Equipment",
                "credit_limit": "5000.00",
                "payment_terms_days": 30
            }))
            .unwrap();
            MasterStore::create(tx, &cust)?;
            let item: ItemRecord = serde_json::from_value(json!({
                "id": "MHC-VALVE-360",
                "company": "US01",
                "sku": "MHC-VALVE-360",
                "name": "Hydraulic Valve",
                "kind": ItemKind::Manufactured,
                "base_unit": Unit::Ea,
                "standard_unit_cost_6dp": "120.00",
                "default_sell_price": "250.00"
            }))
            .unwrap();
            MasterStore::create(tx, &item)?;
            Ok(())
        })
        .unwrap();

        let ws = open_synced_books_workspace(&state, "rma-c360-co", &db, &company).unwrap();
        let inv_date = Utc::now().date_naive() - Duration::days(5);
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
                invoice_id: "INV-C360-1".to_string(),
                date: inv_date,
                due_date: Some(inv_date + Duration::days(30)),
                customer_id: "CUST-C360".to_string(),
                customer_name: "Northstar Heavy Equipment".to_string(),
                shipment_id: None,
                estimate_id: None,
                revenue_account: None,
                lines: vec![InvoiceLineInput {
                    part_id: "MHC-VALVE-360".to_string(),
                    description: "Hydraulic Valve".to_string(),
                    quantity: Decimal::from(4),
                    unit_price: Decimal::from(250),
                    is_service: false,
                }],
                tax_amount: None,
                tax_note: String::new(),
                sign_off: ActionSignOff::owner_confirmed(acct.user_id.clone()),
            },
        )
        .expect("create open invoice");

        let (st_before, before_360) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/rma-c360-co/sales/customers/CUST-C360/360",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_before, StatusCode::OK, "{before_360}");
        assert_eq!(
            Decimal::from_str(before_360["data"]["credit"]["open_ar"].as_str().unwrap())
                .unwrap()
                .round_dp(2),
            Decimal::from(1000)
        );
        assert_eq!(
            Decimal::from_str(
                before_360["data"]["credit"]["total_exposure"]
                    .as_str()
                    .unwrap()
            )
            .unwrap()
            .round_dp(2),
            Decimal::from(1000)
        );

        // Create and receive RMA for 1 unit ($250), then issue credit memo.
        let (st_rma, rma_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/rma-c360-co/crm/rmas",
            &sales_cookie,
            Some(json!({
                "customer_id": "CUST-C360",
                "plant_id": "US-01",
                "reason": "Leaking spool",
                "lines": [{
                    "item_id": "MHC-VALVE-360",
                    "qty_authorized": 1,
                    "unit_price": "250.00",
                    "disposition": "quarantine"
                }]
            })),
        )
        .await;
        assert_eq!(st_rma, StatusCode::CREATED, "{rma_res}");
        let rma_id = rma_res["data"]["id"].as_str().unwrap().to_string();

        let (st_rcv, rcv_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-c360-co/crm/rmas/{rma_id}/receive"),
            &wh_cookie,
            Some(json!({
                "bucket": "quarantine",
                "lines": [{ "item_id": "MHC-VALVE-360", "qty_received": 1 }]
            })),
        )
        .await;
        assert_eq!(st_rcv, StatusCode::OK, "{rcv_res}");

        let (st_cm, cm_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-c360-co/crm/rmas/{rma_id}/credit-memo"),
            &acct_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_cm, StatusCode::CREATED, "{cm_res}");
        assert_eq!(cm_res["data"]["applied_invoices"][0]["invoice_id"], "INV-C360-1");
        assert_eq!(cm_res["data"]["applied_invoices"][0]["remaining_balance"], "750.00");
        assert_eq!(cm_res["data"]["unapplied_credit"], "0.00");

        let docs = db
            .query_documents(&company, Some("invoice"), None)
            .unwrap();
        let inv_doc = docs.iter().find(|d| d.doc_id == "INV-C360-1").unwrap();
        assert_eq!(
            Decimal::from_str(inv_doc.balance_str.trim()).unwrap().round_dp(2),
            Decimal::from(750)
        );
        assert_eq!(inv_doc.status, "partially_paid");

        let (st_after, after_360) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/rma-c360-co/sales/customers/CUST-C360/360",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_after, StatusCode::OK, "{after_360}");
        assert_eq!(
            Decimal::from_str(after_360["data"]["credit"]["open_ar"].as_str().unwrap())
                .unwrap()
                .round_dp(2),
            Decimal::from(750)
        );
        assert_eq!(
            Decimal::from_str(
                after_360["data"]["credit"]["total_exposure"]
                    .as_str()
                    .unwrap()
            )
            .unwrap()
            .round_dp(2),
            Decimal::from(750)
        );
        assert_eq!(
            Decimal::from_str(
                after_360["data"]["credit"]["available_credit"]
                    .as_str()
                    .unwrap()
            )
            .unwrap()
            .round_dp(2),
            Decimal::from(4250)
        );

        // Second credit memo exceeding remaining $750 leaves $50 unapplied credit and drops open_ar to -$50.
        let (st_rma2, rma2_res) = req_json_cookie(
            &app,
            Method::POST,
            "/api/v2/tenants/rma-c360-co/crm/rmas",
            &sales_cookie,
            Some(json!({
                "customer_id": "CUST-C360",
                "plant_id": "US-01",
                "reason": "Commercial concession",
                "lines": [{
                    "item_id": "MHC-VALVE-360",
                    "qty_authorized": 1,
                    "unit_price": "250.00"
                }]
            })),
        )
        .await;
        assert_eq!(st_rma2, StatusCode::CREATED, "{rma2_res}");
        let rma2_id = rma2_res["data"]["id"].as_str().unwrap().to_string();

        let (st_cm2, cm2_res) = req_json_cookie(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/rma-c360-co/crm/rmas/{rma2_id}/credit-memo"),
            &acct_cookie,
            Some(json!({
                "allow_without_receipt": true,
                "adjustment_reason": "Agreed field failure settlement",
                "amount": "800.00"
            })),
        )
        .await;
        assert_eq!(st_cm2, StatusCode::CREATED, "{cm2_res}");
        assert_eq!(cm2_res["data"]["applied_invoices"][0]["invoice_id"], "INV-C360-1");
        assert_eq!(cm2_res["data"]["applied_invoices"][0]["remaining_balance"], "0.00");
        assert_eq!(cm2_res["data"]["unapplied_credit"], "50.00");

        let (st_final, final_360) = req_json_cookie(
            &app,
            Method::GET,
            "/api/v2/tenants/rma-c360-co/sales/customers/CUST-C360/360",
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_final, StatusCode::OK, "{final_360}");
        assert_eq!(
            Decimal::from_str(final_360["data"]["credit"]["open_ar"].as_str().unwrap())
                .unwrap()
                .round_dp(2),
            Decimal::from(-50)
        );
    }
}
