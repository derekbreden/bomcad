//! Quantity-break quote matrix evaluation, persisted sales quotes, quote awarding
//! (with optional work-order creation and customer deposit), and PDF rendering.

mod alternatives;
mod configuration;
mod history;
pub mod reply;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use bomcad_docs_pdf::{
    PartyAddress, QtyBreakTier as PdfQtyBreakTier, QuoteKind, QuoteLineItem, QuotePdfDoc,
    QuotePricing, quote::QuoteState, render_quote_pdf,
};
use bomcad_books::finance_service::{FinanceCaller, caller_sign_off, open_books_workspace};
use bomcad_books::{RecordCustomerDepositRequest, prepare_customer_deposit};
use bomcad_erp_core::calendar::business_date;
use bomcad_erp_core::{
    Authorizer, CompanyCode, CustomerId, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    InMemoryEventStore, PartId, Permission, PlantId, Qty, Revision, Unit,
};
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, default_plant_for_company,
    enforce_read, enforce_write, enforce_write_any, list_all_master, parse_date_opt,
    resolve_company_code,
};
use bomcad_master::{
    CustomerRecord, ItemKind, ItemRecord, MasterStore, QuoteEstimateRecord, QuoteLineRecord, QuoteMode,
    QuoteQtyBreakOption, QuoteStatus, SalesOrderLineRecord, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, ServiceItemRecord, WorkOrderComponentRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::service::hydration::{
    build_wo_components_and_reservations_from_configured_bom, build_wo_components_from_bom,
    build_wo_reservations_from_bom, check_item_mmsta_block_db, hydrate_ops_engine,
    register_configured_routing_for_wo,
};
use bomcad_ops::{ComponentReservation, CreateWorkOrderInput, RoutingId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    JobQuoteCostModel, JobQuoteCostModelV2, SalesOrder, SalesOrderLine,
    evaluate_qty_break_matrix, evaluate_qty_break_matrix_v2,
};

use super::{
    PERMS_CREATE_QUOTE, PERMS_WRITE_OR_CANCEL_SALES, SalesOrdersCaller, SalesOrdersError,
    SalesOrdersOutcome, SalesOrdersResult, company_branding,
};

fn default_qty_breaks() -> Vec<u32> {
    vec![1, 5, 10, 25]
}

#[derive(Debug, Default, Deserialize)]
pub struct ListSalesQuotesQuery {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSalesQuoteRequest {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    pub customer_id: String,
    pub title: String,
    #[serde(default)]
    pub quote_date: Option<String>,
    #[serde(default)]
    pub valid_until: Option<String>,
    #[serde(default)]
    pub mode: Option<QuoteMode>,
    #[serde(default)]
    pub lines: Vec<QuoteLineRecord>,
    #[serde(default)]
    pub qty_options: Vec<QuoteQtyBreakOption>,
    #[serde(default)]
    pub tax_amount: Option<FlexDec>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AwardSalesQuoteRequest {
    pub utc_offset_minutes: Option<i16>,
    pub requested_ship_date: Option<NaiveDate>,
    pub production_start: Option<NaiveDate>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    pub selected_qty: FlexDec,
    #[serde(default)]
    pub customer_po: Option<String>,
    #[serde(default)]
    pub create_work_order: bool,
    #[serde(default)]
    pub deposit_pct: Option<FlexDec>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub line_parts: BTreeMap<u32, String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct QuotePdfQuery {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
}

/// Evaluates mutually exclusive quantity-break tiers (e.g. Qty 1 / 5 / 10 / 25) using either
/// the extended cost model (FAI NRE, unattended spindle rates, tooling wear, and multi-step
/// outside processing) or the standard job cost model without summing across tiers.
pub fn evaluate_quote_matrix(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    mut payload: Value,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let lc = caller.as_ledger_caller();
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(db, caller.actor, req_co.as_deref())?;
    enforce_read(lc, &company)?;

    let quantities: Vec<u32> = payload
        .get("quantities")
        .and_then(|v| serde_json::from_value::<Vec<u32>>(v.clone()).ok())
        .filter(|q| !q.is_empty())
        .unwrap_or_else(default_qty_breaks);

    let use_extended_model = payload.as_object().is_some_and(|obj| {
        obj.contains_key("outside_process_min_lot_charge")
            || obj.contains_key("material_scrap_factor")
            || obj.contains_key("fai_nre_flat")
            || obj.contains_key("unattended_spindle_minutes_per_pc")
            || obj.contains_key("unattended_spindle_rate_per_hr")
            || obj.contains_key("tooling_cost_per_part")
            || obj.contains_key("extra_outside_processes")
            || obj
                .get("model_version")
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case("v2"))
    });

    if use_extended_model {
        if let Some(obj) = payload.as_object_mut() {
            if !obj.contains_key("outside_process_min_lot_charge")
                && let Some(v) = obj.get("outside_process_min_lot").cloned()
            {
                obj.insert("outside_process_min_lot_charge".to_string(), v);
            }
            if !obj.contains_key("material_scrap_factor") {
                let pct = obj
                    .get("scrap_allowance_pct")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<Decimal>().ok())
                    .unwrap_or(Decimal::ZERO);
                obj.insert(
                    "material_scrap_factor".to_string(),
                    Value::String((pct / Decimal::from(100)).to_string()),
                );
            }
        }
        let extended_model: JobQuoteCostModelV2 = serde_json::from_value(payload)
            .map_err(|e| SalesOrdersError::Validation(format!("invalid extended quote cost model payload: {e}")))?;
        let matrix = evaluate_qty_break_matrix_v2(&extended_model, &quantities)?;
        let value = serde_json::to_value(matrix)
            .map_err(|e| SalesOrdersError::Internal(format!("serializing quote matrix: {e}")))?;
        return Ok(SalesOrdersOutcome::ok(value));
    }

    let basic_model: JobQuoteCostModel = serde_json::from_value(payload)
        .map_err(|e| SalesOrdersError::Validation(format!("invalid JobQuoteCostModel payload: {e}")))?;
    let matrix = evaluate_qty_break_matrix(&basic_model, &quantities)?;
    let value = serde_json::to_value(matrix)
        .map_err(|e| SalesOrdersError::Internal(format!("serializing quote matrix: {e}")))?;
    Ok(SalesOrdersOutcome::ok(value))
}

const CRM_QUOTE_LIFECYCLE_AGG: &str = "crm_quote_lifecycle";
const CRM_EV_QUOTE_REVISED: &str = "crm.quote_revised";
const CRM_EV_QUOTE_LIFECYCLE_CHANGED: &str = "crm.quote_lifecycle_changed";

fn resolve_quote_lifecycle_status(
    quote: &QuoteEstimateRecord,
    crm_status: Option<&str>,
    today: NaiveDate,
) -> String {
    if quote.status == QuoteStatus::Converted || quote.converted_so_id.is_some() || !quote.converted_invoice_ids.is_empty() {
        return "converted".to_string();
    }
    if let Some(st) = crm_status {
        match st {
            "superseded" => return "superseded".to_string(),
            "expired" => return "expired".to_string(),
            "converted" => return "converted".to_string(),
            _ => {}
        }
    }
    if crm_status == Some("declined") || quote.status == QuoteStatus::Declined {
        return "declined".to_string();
    }
    if quote.valid_until.is_some_and(|expiry| expiry < today) {
        return "expired".to_string();
    }
    if quote.status == QuoteStatus::Approved || crm_status == Some("accepted") {
        return "accepted".to_string();
    }
    if let Some(st) = crm_status {
        return st.to_string();
    }
    quote.status.as_str().to_string()
}

#[derive(Debug, Default)]
struct BooksEstimateLifecycleState {
    status: Option<String>,
    valid_until: Option<NaiveDate>,
    converted_target: Option<String>,
}

fn load_books_estimate_state(
    db: &TenantDb,
    company: &CompanyCode,
    estimate_id: &str,
) -> SalesOrdersResult<BooksEstimateLifecycleState> {
    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("books_estimate".to_string()),
        aggregate_id: Some(estimate_id.to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut state = BooksEstimateLifecycleState::default();
    for ev in events {
        if ev.event_type == "books.estimate_converted" {
            state.status = Some("converted".to_string());
            if let Some(target) = ev
                .payload
                .get("sales_order_id")
                .or_else(|| ev.payload.get("invoice_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                state.converted_target = Some(target.to_string());
            }
            continue;
        }
        if let Some(st) = ev
            .payload
            .get("to_status")
            .or_else(|| ev.payload.get("status"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            state.status = Some(st.to_ascii_lowercase());
        }
        if let Some(vu_raw) = ev.payload.get("valid_until").and_then(Value::as_str)
            && let Ok(vu) = NaiveDate::parse_from_str(vu_raw.trim(), "%Y-%m-%d")
        {
            state.valid_until = Some(vu);
        }
        if let Some(target) = ev
            .payload
            .get("converted_so_id")
            .or_else(|| ev.payload.get("converted_invoice_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            state.status = Some("converted".to_string());
            state.converted_target = Some(target.to_string());
        } else if let Some(arr) = ev
            .payload
            .get("converted_invoice_ids")
            .and_then(Value::as_array)
            && let Some(first_inv) = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .find(|s| !s.is_empty())
        {
            state.status = Some("converted".to_string());
            state.converted_target = Some(first_inv.to_string());
        }
    }
    Ok(state)
}

/// Validates that a quote or Books estimate is eligible for award or conversion,
/// returning the accepted terms and prior status for the order.
pub(crate) fn ensure_quote_awardable(
    db: &TenantDb,
    company: &CompanyCode,
    quote_id: &str,
    quote: Option<&QuoteEstimateRecord>,
    today: NaiveDate,
) -> SalesOrdersResult<history::History> {
    let mut record = history::read(db, company)?.remove(quote_id).unwrap_or_default();
    let crm_lifecycle = (!record.status.is_empty()).then_some(record.status.as_str());
    let books_state = load_books_estimate_state(db, company, quote_id)?;

    if let Some(q) = quote {
        if let Some(ref prev_so) = q.converted_so_id {
            return Err(SalesOrdersError::Conflict(format!(
                "quote '{}' was already awarded to SO '{prev_so}'",
                q.id
            )));
        }
        if q.status == QuoteStatus::Converted || !q.converted_invoice_ids.is_empty() {
            return Err(SalesOrdersError::Conflict(format!(
                "quote '{}' has already been converted and cannot be awarded again",
                q.id
            )));
        }
    }

    if crm_lifecycle == Some("converted")
        || books_state.status.as_deref() == Some("converted")
        || books_state.converted_target.is_some()
    {
        let suffix = books_state
            .converted_target
            .as_deref()
            .map(|t| format!(" to '{t}'"))
            .unwrap_or_default();
        return Err(SalesOrdersError::Conflict(format!(
            "quote '{quote_id}' has already been converted{suffix} and cannot be awarded again"
        )));
    }

    if crm_lifecycle == Some("superseded")
        || books_state.status.as_deref() == Some("superseded")
    {
        return Err(SalesOrdersError::Conflict(format!(
            "quote '{quote_id}' has been superseded by a newer revision and cannot be awarded"
        )));
    }

    if crm_lifecycle == Some("expired") || books_state.status.as_deref() == Some("expired") {
        return Err(SalesOrdersError::Validation(format!(
            "quote '{quote_id}' has expired and must be re-quoted or extended before award"
        )));
    }

    if quote.is_some_and(|q| q.status == QuoteStatus::Declined)
        || crm_lifecycle == Some("declined")
        || matches!(
            books_state.status.as_deref(),
            Some("declined" | "void" | "voided")
        )
    {
        return Err(SalesOrdersError::Conflict(format!(
            "quote '{quote_id}' is declined, void, or superseded and cannot be awarded"
        )));
    }

    let accepted = record.accepted_on(None).map_or(today, |day| day.min(today));
    if let Some(expiry) = quote.and_then(|q| q.valid_until)
        && expiry < accepted
    {
        return Err(SalesOrdersError::Validation(format!(
            "quote '{quote_id}' expired on {expiry} and must be re-quoted or extended before award"
        )));
    }

    if let Some(expiry) = books_state.valid_until
        && expiry < today
    {
        return Err(SalesOrdersError::Validation(format!(
            "estimate '{quote_id}' expired on {expiry} and must be re-quoted or extended before conversion"
        )));
    }

    let prior_status = quote
        .map(|q| resolve_quote_lifecycle_status(q, crm_lifecycle, today))
        .or_else(|| crm_lifecycle.map(ToOwned::to_owned))
        .or(books_state.status)
        .unwrap_or_else(|| "sent".to_string());
    record.status = prior_status;
    Ok(record)
}

pub(crate) fn build_quote_converted_lifecycle_event(
    company: &CompanyCode,
    actor_id: &str,
    writer_id: &str,
    quote_id: &str,
    from_status: &str,
    so_id: &str,
    occurred_at: DateTime<Utc>,
) -> EventEnvelope {
    EventEnvelope::new(
        company.clone(),
        None,
        actor_id,
        writer_id,
        CRM_QUOTE_LIFECYCLE_AGG,
        quote_id,
        CRM_EV_QUOTE_LIFECYCLE_CHANGED,
        json!({
            "quote_id": quote_id,
            "from_status": from_status,
            "to_status": "converted",
            "notes": format!("Converted to sales order {so_id}"),
            "actor_id": actor_id,
            "occurred_at": occurred_at,
        }),
    )
}

fn production_unit_price(option: &QuoteQtyBreakOption) -> Decimal {
    if option.total_price > Decimal::ZERO && option.qty > Decimal::ZERO {
        (option.total_price - option.setup_fee) / option.qty
    } else {
        option.unit_price
    }
}

pub(crate) fn quote_rows(
    db: &TenantDb,
    company: &CompanyCode,
    quotes: impl IntoIterator<Item = QuoteEstimateRecord>,
    utc_offset_minutes: Option<i16>,
) -> ErpResult<Vec<Value>> {
    let today = business_date(Utc::now(), utc_offset_minutes);
    let statuses = history::read(db, company)?;
    let mut terms = reply::Terms::load(db, company)?;
    quotes
        .into_iter()
        .map(|mut quote| {
            let mut row = serde_json::to_value(&quote)?;
            if let Some(saved) = statuses.get(&quote.id).and_then(|h| h.accepted_terms.as_ref()) {
                saved.display(&mut row);
            } else {
                terms.for_quote(db, &quote)?.display(&mut row);
            }
            for option in &mut quote.qty_options {
                option.unit_price = production_unit_price(option);
            }
            let status = resolve_quote_lifecycle_status(
                &quote,
                statuses.get(&quote.id).map(|event| event.status.as_str()),
                today,
            );
            row["qty_options"] = json!(quote.qty_options);
            row["lifecycle_status"] = Value::String(status);
            if let Some(history) = statuses.get(&quote.id) {
                history.describe(&mut row);
            }
            Ok(row)
        })
        .collect()
}

/// Lists persisted sales quotes for a company, optionally filtered by customer ID.
pub fn list_quotes(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    query: ListSalesQuotesQuery,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let cust_filter = query
        .customer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let visible = list_all_master::<QuoteEstimateRecord>(db, &company)?
        .into_iter()
        .filter(|q| cust_filter.is_none_or(|cid| q.customer_id.as_str() == cid));
    let mut quotes = quote_rows(db, &company, visible, query.utc_offset_minutes)?;
    for quote in &mut quotes {
        if let Some(sender) = quote["sent_by"].as_str() {
            let mine = sender == caller.actor.id;
            quote["sent_by_me"] = json!(mine);
        }
    }

    Ok(SalesOrdersOutcome::ok(json!({
        "company": company.as_str(),
        "quotes": quotes,
    })))
}

/// Persists a new sales quote in `MasterStore` and appends `quote.created`.
pub fn create_quote(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    req: CreateSalesQuoteRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_CREATE_QUOTE)?;

    if req.customer_id.trim().is_empty() {
        return Err(SalesOrdersError::Validation(
            "customer_id must not be empty".into(),
        ));
    }
    if req.title.trim().is_empty() {
        return Err(SalesOrdersError::Validation(
            "title must not be empty".into(),
        ));
    }

    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let quote_date = parse_date_opt(req.quote_date.as_deref(), "quote_date")?.unwrap_or(today);
    let valid_until = parse_date_opt(req.valid_until.as_deref(), "valid_until")?
        .or_else(|| Some(quote_date + chrono::Duration::days(30)));
    let quote_id = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("QT-{}", company.as_str()))?;
            format!("QT-{}-{seq:04}", quote_date.format("%Y"))
        }
    };
    let mode = req.mode.unwrap_or_else(|| {
        if !req.qty_options.is_empty() {
            QuoteMode::MutuallyExclusiveQtyBreaks
        } else {
            QuoteMode::StandardLines
        }
    });
    let tax_amount = match req.tax_amount {
        Some(v) => v.parse("tax_amount")?,
        None => Decimal::ZERO,
    };

    let mut lines = configuration::price_basis(db, &company, req.lines)?;
    configuration::repeat_estimate(db, caller, &company, req.customer_id.trim(), &mut lines)?;
    let mut quote = QuoteEstimateRecord {
        id: quote_id.clone(),
        company: company.clone(),
        customer_id: CustomerId::new(req.customer_id.trim()),
        quote_date,
        valid_until,
        title: req.title.trim().to_string(),
        mode,
        lines,
        qty_options: req.qty_options,
        tax_amount,
        status: QuoteStatus::Draft,
        converted_invoice_ids: Vec::new(),
        converted_so_id: None,
        approval_token: None,
        approved_at: None,
        notes: req.notes,
    };

    alternatives::prepare(db, &mut quote, today)?;
    db.with_writer_tx(|tx| MasterStore::create(tx, &quote))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        "sales",
        "quote",
        &quote_id,
        "quote.created",
        serde_json::to_value(&quote)
            .map_err(|e| SalesOrdersError::Internal(format!("serializing quote: {e}")))?,
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "quote.created",
        "company": company.as_str(),
        "quote_id": quote_id,
        "actor": caller.actor.id,
    });
    Ok(SalesOrdersOutcome::with_event(
        json!({ "quote": quote }),
        event,
    ))
}

/// Awards a persisted quote: creates a `SalesOrderRecord` (+ `so.created`), optionally
/// launches a `WorkOrderRecord` (+ `wo.created` + `wo.quote_linked`) for the first line and
/// every other line the shop makes, and optionally posts a customer deposit
/// (`Dr 1100 Cash / Cr 2400 Unearned Revenue`).
pub fn award_quote(
    tenant: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    mut req: AwardSalesQuoteRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let db: &TenantDb = tenant;
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_WRITE_OR_CANCEL_SALES)?;
    let stored = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, quote_id))?
        .ok_or_else(|| SalesOrdersError::NotFound(format!("quote '{quote_id}' not found")))?;
    let mut quote = stored.data;
    if quote.company != company {
        return Err(SalesOrdersError::NotFound(format!(
            "quote '{quote_id}' not found in company '{}'",
            company.as_str()
        )));
    }

    let (plant, lead_days) = configuration::award_schedule(db, &quote, req.plant.as_deref())?;
    Authorizer::check(caller.actor, Permission::WriteDraft, &company, Some(&plant))?;

    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let history =
        ensure_quote_awardable(db, &company, &quote.id, Some(&quote), today)?;
    let order_date = history.accepted_on(req.utc_offset_minutes).map_or(today, |day| day.min(today));

    let revision =
        configuration::reviewed_revision(&quote.lines, &history.status, &plant, today)?;
    if revision.is_some() && !req.create_work_order {
        return Err(SalesOrdersError::Validation(
            "Create the work order for the approved batch with the sales order.".into(),
        ));
    }
    let selected_qty = req.selected_qty.parse("selected_qty")?;
    if selected_qty <= Decimal::ZERO {
        return Err(SalesOrdersError::Validation(
            "selected_qty must be positive".into(),
        ));
    }

    alternatives::check_award(&quote, selected_qty, revision.is_some(), &req)?;
    let (requested_date, production_start) = configuration::order_dates(
        &quote, &req, today, lead_days, selected_qty, revision.as_ref(),
    )?;

    let mut customer = db
        .with_reader(|conn| {
            if let Some(s) = MasterStore::get::<CustomerRecord>(conn, quote.customer_id.as_str())?
                && s.data.company == company
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            if let Some(s) = MasterStore::get_by_code::<CustomerRecord>(
                conn,
                company.as_str(),
                quote.customer_id.as_str(),
            )? && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })?
        .ok_or_else(|| {
            SalesOrdersError::Validation(format!(
                "Cannot award quote '{}': customer '{}' was not found in Master Data. Create or select a valid customer before awarding.",
                quote.id,
                quote.customer_id.as_str()
            ))
        })?;

    let resolve_catalog_part = |raw_id: &str, line_label: &str, unit: Option<Unit>| -> SalesOrdersResult<PartId> {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return Err(SalesOrdersError::Validation(format!(
                "Cannot award quote '{quote_id}': {line_label} must reference a real item SKU from the item catalog."
            )));
        }
        let resolved = db.with_reader(|conn| {
            if let Some(s) = MasterStore::get::<ItemRecord>(conn, trimmed)?
                && s.data.company == company
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some((s.data.id, s.data.base_unit)));
            }
            if let Some(s) =
                MasterStore::get_by_code::<ItemRecord>(conn, company.as_str(), trimmed)?
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some((s.data.id, s.data.base_unit)));
            }
            if let Some(s) = MasterStore::get::<ServiceItemRecord>(conn, trimmed)?
                && s.data.company == company
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some((PartId::new(s.data.id), s.data.unit)));
            }
            if let Some(s) =
                MasterStore::get_by_code::<ServiceItemRecord>(conn, company.as_str(), trimmed)?
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some((PartId::new(s.data.id), s.data.unit)));
            }
            Ok(None)
        })?;
        let (item, base_unit) = resolved.ok_or_else(|| {
            SalesOrdersError::Validation(format!(
                "Cannot award quote '{quote_id}': item '{}' on {line_label} does not exist in the item catalog. Create the item or select a valid SKU before awarding.",
                trimmed
            ))
        })?;
        if let Some(expected) = unit && expected != base_unit {
            return Err(SalesOrdersError::Validation(format!(
                "{line_label} is quoted in {expected}. Choose an item sold in {expected} instead of {base_unit}."
            )));
        }
        Ok(item)
    };

    let currency = company_currency(db, &company)?;

    history.apply_to_order(&mut req.customer_po, &mut customer, currency)?;
    let mut so_master_lines: Vec<SalesOrderLineRecord> = Vec::new();
    let mut order_total = Decimal::ZERO;

    if req.line_parts.keys().any(|id| {
        !quote.qty_options.is_empty() || !quote.lines.iter().any(|line| {
            line.line_no == *id && line.item_id.is_none() && line.configured_sku.is_none()
        })
    }) {
        return Err(SalesOrdersError::Validation(
            "Choose a catalog item only for lines without one.".into(),
        ));
    }
    if !quote.qty_options.is_empty() && revision.is_none() {
        let opt = quote
            .qty_options
            .iter_mut()
            .find(|o| o.qty == selected_qty)
            .ok_or_else(|| {
                SalesOrdersError::Validation(format!(
                    "selected_qty '{selected_qty}' does not match any quantity break option on quote '{quote_id}'"
                ))
            })?;
        opt.selected = true;
        let first_ql = quote.lines.first();
        let is_mto = first_ql.is_some_and(configuration::is_configured);
        let raw_item_id = first_ql
            .and_then(|line| line.item_id.as_ref().map(|p| p.as_str()).or(line.configured_sku.as_deref()))
            .or(req.part_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                SalesOrdersError::Validation(format!(
                    "Cannot award quote '{}': a valid catalog part_id is required to convert quantity-break option '{}' into a sales order.",
                    quote.id, opt.label
                ))
            })?;
        let item_id = if is_mto {
            resolve_catalog_part(&raw_item_id, "selected quantity-break option", None)
                .unwrap_or_else(|_| PartId::new(&raw_item_id))
        } else {
            resolve_catalog_part(&raw_item_id, "selected quantity-break option", None)?
        };
        let eff_unit_price = if opt.total_price > Decimal::ZERO && selected_qty > Decimal::ZERO {
            (opt.total_price / selected_qty).round_dp(6)
        } else {
            opt.unit_price
        };
        order_total = if opt.total_price > Decimal::ZERO {
            opt.total_price
        } else {
            (selected_qty * opt.unit_price + opt.setup_fee).round_dp(2)
        };
        so_master_lines.push(SalesOrderLineRecord {
            line_no: 10,
            item_id: item_id.clone(),
            description: format!("{} ({})", quote.title, opt.label),
            qty_ordered: selected_qty,
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: eff_unit_price,
            requested_date: Some(requested_date),
            wbs_id: None,
            configuration_json: first_ql.and_then(|l| l.configuration_json.clone()),
            configured_sku: first_ql
                .and_then(|l| l.configured_sku.clone())
                .or_else(|| is_mto.then(|| item_id.as_str().to_string())),
            configured_file_id: first_ql.and_then(|l| l.configured_file_id.clone()),
            is_configured_mto: is_mto,
            configured_bom_json: first_ql.and_then(|l| l.configured_bom_json.clone()),
            configured_routing_json: first_ql.and_then(|l| l.configured_routing_json.clone()),
        });
    } else if !quote.lines.is_empty() {
        for l in &quote.lines {
            let is_mto = configuration::is_configured(l);
            let raw_item_id = l.item_id.as_ref().map(|p| p.as_str())
                .or(l.configured_sku.as_deref())
                .or_else(|| req.line_parts.get(&l.line_no).map(String::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    SalesOrdersError::Validation(format!(
                        "Cannot award quote '{}': line {} is missing a valid catalog item SKU.",
                        quote.id, l.line_no
                    ))
                })?;
            let label = format!("Line {}", l.line_no);
            let item_id = if is_mto {
                resolve_catalog_part(raw_item_id, &label, None)
                    .unwrap_or_else(|_| PartId::new(raw_item_id))
            } else {
                let expected = req.line_parts.contains_key(&l.line_no).then_some(l.unit);
                resolve_catalog_part(raw_item_id, &label, expected)?
            };
            let ext = (l.qty * l.unit_price).round_dp(2);
            order_total += ext;
            so_master_lines.push(SalesOrderLineRecord {
                line_no: l.line_no,
                item_id: item_id.clone(),
                description: l.description.clone(),
                qty_ordered: l.qty,
                qty_shipped: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_price,
                requested_date: Some(requested_date),
                wbs_id: None,
                configuration_json: l.configuration_json.clone(),
                configured_sku: l
                    .configured_sku
                    .clone()
                    .or_else(|| is_mto.then(|| item_id.as_str().to_string())),
                configured_file_id: l.configured_file_id.clone(),
                is_configured_mto: is_mto,
                configured_bom_json: l.configured_bom_json.clone(),
                configured_routing_json: l.configured_routing_json.clone(),
            });
        }
    } else {
        return Err(SalesOrdersError::Validation(format!(
            "quote '{quote_id}' has neither qty_options nor lines to award"
        )));
    }

    configuration::identify_lines(&mut so_master_lines, quote_id, revision.as_ref())?;
    let mut seen_line_nos = BTreeSet::new();
    for line in &so_master_lines {
        if line.qty_ordered <= Decimal::ZERO {
            return Err(SalesOrdersError::Validation(format!(
                "quote '{}' line {} qty must be positive",
                quote.id, line.line_no
            )));
        }
        if line.unit_price < Decimal::ZERO {
            return Err(SalesOrdersError::Validation(format!(
                "quote '{}' line {} unit_price cannot be negative",
                quote.id, line.line_no
            )));
        }
        if !seen_line_nos.insert(line.line_no) {
            return Err(SalesOrdersError::Validation(format!(
                "quote '{}' contains duplicate line_no {}",
                quote.id, line.line_no
            )));
        }
    }

    let deposit_plan: Option<(Decimal, Decimal)> = if let Some(pct_flex) = req.deposit_pct {
        let pct = pct_flex.parse("deposit_pct")?;
        if pct < Decimal::ZERO || pct > Decimal::from(100) {
            return Err(SalesOrdersError::Validation(
                "deposit_pct must be between 0 and 100".into(),
            ));
        }
        if pct > Decimal::ZERO && order_total > Decimal::ZERO {
            let dep_amt = (order_total * pct / Decimal::from(100)).round_dp(2);
            if dep_amt > Decimal::ZERO {
                if !caller.actor.has_permission(Permission::PostJournal) {
                    return Err(SalesOrdersError::Forbidden(
                        "Recording a customer cash deposit GL entry requires Finance PostJournal permission. Award the quote with zero deposit and ask Finance to record the deposit."
                            .into(),
                    ));
                }
                Some((pct, dep_amt))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    struct PreparedWorkOrder {
        rev: Revision,
        routing_id: RoutingId,
        item_id: PartId,
        qty_ordered: Decimal,
        unit: Unit,
        quoted_total: Decimal,
        components: Vec<WorkOrderComponentRecord>,
        reservations: Vec<ComponentReservation>,
    }

    let finished_item = revision.as_ref().map(|r| {
        r.finished_item(db, caller, &company, &plant, &so_master_lines[0])
    }).transpose()?;
    // The first line is built when asked; so is every other line the shop makes itself.
    let built_lines: Vec<&SalesOrderLineRecord> = if req.create_work_order {
        let made = db.with_reader(|conn| {
            so_master_lines.iter().skip(1).map(|line| {
                let kind = MasterStore::get::<ItemRecord>(conn, line.item_id.as_str())?.map(|s| s.data.kind);
                Ok(line.is_configured_mto || kind == Some(ItemKind::Manufactured))
            }).collect::<ErpResult<Vec<bool>>>()
        })?;
        so_master_lines.iter().take(1)
            .chain(so_master_lines.iter().skip(1).zip(made).filter(|(_, made)| *made).map(|(line, _)| line))
            .collect()
    } else {
        Vec::new()
    };
    let mut ops = if built_lines.is_empty() { None } else { Some(hydrate_ops_engine(db, &company, "sales-award")?) };
    let mut prepared_wos: Vec<PreparedWorkOrder> = Vec::with_capacity(built_lines.len());
    for (index, line) in built_lines.iter().enumerate() {
        let Some(engine) = ops.as_mut() else { break };
        check_item_mmsta_block_db(db, line.item_id.as_str(), plant.as_str(), "WO")?;
        let rev = match (index, revision.as_ref()) {
            (0, Some(change)) => Revision::new(change.name),
            _ => db.with_reader(|conn| Ok(MasterStore::get::<ItemRecord>(conn, line.item_id.as_str())?
                .and_then(|s| s.data.revision)
                .filter(|r| !r.as_str().trim().is_empty())))?
                .unwrap_or_else(|| Revision::new("A")),
        };
        let routing_id = register_configured_routing_for_wo(
            db,
            engine,
            &company,
            &plant,
            &line.item_id,
            &rev,
            line.configured_routing_json.as_ref(),
        )?;
        let mut components_and_res = None;
        if let Some(ref cfg_bom) = line.configured_bom_json {
            let (c, r) = build_wo_components_and_reservations_from_configured_bom(
                db,
                &company,
                cfg_bom,
                line.qty_ordered,
            )?;
            if !c.is_empty() {
                components_and_res = Some((c, r));
            }
        }
        let (components, reservations) = match components_and_res {
            Some(pair) => pair,
            None => (
                build_wo_components_from_bom(db, &company, &line.item_id, None, line.qty_ordered)?,
                build_wo_reservations_from_bom(db, &company, &line.item_id, None, line.qty_ordered)?,
            ),
        };
        prepared_wos.push(PreparedWorkOrder {
            rev,
            routing_id,
            item_id: line.item_id.clone(),
            qty_ordered: line.qty_ordered,
            unit: line.unit,
            quoted_total: if built_lines.len() == 1 {
                order_total
            } else {
                (line.qty_ordered * line.unit_price).round_dp(2)
            },
            components,
            reservations,
        });
    }
    let can_release = enforce_write(lc, &company, Some(&plant), Permission::ReleaseProduction).is_ok();

    let so_seq = db.next_sequence(&format!("SO-{}", company.as_str()))?;
    let so_id = format!("SO-{}-{so_seq:04}", today.format("%Y"));

    let canonical_customer_id = customer.id.clone();
    let so_record = SalesOrderRecord {
        id: so_id.clone(),
        company: company.clone(),
        plant_id: plant.clone(),
        customer_id: canonical_customer_id.clone(),
        customer_po: req.customer_po.clone(),
        order_date,
        requested_date: Some(requested_date),
        currency,
        payment_terms_days: customer.payment_terms_days,
        bill_to: customer.billing_address.clone(),
        ship_to: customer.shipping_address.clone(),
        status: MasterSalesOrderStatus::Confirmed,
        lines: so_master_lines.clone(),
        delivery_block: customer.delivery_block.clone(),
        billing_block: customer.billing_block.clone(),
        credit_status: customer.credit_hold.then(|| "blocked".to_string()),
        partners: None,
        notes: Vec::new(),
    };

    let mut prepared_wo_bundle: Vec<(PreparedWorkOrder, WorkOrderRecord)> = Vec::with_capacity(prepared_wos.len());
    for plan in prepared_wos {
        let wo_seq = db.next_sequence(&format!("WO-{}", company.as_str()))?;
        let wo_rec = WorkOrderRecord {
            id: format!("WO-{}-{wo_seq:04}", today.format("%Y")),
            company: company.clone(),
            plant_id: plant.clone(),
            item_id: plan.item_id.clone(),
            revision: plan.rev.clone(),
            qty_ordered: plan.qty_ordered,
            qty_completed: Decimal::ZERO,
            qty_scrapped: Decimal::ZERO,
            qty_remake: Decimal::ZERO,
            sales_order_id: Some(so_id.clone()),
            wbs_id: None,
            bom_id: None,
            routing_id: Some(plan.routing_id.as_str().to_string()),
            start_date: production_start,
            due_date: requested_date,
            status: if can_release {
                MasterWorkOrderStatus::Released
            } else {
                MasterWorkOrderStatus::Planned
            },
            cad_commit: None,
            quoted_total: Some(plan.quoted_total),
            actual_material_cost: Decimal::ZERO,
            actual_labor_cost: Decimal::ZERO,
            actual_overhead_cost: Decimal::ZERO,
            actual_outside_cost: Decimal::ZERO,
            actual_scrap_cost: Decimal::ZERO,
            priority: "normal".to_string(),
            is_rush: false,
            components: plan.components.clone(),
        };
        prepared_wo_bundle.push((plan, wo_rec));
    }

    let awarded_at = Utc::now();
    quote.status = QuoteStatus::Converted;
    quote.converted_so_id = Some(so_id.clone());
    quote.approved_at = Some(awarded_at);

    let staged = InMemoryEventStore::new();
    let so_domain_lines: Vec<SalesOrderLine> = so_master_lines
        .iter()
        .map(|l| SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: l.description.clone(),
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(plant.clone()),
            fulfillment_path: None,
            promised_date: (!l.is_configured_mto).then_some(requested_date),
        })
        .collect();

    let domain_so = SalesOrder::create(
        &so_id,
        company.clone(),
        plant.clone(),
        canonical_customer_id,
        Some(quote.id.clone()),
        req.customer_po.clone(),
        currency,
        currency,
        Decimal::ONE,
        order_date,
        requested_date,
        so_domain_lines,
        None,
        caller.actor,
        &staged,
        "sales",
    )?;

    let crm_converted_ev = build_quote_converted_lifecycle_event(
        &company,
        &caller.actor.id,
        "sales",
        &quote.id,
        &history.status,
        &so_id,
        awarded_at,
    );
    staged.append(&[crm_converted_ev])?;

    // A deposit taken at award is a Books deposit on the order, committed with it.
    let deposit = match deposit_plan {
        Some((pct, dep_amt)) => {
            let dep_seq = db.next_sequence(&format!("DEP-{}", company.as_str()))?;
            let books = open_books_workspace(tenant, tenant_dir, &company)
                .map_err(|e| SalesOrdersError::Internal(e.to_string()))?;
            let sign_off = caller_sign_off(FinanceCaller {
                actor: caller.actor,
                display_name: &caller.actor.display_name,
                is_agent: caller.is_agent,
            });
            Some(prepare_customer_deposit(
                &books,
                caller.actor,
                RecordCustomerDepositRequest {
                    deposit_id: format!("DEP-{}-{dep_seq:04}", today.format("%Y")),
                    date: today,
                    customer_id: customer.id.as_str().to_string(),
                    customer_name: customer.name.clone(),
                    amount: dep_amt,
                    deposit_account: "1100".to_string(),
                    deferred_revenue_account: None,
                    target_revenue_account: None,
                    reference_order_id: Some(so_id.clone()),
                    description: format!(
                        "Customer deposit ({pct}%) on quote {} / SO {}",
                        quote.id, so_id
                    ),
                    dimensions: None,
                    sign_off,
                },
            )?)
        }
        None => None,
    };
    let deposit_json = deposit.as_ref().map_or(Value::Null, |d| {
        json!({
            "deposit_id": d.record.deposit_id,
            "amount": d.record.original_amount.to_string(),
            "account": d.record.deferred_revenue_account,
            "journal_entry_id": d.record.journal_entry_id,
        })
    });

    let events = staged.query(&EventFilter::default())?;
    db.with_writer_tx(|tx| {
        let live = MasterStore::get::<QuoteEstimateRecord>(tx, &quote.id)?
            .ok_or_else(|| ErpError::NotFound(format!("quote '{}' not found", quote.id)))?;
        if live.version != stored.version
            || live.data.status == QuoteStatus::Converted
            || live.data.converted_so_id.is_some()
        {
            return Err(ErpError::ConcurrencyConflict {
                aggregate: format!("quote:{}", quote.id),
                expected: stored.version,
                actual: live.version,
            });
        }
        if let (Some(change), Some(item)) = (&revision, &finished_item) {
            bomcad_issues::require_study_approval(tx, &company, change.study)?;
            MasterStore::create(tx, item)?;
        }
        MasterStore::create(tx, &so_record)?;
        MasterStore::update(tx, &quote, stored.version)?;
        for (_, wo_rec) in &prepared_wo_bundle {
            MasterStore::create(tx, wo_rec)?;
        }
        let mut claims = vec![("so", so_id.as_str(), 0)];
        let mut committed = events.clone();
        if let Some(deposit) = &deposit {
            claims.extend(deposit.claims());
            committed.extend(deposit.events.iter().cloned());
        }
        TenantDb::append_expected_in_tx(tx, &claims, &committed)?;
        Ok(())
    })
    .map_err(|e| match e {
        ErpError::ConcurrencyConflict { .. } => SalesOrdersError::Conflict(format!(
            "quote '{}' was concurrently modified or already awarded",
            quote.id
        )),
        other => SalesOrdersError::Erp(other),
    })?;

    let mut created_wos = Vec::with_capacity(prepared_wo_bundle.len());
    for (plan, wo_rec) in prepared_wo_bundle {
        let Some(engine) = ops.as_mut() else { break };
        let wo_id = WorkOrderId::new(&wo_rec.id);
        let created = engine.create_work_order(
            db,
            caller.actor,
            CreateWorkOrderInput {
                id: wo_id,
                company: company.clone(),
                plant: plant.clone(),
                part_id: plan.item_id,
                revision: plan.rev,
                planned_qty: Qty::new(plan.qty_ordered, plan.unit),
                routing_id: plan.routing_id,
                wbs_id: None,
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: production_start,
                planned_due: requested_date,
                git_commit: None,
                reservations: plan.reservations,
            },
        )?;
        let wo_order = if can_release {
            engine.release_work_order(db, caller.actor, &created.order.id, today)?.order
        } else {
            created.order
        };
        let _ = engine.link_quoted_revenue(
            db,
            caller.actor,
            &wo_order.id,
            plan.quoted_total,
            None,
            Some(quote.id.clone()),
        );
        created_wos.push(json!(wo_rec));
    }

    let event = json!({
        "kind": "quote.awarded",
        "company": company.as_str(),
        "quote_id": quote.id,
        "sales_order_id": so_id,
        "actor": caller.actor.id,
    });
    Ok(SalesOrdersOutcome::with_event(
        json!({
            "quote": quote,
            "sales_order": domain_so,
            "sales_order_record": so_record,
            "work_orders": created_wos,
            "deposit": deposit_json,
        }),
        event,
    ))
}

/// Renders a persisted sales quote as a white-label PDF, returning `(pdf_bytes, filename)`.
pub fn render_quote_pdf_bytes(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    query: QuotePdfQuery,
) -> SalesOrdersResult<(Vec<u8>, String)> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, quote_id))?
        .ok_or_else(|| SalesOrdersError::NotFound(format!("quote '{quote_id}' not found")))?;
    let quote = stored.data;
    if quote.company != company {
        return Err(SalesOrdersError::NotFound(format!(
            "quote '{quote_id}' not found in company '{}'",
            company.as_str()
        )));
    }

    let branding = company_branding(db, &company)?;
    let currency = company_currency(db, &company)?;
    let customer_record = db.with_reader(|conn| {
        Ok(MasterStore::get::<CustomerRecord>(conn, quote.customer_id.as_str())?.map(|s| s.data))
    })?;
    let payment_terms = customer_record
        .as_ref()
        .map(|c| bomcad_docs_pdf::payment_terms_label(c.payment_terms_days));
    let customer = match customer_record {
        Some(c) => {
            let addr = c.billing_address.as_ref().or(c.shipping_address.as_ref());
            PartyAddress {
                name: c.name,
                attention: None,
                street: addr.map(|a| a.street.clone()).unwrap_or_default(),
                city: addr.map(|a| a.city.clone()).unwrap_or_default(),
                state: addr.map(|a| a.state.clone()).unwrap_or_default(),
                postal_code: addr.map(|a| a.postal_code.clone()).unwrap_or_default(),
                country_iso2: addr.map(|a| a.country_iso2.clone()).unwrap_or_default(),
                tax_id: None,
                email: c.email,
                phone: c.phone,
            }
        }
        None => PartyAddress {
            name: quote.customer_id.as_str().to_string(),
            attention: None,
            street: String::new(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: String::new(),
            tax_id: None,
            email: None,
            phone: None,
        },
    };

    let pricing = if !quote.qty_options.is_empty() {
        alternatives::customer_pricing(&quote)
    } else {
        let lines: Vec<QuoteLineItem> = quote
            .lines
            .iter()
            .map(|l| QuoteLineItem {
                line_no: l.line_no,
                item_code: configuration::customer_item_code(l),
                description: l.description.clone(),
                quantity: l.qty,
                unit: l.unit.to_string(),
                unit_price: l.unit_price,
                taxable: l.taxable,
            })
            .collect();
        QuotePricing::LineItems {
            lines,
            tax_rate_pct: None,
            tax_amount: quote.tax_amount,
            discount_amount: Decimal::ZERO,
        }
    };

    let statuses = history::read(db, &company)?;
    let status = resolve_quote_lifecycle_status(
        &quote,
        statuses.get(&quote.id).map(|event| event.status.as_str()),
        business_date(Utc::now(), query.utc_offset_minutes),
    );
    let state = match status.as_str() {
        "draft" | "sent" => QuoteState::Open,
        "expired" => QuoteState::Expired,
        "superseded" => QuoteState::Superseded,
        "declined" => QuoteState::Declined,
        "converted" => QuoteState::Converted,
        "accepted" => QuoteState::Accepted,
        _ => return Err(SalesOrdersError::Validation(
            format!("Check the status of quote {quote_id} before printing it."),
        )),
    };
    let mut doc = QuotePdfDoc {
        kind: QuoteKind::Quotation(state),
        quote_number: quote.id.clone(),
        quote_date: quote.quote_date,
        valid_until: quote.valid_until,
        currency,
        branding,
        customer,
        service_or_property_address: None,
        project_title: Some(quote.title.clone()),
        payment_terms,
        pricing,
        scope_notes: configuration::customer_scope(&quote),
        terms_and_conditions: Vec::new(),
        include_acceptance_signature: true,
        page_size_a4: false,
    };

    if let Some(terms) = statuses.get(&quote.id).and_then(|h| h.accepted_terms.as_ref()) {
        doc.branding.legal_name = terms.seller.clone();
        doc.customer.name = terms.buyer.clone();
        doc.currency = terms.currency;
        doc.payment_terms = terms.days.map(bomcad_docs_pdf::payment_terms_label);
    }

    let bytes = render_quote_pdf(&doc)
        .map_err(|e| SalesOrdersError::Validation(format!("quote PDF rendering failed: {e}")))?;
    let stem = format!("quote-{}", quote.id);
    let safe_stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let filename = format!("{}.pdf", safe_stem.trim_matches('-'));
    Ok((bytes, filename))
}

#[cfg(test)]
mod tests {
    mod dates;
    mod deposits;
    mod fulfillment;
    mod history;
    mod revision;

    use bomcad_erp_core::{Actor, Role};
    use bomcad_master::{ItemKind, PlantRecord};

    use super::*;

    #[test]
    fn setup_is_charged_once_on_the_saved_tier_total() {
        let option: QuoteQtyBreakOption = serde_json::from_value(json!({
            "option_id": "10", "label": "10 EA", "qty": "10", "setup_fee": "50",
            "unit_price": "25", "total_price": "250"
        })).unwrap();
        assert_eq!(production_unit_price(&option), Decimal::from(20));
    }

    /// Where a test company keeps its Books attachments.
    fn books_dir() -> std::path::PathBuf {
        std::env::temp_dir().join("bomcad-sales-quote-tests")
    }

    fn seed_quote_fixture(quote_id: &str) -> Arc<TenantDb> {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Milwaukee Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "US-STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-DEP-1",
            "company": "US01",
            "code": "CDEP1",
            "name": "Apex Fabrication",
            "payment_terms_days": 0
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-DEP-1",
            "company": "US01",
            "sku": "PART-DEP-1",
            "name": "Precision Manifold",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "120.00",
            "default_sell_price": "400.00"
        }))
        .expect("item");
        let quote: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": quote_id,
            "company": "US01",
            "customer_id": "CUST-DEP-1",
            "quote_date": "2026-06-01",
            "title": "Manifold Lot",
            "status": QuoteStatus::Sent,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-DEP-1",
                "description": "Precision Manifold",
                "qty": "5",
                "unit": Unit::Ea,
                "unit_price": "400.00",
                "line_total": "2000.00"
            }]
        }))
        .expect("quote");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &quote)?;
            Ok(())
        })
        .expect("seed quote fixture");
        Arc::new(db)
    }

    #[test]
    fn saving_and_awarding_a_configuration_preserves_the_offer() {
        let db = seed_quote_fixture("QT-SEED");
        let rep = sales_rep_actor();
        let caller = SalesOrdersCaller { actor: &rep, is_agent: false };
        let req = serde_json::from_value(json!({
            "id": "QT-VALVE", "company": "US01", "customer_id": "CUST-DEP-1", "title": "Valve",
            "lines": [{
                "line_no": 10, "item_id": "VALVE-VITON", "description": "Valve — Seal: Viton",
                "configured_sku": "VALVE-VITON", "is_configured_mto": true,
                "configured_routing_json": { "plant": "P100" },
                "configuration_json": { "lead_days": 8, "selections": { "seal_kit": "Viton" }, "pickup_hold": {"staff_note":"Get the dolly."} },
                "qty": "3", "unit": "ea", "unit_price": "720.00", "line_total": "2160.00"
            }]
        })).unwrap();
        let saved = create_quote(&db, caller, req).unwrap();
        assert_eq!(saved.data["quote"]["status"], "draft");
        assert!(saved.data["quote"]["lines"][0]["configuration_json"].get("pickup_hold").is_none());
        let mut award = default_award_req();
        award.plant = Some("P200".into());
        assert!(award_quote(&db, &books_dir(), caller, "QT-VALVE", award).is_err());
        let mut award = default_award_req();
        award.plant = None;
        let result = award_quote(&db, &books_dir(), caller, "QT-VALVE", award).unwrap();
        let order = &result.data["sales_order_record"];
        assert_eq!(order["requested_date"], (business_date(Utc::now(), None) + chrono::Duration::days(8)).to_string());
        let line = &order["lines"][0];
        assert_eq!(line["qty_ordered"], "3");
        assert_eq!(line["unit_price"], "720.00");
        assert_eq!(line["configuration_json"]["quote_id"], "QT-VALVE");
        assert!(line["configuration_json"].get("pickup_hold").is_none());
        assert_eq!(line["configuration_json"]["selections"]["seal_kit"], "Viton");
        assert_eq!(order["plant_id"], "P100");
        let (stored, _) = super::super::ensure_so_in_event_store(&db, db.as_ref(), &rep, &"US01".into(), order["id"].as_str().unwrap()).unwrap();
        assert!(stored.lines[0].promised_date.is_none());
    }

    #[test]
    fn award_quote_deposit_gl_requires_post_journal_permission() {
        let db = seed_quote_fixture("QT-DEP-SOD-1");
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

        let err = award_quote(
            &db,
            &books_dir(),
            SalesOrdersCaller {
                actor: &sales_rep,
                is_agent: false,
            },
            "QT-DEP-SOD-1",
            AwardSalesQuoteRequest {
                customer_po: Some("PO-100".to_string()),
                deposit_pct: Some(FlexDec::Int(25)),
                ..default_award_req()
            },
        )
        .expect_err("sales rep cannot post cash deposit GL entry");
        assert!(
            matches!(err, SalesOrdersError::Forbidden(ref msg) if msg.contains("PostJournal")),
            "unexpected error: {err:?}"
        );

        // No sales order or journal events were written before the permission check failed.
        let events = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                ..Default::default()
            })
            .expect("query events");
        assert!(events.is_empty(), "expected no side-effect events: {events:?}");

        // SalesRep succeeds when awarding with zero deposit.
        let rep_ok = award_quote(
            &db,
            &books_dir(),
            SalesOrdersCaller {
                actor: &sales_rep,
                is_agent: false,
            },
            "QT-DEP-SOD-1",
            AwardSalesQuoteRequest {
                customer_po: Some("PO-100".to_string()),
                deposit_pct: Some(FlexDec::Int(0)),
                ..default_award_req()
            },
        )
        .expect("sales rep can award quote with zero deposit");
        assert_eq!(rep_ok.data["deposit"], Value::Null);

        // Accountant with PostJournal can award a quote and post the cash deposit JE.
        let db2 = seed_quote_fixture("QT-DEP-SOD-2");
        let acct_ok = award_quote(
            &db2,
            &books_dir(),
            SalesOrdersCaller {
                actor: &accountant,
                is_agent: false,
            },
            "QT-DEP-SOD-2",
            AwardSalesQuoteRequest {
                customer_po: Some("PO-200".to_string()),
                deposit_pct: Some(FlexDec::Int(25)),
                ..default_award_req()
            },
        )
        .expect("accountant can award quote with deposit");
        let dep_amount = acct_ok.data["deposit"]["amount"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok());
        assert_eq!(dep_amount, Some(Decimal::from(500)));
        assert_eq!(acct_ok.data["deposit"]["account"], "2400");
    }

    fn seed_quote_with_state(
        db: &TenantDb,
        quote_id: &str,
        status: QuoteStatus,
        valid_until: Option<NaiveDate>,
        converted_so_id: Option<&str>,
    ) {
        let quote: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": quote_id,
            "company": "US01",
            "customer_id": "CUST-DEP-1",
            "quote_date": "2026-06-01",
            "valid_until": valid_until,
            "title": format!("Manifold Lot {quote_id}"),
            "status": status,
            "converted_so_id": converted_so_id,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-DEP-1",
                "description": "Precision Manifold",
                "qty": "5",
                "unit": Unit::Ea,
                "unit_price": "400.00",
                "line_total": "2000.00"
            }]
        }))
        .expect("quote");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &quote)?;
            Ok(())
        })
        .expect("insert quote");
    }

    fn sales_rep_actor() -> Actor {
        Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        }
    }

    fn default_award_req() -> AwardSalesQuoteRequest {
        AwardSalesQuoteRequest {
            requested_ship_date: None,
            production_start: None,
            utc_offset_minutes: None,
            company: Some("US01".to_string()),
            plant: Some("P100".to_string()),
            selected_qty: FlexDec::Int(5),
            customer_po: Some("PO-GUARD".to_string()),
            create_work_order: false,
            deposit_pct: None,
            part_id: None,
            line_parts: BTreeMap::new(),
        }
    }

    #[test]
    fn award_quote_rejects_declined_and_superseded_with_conflict() {
        let db = seed_quote_fixture("QT-BASE");
        let today = business_date(Utc::now(), None);
        let future = Some(today + chrono::Duration::days(15));
        seed_quote_with_state(&db, "QT-DECLINED", QuoteStatus::Declined, future, None);
        seed_quote_with_state(&db, "QT-SUPER", QuoteStatus::Sent, future, None);
        seed_quote_with_state(&db, "QT-CRM-DEC", QuoteStatus::Sent, future, None);

        db.append(&[
            EventEnvelope::new(
                CompanyCode::new("US01"),
                None,
                "shari",
                "crm",
                CRM_QUOTE_LIFECYCLE_AGG,
                "QT-SUPER",
                CRM_EV_QUOTE_REVISED,
                json!({
                    "base_quote_id": "QT-SUPER",
                    "previous_quote_id": "QT-SUPER",
                    "new_quote_id": "QT-SUPER-R2",
                    "revision_number": 2
                }),
            ),
            EventEnvelope::new(
                CompanyCode::new("US01"),
                None,
                "shari",
                "crm",
                CRM_QUOTE_LIFECYCLE_AGG,
                "QT-CRM-DEC",
                CRM_EV_QUOTE_LIFECYCLE_CHANGED,
                json!({
                    "quote_id": "QT-CRM-DEC",
                    "from_status": "sent",
                    "to_status": "declined"
                }),
            ),
        ])
        .expect("append lifecycle events");

        let rep = sales_rep_actor();
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };

        for qid in ["QT-DECLINED", "QT-SUPER", "QT-CRM-DEC"] {
            let err = award_quote(&db, &books_dir(), caller, qid, default_award_req())
                .expect_err("declined or superseded quote cannot be awarded");
            assert!(
                matches!(err, SalesOrdersError::Conflict(_)),
                "expected Conflict for {qid}, got {err:?}"
            );
        }
    }

    #[test]
    fn award_quote_rejects_expired_quotes_with_validation() {
        let db = seed_quote_fixture("QT-BASE-EXP");
        let today = business_date(Utc::now(), None);
        let past = Some(today - chrono::Duration::days(1));
        let future = Some(today + chrono::Duration::days(10));
        seed_quote_with_state(&db, "QT-LAPSED", QuoteStatus::Sent, past, None);
        seed_quote_with_state(&db, "QT-CRM-EXP", QuoteStatus::Declined, future, None);

        db.append(&[EventEnvelope::new(
            CompanyCode::new("US01"),
            None,
            "shari",
            "crm",
            CRM_QUOTE_LIFECYCLE_AGG,
            "QT-CRM-EXP",
            CRM_EV_QUOTE_LIFECYCLE_CHANGED,
            json!({
                "quote_id": "QT-CRM-EXP",
                "from_status": "sent",
                "to_status": "expired"
            }),
        )])
        .expect("append expired event");

        let rep = sales_rep_actor();
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };

        for qid in ["QT-LAPSED", "QT-CRM-EXP"] {
            let err = award_quote(&db, &books_dir(), caller, qid, default_award_req())
                .expect_err("expired quote cannot be awarded");
            assert!(
                matches!(err, SalesOrdersError::Validation(ref m) if m.contains("expired")),
                "expected Validation for {qid}, got {err:?}"
            );
        }
    }

    #[test]
    fn list_quotes_hydrates_lifecycle_status_for_lapsed_and_crm_states() {
        let db = seed_quote_fixture("QT-ACTIVE");
        let today = business_date(Utc::now(), None);
        let past = Some(today - chrono::Duration::days(2));
        let future = Some(today + chrono::Duration::days(20));

        seed_quote_with_state(&db, "QT-LAPSED-SENT", QuoteStatus::Sent, past, None);
        seed_quote_with_state(&db, "QT-LAPSED-DECL", QuoteStatus::Declined, past, None);
        seed_quote_with_state(&db, "QT-DECL-OPEN", QuoteStatus::Declined, future, None);
        seed_quote_with_state(&db, "QT-REV-OLD", QuoteStatus::Declined, past, None);
        seed_quote_with_state(
            &db,
            "QT-WON",
            QuoteStatus::Converted,
            past,
            Some("SO-WON-1"),
        );

        db.append(&[EventEnvelope::new(
            CompanyCode::new("US01"),
            None,
            "shari",
            "crm",
            CRM_QUOTE_LIFECYCLE_AGG,
            "QT-REV-OLD",
            CRM_EV_QUOTE_REVISED,
            json!({
                "base_quote_id": "QT-REV-OLD",
                "previous_quote_id": "QT-REV-OLD",
                "new_quote_id": "QT-REV-OLD-R2",
                "revision_number": 2
            }),
        )])
        .expect("append revised event");

        let rep = sales_rep_actor();
        let out = list_quotes(
            &db,
            SalesOrdersCaller {
                actor: &rep,
                is_agent: false,
            },
            ListSalesQuotesQuery {
                company: Some("US01".to_string()),
                ..Default::default()
            },
        )
        .expect("list quotes");

        let by_id: BTreeMap<String, String> = out.data["quotes"]
            .as_array()
            .expect("quotes array")
            .iter()
            .map(|q| {
                (
                    q["id"].as_str().unwrap().to_string(),
                    q["lifecycle_status"].as_str().unwrap().to_string(),
                )
            })
            .collect();

        assert_eq!(by_id.get("QT-ACTIVE").map(String::as_str), Some("sent"));
        assert_eq!(
            by_id.get("QT-LAPSED-SENT").map(String::as_str),
            Some("expired")
        );
        assert_eq!(
            by_id.get("QT-LAPSED-DECL").map(String::as_str),
            Some("declined")
        );
        assert_eq!(
            by_id.get("QT-DECL-OPEN").map(String::as_str),
            Some("declined")
        );
        assert_eq!(
            by_id.get("QT-REV-OLD").map(String::as_str),
            Some("superseded")
        );
        assert_eq!(by_id.get("QT-WON").map(String::as_str), Some("converted"));
    }

    #[test]
    fn award_quote_mmsta_wo_block_aborts_before_persisting_so_or_events() {
        let db = seed_quote_fixture("QT-MMSTA-WO");
        db.with_writer_tx(|tx| {
            let mut item = MasterStore::get::<ItemRecord>(tx, "PART-DEP-1")?
                .expect("seeded item");
            item.data
                .plant_mrp
                .entry("P100".to_string())
                .or_default()
                .material_status = Some("02".to_string());
            MasterStore::update(tx, &item.data, item.version)?;
            Ok(())
        })
        .expect("block item for production at P100");

        let rep = sales_rep_actor();
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };
        let mut req = default_award_req();
        req.create_work_order = true;

        let err = award_quote(&db, &books_dir(), caller, "QT-MMSTA-WO", req)
            .expect_err("mmsta 02 item blocks award with work order");
        assert!(
            matches!(
                err,
                SalesOrdersError::Unprocessable {
                    code: "MATERIAL_STATUS_BLOCKED",
                    ..
                }
            ),
            "expected MATERIAL_STATUS_BLOCKED, got {err:?}"
        );

        let events = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                ..Default::default()
            })
            .expect("query events");
        assert!(events.is_empty(), "expected no events on abort: {events:?}");

        let orders =
            list_all_master::<SalesOrderRecord>(&db, &CompanyCode::new("US01")).expect("list so");
        assert!(orders.is_empty(), "expected no sales orders on abort");

        let work_orders =
            list_all_master::<WorkOrderRecord>(&db, &CompanyCode::new("US01")).expect("list wo");
        assert!(work_orders.is_empty(), "expected no work orders on abort");

        let stored_quote = db
            .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, "QT-MMSTA-WO"))
            .expect("read quote")
            .expect("quote exists");
        assert_eq!(stored_quote.data.status, QuoteStatus::Sent);
        assert_eq!(stored_quote.data.converted_so_id, None);
    }

    #[test]
    fn award_quote_emits_crm_converted_lifecycle_and_blocks_double_award() {
        let db = seed_quote_fixture("QT-DOUBLE-1");
        let rep = sales_rep_actor();
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };

        let first = award_quote(&db, &books_dir(), caller, "QT-DOUBLE-1", default_award_req())
            .expect("initial award succeeds");
        assert_eq!(first.data["sales_order_record"]["payment_terms_days"], 0);
        let so_id = first.data["sales_order_record"]["id"]
            .as_str()
            .expect("so id")
            .to_string();

        let crm_events = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                aggregate_type: Some(CRM_QUOTE_LIFECYCLE_AGG.to_string()),
                aggregate_id: Some("QT-DOUBLE-1".to_string()),
                event_type: Some(CRM_EV_QUOTE_LIFECYCLE_CHANGED.to_string()),
                ..Default::default()
            })
            .expect("query crm lifecycle events");
        assert_eq!(crm_events.len(), 1);
        assert_eq!(crm_events[0].payload["quote_id"], "QT-DOUBLE-1");
        assert_eq!(crm_events[0].payload["to_status"], "converted");
        assert_eq!(crm_events[0].payload["actor_id"], "shari");
        assert!(crm_events[0].payload["occurred_at"].is_string());

        let event_count_after_first = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                ..Default::default()
            })
            .expect("query all events")
            .len();

        // Direct second award is rejected with Conflict.
        let second_err = award_quote(&db, &books_dir(), caller, "QT-DOUBLE-1", default_award_req())
            .expect_err("double award fails");
        assert!(
            matches!(second_err, SalesOrdersError::Conflict(ref m) if m.contains(&so_id)),
            "expected Conflict naming {so_id}, got {second_err:?}"
        );

        // Even if status is reset while converted_so_id remains, award still fails with Conflict.
        db.with_writer_tx(|tx| {
            let mut q = MasterStore::get::<QuoteEstimateRecord>(tx, "QT-DOUBLE-1")?
                .expect("quote exists");
            q.data.status = QuoteStatus::Sent;
            MasterStore::update(tx, &q.data, q.version)?;
            Ok(())
        })
        .expect("reset status");

        let tampered_err = award_quote(&db, &books_dir(), caller, "QT-DOUBLE-1", default_award_req())
            .expect_err("quote with converted_so_id rejects re-award");
        assert!(
            matches!(tampered_err, SalesOrdersError::Conflict(_)),
            "expected Conflict for converted_so_id, got {tampered_err:?}"
        );

        // Even if both status and converted_so_id were reset, the CRM converted event blocks re-award.
        db.with_writer_tx(|tx| {
            let mut q = MasterStore::get::<QuoteEstimateRecord>(tx, "QT-DOUBLE-1")?
                .expect("quote exists");
            q.data.converted_so_id = None;
            MasterStore::update(tx, &q.data, q.version)?;
            Ok(())
        })
        .expect("clear converted_so_id");

        let crm_blocked_err = award_quote(&db, &books_dir(), caller, "QT-DOUBLE-1", default_award_req())
            .expect_err("crm converted lifecycle event blocks re-award");
        assert!(
            matches!(crm_blocked_err, SalesOrdersError::Conflict(_)),
            "expected Conflict from crm lifecycle, got {crm_blocked_err:?}"
        );

        let event_count_after_rejections = db
            .query(&EventFilter {
                company: Some(CompanyCode::new("US01")),
                ..Default::default()
            })
            .expect("query all events after rejections")
            .len();
        assert_eq!(event_count_after_rejections, event_count_after_first);
    }
}
