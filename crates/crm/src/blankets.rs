use std::collections::{BTreeMap, BTreeSet};

use bomcad_books::{de_decimal_flex, de_opt_decimal_flex};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, PartId, PlantId, Unit,
};
use bomcad_master::{
    CustomerRecord, MasterStore, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::accounts::load_customer_ship_to_locations;
use crate::shared::{
    CRM_WRITER_ID, CrmContext, ensure_scope, fmt_2dp, load_company_currency,
    load_customer_for_company, load_customers_map, load_items_map, parse_naive_date,
    resolve_company, resolve_default_plant, round_2dp, today_utc, trim_opt,
};

pub const AGG_BLANKET: &str = "crm_blanket_order";
pub const EV_BLANKET_CREATED: &str = "crm.blanket_order_created";
pub const EV_BLANKET_RELEASED: &str = "crm.blanket_order_released";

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

#[derive(Debug, Clone, Deserialize)]
pub struct BlanketLineInput {
    pub item_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub agreed_qty: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateBlanketOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub customer_id: String,
    pub blanket_po_number: String,
    pub valid_from: String,
    pub valid_until: String,
    #[serde(default)]
    pub plant_id: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub max_value: Option<Decimal>,
    #[serde(default)]
    pub ship_to_id: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    pub lines: Vec<BlanketLineInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BlanketReleaseLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub release_qty: Decimal,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateBlanketReleaseRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub requested_date: String,
    #[serde(default)]
    pub ship_to_id: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    pub lines: Vec<BlanketReleaseLineInput>,
}

impl CrmEngine {
    pub fn list_blanket_orders(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company)?;
        ensure_scope(ctx.actor, &company, None, "read_blanket_orders")?;

        let customers = load_customers_map(db, &company)?;
        let today = today_utc();
        let mut orders: Vec<BlanketOrderState> = load_company_blanket_orders(db, &company)?
            .into_values()
            .collect();
        orders.sort_by_key(|a| std::cmp::Reverse(a.created_at));

        let rows: Vec<Value> = orders
            .iter()
            .map(|b| hydrate_blanket_json(b, &customers, today))
            .collect();

        Ok(json!({
            "company": company.as_str(),
            "total": rows.len(),
            "blanket_orders": rows,
        }))
    }

    pub fn get_blanket_order(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let order = load_single_blanket_order(db, ctx.actor, company, id)?;
        let customers = load_customers_map(db, &order.company)?;
        Ok(hydrate_blanket_json(&order, &customers, today_utc()))
    }

    pub fn create_blanket_order(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        req: CreateBlanketOrderRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "create_blanket_order")?;

        let customer = load_customer_for_company(db, &company, &req.customer_id, true)?;
        let blanket_po_number = req.blanket_po_number.trim().to_string();
        if blanket_po_number.is_empty() {
            return Err(ErpError::Validation(
                "blanket_po_number cannot be empty".into(),
            ));
        }

        let valid_from = parse_naive_date(&req.valid_from, "valid_from")?;
        let valid_until = parse_naive_date(&req.valid_until, "valid_until")?;
        if valid_until < valid_from {
            return Err(ErpError::Validation(
                "valid_until must be on or after valid_from".into(),
            ));
        }

        let plant_id = resolve_default_plant(db, &company, req.plant_id.as_deref())?;
        ensure_scope(ctx.actor, &company, Some(&plant_id), "create_blanket_order")?;

        if let Some(mv) = req.max_value
            && mv <= Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "max_value must be greater than zero when provided".into(),
            ));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation(
                "blanket order requires at least one line item".into(),
            ));
        }

        let items_map = load_items_map(db, &company)?;
        let mut lines = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.into_iter().enumerate() {
            let item_id = line.item_id.trim().to_string();
            if item_id.is_empty() {
                return Err(ErpError::Validation(format!(
                    "line {} item_id cannot be empty",
                    idx + 1
                )));
            }
            if line.agreed_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "line {} agreed_qty must be greater than zero",
                    idx + 1
                )));
            }
            if line.unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "line {} unit_price cannot be negative",
                    idx + 1
                )));
            }
            let master_item = items_map.get(&item_id);
            let description = trim_opt(line.description.as_deref())
                .or_else(|| master_item.map(|i| i.name.clone()))
                .unwrap_or_else(|| item_id.clone());
            let unit = match trim_opt(line.unit.as_deref()) {
                Some(raw) => Unit::parse(&raw)?,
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
            Some(raw) => Currency::new(&raw)?.as_str().to_string(),
            None => load_company_currency(db, &company).as_str().to_string(),
        };

        let seq = db.next_sequence(&format!("BPO-{}", company.as_str()))?;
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
            created_by: ctx.actor.id.clone(),
            created_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            Some(plant_id),
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_BLANKET,
            &id,
            EV_BLANKET_CREATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let saved = load_single_blanket_order(db, ctx.actor, Some(company.as_str()), &id)?;
        let customers = load_customers_map(db, &company)?;
        Ok(hydrate_blanket_json(&saved, &customers, today_utc()))
    }

    pub fn create_blanket_release(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        req: CreateBlanketReleaseRequest,
    ) -> ErpResult<Value> {
        let blanket = load_single_blanket_order(db, ctx.actor, req.company.as_deref(), id)?;
        let company = blanket.company.clone();
        ensure_scope(
            ctx.actor,
            &company,
            Some(&blanket.plant_id),
            "release_blanket_order",
        )?;

        let today = today_utc();
        let status = blanket.status(today);
        if status != "active" {
            return Err(ErpError::Validation(format!(
                "blanket order '{}' is '{}' and cannot accept new releases",
                blanket.id, status
            )));
        }

        let requested_date = parse_naive_date(&req.requested_date, "requested_date")?;
        if requested_date < blanket.valid_from || requested_date > blanket.valid_until {
            return Err(ErpError::Validation(format!(
                "requested delivery date {requested_date} falls outside blanket validity window {} to {}",
                blanket.valid_from, blanket.valid_until
            )));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation(
                "release requires at least one line item".into(),
            ));
        }

        let mut seen_line_nos = BTreeSet::new();
        let mut release_lines = Vec::with_capacity(req.lines.len());
        let mut so_lines = Vec::with_capacity(req.lines.len());
        let mut release_value = Decimal::ZERO;

        for (idx, rl) in req.lines.into_iter().enumerate() {
            if rl.release_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "release line {} quantity must be greater than zero",
                    idx + 1
                )));
            }

            let matched_line = if let Some(ln) = rl.line_no {
                blanket.lines.iter().find(|l| l.line_no == ln)
            } else if let Some(ref iid) = trim_opt(rl.item_id.as_deref()) {
                blanket.lines.iter().find(|l| &l.item_id == iid)
            } else {
                return Err(ErpError::Validation(format!(
                    "release line {} must specify line_no or item_id",
                    idx + 1
                )));
            };

            let Some(b_line) = matched_line else {
                return Err(ErpError::Validation(format!(
                    "release line {} does not match any line on blanket order '{}'",
                    idx + 1,
                    blanket.id
                )));
            };
            if !seen_line_nos.insert(b_line.line_no) {
                return Err(ErpError::Validation(format!(
                    "duplicate release for blanket line {}",
                    b_line.line_no
                )));
            }

            let remaining = blanket.remaining_qty_for_line(b_line);
            if rl.release_qty > remaining {
                return Err(ErpError::Validation(format!(
                    "release quantity {} for item '{}' exceeds remaining blanket quantity {}",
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
            return Err(ErpError::Validation(format!(
                "release value {} would exceed blanket order maximum value {}",
                fmt_2dp(release_value),
                fmt_2dp(max_v)
            )));
        }

        let customer =
            load_customer_for_company(db, &company, blanket.customer_id.as_str(), false)?.data;
        let effective_ship_to_id = trim_opt(req.ship_to_id.as_deref()).or(blanket.ship_to_id.clone());
        let resolved_ship_to_addr = if let Some(ref sid) = effective_ship_to_id {
            let (locs, _) = load_customer_ship_to_locations(db, &company, &customer)?;
            locs.into_iter()
                .find(|l| &l.id == sid)
                .map(|l| l.address)
                .or_else(|| customer.shipping_address.clone())
        } else {
            customer.shipping_address.clone()
        };

        let release_seq = (blanket.releases.len() as u32) + 1;
        let customer_po_number = format!("{}-REL{:02}", blanket.blanket_po_number, release_seq);

        let sales_order = db.with_writer_tx(|tx| {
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
        })?;

        let rseq = db.next_sequence(&format!("BPOREL-{}", company.as_str()))?;
        let release_id = format!("REL-{rseq:05}");

        let release_payload = BlanketReleasePayload {
            release_id,
            blanket_order_id: blanket.id.clone(),
            release_seq,
            sales_order_id: sales_order.id.clone(),
            customer_po_number,
            requested_date,
            ship_to_id: effective_ship_to_id,
            notes: trim_opt(req.notes.as_deref()),
            lines: release_lines,
            release_value,
            released_by: ctx.actor.id.clone(),
            released_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            Some(blanket.plant_id.clone()),
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_BLANKET,
            &blanket.id,
            EV_BLANKET_RELEASED,
            serde_json::to_value(&release_payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_blanket_order(db, ctx.actor, Some(company.as_str()), &blanket.id)?;
        let customers = load_customers_map(db, &company)?;

        Ok(json!({
            "release": release_payload,
            "sales_order": sales_order,
            "blanket_order": hydrate_blanket_json(&updated, &customers, today_utc()),
        }))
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
                        *st.released_by_line
                            .entry(rl.line_no)
                            .or_insert(Decimal::ZERO) += rl.release_qty;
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
) -> ErpResult<BTreeMap<String, BlanketOrderState>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_BLANKET.to_string()),
        ..Default::default()
    })?;
    Ok(replay_blanket_orders(events))
}

fn load_single_blanket_order(
    db: &TenantDb,
    actor: &Actor,
    requested_company: Option<&str>,
    id: &str,
) -> ErpResult<BlanketOrderState> {
    let trimmed = id.trim();
    let preferred = resolve_company(db, actor, requested_company)?;
    let evs = db.query(&EventFilter {
        company: Some(preferred),
        aggregate_type: Some(AGG_BLANKET.to_string()),
        aggregate_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    if let Some(b) = replay_blanket_orders(evs).remove(trimmed) {
        ensure_scope(actor, &b.company, None, "read_blanket_order")?;
        return Ok(b);
    }
    if requested_company.is_none() {
        let all = db.query(&EventFilter {
            aggregate_type: Some(AGG_BLANKET.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })?;
        if let Some(b) = replay_blanket_orders(all).remove(trimmed) {
            ensure_scope(actor, &b.company, None, "read_blanket_order")?;
            return Ok(b);
        }
    }
    Err(ErpError::NotFound(format!(
        "blanket order '{trimmed}' was not found"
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
