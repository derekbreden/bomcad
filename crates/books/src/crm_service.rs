//! Local service CRM, customer properties, recurring route schedules, visit logging,
//! 1-click atomic batch invoicing, and job/property profitability reporting.

mod jobs;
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
    small_biz_accounts,
};
use crate::builds_sales::InvoiceLineInput;
use crate::purchasing::company_party_info;
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, fmt_money_2,
    round_ccy,
};
use crate::vault::BooksWorkspace;
use bomcad_erp_core::CustomerId;
use bomcad_master::{
    CustomerProperty as MasterCustomerProperty, CustomerRecord as MasterCustomerRecord,
    MasterStore, PostalAddress,
};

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

fn default_terms_days() -> u16 {
    15
}

fn default_service_revenue_account() -> AccountCode {
    AccountCode::from(small_biz_accounts::SERVICE_REVENUE)
}

fn default_service_revenue_string() -> String {
    small_biz_accounts::SERVICE_REVENUE.to_string()
}

fn de_tax_rate_map<'de, D>(deserializer: D) -> Result<BTreeMap<String, Decimal>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawRate {
        Str(String),
        Float(f64),
        Int(i64),
    }
    let raw: BTreeMap<String, RawRate> = BTreeMap::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let dec = match v {
            RawRate::Str(s) => s
                .trim()
                .trim_end_matches('%')
                .parse::<Decimal>()
                .map_err(serde::de::Error::custom)?,
            RawRate::Float(f) => Decimal::try_from(f).map_err(serde::de::Error::custom)?,
            RawRate::Int(i) => Decimal::from(i),
        };
        out.insert(k, dec);
    }
    Ok(out)
}

/// Serviceable property belonging to a local service customer (lawn care, snow removal, pest, HVAC, cleaning).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceProperty {
    pub property_id: String,
    pub label: String,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub lot_sqft: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_code: Option<String>,
    #[serde(default)]
    pub dog_warning: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub mowing_height_in: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Persisted local service customer with nested service properties, revenue account, and tax defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCustomer {
    pub customer_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default)]
    pub sms_opt_in: bool,
    #[serde(default = "default_terms_days")]
    pub payment_terms_days: u16,
    #[serde(default)]
    pub tax_exempt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_cert_no: Option<String>,
    /// Default service revenue account (e.g. `"4300"` Mowing Service Revenue or `"4310"` Commercial/Snow).
    #[serde(default = "default_service_revenue_account")]
    pub default_revenue_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tax_zone: Option<String>,
    /// Where invoices and estimates go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<PostalAddress>,
    #[serde(default)]
    pub properties: Vec<ServiceProperty>,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertServiceCustomerRequest {
    pub customer_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default)]
    pub sms_opt_in: bool,
    #[serde(default = "default_terms_days")]
    pub payment_terms_days: u16,
    #[serde(default)]
    pub tax_exempt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_cert_no: Option<String>,
    #[serde(default = "default_service_revenue_string")]
    pub default_revenue_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tax_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<PostalAddress>,
    #[serde(default)]
    pub properties: Vec<ServiceProperty>,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRouteVisitRequest {
    pub visit_id: String,
    pub route_id: String,
    pub visit_date: NaiveDate,
    pub status: VisitStatus,
    #[serde(default)]
    pub add_on_lines: Vec<VisitAddOnLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    #[serde(default)]
    pub duration_minutes: u32,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub mileage: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Extended v2 route visit request supporting crew headcount, EPA chemical application logs,
/// and proof-of-service photos (backward-compatible superset of [`RecordRouteVisitRequest`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRouteVisitV2Request {
    pub visit_id: String,
    pub route_id: String,
    pub visit_date: NaiveDate,
    pub status: VisitStatus,
    #[serde(default)]
    pub add_on_lines: Vec<VisitAddOnLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_headcount: Option<u32>,
    #[serde(default)]
    pub duration_minutes: u32,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub mileage: Decimal,
    #[serde(default)]
    pub chemical_applications: Vec<VisitChemicalApplication>,
    #[serde(default)]
    pub photos: Vec<VisitProofPhoto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<RecordRouteVisitRequest> for RecordRouteVisitV2Request {
    fn from(r: RecordRouteVisitRequest) -> Self {
        Self {
            visit_id: r.visit_id,
            route_id: r.route_id,
            visit_date: r.visit_date,
            status: r.status,
            add_on_lines: r.add_on_lines,
            crew_id: r.crew_id,
            crew_headcount: None,
            duration_minutes: r.duration_minutes,
            mileage: r.mileage,
            chemical_applications: Vec::new(),
            photos: Vec::new(),
            notes: r.notes,
            sign_off: r.sign_off,
        }
    }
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

/// Batch invoicing selector mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchInvoicingMode {
    /// Bills all unbilled `VisitStatus::Completed` visits on or before `through_date`.
    #[default]
    CompletedVisits,
    /// Bills all active recurring routes whose `next_due_date <= through_date` and advances their schedules.
    RecurringDue,
}

/// Request to generate and post ALL N customer invoices in ONE atomic owner sign-off transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchInvoicingRequest {
    pub batch_id: String,
    #[serde(default)]
    pub mode: BatchInvoicingMode,
    pub invoice_date: NaiveDate,
    /// Cutoff date for completed visits or recurring routes due (defaults to `invoice_date`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_date: Option<NaiveDate>,
    /// Optional explicit subset of `visit_id`s (for `CompletedVisits`) or `route_id`s (for `RecurringDue`).
    #[serde(default)]
    pub filter_ids: Vec<String>,
    /// Optional per-tax-zone decimal tax rates (e.g. `{"NE-OMAHA": "0.07", "NE-SARPY": 0.055}`).
    #[serde(default, deserialize_with = "de_tax_rate_map")]
    pub tax_zone_rates: BTreeMap<String, Decimal>,
    /// Optional invoice ID prefix (defaults to `batch_id` when it already starts with `BATCH-`,
    /// otherwise `format!("BATCH-{}", batch_id)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_prefix: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Summary of a single invoice posted inside a 1-click atomic batch invoicing run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchInvoicedItem {
    pub invoice_id: String,
    pub journal_entry_id: String,
    pub customer_id: String,
    pub customer_name: String,
    pub property_id: String,
    pub route_ids: Vec<String>,
    pub visit_ids: Vec<String>,
    pub revenue_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_zone: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
}

/// Result of an atomic batch invoicing run (all N invoices posted under 1 sign-off!).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchInvoicingResult {
    pub batch_id: String,
    pub mode: BatchInvoicingMode,
    pub invoice_date: NaiveDate,
    pub idempotent_replay: bool,
    pub invoice_count: usize,
    pub billed_visit_count: usize,
    pub advanced_route_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_grand_total: Decimal,
    pub invoices: Vec<BatchInvoicedItem>,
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

/// Exact payload schema expected by `builds_sales::list_customer_invoices` (`books.invoice_recorded`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BatchInvoiceMetaPayload {
    invoice_id: String,
    date: NaiveDate,
    due_date: NaiveDate,
    customer_id: String,
    customer_name: String,
    shipment_id: Option<String>,
    estimate_id: Option<String>,
    revenue_account: AccountCode,
    lines: Vec<InvoiceLineInput>,
    #[serde(with = "rust_decimal::serde::str")]
    subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    tax_amount: Decimal,
    tax_note: String,
    #[serde(with = "rust_decimal::serde::str")]
    grand_total: Decimal,
    journal_entry_id: String,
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

/// Creates or updates a local service customer and their nested [`ServiceProperty`] list.
pub fn upsert_service_customer(
    ws: &BooksWorkspace,
    req: UpsertServiceCustomerRequest,
) -> ErpResult<ServiceCustomer> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.upsert_customer")?;
    let (customer, ev) = prepare_customer(ws, req, &actor.id)?;
    ws.store().append(&[ev])?;
    sync_service_customer_to_master(ws, &customer);
    Ok(customer)
}

fn prepare_customer(
    ws: &BooksWorkspace, req: UpsertServiceCustomerRequest, actor: &str,
) -> ErpResult<(ServiceCustomer, EventEnvelope)> {
    let cid = req.customer_id.trim();
    let name = req.name.trim();
    if cid.is_empty() || name.is_empty() {
        return Err(ErpError::Validation(
            "customer_id and name must not be empty".into(),
        ));
    }
    let catalog = load_accounts_catalog(ws)?;
    let requested_rev = req.default_revenue_account.trim();
    let resolved_rev_code = if catalog.contains_key(&AccountCode::from(requested_rev)) {
        requested_rev.to_string()
    } else if requested_rev.is_empty() || requested_rev == small_biz_accounts::SERVICE_REVENUE {
        crate::accounts::resolve_account_in_catalog(
            &catalog,
            AccountRole::Revenue,
            small_biz_accounts::SERVICE_REVENUE,
        )
        .as_str()
        .to_string()
    } else {
        requested_rev.to_string()
    };
    let rev_acct = require_active_account(&catalog, &resolved_rev_code)?;

    let mut seen_props = BTreeSet::new();
    let mut norm_props = Vec::with_capacity(req.properties.len());
    for mut p in req.properties {
        p.property_id = p.property_id.trim().to_string();
        p.label = p.label.trim().to_string();
        if p.property_id.is_empty() || p.label.is_empty() {
            return Err(ErpError::Validation(
                "each service property requires non-empty property_id and label".into(),
            ));
        }
        if !seen_props.insert(p.property_id.clone()) {
            return Err(ErpError::Validation(format!(
                "duplicate property_id '{}' on customer '{cid}'",
                p.property_id
            )));
        }
        p.street = p.street.trim().to_string();
        p.city = p.city.trim().to_string();
        p.state = p.state.trim().to_ascii_uppercase();
        p.postal_code = p.postal_code.trim().to_string();
        p.gate_code = p
            .gate_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        p.tax_zone = p
            .tax_zone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase());
        p.notes = p
            .notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        norm_props.push(p);
    }

    let customer = ServiceCustomer {
        customer_id: cid.to_string(),
        name: name.to_string(),
        email: req
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        phone: req
            .phone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        sms_opt_in: req.sms_opt_in,
        payment_terms_days: req.payment_terms_days,
        tax_exempt: req.tax_exempt,
        exemption_cert_no: req
            .exemption_cert_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        default_revenue_account: rev_acct.code,
        default_tax_zone: req
            .default_tax_zone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase()),
        billing_address: req.billing_address.and_then(normalize_postal_address),
        properties: norm_props,
        active: req.active,
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        actor,
        BOOKS_WRITER_ID,
        "books_service_customer",
        cid,
        "books.service_customer_upserted",
        serde_json::to_value(&customer)?,
    );
    Ok((customer, ev))
}

/// A postal address with its fields trimmed, or `None` when it holds no street, city or postal
/// code.
fn normalize_postal_address(addr: PostalAddress) -> Option<PostalAddress> {
    let addr = PostalAddress {
        street: addr.street.trim().to_string(),
        street2: addr
            .street2
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        city: addr.city.trim().to_string(),
        state: addr.state.trim().to_ascii_uppercase(),
        postal_code: addr.postal_code.trim().to_string(),
        country_iso2: addr.country_iso2.trim().to_ascii_uppercase(),
    };
    (!addr.street.is_empty() || !addr.city.is_empty() || !addr.postal_code.is_empty())
        .then_some(addr)
}

/// Writes the service customer into the shared customer record, keeping any address the record
/// already holds that the service customer does not.
fn sync_service_customer_to_master(ws: &BooksWorkspace, cust: &ServiceCustomer) {
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
    let props: Vec<MasterCustomerProperty> = cust
        .properties
        .iter()
        .map(|p| MasterCustomerProperty {
            property_id: p.property_id.clone(),
            label: p.label.clone(),
            street: p.street.clone(),
            city: p.city.clone(),
            state: p.state.clone(),
            postal_code: p.postal_code.clone(),
            lot_sqft: p.lot_sqft,
            gate_code: p.gate_code.clone(),
            dog_warning: p.dog_warning,
            mowing_height_in: p.mowing_height_in,
            tax_zone: p.tax_zone.clone(),
            notes: p.notes.clone(),
        })
        .collect();
    let mut rec = MasterCustomerRecord {
        id: CustomerId::new(cust.customer_id.clone()),
        company: ws.company().clone(),
        code: cust.customer_id.clone(),
        name: cust.name.clone(),
        email: cust.email.clone(),
        phone: cust.phone.clone(),
        sms_opt_in: cust.sms_opt_in,
        billing_address: cust.billing_address.clone(),
        shipping_address: None,
        payment_terms_days: cust.payment_terms_days,
        credit_limit: None,
        tax_exempt: cust.tax_exempt,
        exemption_cert_no: cust.exemption_cert_no.clone(),
        saved_payment_ref: None,
        properties: props,
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let _ = tenant_db.with_writer_tx(|tx| {
        match MasterStore::get::<MasterCustomerRecord>(tx, &cust.customer_id)? {
            Some(existing) => {
                if rec.billing_address.is_none() {
                    rec.billing_address = existing.data.billing_address.clone();
                }
                rec.shipping_address = existing.data.shipping_address.clone();
                let _ = MasterStore::update(tx, &rec, existing.version)?;
            }
            None => {
                let _ = MasterStore::create(tx, &rec)?;
            }
        }
        Ok(())
    });
}

/// Lists all persisted local service customers ordered by `customer_id`.
pub fn list_service_customers(ws: &BooksWorkspace) -> ErpResult<Vec<ServiceCustomer>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_service_customer".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest: BTreeMap<String, ServiceCustomer> = BTreeMap::new();
    for ev in events {
        if let Ok(c) = serde_json::from_value::<ServiceCustomer>(ev.payload) {
            latest.insert(c.customer_id.clone(), c);
        }
    }
    Ok(latest.into_values().collect())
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
        if p <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "recurring route price must be positive when line_items is empty".into(),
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

/// Records a crew route visit (`Completed`, `SkippedRain`/`rainout`, `SkippedLockedGate`,
/// `Skipped`, or `Rescheduled`), optional add-ons, crew headcount, EPA chemical applications,
/// duration, mileage, and proof photos. Accepts [`RecordRouteVisitRequest`] or [`RecordRouteVisitV2Request`].
pub fn record_route_visit(
    ws: &BooksWorkspace,
    req: impl Into<RecordRouteVisitV2Request>,
) -> ErpResult<RouteVisit> {
    record_route_visit_v2(ws, req.into())
}

/// Concrete-typed v2 entry point supporting crew headcount, EPA chemical applications, and photos.
pub fn record_route_visit_v2(
    ws: &BooksWorkspace,
    req: RecordRouteVisitV2Request,
) -> ErpResult<RouteVisit> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.record_visit")?;
    let visit_id = req.visit_id.trim();
    if visit_id.is_empty() {
        return Err(ErpError::Validation("visit_id must not be empty".into()));
    }
    if req.mileage < Decimal::ZERO {
        return Err(ErpError::Validation("mileage cannot be negative".into()));
    }

    let routes = list_recurring_routes(ws)?;
    let route = routes
        .into_iter()
        .find(|r| r.route_id == req.route_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!("recurring route '{}' not found", req.route_id))
        })?;

    let ccy = ws.currency();
    let mut norm_addons = Vec::with_capacity(req.add_on_lines.len());
    for a in req.add_on_lines {
        let desc = a.description.trim();
        if desc.is_empty() {
            return Err(ErpError::Validation(
                "add-on line description must not be empty".into(),
            ));
        }
        if a.quantity <= Decimal::ZERO || a.unit_price < Decimal::ZERO {
            return Err(ErpError::Validation(
                "add-on quantity must be positive and unit_price non-negative".into(),
            ));
        }
        norm_addons.push(VisitAddOnLine {
            description: desc.to_string(),
            quantity: a.quantity,
            unit_price: round_ccy(a.unit_price, ccy),
            taxable: a.taxable,
        });
    }

    let mut norm_chems = Vec::with_capacity(req.chemical_applications.len());
    for mut ch in req.chemical_applications {
        ch.product_name = ch.product_name.trim().to_string();
        if ch.product_name.is_empty() {
            return Err(ErpError::Validation(
                "chemical application product_name must not be empty".into(),
            ));
        }
        if ch.total_applied_amount < Decimal::ZERO {
            return Err(ErpError::Validation(
                "chemical total_applied_amount cannot be negative".into(),
            ));
        }
        ch.unit = ch.unit.trim().to_string();
        ch.notes = ch.notes.trim().to_string();
        norm_chems.push(ch);
    }

    if req.status == VisitStatus::Scheduled {
        return Err(ErpError::Validation("Schedule the visit from Jobs.".into()));
    }
    let visit = RouteVisit {
        appointment: None,
        visit_id: visit_id.to_string(),
        route_id: route.route_id,
        customer_id: route.customer_id,
        property_id: route.property_id,
        visit_date: req.visit_date,
        status: req.status,
        add_on_lines: norm_addons,
        crew_id: req
            .crew_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(route.assigned_crew_id),
        crew_headcount: req.crew_headcount.unwrap_or(1).max(1),
        duration_minutes: req.duration_minutes,
        mileage: req.mileage.round_dp(2),
        chemical_applications: norm_chems,
        photos: req.photos,
        notes: req
            .notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        billed_invoice_id: None,
        billed_invoice_date: None,
        batch_id: None,
    };

    // Idempotency guard on `visit_id`.
    if let Some(prev) = list_route_visits(ws)?
        .into_iter()
        .find(|v| v.visit_id == visit_id)
    {
        if prev.route_id == visit.route_id
            && prev.visit_date == visit.visit_date
            && prev.status == visit.status
            && prev.add_on_lines == visit.add_on_lines
            && prev.duration_minutes == visit.duration_minutes
            && prev.mileage == visit.mileage
        {
            return Ok(prev);
        }
        return Err(ErpError::Validation(format!(
            "route visit '{visit_id}' already exists with different details"
        )));
    }

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_route_visit",
        visit_id,
        "books.route_visit_recorded",
        serde_json::to_value(&visit)?,
    )
    .with_occurred_at(date_to_utc(req.visit_date));
    ws.store().append_expected("books_route_visit", visit_id, 0, &[ev])?;
    Ok(visit)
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
    let mut versions = BTreeMap::new();
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_route_visit".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut map: BTreeMap<String, RouteVisit> = BTreeMap::new();
    for ev in events {
        *versions.entry(ev.aggregate_id.clone()).or_default() += 1;
        match ev.event_type.as_str() {
            "books.route_visit_recorded" | "books.route_visit_scheduled" => {
                if let Ok(v) = serde_json::from_value::<RouteVisit>(ev.payload) {
                    map.insert(v.visit_id.clone(), v);
                }
            }
            "books.route_visit_moved" => {
                if let Some(visit) = map.get_mut(&ev.aggregate_id) {
                    visit.visit_date = serde_json::from_value(ev.payload)?;
                }
            }
            "books.route_visit_completed" => {
                if let Some(visit) = map.get_mut(&ev.aggregate_id) {
                    visit.status = VisitStatus::Completed;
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

/// Convenience wrapper for [`run_batch_invoicing`] in `BatchInvoicingMode::CompletedVisits`.
pub fn batch_invoice_completed_visits(
    ws: &BooksWorkspace,
    mut req: BatchInvoicingRequest,
) -> ErpResult<BatchInvoicingResult> {
    req.mode = BatchInvoicingMode::CompletedVisits;
    run_batch_invoicing(ws, req)
}

/// Convenience wrapper for [`run_batch_invoicing`] in `BatchInvoicingMode::RecurringDue`.
pub fn batch_invoice_recurring_due(
    ws: &BooksWorkspace,
    mut req: BatchInvoicingRequest,
) -> ErpResult<BatchInvoicingResult> {
    req.mode = BatchInvoicingMode::RecurringDue;
    run_batch_invoicing(ws, req)
}

fn default_batch_invoice_prefix(batch_id: &str) -> String {
    if batch_id
        .get(..6)
        .is_some_and(|head| head.eq_ignore_ascii_case("BATCH-"))
    {
        batch_id.to_string()
    } else {
        format!("BATCH-{batch_id}")
    }
}

/// Generates and posts ALL N customer invoices (e.g. 42 weekly mowing accounts!) in **ONE atomic
/// sign-off transaction**, honoring each customer's service revenue account (`4300`/`4310`),
/// property tax zone, exemption status, and add-on lines, while keeping AR (`1200`), Sales Tax
/// Payable (`2200`), and `builds_sales::list_customer_invoices` 100% reconciled.
/// Strictly idempotent by `batch_id`.
pub fn run_batch_invoicing(
    ws: &BooksWorkspace,
    req: BatchInvoicingRequest,
) -> ErpResult<BatchInvoicingResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.batch_invoice")?;
    let batch_id = req.batch_id.trim();
    if batch_id.is_empty() {
        return Err(ErpError::Validation("batch_id must not be empty".into()));
    }

    // Strict idempotent replay guard on `batch_id`.
    let prior_batches = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_batch_invoicing".to_string()),
        aggregate_id: Some(batch_id.to_string()),
        event_type: Some("books.batch_invoicing_completed".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior_batches.into_iter().next() {
        let mut prev: BatchInvoicingResult = serde_json::from_value(ev.payload)?;
        prev.idempotent_replay = true;
        return Ok(prev);
    }

    let through_date = req.through_date.unwrap_or(req.invoice_date);
    let filter_set: BTreeSet<String> = req
        .filter_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    // Normalize caller-supplied tax zone rate table (case-insensitive keys).
    let mut zone_rates: BTreeMap<String, Decimal> = BTreeMap::new();
    for (k, &rate) in &req.tax_zone_rates {
        let key = k.trim().to_ascii_uppercase();
        if rate < Decimal::ZERO || rate > Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "tax rate for zone '{k}' must be a decimal fraction between 0 and 1 (got {rate})"
            )));
        }
        zone_rates.insert(key, rate);
    }

    let customers_map: BTreeMap<String, ServiceCustomer> = list_service_customers(ws)?
        .into_iter()
        .map(|c| (c.customer_id.clone(), c))
        .collect();
    let routes_map: BTreeMap<String, RecurringRoute> = list_recurring_routes(ws)?
        .into_iter()
        .map(|r| (r.route_id.clone(), r))
        .collect();
    let catalog = load_accounts_catalog(ws)?;
    let ccy = ws.currency();

    struct PendingBillableLine {
        description: String,
        quantity: Decimal,
        unit_price: Decimal,
        taxable: bool,
    }

    struct PendingCustomerInvoiceGroup {
        customer_id: String,
        property_id: String,
        revenue_account: AccountCode,
        route_ids: BTreeSet<String>,
        visit_ids: Vec<String>,
        routes_to_advance: Vec<(String, NaiveDate, NaiveDate)>,
        lines: Vec<PendingBillableLine>,
    }

    let mut groups: BTreeMap<(String, String, String), PendingCustomerInvoiceGroup> = BTreeMap::new();

    let mut expected_owned: Vec<(&'static str, String, u64)> =
        vec![("books_batch_invoicing", batch_id.to_string(), 0)];

    match req.mode {
        BatchInvoicingMode::CompletedVisits => {
            let (visits, versions) = visit_snapshot(ws)?;
            for v in visits {
                if v.status != VisitStatus::Completed
                    || v.billed_invoice_id.is_some()
                    || v.visit_date > through_date
                {
                    continue;
                }
                if !filter_set.is_empty() && !filter_set.contains(&v.visit_id) {
                    continue;
                }
                let route = routes_map.get(&v.route_id).ok_or_else(|| {
                    ErpError::NotFound(format!("route '{}' for visit '{}' not found", v.route_id, v.visit_id))
                })?;
                let cust = customers_map.get(&v.customer_id).ok_or_else(|| {
                    ErpError::NotFound(format!("customer '{}' for visit '{}' not found", v.customer_id, v.visit_id))
                })?;
                let rev_code = resolve_revenue_account(&catalog, route, cust)?;
                let key = (
                    cust.customer_id.clone(),
                    v.property_id.clone(),
                    rev_code.as_str().to_string(),
                );
                let grp = groups.entry(key).or_insert_with(|| PendingCustomerInvoiceGroup {
                    customer_id: cust.customer_id.clone(),
                    property_id: v.property_id.clone(),
                    revenue_account: rev_code.clone(),
                    route_ids: BTreeSet::new(),
                    visit_ids: Vec::new(),
                    routes_to_advance: Vec::new(),
                    lines: Vec::new(),
                });
                grp.route_ids.insert(route.route_id.clone());
                grp.visit_ids.push(v.visit_id.clone());
                expected_owned.push(("books_route_visit", v.visit_id.clone(), versions[&v.visit_id]));

                for item in jobs::visit_charges(&v, route) {
                    grp.lines.push(PendingBillableLine {
                        description: format!("{} ({})", item.description, v.visit_date),
                        quantity: item.quantity,
                        unit_price: item.unit_price,
                        taxable: item.taxable,
                    });
                }
            }
        }
        BatchInvoicingMode::RecurringDue => {
            for route in routes_map.values() {
                if route.cadence == RouteCadence::Once || !route.active || route.next_due_date > through_date {
                    continue;
                }
                if route.end_date.is_some_and(|end| route.next_due_date > end) {
                    continue;
                }
                if !filter_set.is_empty() && !filter_set.contains(&route.route_id) {
                    continue;
                }
                let cust = customers_map.get(&route.customer_id).ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "customer '{}' for route '{}' not found",
                        route.customer_id, route.route_id
                    ))
                })?;
                if !cust.active {
                    continue;
                }
                let rev_code = resolve_revenue_account(&catalog, route, cust)?;
                let key = (
                    cust.customer_id.clone(),
                    route.property_id.clone(),
                    rev_code.as_str().to_string(),
                );
                let grp = groups.entry(key).or_insert_with(|| PendingCustomerInvoiceGroup {
                    customer_id: cust.customer_id.clone(),
                    property_id: route.property_id.clone(),
                    revenue_account: rev_code.clone(),
                    route_ids: BTreeSet::new(),
                    visit_ids: Vec::new(),
                    routes_to_advance: Vec::new(),
                    lines: Vec::new(),
                });
                grp.route_ids.insert(route.route_id.clone());
                let next_due = advance_cadence_date(
                    route.next_due_date,
                    route.cadence,
                    route.day_of_week,
                );
                grp.routes_to_advance.push((
                    route.route_id.clone(),
                    route.next_due_date,
                    next_due,
                ));
                for item in &route.line_items {
                    grp.lines.push(PendingBillableLine {
                        description: format!("{} (due {})", item.description, route.next_due_date),
                        quantity: item.quantity,
                        unit_price: item.unit_price,
                        taxable: item.taxable,
                    });
                }
            }
        }
    }

    if groups.is_empty() {
        return Err(ErpError::Validation(format!(
            "no billable {} found through {through_date} for batch '{batch_id}'",
            match req.mode {
                BatchInvoicingMode::CompletedVisits => "completed route visits",
                BatchInvoicingMode::RecurringDue => "due recurring routes",
            }
        )));
    }

    let prefix = req
        .invoice_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| default_batch_invoice_prefix(batch_id));

    let engine = build_finance_engine(ws)?;
    let seller_info = company_party_info(ws);

    let mut all_events: Vec<EventEnvelope> = Vec::new();
    let mut billed_items: Vec<BatchInvoicedItem> = Vec::with_capacity(groups.len());

    let mut total_subtotal = Decimal::ZERO;
    let mut total_tax = Decimal::ZERO;
    let mut total_grand = Decimal::ZERO;
    let mut billed_visit_count = 0usize;
    let mut advanced_route_count = 0usize;

    for (idx, grp) in groups.into_values().enumerate() {
        let cust = &customers_map[&grp.customer_id];
        let prop = cust
            .properties
            .iter()
            .find(|p| p.property_id == grp.property_id);

        let inv_id = format!("{prefix}-{:03}", idx + 1);
        let due_date = req.invoice_date + chrono::Duration::days(cust.payment_terms_days as i64);

        let (tax_zone, tax_rate, tax_note_base) =
            resolve_tax_zone_rate(cust, prop, &zone_rates);

        let mut subtotal = Decimal::ZERO;
        let mut taxable_subtotal = Decimal::ZERO;
        let mut inv_lines_input = Vec::with_capacity(grp.lines.len());
        let mut tax_lines = Vec::with_capacity(grp.lines.len());

        for (l_idx, bl) in grp.lines.iter().enumerate() {
            let lt = round_ccy(bl.quantity * bl.unit_price, ccy);
            subtotal += lt;
            let line_tax_rate = if bl.taxable { tax_rate } else { Decimal::ZERO };
            if bl.taxable {
                taxable_subtotal += lt;
            }
            inv_lines_input.push(InvoiceLineInput {
                part_id: grp.property_id.clone(),
                description: bl.description.clone(),
                quantity: bl.quantity,
                unit_price: bl.unit_price,
                is_service: true,
            });
            tax_lines.push(TaxInvoiceLine {
                line_no: (l_idx + 1) as u32,
                part_id: PartId::new(&grp.property_id),
                description: bl.description.clone(),
                quantity: bl.quantity,
                unit: Unit::Ea,
                unit_price: bl.unit_price,
                line_total: lt,
                commodity_code: None,
                tax_category: if bl.taxable && tax_rate > Decimal::ZERO {
                    "TAXABLE".to_string()
                } else {
                    "EXEMPT".to_string()
                },
                tax_rate: line_tax_rate,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            });
        }

        let tax_amount = round_ccy(taxable_subtotal * tax_rate, ccy);
        let grand_total = subtotal + tax_amount;
        if grand_total <= Decimal::ZERO {
            continue;
        }
        let tax_note = if tax_amount > Decimal::ZERO {
            tax_note_base
        } else if cust.tax_exempt {
            tax_note_base
        } else {
            "No sales tax charged".to_string()
        };

        let tax_inv = TaxInvoice {
            invoice_id: inv_id.clone(),
            company: ws.company().clone(),
            series: "SRV".to_string(),
            folio: inv_id.clone(),
            kind: InvoiceKind::Standard,
            issue_datetime: date_to_utc(req.invoice_date),
            due_date,
            currency: ccy,
            fx_rate_to_functional: Decimal::ONE,
            seller: seller_info.clone(),
            buyer: PartyTaxInfo {
                legal_name: cust.name.clone(),
                tax_id: cust.customer_id.clone(),
                country_iso2: "US".to_string(),
                postal_code: prop.map(|p| p.postal_code.clone()).unwrap_or_default(),
                state: prop.map(|p| p.state.clone()).unwrap_or_default(),
                city: prop.map(|p| p.city.clone()).unwrap_or_default(),
                street: prop.map(|p| p.street.clone()).unwrap_or_default(),
                tax_regime: tax_zone.clone(),
                email: cust.email.clone(),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: cust.exemption_cert_no.clone(),
            },
            payment_terms: format!("Net {}", cust.payment_terms_days),
            payment_method: "AR".to_string(),
            payment_form: "card_or_check".to_string(),
            buyer_reference: Some(grp.property_id.clone()),
            export_code: None,
            lines: tax_lines,
            subtotal,
            tax_total: tax_amount,
            withholding_total: Decimal::ZERO,
            grand_total,
            reference_po: None,
            reference_so: Some(batch_id.to_string()),
            wbs_id: None,
            partner_company: None,
        };

        let (posted, ar_events) = engine.prepare_ar_invoice(
            ws.store(),
            &actor,
            &tax_inv,
            ccy,
            Some(grp.revenue_account.clone()),
        )?;
        let je_id = posted.journal.entry.id.clone();
        all_events.extend(ar_events);

        let meta = BatchInvoiceMetaPayload {
            invoice_id: inv_id.clone(),
            date: req.invoice_date,
            due_date,
            customer_id: cust.customer_id.clone(),
            customer_name: cust.name.clone(),
            shipment_id: None,
            estimate_id: None,
            revenue_account: grp.revenue_account.clone(),
            lines: inv_lines_input,
            subtotal,
            tax_amount,
            tax_note,
            grand_total,
            journal_entry_id: je_id.clone(),
        };
        all_events.push(
            EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_invoice",
                &inv_id,
                "books.invoice_recorded",
                serde_json::to_value(&meta)?,
            )
            .with_occurred_at(date_to_utc(req.invoice_date)),
        );
        expected_owned.push(("books_invoice", inv_id.clone(), 0));
        expected_owned.push(("journal", je_id.clone(), 0));

        for vid in &grp.visit_ids {
            all_events.push(
                EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_route_visit",
                    vid,
                    "books.route_visit_billed",
                    serde_json::to_value(&RouteVisitBilledPayload {
                        visit_id: vid.clone(),
                        invoice_id: inv_id.clone(),
                        batch_id: batch_id.to_string(),
                    })?,
                )
                .with_occurred_at(date_to_utc(req.invoice_date)),
            );
            billed_visit_count += 1;
        }

        for (rid, prev_due, next_due) in &grp.routes_to_advance {
            all_events.push(
                EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_recurring_route",
                    rid,
                    "books.recurring_route_advanced",
                    serde_json::to_value(&RouteAdvancedPayload {
                        route_id: rid.clone(),
                        previous_due_date: *prev_due,
                        next_due_date: *next_due,
                        batch_id: batch_id.to_string(),
                        invoice_id: inv_id.clone(),
                    })?,
                )
                .with_occurred_at(date_to_utc(req.invoice_date)),
            );
            advanced_route_count += 1;
        }

        total_subtotal += subtotal;
        total_tax += tax_amount;
        total_grand += grand_total;
        billed_items.push(BatchInvoicedItem {
            invoice_id: inv_id,
            journal_entry_id: je_id,
            customer_id: cust.customer_id.clone(),
            customer_name: cust.name.clone(),
            property_id: grp.property_id,
            route_ids: grp.route_ids.into_iter().collect(),
            visit_ids: grp.visit_ids,
            revenue_account: grp.revenue_account,
            tax_zone,
            subtotal,
            tax_amount,
            grand_total,
        });
    }

    let result = BatchInvoicingResult {
        batch_id: batch_id.to_string(),
        mode: req.mode,
        invoice_date: req.invoice_date,
        idempotent_replay: false,
        invoice_count: billed_items.len(),
        billed_visit_count,
        advanced_route_count,
        total_subtotal,
        total_tax,
        total_grand_total: total_grand,
        invoices: billed_items,
    };

    all_events.push(
        EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_batch_invoicing",
            batch_id,
            "books.batch_invoicing_completed",
            serde_json::to_value(&result)?,
        )
        .with_occurred_at(date_to_utc(req.invoice_date)),
    );

    let expected: Vec<(&str, &str, u64)> = expected_owned
        .iter()
        .map(|(k, id, ver)| (*k, id.as_str(), *ver))
        .collect();
    ws.store().append_expected_all(&expected, &all_events)?;

    Ok(result)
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
    let crew_hourly_rate = crew_hourly_rate_override
        .unwrap_or_else(|| DEFAULT_CREW_HOURLY_RATE.parse::<Decimal>().unwrap());
    let mileage_rate = mileage_rate_override
        .unwrap_or_else(|| DEFAULT_SERVICE_MILEAGE_RATE.parse::<Decimal>().unwrap());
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
    let mut prop_to_customer: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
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
            prop_to_customer.insert(
                p.property_id.clone(),
                (c.customer_id.clone(), c.name.clone(), p.label.clone(), area),
            );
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
        let key = format!("PROP:{prop_id}");
        map.entry(key.clone()).or_insert_with(|| {
            if let Some((cid, cname, plabel, area)) = prop_to_customer.get(prop_id) {
                Acc {
                    customer_id: Some(cid.clone()),
                    customer_name: cname.clone(),
                    property_id: Some(prop_id.to_string()),
                    property_or_job_label: plabel.clone(),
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
        if v.visit_date < from || v.visit_date > to {
            continue;
        }
        let key = ensure_prop_row(&mut rows_map, Some(&v.customer_id), &v.property_id);
        let acc = rows_map.get_mut(&key).unwrap();
        match v.status {
            VisitStatus::Scheduled => continue,
            VisitStatus::Completed => acc.completed_visits += 1,
            VisitStatus::SkippedRain
            | VisitStatus::SkippedLockedGate
            | VisitStatus::Skipped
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
                rows_map.get_mut(&key).unwrap().revenue += item.subtotal;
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
                if prop_to_customer.contains_key(jid) {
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

            if let Some(key) = target_key {
                let acc = rows_map.get_mut(&key).unwrap();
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
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap()
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1).unwrap()
    };
    next.pred_opt().unwrap().day()
}

#[cfg(test)]
mod tests {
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
    use crate::vault::CreateCompanyRequest;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("priya")
    }

    fn make_service_vault(tmp: &TempDir) -> BooksWorkspace {
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("lawn-crm-vault"),
            CreateCompanyRequest {
                company_code: "LAWN01".into(),
                legal_name: "Omaha Green Lawn & Snow LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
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
        let ws = make_service_vault(&tmp);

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

            // Record Friday visits: 1..=42 Completed (#1 also gets $25 leaf haul-off add-on!),
            // #43 SkippedRain, #44 SkippedLockedGate!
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
                    duration_minutes: if status == VisitStatus::Completed { 30 } else { 0 },
                    mileage: if status == VisitStatus::Completed { dec("4.0") } else { dec("0") },
                    notes: None,
                    sign_off: owner(),
                },
            )
            .unwrap();
        }

        assert_eq!(list_service_customers(&ws).unwrap().len(), 44);
        assert_eq!(list_recurring_routes(&ws).unwrap().len(), 44);
        assert_eq!(list_route_visits(&ws).unwrap().len(), 44);

        // ONE-CLICK FRIDAY BATCH INVOICING: ALL 42 completed accounts posted in ONE atomic sign-off!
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
        // Total subtotal = $3,415.00, Total tax = $217.45, Grand total = $3,632.45!
        assert_eq!(batch.total_subtotal, dec("3415.00"));
        assert_eq!(batch.total_tax, dec("217.45"));
        assert_eq!(batch.total_grand_total, dec("3632.45"));

        // Verify idempotent replay posts ZERO duplicate invoices!
        let replay = run_batch_invoicing(&ws, batch_req).unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(replay.invoice_count, 42);

        // Verify ALL 42 invoices appear in canonical `list_customer_invoices` and reconcile 100% to GL 1200!
        let inv_report = list_customer_invoices(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(inv_report.invoices.len(), 42);
        assert!(inv_report.reconciles_to_gl);
        assert_eq!(inv_report.gl_ar_balance, dec("3632.45"));

        // Verify Revenue split cleanly across 4300 ($1,975) and 4310 ($1,440), plus Tax Payable 2200 ($217.45)!
        let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "4300").unwrap().balance, dec("1975.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "4310").unwrap().balance, dec("1440.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "2200").unwrap().balance, dec("217.45"));

        // Record a direct expense ($15.00 dump fee tagged to PROP-001 via write_check!)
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
            },
        )
        .unwrap();

        // Job profitability report: PROP-001 has $90 revenue ($65 + $25), $15 direct dump fee,
        // $17.50 crew cost (30 min @ $35/hr), $2.80 mileage (4 mi @ $0.70/mi) -> $54.70 gross profit!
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

        // Also test `batch_invoice_recurring_due` advancing next_due_date by +7 days cleanly!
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

        // Wave 1: Verify rainout alias, chemical applicator log, separate proof photo attachment (C7),
        // and neighborhood/ZIP rollup on profitability!
        let rainout_req: RecordRouteVisitV2Request = serde_json::from_value(serde_json::json!({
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
        let rain_visit = record_route_visit_v2(&ws, rainout_req).unwrap();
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
