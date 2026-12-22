//! Local service CRM, customer properties, recurring route schedules, visit logging,
//! 1-click atomic batch invoicing, and job/property profitability reporting.

mod billing;
mod customers;
mod field;
mod jobs;
pub use billing::*;
pub use customers::*;
pub use field::*;
pub use jobs::*;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    InvoiceKind, PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit,
};

use crate::accounts::{
    AccountRole, build_finance_engine, load_accounts_catalog, require_active_account,
};
use crate::builds_sales::InvoiceLineInput;
use crate::purchasing::company_party_info;
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, fmt_money_2,
    round_ccy,
};
use crate::workspace::BooksWorkspace;
/// Default IRS standard mileage cost rate ($0.70/mile) for service job profitability.
pub const DEFAULT_SERVICE_MILEAGE_RATE: &str = "0.70";

/// Default loaded crew labor cost rate ($35.00/hour) for service job profitability.
pub const DEFAULT_CREW_HOURLY_RATE: &str = "35.00";

fn default_true() -> bool {
    true
}

fn default_one() -> Decimal {
    Decimal::ONE
}

/// Recurring route cadence for scheduled service visits and billing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteCadence {
    Once,
    Weekly,
    Biweekly,
    Monthly,
}

/// Single recurring service line item inside a [`RecurringRoute`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteLineItem {
    pub description: String,
    #[serde(default = "default_one", deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub taxable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
}

/// Persisted recurring service route schedule bound to a customer and property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurringRoute {
    pub route_id: String,
    pub name: String,
    pub customer_id: String,
    pub property_id: String,
    pub cadence: RouteCadence,
    /// Day of week (`1`=Mon .. `7`=Sun) for Weekly/Biweekly, or day of month (`1..=31`) for Monthly.
    pub day_of_week: u8,
    pub start_date: NaiveDate,
    pub next_due_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub price: Decimal,
    #[serde(default)]
    pub taxable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<AccountCode>,
    #[serde(default)]
    pub line_items: Vec<RouteLineItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_crew_id: Option<String>,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertRecurringRouteRequest {
    pub route_id: String,
    pub name: String,
    pub customer_id: String,
    pub property_id: String,
    pub cadence: RouteCadence,
    pub day_of_week: u8,
    pub start_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub price: Decimal,
    #[serde(default)]
    pub taxable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default)]
    pub line_items: Vec<RouteLineItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_crew_id: Option<String>,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Outcome of a scheduled property visit. Only `Completed` visits are billable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisitStatus {
    Scheduled,
    Cancelled,
    Completed,
    #[serde(alias = "rainout")]
    SkippedRain,
    SkippedLockedGate,
    Skipped,
    Rescheduled,
}

/// Optional add-on charge performed during a route visit (e.g. `$25.00 leaf haul-off`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitAddOnLine {
    pub description: String,
    #[serde(default = "default_one", deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub taxable: bool,
}

/// EPA / state commercial pesticide & turf chemical application record attached to a route visit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitChemicalApplication {
    pub product_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epa_reg_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_ingredient: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_per_1000_sqft: Option<String>,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub total_applied_amount: Decimal,
    #[serde(default = "default_chem_unit")]
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applicator_license_no: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub wind_mph: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub temp_f: Option<Decimal>,
    #[serde(default)]
    pub notes: String,
}

fn default_chem_unit() -> String {
    "oz".to_string()
}

fn default_one_u32() -> u32 {
    1
}

/// Proof-of-service photo attached to a route visit (`books.service.visits.attach_photo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitProofPhoto {
    pub photo_id: String,
    pub attachment_id: String,
    #[serde(default)]
    pub caption: String,
    #[serde(default = "default_photo_kind")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<String>,
}

fn default_photo_kind() -> String {
    "after".to_string()
}

/// Recorded crew visit against a recurring route & property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteVisit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appointment: Option<Appointment>,
    pub visit_id: String,
    pub route_id: String,
    pub customer_id: String,
    pub property_id: String,
    pub visit_date: NaiveDate,
    /// Site at the time of service, independent of later changes to the customer book.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_location: Option<String>,
    pub status: VisitStatus,
    #[serde(default)]
    pub add_on_lines: Vec<VisitAddOnLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    #[serde(default = "default_one_u32")]
    pub crew_headcount: u32,
    #[serde(default)]
    pub duration_minutes: u32,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub mileage: Decimal,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chemical_applications: Vec<VisitChemicalApplication>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub photos: Vec<VisitProofPhoto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billed_invoice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billed_invoice_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
}

/// Request to attach a proof-of-service photo to an existing route visit (`books.service.visits.attach_photo`).
/// Supports both C7 direct base64 upload (`filename`, `mime_type`, `content_base64`) and linking an existing `attachment_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachVisitPhotoRequest {
    pub visit_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub caption: String,
    #[serde(default = "default_photo_kind")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Flattened EPA / state commercial chemical applicator log row across route visits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChemicalLogEntry {
    pub visit_id: String,
    pub visit_date: NaiveDate,
    pub customer_id: String,
    pub customer_name: String,
    pub property_id: String,
    pub property_label: String,
    pub property_address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    pub application: VisitChemicalApplication,
}

/// Single customer / property / job profitability row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobProfitabilityRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    pub customer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property_id: Option<String>,
    pub property_or_job_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub completed_visits: usize,
    pub skipped_visits: usize,
    pub total_duration_minutes: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_mileage: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub direct_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub mileage_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub crew_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_profit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_margin_pct: Option<String>,
}

/// Neighborhood / ZIP code profitability rollup for route density optimization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeighborhoodProfitabilityRow {
    pub area_key: String,
    pub property_count: usize,
    pub completed_visits: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_mileage: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_profit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_margin_pct: Option<String>,
}

/// Service job / customer / property profitability report comparing revenue vs direct expenses,
/// crew labor cost (GL payroll pool when posted, else standard hourly rate), and fuel/mileage cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobProfitabilityReport {
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub crew_hourly_rate_used: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub mileage_rate_used: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub gl_direct_labor_pool: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub gl_fuel_pool: Decimal,
    #[serde(default = "default_cost_source")]
    pub cost_source: String,
    pub rows: Vec<JobProfitabilityRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub neighborhood_rollups: Vec<NeighborhoodProfitabilityRow>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_direct_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_mileage: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_mileage_cost: Decimal,
    pub total_duration_minutes: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_crew_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_profit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overall_margin_pct: Option<String>,
}

fn default_cost_source() -> String {
    "standard_rates".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RouteVisitPhotoAttachedPayload {
    visit_id: String,
    photo: VisitProofPhoto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RouteVisitBilledPayload {
    visit_id: String,
    invoice_id: String,
    batch_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RouteAdvancedPayload {
    route_id: String,
    previous_due_date: NaiveDate,
    next_due_date: NaiveDate,
    batch_id: String,
    invoice_id: String,
}

/// Creates or updates a weekly, biweekly, or monthly recurring service route for a customer property.
pub fn upsert_recurring_route(
    ws: &BooksWorkspace,
    req: UpsertRecurringRouteRequest,
) -> ErpResult<RecurringRoute> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.upsert_route")?;
    let customers = list_service_customers(ws)?;
    let cust = customers
        .iter()
        .find(|c| c.customer_id == req.customer_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!("service customer '{}' not found", req.customer_id))
        })?;
    let (route, ev) = prepare_route(ws, req, cust, &actor.id)?;
    ws.store().append(&[ev])?;
    Ok(route)
}

fn prepare_route(
    ws: &BooksWorkspace, req: UpsertRecurringRouteRequest, cust: &ServiceCustomer, actor: &str,
) -> ErpResult<(RecurringRoute, EventEnvelope)> {
    let route_id = req.route_id.trim();
    let name = req.name.trim();
    if route_id.is_empty() || name.is_empty() {
        return Err(ErpError::Validation("Enter a job name and number.".into()));
    }
    let prop_id = req.property_id.trim();
    if !cust.properties.iter().any(|p| p.property_id == prop_id) {
        return Err(ErpError::NotFound(format!(
            "property '{}' not found on service customer '{}'",
            prop_id, cust.customer_id
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let rev_acct = match req
        .revenue_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => Some(require_active_account(&catalog, code)?.code),
        None => None,
    };

    let ccy = ws.currency();
    let mut norm_items = Vec::new();
    for item in req.line_items {
        let desc = item.description.trim();
        if desc.is_empty() {
            return Err(ErpError::Validation(
                "route line item description must not be empty".into(),
            ));
        }
        if item.quantity <= Decimal::ZERO || item.unit_price < Decimal::ZERO {
            return Err(ErpError::Validation(
                "route line item quantity must be positive and unit_price non-negative".into(),
            ));
        }
        if let Some(ref rc) = item.revenue_account
            && !rc.trim().is_empty()
        {
            require_active_account(&catalog, rc)?;
        }
        norm_items.push(RouteLineItem {
            description: desc.to_string(),
            quantity: item.quantity,
            unit_price: round_ccy(item.unit_price, ccy),
            taxable: item.taxable,
            revenue_account: item
                .revenue_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        });
    }

    let price = if norm_items.is_empty() {
        let p = round_ccy(req.price, ccy);
        if p <= Decimal::ZERO && !(req.cadence == RouteCadence::Once && req.price.is_zero()) {
            return Err(ErpError::Validation(
                "Use a positive price for a recurring route or zero for a no-charge visit.".into(),
            ));
        }
        norm_items.push(RouteLineItem {
            description: name.to_string(),
            quantity: Decimal::ONE,
            unit_price: p,
            taxable: req.taxable,
            revenue_account: rev_acct.as_ref().map(|c| c.as_str().to_string()),
        });
        p
    } else if req.price > Decimal::ZERO {
        round_ccy(req.price, ccy)
    } else {
        norm_items
            .iter()
            .map(|l| round_ccy(l.quantity * l.unit_price, ccy))
            .sum()
    };

    let route = RecurringRoute {
        route_id: route_id.to_string(),
        name: name.to_string(),
        customer_id: cust.customer_id.clone(),
        property_id: prop_id.to_string(),
        cadence: req.cadence,
        day_of_week: req.day_of_week,
        start_date: req.start_date,
        next_due_date: req.next_due_date.unwrap_or(req.start_date),
        end_date: req.end_date,
        price,
        taxable: req.taxable,
        revenue_account: rev_acct,
        line_items: norm_items,
        assigned_crew_id: req
            .assigned_crew_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        active: req.active,
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        actor,
        BOOKS_WRITER_ID,
        "books_recurring_route",
        route_id,
        "books.recurring_route_upserted",
        serde_json::to_value(&route)?,
    );
    Ok((route, ev))
}

/// Lists all persisted recurring routes with live `next_due_date` after any batch billing runs.
pub fn list_recurring_routes(ws: &BooksWorkspace) -> ErpResult<Vec<RecurringRoute>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_recurring_route".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest: BTreeMap<String, RecurringRoute> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.recurring_route_upserted" => {
                if let Ok(r) = serde_json::from_value::<RecurringRoute>(ev.payload) {
                    latest.insert(r.route_id.clone(), r);
                }
            }
            "books.recurring_route_advanced" => {
                if let Ok(adv) = serde_json::from_value::<RouteAdvancedPayload>(ev.payload)
                    && let Some(r) = latest.get_mut(&adv.route_id)
                {
                    r.next_due_date = adv.next_due_date;
                }
            }
            _ => {}
        }
    }
    Ok(latest.into_values().collect())
}

/// Attaches a proof-of-service photo (direct base64 upload per C7 or existing attachment ID)
/// to an existing route visit.
pub fn attach_visit_photo(
    ws: &BooksWorkspace,
    req: AttachVisitPhotoRequest,
) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.service.visits.attach_photo")?;
    let visit_id = req.visit_id.trim();
    if visit_id.is_empty() {
        return Err(ErpError::Validation("visit_id must not be empty".into()));
    }
    let mut visit = list_route_visits(ws)?
        .into_iter()
        .find(|v| v.visit_id == visit_id)
        .ok_or_else(|| ErpError::NotFound(format!("route visit '{visit_id}' not found")))?;

    let attachment_id = if let Some(raw_b64) = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw_b64)
            .map_err(|e| ErpError::Validation(format!("invalid photo content_base64: {e}")))?;
        if bytes.is_empty() {
            return Err(ErpError::Validation(
                "photo content_base64 decoded to empty bytes".into(),
            ));
        }
        let filename = req
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("visit-proof.jpg");
        let mime_type = req
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/jpeg");
        ws.store_attachment(filename, mime_type, &bytes)?
            .attachment_id
    } else if let Some(att) = req
        .attachment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        att.to_string()
    } else {
        return Err(ErpError::Validation(
            "attach_visit_photo requires content_base64 (with filename/mime_type) or attachment_id"
                .into(),
        ));
    };

    let photo_id = req
        .photo_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("PHOTO-{}-{}", visit_id, visit.photos.len() + 1));

    if visit
        .photos
        .iter()
        .any(|p| p.photo_id == photo_id || p.attachment_id == attachment_id)
    {
        return Ok(visit);
    }

    let photo = VisitProofPhoto {
        photo_id,
        attachment_id,
        caption: req.caption.trim().to_string(),
        kind: if req.kind.trim().is_empty() {
            "after".to_string()
        } else {
            req.kind.trim().to_ascii_lowercase()
        },
        taken_at: req
            .taken_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    };
    let payload = RouteVisitPhotoAttachedPayload {
        visit_id: visit_id.to_string(),
        photo: photo.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_route_visit",
        visit_id,
        "books.route_visit_photo_attached",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(visit.visit_date));
    ws.store().append(&[ev])?;
    visit.photos.push(photo);
    Ok(visit)
}

/// Lists all recorded EPA / commercial turf chemical applications across route visits.
pub fn list_chemical_applications(
    ws: &BooksWorkspace,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
) -> ErpResult<Vec<ChemicalLogEntry>> {
    let customers: BTreeMap<String, ServiceCustomer> = list_service_customers(ws)?
        .into_iter()
        .map(|c| (c.customer_id.clone(), c))
        .collect();
    let visits = list_route_visits(ws)?;
    let mut out = Vec::new();
    for v in visits {
        if from.is_some_and(|f| v.visit_date < f) || to.is_some_and(|t| v.visit_date > t) {
            continue;
        }
        if v.chemical_applications.is_empty() {
            continue;
        }
        let cust = customers.get(&v.customer_id);
        let prop = cust.and_then(|c| c.properties.iter().find(|p| p.property_id == v.property_id));
        let cname = cust
            .map(|c| c.name.clone())
            .unwrap_or_else(|| v.customer_id.clone());
        let plabel = prop
            .map(|p| p.label.clone())
            .unwrap_or_else(|| v.property_id.clone());
        let paddr = prop
            .map(|p| {
                format!("{}, {}, {} {}", p.street, p.city, p.state, p.postal_code)
                    .trim_matches(|c| c == ',' || c == ' ')
                    .to_string()
            })
            .unwrap_or_default();
        for app in v.chemical_applications {
            out.push(ChemicalLogEntry {
                visit_id: v.visit_id.clone(),
                visit_date: v.visit_date,
                customer_id: v.customer_id.clone(),
                customer_name: cname.clone(),
                property_id: v.property_id.clone(),
                property_label: plabel.clone(),
                property_address: paddr.clone(),
                crew_id: v.crew_id.clone(),
                application: app,
            });
        }
    }
    Ok(out)
}

/// Lists all recorded route visits with live billing status (`billed_invoice_id` / `batch_id`)
/// and attached proof-of-service photos.
pub fn list_route_visits(ws: &BooksWorkspace) -> ErpResult<Vec<RouteVisit>> {
    Ok(visit_snapshot(ws)?.0)
}

fn visit_snapshot(ws: &BooksWorkspace) -> ErpResult<(Vec<RouteVisit>, BTreeMap<String, u64>)> {
    visits_for_company(ws.store(), ws.company())
}

fn visits_for_company(
    store: &dyn EventStore,
    company: &bomcad_erp_core::CompanyCode,
) -> ErpResult<(Vec<RouteVisit>, BTreeMap<String, u64>)> {
    let mut versions = BTreeMap::new();
    let mut events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("books_route_visit".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut map: BTreeMap<String, RouteVisit> = BTreeMap::new();
    for ev in events {
        *versions.entry(ev.aggregate_id.clone()).or_default() += 1;
        match ev.event_type.as_str() {
            "books.route_visit_recorded" | "books.route_visit_scheduled" | "books.route_visit_details" => {
                if let Ok(v) = serde_json::from_value::<RouteVisit>(ev.payload) {
                    map.insert(v.visit_id.clone(), v);
                }
            }
            "books.route_visit_moved" => {
                if let Some(visit) = map.get_mut(&ev.aggregate_id) {
                    visit.visit_date = serde_json::from_value(ev.payload)?;
                }
            }
            "books.route_visit_cancelled" => {
                if let Some(visit) = map.get_mut(&ev.aggregate_id) {
                    visit.status = VisitStatus::Cancelled;
                }
            }
            "books.route_visit_completed" => {
                if let Some(visit) = map.get_mut(&ev.aggregate_id) {
                    visit.status = VisitStatus::Completed;
                    visit.service_location =
                        ev.payload["service_location"].as_str().map(str::to_owned);
                }
            }
            "books.route_visit_billed" => {
                if let Ok(b) = serde_json::from_value::<RouteVisitBilledPayload>(ev.payload)
                    && let Some(v) = map.get_mut(&b.visit_id)
                {
                    v.billed_invoice_id = Some(b.invoice_id);
                    v.billed_invoice_date = Some(ev.occurred_at.date_naive());
                    v.batch_id = Some(b.batch_id);
                }
            }
            "books.route_visit_photo_attached" => {
                if let Ok(p) = serde_json::from_value::<RouteVisitPhotoAttachedPayload>(ev.payload)
                    && let Some(v) = map.get_mut(&p.visit_id)
                {
                    if !v.photos.iter().any(|x| x.photo_id == p.photo.photo_id) {
                        v.photos.push(p.photo);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<RouteVisit> = map.into_values().collect();
    out.sort_by(|a, b| a.visit_date.cmp(&b.visit_date).then(a.visit_id.cmp(&b.visit_id)));
    Ok((out, versions))
}

/// Computes job/customer/property profitability comparing invoiced & dimension-tagged revenue
/// against direct dimension-tagged GL expenses, mileage cost ($0.70/mi default), and crew labor
/// cost ($35.00/hr default).
pub fn job_profitability_report(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<JobProfitabilityReport> {
    job_profitability_report_inner(ws, from, to, None, None)
}

/// Computes job/customer/property profitability with explicit crew hourly and per-mile cost rates.
pub fn job_profitability_report_with_rates(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    crew_hourly_rate: Decimal,
    mileage_rate: Decimal,
) -> ErpResult<JobProfitabilityReport> {
    job_profitability_report_inner(ws, from, to, Some(crew_hourly_rate), Some(mileage_rate))
}

fn job_profitability_report_inner(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    crew_hourly_rate_override: Option<Decimal>,
    mileage_rate_override: Option<Decimal>,
) -> ErpResult<JobProfitabilityReport> {
    let crew_hourly_rate = match crew_hourly_rate_override {
        Some(v) => v,
        None => DEFAULT_CREW_HOURLY_RATE.parse::<Decimal>().map_err(|err| {
            ErpError::Validation(format!("invalid default crew hourly rate: {err}"))
        })?,
    };
    let mileage_rate = match mileage_rate_override {
        Some(v) => v,
        None => DEFAULT_SERVICE_MILEAGE_RATE.parse::<Decimal>().map_err(|err| {
            ErpError::Validation(format!("invalid default mileage rate: {err}"))
        })?,
    };
    if from > to {
        return Err(ErpError::Validation(format!(
            "job_profitability_report 'from' date ({from}) cannot exceed 'to' date ({to})"
        )));
    }
    if crew_hourly_rate < Decimal::ZERO || mileage_rate < Decimal::ZERO {
        return Err(ErpError::Validation(
            "crew_hourly_rate and mileage_rate must be non-negative".into(),
        ));
    }

    let ccy = ws.currency();
    let customers: BTreeMap<String, ServiceCustomer> = list_service_customers(ws)?
        .into_iter()
        .map(|c| (c.customer_id.clone(), c))
        .collect();
    let mut sites: BTreeMap<&str, Vec<(&ServiceCustomer, &ServiceProperty, String)>> = BTreeMap::new();
    for c in customers.values() {
        for p in &c.properties {
            let area = if !p.postal_code.trim().is_empty() {
                if !p.city.trim().is_empty() {
                    format!("{} ({})", p.city.trim(), p.postal_code.trim())
                } else {
                    p.postal_code.trim().to_string()
                }
            } else if !p.city.trim().is_empty() {
                p.city.trim().to_string()
            } else {
                "Unassigned Area".to_string()
            };
            sites.entry(&p.property_id).or_default().push((c, p, area));
        }
    }

    let routes: BTreeMap<String, RecurringRoute> = list_recurring_routes(ws)?
        .into_iter()
        .map(|r| (r.route_id.clone(), r))
        .collect();
    let visits = list_route_visits(ws)?;

    let engine = build_finance_engine(ws)?;
    let catalog = load_accounts_catalog(ws)?;
    let all_journals = engine.load_journal_entries(ws.store(), ws.company())?;

    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    for je in &all_journals {
        if let Some(ref orig) = je.reverses_entry_id {
            reversed_je_ids.insert(orig.clone());
        }
    }

    #[derive(Default)]
    struct Acc {
        customer_id: Option<String>,
        customer_name: String,
        property_id: Option<String>,
        property_or_job_label: String,
        job_id: Option<String>,
        area_key: String,
        completed_visits: usize,
        skipped_visits: usize,
        duration_minutes: u32,
        crew_weighted_minutes: u64,
        mileage: Decimal,
        revenue: Decimal,
        direct_expenses: Decimal,
    }

    let mut rows_map: BTreeMap<String, Acc> = BTreeMap::new();
    let ensure_prop_row = |map: &mut BTreeMap<String, Acc>,
                           cust_id: Option<&str>,
                           prop_id: &str|
     -> String {
        let site = sites.get(prop_id).and_then(|matches| match cust_id {
            Some(id) => matches.iter().find(|(customer, _, _)| customer.customer_id == id),
            None if matches.len() == 1 => matches.first(),
            None => None,
        });
        let account = site.map(|(customer, _, _)| customer.customer_id.as_str()).or(cust_id);
        let key = format!("PROP:{account:?}:{prop_id}");
        map.entry(key.clone()).or_insert_with(|| {
            if let Some((customer, property, area)) = site {
                Acc {
                    customer_id: Some(customer.customer_id.clone()),
                    customer_name: customer.name.clone(),
                    property_id: Some(prop_id.to_string()),
                    property_or_job_label: property.label.clone(),
                    job_id: None,
                    area_key: area.clone(),
                    ..Default::default()
                }
            } else {
                let cname = cust_id
                    .and_then(|id| customers.get(id))
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| cust_id.unwrap_or("Unknown Customer").to_string());
                Acc {
                    customer_id: cust_id.map(ToOwned::to_owned),
                    customer_name: cname,
                    property_id: Some(prop_id.to_string()),
                    property_or_job_label: prop_id.to_string(),
                    job_id: None,
                    area_key: "Unassigned Area".to_string(),
                    ..Default::default()
                }
            }
        });
        key
    };

    // 1. Visits in window -> completed/skipped counts, crew duration, headcount-weighted minutes, mileage.
    for v in &visits {
        if v.status == VisitStatus::Scheduled || v.visit_date < from || v.visit_date > to {
            continue;
        }
        let key = ensure_prop_row(&mut rows_map, Some(&v.customer_id), &v.property_id);
        let Some(acc) = rows_map.get_mut(&key) else {
            continue;
        };
        match v.status {
            VisitStatus::Scheduled => continue,
            VisitStatus::Completed => acc.completed_visits += 1,
            VisitStatus::SkippedRain
            | VisitStatus::SkippedLockedGate
            | VisitStatus::Skipped
            | VisitStatus::Cancelled
            | VisitStatus::Rescheduled => acc.skipped_visits += 1,
        }
        acc.duration_minutes += v.duration_minutes;
        acc.crew_weighted_minutes += (v.duration_minutes as u64) * (v.crew_headcount.max(1) as u64);
        acc.mileage += v.mileage;
    }

    // 2. Batch-invoiced CRM revenue in window (skipping any reversed invoice journals).
    let mut counted_rev_journals: BTreeSet<String> = BTreeSet::new();
    let batch_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_batch_invoicing".to_string()),
        event_type: Some("books.batch_invoicing_completed".to_string()),
        ..Default::default()
    })?;
    for ev in batch_events {
        if let Ok(batch) = serde_json::from_value::<BatchInvoicingResult>(ev.payload) {
            if batch.invoice_date < from || batch.invoice_date > to {
                continue;
            }
            for item in batch.invoices {
                if reversed_je_ids.contains(&item.journal_entry_id) {
                    continue;
                }
                counted_rev_journals.insert(item.journal_entry_id.clone());
                let key = ensure_prop_row(&mut rows_map, Some(&item.customer_id), &item.property_id);
                if let Some(acc) = rows_map.get_mut(&key) {
                    acc.revenue += item.subtotal;
                }
            }
        }
    }

    // 3. Direct GL expenses & additional dimension-tagged revenue in window, PLUS untagged GL
    //    direct labor (Payroll / 5300) and fuel (Fuel / 6400) pools for GL-backed cost allocation.
    let mut gl_direct_labor_pool = Decimal::ZERO;
    let mut gl_fuel_pool = Decimal::ZERO;

    for je in &all_journals {
        if je.posting_date < from || je.posting_date > to {
            continue;
        }
        if reversed_je_ids.contains(&je.id) || je.reverses_entry_id.is_some() {
            continue;
        }
        for line in &je.lines {
            let acct_info = catalog.get(&line.account);
            let acct_type = acct_info
                .map(|a| a.account_type)
                .unwrap_or_else(|| engine.coa().classify(&line.account));
            if !matches!(acct_type, AccountType::Expense | AccountType::Revenue) {
                continue;
            }
            if acct_type == AccountType::Revenue && counted_rev_journals.contains(&je.id) {
                continue;
            }

            let dim_prop = line
                .dimensions
                .as_ref()
                .and_then(|d| d.property_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let dim_job = line
                .dimensions
                .as_ref()
                .and_then(|d| d.job_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| line.wbs.as_ref().map(|w| w.as_str()).filter(|s| !s.is_empty()));

            let target_key = if let Some(pid) = dim_prop {
                Some(ensure_prop_row(&mut rows_map, None, pid))
            } else if let Some(jid) = dim_job {
                if sites.contains_key(jid) {
                    Some(ensure_prop_row(&mut rows_map, None, jid))
                } else if let Some(route) = routes.get(jid) {
                    Some(ensure_prop_row(
                        &mut rows_map,
                        Some(&route.customer_id),
                        &route.property_id,
                    ))
                } else {
                    let key = format!("JOB:{jid}");
                    rows_map.entry(key.clone()).or_insert_with(|| Acc {
                        customer_id: None,
                        customer_name: "Direct Job".to_string(),
                        property_id: None,
                        property_or_job_label: jid.to_string(),
                        job_id: Some(jid.to_string()),
                        area_key: "Direct Jobs".to_string(),
                        ..Default::default()
                    });
                    Some(key)
                }
            } else {
                None
            };

            if let Some(key) = target_key
                && let Some(acc) = rows_map.get_mut(&key)
            {
                match acct_type {
                    AccountType::Expense => {
                        acc.direct_expenses += line.functional_debit - line.functional_credit;
                    }
                    AccountType::Revenue => {
                        acc.revenue += line.functional_credit - line.functional_debit;
                    }
                    _ => {}
                }
            } else if acct_type == AccountType::Expense {
                let net_exp = line.functional_debit - line.functional_credit;
                if net_exp > Decimal::ZERO {
                    let role = acct_info.map(|a| a.role);
                    if role == Some(AccountRole::Payroll)
                        || line.account.as_str() == bomcad_erp_core::accounts::PAYROLL_EXPENSE
                    {
                        gl_direct_labor_pool += net_exp;
                    } else if role == Some(AccountRole::Fuel)
                        || line.account.as_str() == bomcad_erp_core::accounts::FUEL_OIL_EXPENSE
                    {
                        gl_fuel_pool += net_exp;
                    }
                }
            }
        }
    }

    gl_direct_labor_pool = round_ccy(gl_direct_labor_pool, ccy);
    gl_fuel_pool = round_ccy(gl_fuel_pool, ccy);

    let total_weighted_minutes: u64 = rows_map.values().map(|a| a.crew_weighted_minutes).sum();
    let total_route_mileage: Decimal = rows_map.values().map(|a| a.mileage).sum();

    let use_gl_labor = crew_hourly_rate_override.is_none()
        && gl_direct_labor_pool > Decimal::ZERO
        && total_weighted_minutes > 0;
    let use_gl_fuel = mileage_rate_override.is_none()
        && gl_fuel_pool > Decimal::ZERO
        && total_route_mileage > Decimal::ZERO;

    let effective_crew_rate = if use_gl_labor {
        let total_hrs = Decimal::from(total_weighted_minutes) / Decimal::from(60);
        round_ccy(gl_direct_labor_pool / total_hrs, ccy)
    } else {
        crew_hourly_rate
    };
    let effective_mileage_rate = if use_gl_fuel {
        (gl_fuel_pool / total_route_mileage).round_dp(4)
    } else {
        mileage_rate
    };
    let cost_source = if use_gl_labor || use_gl_fuel {
        "gl_actual_pools".to_string()
    } else {
        "standard_rates".to_string()
    };

    let mut rows = Vec::with_capacity(rows_map.len());
    let mut total_revenue = Decimal::ZERO;
    let mut total_direct_expenses = Decimal::ZERO;
    let mut total_mileage = Decimal::ZERO;
    let mut total_mileage_cost = Decimal::ZERO;
    let mut total_duration_minutes = 0u32;
    let mut total_crew_cost = Decimal::ZERO;
    let mut total_cost = Decimal::ZERO;

    #[derive(Default)]
    struct AreaAcc {
        property_count: usize,
        completed_visits: usize,
        mileage: Decimal,
        revenue: Decimal,
        total_cost: Decimal,
    }
    let mut area_map: BTreeMap<String, AreaAcc> = BTreeMap::new();

    for acc in rows_map.into_values() {
        let revenue = round_ccy(acc.revenue, ccy);
        let direct_expenses = round_ccy(acc.direct_expenses, ccy);
        let mileage_cost = if use_gl_fuel {
            round_ccy(gl_fuel_pool * acc.mileage / total_route_mileage, ccy)
        } else {
            round_ccy(acc.mileage * mileage_rate, ccy)
        };
        let crew_cost = if use_gl_labor {
            round_ccy(
                gl_direct_labor_pool * Decimal::from(acc.crew_weighted_minutes)
                    / Decimal::from(total_weighted_minutes),
                ccy,
            )
        } else {
            let crew_hours = Decimal::from(acc.crew_weighted_minutes) / Decimal::from(60);
            round_ccy(crew_hours * crew_hourly_rate, ccy)
        };
        let row_total_cost = direct_expenses + mileage_cost + crew_cost;
        let gross_profit = revenue - row_total_cost;
        let gross_margin_pct = if revenue > Decimal::ZERO {
            let pct = (gross_profit / revenue * Decimal::from(100))
                .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
            Some(format!("{pct:.2}%"))
        } else {
            None
        };

        let a_entry = area_map.entry(acc.area_key).or_default();
        a_entry.property_count += 1;
        a_entry.completed_visits += acc.completed_visits;
        a_entry.mileage += acc.mileage;
        a_entry.revenue += revenue;
        a_entry.total_cost += row_total_cost;

        total_revenue += revenue;
        total_direct_expenses += direct_expenses;
        total_mileage += acc.mileage;
        total_mileage_cost += mileage_cost;
        total_duration_minutes += acc.duration_minutes;
        total_crew_cost += crew_cost;
        total_cost += row_total_cost;

        rows.push(JobProfitabilityRow {
            customer_id: acc.customer_id,
            customer_name: acc.customer_name,
            property_id: acc.property_id,
            property_or_job_label: acc.property_or_job_label,
            job_id: acc.job_id,
            completed_visits: acc.completed_visits,
            skipped_visits: acc.skipped_visits,
            total_duration_minutes: acc.duration_minutes,
            total_mileage: acc.mileage,
            revenue,
            direct_expenses,
            mileage_cost,
            crew_cost,
            total_cost: row_total_cost,
            gross_profit,
            gross_margin_pct,
        });
    }

    rows.sort_by(|a, b| {
        a.customer_id
            .cmp(&b.customer_id)
            .then(a.property_id.cmp(&b.property_id))
            .then(a.job_id.cmp(&b.job_id))
    });

    let neighborhood_rollups: Vec<NeighborhoodProfitabilityRow> = area_map
        .into_iter()
        .map(|(area_key, a)| {
            let gp = a.revenue - a.total_cost;
            let margin = if a.revenue > Decimal::ZERO {
                let pct = (gp / a.revenue * Decimal::from(100))
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
                Some(format!("{pct:.2}%"))
            } else {
                None
            };
            NeighborhoodProfitabilityRow {
                area_key,
                property_count: a.property_count,
                completed_visits: a.completed_visits,
                total_mileage: a.mileage,
                revenue: a.revenue,
                total_cost: a.total_cost,
                gross_profit: gp,
                gross_margin_pct: margin,
            }
        })
        .collect();

    let total_gross_profit = total_revenue - total_cost;
    let overall_margin_pct = if total_revenue > Decimal::ZERO {
        let pct = (total_gross_profit / total_revenue * Decimal::from(100))
            .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
        Some(format!("{pct:.2}%"))
    } else {
        None
    };

    Ok(JobProfitabilityReport {
        from,
        to,
        crew_hourly_rate_used: effective_crew_rate,
        mileage_rate_used: effective_mileage_rate,
        gl_direct_labor_pool,
        gl_fuel_pool,
        cost_source,
        rows,
        neighborhood_rollups,
        total_revenue,
        total_direct_expenses,
        total_mileage,
        total_mileage_cost,
        total_duration_minutes,
        total_crew_cost,
        total_cost,
        total_gross_profit,
        overall_margin_pct,
    })
}

fn resolve_revenue_account(
    catalog: &BTreeMap<AccountCode, crate::accounts::BooksAccount>,
    route: &RecurringRoute,
    cust: &ServiceCustomer,
) -> ErpResult<AccountCode> {
    if let Some(ref rc) = route.revenue_account {
        return Ok(require_active_account(catalog, rc.as_str())?.code);
    }
    if let Some(item_rc) = route
        .line_items
        .first()
        .and_then(|l| l.revenue_account.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(require_active_account(catalog, item_rc)?.code);
    }
    Ok(require_active_account(catalog, cust.default_revenue_account.as_str())?.code)
}

fn resolve_tax_zone_rate(
    cust: &ServiceCustomer,
    prop: Option<&ServiceProperty>,
    custom_rates: &BTreeMap<String, Decimal>,
) -> (Option<String>, Decimal, String) {
    let zone = prop
        .and_then(|p| p.tax_zone.clone())
        .or_else(|| cust.default_tax_zone.clone());

    if cust.tax_exempt {
        let note = match cust.exemption_cert_no.as_deref() {
            Some(cert) => format!("Tax exempt (cert {cert})"),
            None => "Tax exempt".to_string(),
        };
        return (zone, Decimal::ZERO, note);
    }

    if let Some(ref z) = zone {
        let key = z.trim().to_ascii_uppercase();
        if let Some(&rate) = custom_rates.get(&key) {
            let pct = fmt_money_2(rate * Decimal::from(100));
            return (Some(key.clone()), rate, format!("Tax zone {key} ({pct}%)"));
        }
        if let Some(rate) = builtin_tax_zone_rate(&key) {
            let pct = fmt_money_2(rate * Decimal::from(100));
            return (Some(key.clone()), rate, format!("Tax zone {key} ({pct}%)"));
        }
    }

    // Fallback to built-in 50-state+DC ZIP/state lookup + lawn-care service taxability evaluation.
    if let Some(p) = prop
        && !p.state.is_empty()
    {
        let taxability = bomcad_compliance::us_tax::evaluate_category_taxability(
            &p.state,
            bomcad_compliance::us_tax::TaxableCategory::LawnCareMaintenance,
            false,
        );
        if !taxability.taxable {
            return (
                zone.or_else(|| Some(format!("{}-EXEMPT", p.state.to_ascii_uppercase()))),
                Decimal::ZERO,
                taxability.reason.unwrap_or_else(|| {
                    format!(
                        "Lawn care maintenance exempt in {}",
                        p.state.to_ascii_uppercase()
                    )
                }),
            );
        }
        let table = bomcad_compliance::UsRateTable::with_default_hubs();
        if let Some(rule) = table.lookup(&p.state, &p.city, &p.postal_code) {
            let rate = rule.state_rate + rule.county_rate + rule.city_rate + rule.special_rate;
            let pct = fmt_money_2(rate * Decimal::from(100));
            let label = zone
                .clone()
                .unwrap_or_else(|| format!("{}-{}", p.state, p.postal_code));
            return (
                Some(label.clone()),
                rate,
                format!("Tax zone {label} ({pct}%)"),
            );
        }
    }

    (zone, Decimal::ZERO, "No sales tax charged".to_string())
}

fn builtin_tax_zone_rate(zone_upper: &str) -> Option<Decimal> {
    let s = match zone_upper {
        "EXEMPT" | "NONTAXABLE" | "NONE" | "ZERO" | "MO-EXEMPT" | "MO-KANSAS-CITY" | "MO-KC" => {
            "0.00"
        }
        "NE-OMAHA" | "NE-DOUGLAS" => "0.07",
        "NE-LINCOLN" => "0.0725",
        "NE-WAHOO" => "0.075",
        "NE-SARPY" | "NE-BELLEVUE" | "NE-PAPILLION" => "0.055",
        "NE-STATE" => "0.055",
        "KS-OVERLAND-PARK" => "0.091",
        "KS-LEAWOOD" | "KS-SHAWNEE" => "0.096",
        "KS-OLATHE" | "KS-LENEXA" => "0.09475",
        "KS-STATE" => "0.065",
        "IA-COUNCIL-BLUFFS" => "0.07",
        "TX-AUSTIN" => "0.0825",
        "CA-LA" => "0.095",
        "IL-CHICAGO" => "0.1025",
        "MI-DETROIT" => "0.06",
        "NY-NYC" => "0.08875",
        _ => return None,
    };
    s.parse::<Decimal>().ok()
}

fn advance_cadence_date(current: NaiveDate, cadence: RouteCadence, anchor_day: u8) -> NaiveDate {
    match cadence {
        RouteCadence::Once => current,
        RouteCadence::Weekly => current + chrono::Duration::days(7),
        RouteCadence::Biweekly => current + chrono::Duration::days(14),
        RouteCadence::Monthly => {
            let (next_year, next_month) = if current.month() == 12 {
                (current.year() + 1, 1)
            } else {
                (current.year(), current.month() + 1)
            };
            let target_day = (anchor_day.clamp(1, 31) as u32).min(days_in_month(next_year, next_month));
            NaiveDate::from_ymd_opt(next_year, next_month, target_day).unwrap_or(current)
        }
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

#[cfg(test)]
mod tests {
    mod field_billing;
    use super::*;
    use std::str::FromStr;

    use bomcad_erp_core::{Currency, DimensionTags};
    use tempfile::TempDir;

    use crate::accounts::{
        AccountRole, CreateAccountRequest, OpeningBalanceLine, OpeningBalanceRequest,
        create_account, list_accounts, record_opening_balances,
    };
    use crate::builds_sales::list_customer_invoices;
    use crate::checks::{CheckSplitLine, WriteCheckRequest, write_check};
    use crate::workspace::{CompanyDetails, testing};

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("priya")
    }

    fn service_books(tmp: &TempDir) -> BooksWorkspace {
        let ws = testing::books(
            tmp.path().join("lawn-crm"),
            CompanyDetails {
                company_code: "LAWN01".into(),
                legal_name: "Omaha Green Lawn & Snow LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                tax_id: Some("47-9876543".into()),
                street: Some("1200 Farnam St".into()),
                city: Some("Omaha".into()),
                state: Some("NE".into()),
                postal_code: Some("68102".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        // Add Commercial / Seasonal Service Revenue 4310 alongside 4300 Residential Mowing Revenue.
        create_account(
            &ws,
            CreateAccountRequest {
                code: "4310".into(),
                name: "Commercial & Seasonal Service Revenue".into(),
                account_type: AccountType::Revenue,
                role: AccountRole::Revenue,
                parent_code: None,
                tax_line_hint: Some("Schedule C Line 1".into()),
                sign_off: owner(),
            },
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-LAWN".into(),
                date: d(2026, 6, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("10000.00"), side: Some("debit".into()) },
                    OpeningBalanceLine { account: "3000".into(), amount: dec("10000.00"), side: Some("credit".into()) },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        ws
    }

    #[test]
    fn forty_two_account_friday_batch_invoicing_in_one_sign_off_plus_job_profitability() {
        let tmp = TempDir::new().unwrap();
        let ws = service_books(&tmp);

        // Create 42 weekly mowing accounts (30 Residential 4300 in NE-OMAHA 7%, 12 Commercial 4310 in NE-SARPY 5.5%)
        // plus 2 extra accounts that will be SkippedRain / SkippedLockedGate (must NOT be billed!).
        for i in 1..=44 {
            let is_commercial = i > 30 && i <= 42;
            let rev_acct = if is_commercial { "4310" } else { "4300" };
            let zone = if is_commercial { "NE-SARPY" } else { "NE-OMAHA" };
            let price = if is_commercial { dec("120.00") } else { dec("65.00") };

            upsert_service_customer(
                &ws,
                UpsertServiceCustomerRequest {
                    customer_id: format!("CUST-{i:03}"),
                    name: format!("Lawn Client {i:02}"),
                    email: Some(format!("client{i}@example.com")),
                    phone: Some(format!("402-555-{i:04}")),
                    sms_opt_in: true,
                    payment_terms_days: 15,
                    tax_exempt: false,
                    exemption_cert_no: None,
                    default_revenue_account: rev_acct.into(),
                    default_tax_zone: Some(zone.into()),
                    billing_address: None,
                    properties: vec![ServiceProperty {
                        property_id: format!("PROP-{i:03}"),
                        label: format!("Lot {i:02}"),
                        street: format!("{i}00 Dodge St"),
                        city: "Omaha".into(),
                        state: "NE".into(),
                        postal_code: "68102".into(),
                        lot_sqft: Some(dec("8500")),
                        gate_code: Some(format!("#{i:04}")),
                        dog_warning: i % 5 == 0,
                        mowing_height_in: Some(dec("3.5")),
                        tax_zone: Some(zone.into()),
                        notes: Some("Close backyard gate tightly".into()),
                    }],
                    active: true,
                    sign_off: owner(),
                },
            )
            .unwrap();

            upsert_recurring_route(
                &ws,
                UpsertRecurringRouteRequest {
                    route_id: format!("ROUTE-{i:03}"),
                    name: if is_commercial {
                        "Weekly Commercial Turf Care".into()
                    } else {
                        "Weekly Residential Mow & Trim".into()
                    },
                    customer_id: format!("CUST-{i:03}"),
                    property_id: format!("PROP-{i:03}"),
                    cadence: RouteCadence::Weekly,
                    day_of_week: 5, // Friday
                    start_date: d(2026, 6, 5),
                    next_due_date: Some(d(2026, 6, 12)),
                    end_date: None,
                    price,
                    taxable: true,
                    revenue_account: Some(rev_acct.into()),
                    line_items: vec![],
                    assigned_crew_id: Some(if is_commercial { "CREW-2".into() } else { "CREW-1".into() }),
                    active: true,
                    sign_off: owner(),
                },
            )
            .unwrap();

            // Record Friday visits: 1..=42 Completed (#1 also gets $25 leaf haul-off add-on),
            // #43 SkippedRain, #44 SkippedLockedGate.
            let status = match i {
                43 => VisitStatus::SkippedRain,
                44 => VisitStatus::SkippedLockedGate,
                _ => VisitStatus::Completed,
            };
            let add_ons = if i == 1 {
                vec![VisitAddOnLine {
                    description: "Leaf haul-off".into(),
                    quantity: dec("1"),
                    unit_price: dec("25.00"),
                    taxable: true,
                }]
            } else {
                vec![]
            };
            record_route_visit(
                &ws,
                RecordRouteVisitRequest {
                    visit_id: format!("VIS-20260612-{i:03}"),
                    route_id: format!("ROUTE-{i:03}"),
                    visit_date: d(2026, 6, 12),
                    status,
                    add_on_lines: add_ons,
                    crew_id: None,
                    field_entry_id: None,
                    crew_headcount: None,
                    chemical_applications: Vec::new(),
                    photos: Vec::new(),
                    duration_minutes: (status == VisitStatus::Completed).then_some(30),
                    mileage: (status == VisitStatus::Completed).then_some(dec("4.0")),
                    notes: None,
                    sign_off: owner(),
                },
            )
            .unwrap();
        }

        assert_eq!(list_service_customers(&ws).unwrap().len(), 44);
        assert_eq!(list_recurring_routes(&ws).unwrap().len(), 44);
        assert_eq!(list_route_visits(&ws).unwrap().len(), 44);

        // Friday batch invoicing: all 42 completed accounts posted in one atomic sign-off.
        let batch_req = BatchInvoicingRequest {
            batch_id: "FRI-2026-06-12".into(),
            mode: BatchInvoicingMode::CompletedVisits,
            invoice_date: d(2026, 6, 12),
            through_date: Some(d(2026, 6, 12)),
            filter_ids: vec![],
            tax_zone_rates: BTreeMap::new(), // uses NE-OMAHA 7% & NE-SARPY 5.5% built-in zone rates
            invoice_prefix: Some("MOW-W24".into()),
            sign_off: owner(),
        };
        let batch = batch_invoice_completed_visits(&ws, batch_req.clone()).unwrap();

        assert!(!batch.idempotent_replay);
        assert_eq!(batch.invoice_count, 42, "42 completed visits invoiced; 2 skipped excluded");
        assert_eq!(batch.billed_visit_count, 42);
        let visits = list_route_visits(&ws).unwrap();
        assert_eq!(
            visits.iter().filter(|v| v.billed_invoice_date == Some(batch_req.invoice_date)).count(),
            42
        );
        assert!(visits.iter().all(|v| v.billed_invoice_id.is_some() == v.billed_invoice_date.is_some()));

        // Exact math check:
        // - 30 residential @ $65 = $1,950 + $25 add-on on #1 = $1,975.00 subtotal (4300)
        //   Tax @ 7%: 29 * round(65 * 0.07 = 4.55) + round(90 * 0.07 = 6.30) = 131.95 + 6.30 = 138.25
        // - 12 commercial @ $120 = $1,440.00 subtotal (4310)
        //   Tax @ 5.5%: 12 * round(120 * 0.055 = 6.60) = 79.20
        // Total subtotal = $3,415.00, Total tax = $217.45, Grand total = $3,632.45.
        assert_eq!(batch.total_subtotal, dec("3415.00"));
        assert_eq!(batch.total_tax, dec("217.45"));
        assert_eq!(batch.total_grand_total, dec("3632.45"));

        // Verify idempotent replay posts no duplicate invoices.
        let replay = run_batch_invoicing(&ws, batch_req).unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(replay.invoice_count, 42);

        // Verify all 42 invoices appear in canonical `list_customer_invoices` and reconcile 100% to GL 1200.
        let inv_report = list_customer_invoices(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(inv_report.invoices.len(), 42);
        assert!(inv_report.reconciles_to_gl);
        assert_eq!(inv_report.gl_ar_balance, dec("3632.45"));

        // Verify Revenue split cleanly across 4300 ($1,975) and 4310 ($1,440), plus Tax Payable 2200 ($217.45).
        let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "4300").unwrap().balance, dec("1975.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "4310").unwrap().balance, dec("1440.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "2200").unwrap().balance, dec("217.45"));

        // Record a direct expense ($15.00 dump fee tagged to PROP-001 via write_check).
        write_check(
            &ws,
            WriteCheckRequest {
                check_id: None,
                check_number: None,
                bank_account_code: "1100".into(),
                date: d(2026, 6, 12),
                payee_vendor_id: None,
                payee_name: "Omaha Yard Waste Dump".into(),
                memo: "Leaf haul-off disposal".into(),
                lines: vec![CheckSplitLine {
                    account_code: "6320".into(),
                    amount: dec("15.00"),
                    memo: "PROP-001 disposal fee".into(),
                    dimensions: Some(
                        DimensionTags::new()
                            .with_property_id("PROP-001")
                            .with_crew_id("CREW-1"),
                    ),
                }],
                sign_off: owner(),
                ..Default::default()
            },
        )
        .unwrap();

        // Job profitability report: PROP-001 has $90 revenue ($65 + $25), $15 direct dump fee,
        // $17.50 crew cost (30 min @ $35/hr), $2.80 mileage (4 mi @ $0.70/mi) -> $54.70 gross profit.
        let prof = job_profitability_report(&ws, d(2026, 6, 1), d(2026, 6, 30)).unwrap();
        assert_eq!(prof.total_revenue, dec("3415.00"));
        assert_eq!(prof.total_direct_expenses, dec("15.00"));
        let p1 = prof
            .rows
            .iter()
            .find(|r| r.property_id.as_deref() == Some("PROP-001"))
            .unwrap();
        assert_eq!(p1.revenue, dec("90.00"));
        assert_eq!(p1.direct_expenses, dec("15.00"));
        assert_eq!(p1.crew_cost, dec("17.50"));
        assert_eq!(p1.mileage_cost, dec("2.80"));
        assert_eq!(p1.gross_profit, dec("54.70"));

        // Also test `batch_invoice_recurring_due` advancing next_due_date by +7 days cleanly.
        let rec_batch = batch_invoice_recurring_due(
            &ws,
            BatchInvoicingRequest {
                batch_id: "REC-DUE-W24".into(),
                mode: BatchInvoicingMode::RecurringDue,
                invoice_date: d(2026, 6, 12),
                through_date: Some(d(2026, 6, 12)),
                filter_ids: vec!["ROUTE-001".into(), "ROUTE-031".into()],
                tax_zone_rates: BTreeMap::new(),
                invoice_prefix: Some("REC-W24".into()),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(rec_batch.invoice_count, 2);
        assert_eq!(rec_batch.advanced_route_count, 2);
        let updated_routes = list_recurring_routes(&ws).unwrap();
        let r1 = updated_routes.iter().find(|r| r.route_id == "ROUTE-001").unwrap();
        assert_eq!(r1.next_due_date, d(2026, 6, 19), "Weekly route must advance +7 days");

        // A delayed visit keeps its application log, photo and sales territory.
        let rainout_req: RecordRouteVisitRequest = serde_json::from_value(serde_json::json!({
            "visit_id": "VIS-RAIN-001",
            "route_id": "ROUTE-001",
            "customer_id": "SC-001",
            "property_id": "PROP-001",
            "visit_date": "2026-06-15",
            "status": "rainout",
            "crew_id": "CREW-1",
            "crew_headcount": 2,
            "duration_minutes": 10,
            "mileage": "2.0",
            "chemical_applications": [{
                "product_name": "Barricade 4FL Pre-Emergent",
                "epa_reg_no": "100-1139",
                "rate_applied": "0.5 oz/1000 sqft",
                "total_quantity": "4.0",
                "unit": "fl_oz",
                "target_pest": "Crabgrass",
                "wind_mph": "6",
                "temp_f": "74",
                "applicator_license": "KS-3A-9941"
            }],
            "sign_off": { "confirmed": true, "actor_id": "owner" }
        }))
        .unwrap();
        let rain_visit = record_route_visit(&ws, rainout_req).unwrap();
        assert_eq!(rain_visit.status, VisitStatus::SkippedRain);
        assert_eq!(rain_visit.chemical_applications.len(), 1);

        let chem_log = list_chemical_applications(&ws, Some(d(2026, 6, 1)), Some(d(2026, 6, 30))).unwrap();
        assert_eq!(chem_log.len(), 1);
        assert_eq!(chem_log[0].application.epa_reg_no.as_deref(), Some("100-1139"));

        use base64::Engine as _;
        let photo_visit = attach_visit_photo(
            &ws,
            AttachVisitPhotoRequest {
                visit_id: "VIS-RAIN-001".into(),
                photo_id: None,
                attachment_id: None,
                filename: Some("front-lawn-after.jpg".into()),
                mime_type: Some("image/jpeg".into()),
                content_base64: Some(
                    base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8\xff\xe0DEMO"),
                ),
                caption: "Wet turf rainout photo".into(),
                kind: "after".into(),
                taken_at: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(photo_visit.photos.len(), 1);
        assert!(!photo_visit.photos[0].attachment_id.is_empty());

        let prof2 = job_profitability_report(&ws, d(2026, 6, 1), d(2026, 6, 30)).unwrap();
        assert!(
            !prof2.neighborhood_rollups.is_empty(),
            "Job profitability must include neighborhood/ZIP rollups"
        );
    }

    #[test]
    fn default_batch_invoice_prefix_avoids_double_batch_prefix() {
        assert_eq!(
            default_batch_invoice_prefix("BATCH-20261213-4487"),
            "BATCH-20261213-4487"
        );
        assert_eq!(
            default_batch_invoice_prefix("batch-20261213-4487"),
            "batch-20261213-4487"
        );
        assert_eq!(default_batch_invoice_prefix("2026-W24"), "BATCH-2026-W24");
        assert_eq!(default_batch_invoice_prefix("W24"), "BATCH-W24");
    }
}
