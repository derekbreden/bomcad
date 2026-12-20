use std::collections::BTreeMap;

use bomcad_erp_core::{Actor, CompanyCode, Currency, ErpError, ErpResult, PlantId, Role};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, PlantRecord, StoredEntity,
};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

pub const CRM_WRITER_ID: &str = "bomcad-crm";

/// Workspace member directory entry supplied by the transport layer for assignee and display lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    pub user_id: String,
    pub display_name: String,
    pub email: String,
    pub roles: Vec<Role>,
    pub is_active: bool,
}

/// Caller context passed into [`crate::CrmEngine`] calls.
pub struct CrmContext<'a> {
    pub actor: &'a Actor,
    pub members: &'a [MemberInfo],
}

pub(crate) fn format_role_label(role: Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Engineer => "engineer",
        Role::QualityInspector => "quality",
        Role::Planner => "planner",
        Role::Buyer => "buyer",
        Role::Accountant => "accountant",
        Role::SalesRep => "sales_rep",
        Role::Cashier => "cashier",
        Role::ShopFloorOperator => "operator",
        Role::WarehouseOperator => "warehouse_operator",
        Role::Auditor => "viewer",
        Role::Agent => "agent",
    }
}

pub(crate) fn ensure_scope(
    actor: &Actor,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    action: &str,
) -> ErpResult<()> {
    if !actor.can_access_scope(company, plant) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: action.to_string(),
            company: company.to_string(),
        });
    }
    Ok(())
}

pub(crate) fn resolve_company(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> ErpResult<CompanyCode> {
    if let Some(code) = trim_opt(requested) {
        return Ok(CompanyCode::new(code));
    }
    let known = db.known_companies()?;
    if let Some(first_known) = known
        .iter()
        .find(|c| actor.allowed_companies.is_empty() || actor.allowed_companies.contains(c))
    {
        return Ok(first_known.clone());
    }
    if let Some(first_allowed) = actor.allowed_companies.first() {
        return Ok(first_allowed.clone());
    }
    Ok(CompanyCode::new("US01"))
}

pub(crate) fn de_double_option_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

pub(crate) fn trim_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn today_utc() -> NaiveDate {
    Utc::now().date_naive()
}

pub(crate) fn round_2dp(d: Decimal) -> Decimal {
    let r = d.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    if r.is_zero() { Decimal::ZERO } else { r }
}

pub(crate) fn fmt_2dp(d: Decimal) -> String {
    format!("{:.2}", round_2dp(d))
}

pub(crate) fn parse_naive_date(raw: &str, field: &str) -> ErpResult<NaiveDate> {
    let trimmed = raw.trim();
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Ok(d);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.date_naive());
    }
    Err(ErpError::Validation(format!(
        "invalid date '{trimmed}' for '{field}'; expected YYYY-MM-DD"
    )))
}

pub(crate) fn parse_datetime_utc(raw: &str, field: &str) -> ErpResult<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = d.and_hms_opt(12, 0, 0)
    {
        return Ok(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
    }
    Err(ErpError::Validation(format!(
        "invalid timestamp '{trimmed}' for '{field}'; expected ISO-8601 or YYYY-MM-DD"
    )))
}

fn looks_like_raw_uuid(raw: &str) -> bool {
    uuid::Uuid::parse_str(raw.trim()).is_ok()
}

pub(crate) fn find_active_member<'a>(
    members: &'a [MemberInfo],
    query: &str,
) -> ErpResult<&'a MemberInfo> {
    let trimmed = query.trim();
    let found = members
        .iter()
        .find(|m| m.user_id == trimmed || m.email.eq_ignore_ascii_case(trimmed));
    match found {
        Some(m) if m.is_active => Ok(m),
        Some(m) => Err(ErpError::Validation(format!(
            "team member '{}' is inactive and cannot be assigned",
            m.display_name
        ))),
        None => Err(ErpError::Validation(
            "selected owner is not an active member of this workspace".into(),
        )),
    }
}

pub(crate) fn resolve_member_display(
    members: &[MemberInfo],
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

pub(crate) fn build_mailto_href(email: Option<&str>) -> Option<String> {
    let e = email
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.contains('@'))?;
    Some(format!("mailto:{e}"))
}

pub(crate) fn build_tel_href(phone: Option<&str>) -> Option<String> {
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

pub(crate) fn customer_best_email(cust: &CustomerRecord) -> Option<String> {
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

pub(crate) fn customer_best_phone(cust: &CustomerRecord) -> Option<String> {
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

pub(crate) fn load_customer_for_company(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
    not_found_as_validation: bool,
) -> ErpResult<StoredEntity<CustomerRecord>> {
    let trimmed = customer_id.trim();
    let found = db
        .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, trimmed))?
        .filter(|c| c.data.company == *company);
    match found {
        Some(c) => Ok(c),
        None if not_found_as_validation => Err(ErpError::Validation(format!(
            "customer '{trimmed}' was not found in company '{}'",
            company.as_str()
        ))),
        None => Err(ErpError::NotFound(format!(
            "customer '{trimmed}' was not found"
        ))),
    }
}

pub(crate) fn load_customers_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, CustomerRecord>> {
    let items = db.with_reader(|conn| {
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
    })?;
    Ok(items
        .into_iter()
        .map(|s| (s.data.id.as_str().to_string(), s.data))
        .collect())
}

pub(crate) fn load_company_currency(db: &TenantDb, company: &CompanyCode) -> Currency {
    db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
            .map(|c| c.data.base_currency))
    })
    .ok()
    .flatten()
    .unwrap_or(Currency::USD)
}

pub(crate) fn resolve_default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> ErpResult<PlantId> {
    if let Some(p) = trim_opt(requested) {
        return Ok(PlantId::new(p));
    }
    let first = db.with_reader(|conn| {
        let mut page = MasterStore::list::<PlantRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        )?;
        page.items
            .sort_by(|a, b| a.data.plant_id.as_str().cmp(b.data.plant_id.as_str()));
        Ok(page.items.into_iter().next().map(|p| p.data.plant_id))
    })?;
    Ok(first.unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

pub(crate) fn load_items_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, ItemRecord>> {
    let items = db.with_reader(|conn| {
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
    })?;
    Ok(items
        .into_iter()
        .map(|s| (s.data.id.as_str().to_string(), s.data))
        .collect())
}
