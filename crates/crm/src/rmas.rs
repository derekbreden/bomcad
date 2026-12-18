//! Returns that wait for their goods. Sales authorizes one, the goods come back on the shelf
//! through Books' one writer of returned goods, and Books' one credit writer credits or refunds
//! them as a credit that links back to the return. A return settled over the counter needs none
//! of this: Money In records it whole.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    AuthorizedReturn, BooksInvoice, BooksWorkspace, RecordCustomerCreditRequest, ReturnLocation,
    ReturnedGoods, RmaRestockInput, ShelvedGoods, credit_authorized_return, de_decimal_flex,
    de_opt_decimal_flex,
    finance_service::{FinanceError, open_books_workspace},
    receive_authorized_return,
};
use bomcad_erp_core::{
    CompanyCode, Currency, CustomerId, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, PlantId, StorageLocation, Unit,
};
use bomcad_master::{CustomerRecord, MasterStore, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::shared::{
    CRM_WRITER_ID, CrmContext, MemberInfo, ensure_scope, fmt_2dp, load_company_currency,
    load_customer_for_company, load_customers_map, load_items_map, parse_naive_date,
    resolve_company, resolve_member_display, round_2dp, today_utc, trim_opt,
};

pub const AGG_RMA: &str = "crm_rma";
pub const EV_RMA_CREATED: &str = "crm.rma_created";
pub const EV_RMA_RECEIVED: &str = "crm.rma_received";
pub const EV_RMA_CREDITED: &str = "crm.rma_credited";

/// Where returned goods go: back in stock, held for inspection, or written off.
fn parse_destination(raw: &str, line: usize) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fg" => Ok("fg"),
        "quarantine" => Ok("quarantine"),
        "scrap" => Ok("scrap"),
        _ => Err(ErpError::Validation(format!(
            "Choose fg, quarantine or scrap for where line {line} goes."
        ))),
    }
}

fn books_error(err: FinanceError) -> ErpError {
    match err {
        FinanceError::Erp(err) => err,
        FinanceError::NotFound(message) => ErpError::NotFound(message),
        other => ErpError::Validation(other.to_string()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaLine {
    line_no: u32,
    item_id: String,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    qty_authorized: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_price: Decimal,
    unit: Unit,
    destination: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaCreated {
    id: String,
    customer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    currency: String,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    lines: Vec<RmaLine>,
    created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaReceived {
    rma_id: String,
    posting_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inspection_notes: Option<String>,
    goods: Vec<ShelvedGoods>,
    received_by: String,
    received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaCredited {
    rma_id: String,
    credit_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    credit_total: Decimal,
    date: NaiveDate,
    credited_by: String,
    credited_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct RmaState {
    id: String,
    company: CompanyCode,
    customer_id: CustomerId,
    sales_order_id: Option<String>,
    currency: Currency,
    reason: String,
    notes: Option<String>,
    lines: Vec<RmaLine>,
    receipts: Vec<RmaReceived>,
    credit: Option<RmaCredited>,
    created_by: String,
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl RmaState {
    fn received(&self, item_id: &str) -> Decimal {
        self.receipts
            .iter()
            .flat_map(|r| &r.goods)
            .filter(|g| g.part_id == item_id)
            .map(|g| g.quantity)
            .sum()
    }

    fn entries(&self) -> usize {
        self.receipts.iter().map(|r| r.goods.len()).sum()
    }

    fn authorized_total(&self) -> Decimal {
        round_2dp(
            self.lines
                .iter()
                .map(|l| round_2dp(l.qty_authorized * l.unit_price))
                .sum(),
        )
    }

    fn received_total(&self) -> Decimal {
        round_2dp(
            self.lines
                .iter()
                .map(|l| round_2dp(self.received(&l.item_id) * l.unit_price))
                .sum(),
        )
    }

    fn status(&self) -> &'static str {
        if self.credit.is_some() {
            "credited"
        } else if self.receipts.is_empty() {
            "authorized"
        } else if self
            .lines
            .iter()
            .all(|l| self.received(&l.item_id) >= l.qty_authorized)
        {
            "received"
        } else {
            "partially_received"
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateRmaLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    pub item_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub qty_authorized: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(default)]
    pub unit: Option<String>,
    /// `fg`, `quarantine` (the default) or `scrap`.
    #[serde(default)]
    pub destination: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateRmaRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub notes: Option<String>,
    pub lines: Vec<CreateRmaLineInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReceiveRmaLineInput {
    pub item_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub qty_received: Decimal,
    /// Where these goods go, when not where the return said they would.
    #[serde(default)]
    pub destination: Option<String>,
    /// What one of them cost, to put it back in stock.
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub unit_cost: Option<Decimal>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub serial_no: Option<String>,
    /// The shelf that takes them, when the item sits on more than one.
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReceiveRmaRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub inspection_notes: Option<String>,
    pub lines: Vec<ReceiveRmaLineInput>,
}

/// A credit or refund for the goods a return received, written by Books' one credit writer.
#[derive(Debug, Clone, Deserialize)]
pub struct CreditRmaRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub credit_id: String,
    #[serde(default)]
    pub date: Option<String>,
    /// Defaults to the received goods at their return prices.
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub amount: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub apply_to_invoice_id: Option<String>,
    #[serde(default)]
    pub refund_from_account: Option<String>,
    #[serde(default)]
    pub revenue_account: Option<String>,
}

impl CrmEngine {
    pub fn list_rmas(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company)?;
        ensure_scope(ctx.actor, &company, None, "read_rmas")?;

        let customers = load_customers_map(db, &company)?;
        let mut rmas: Vec<RmaState> = load_company_rmas(db, &company)?.into_values().collect();
        rmas.sort_by_key(|a| std::cmp::Reverse(a.created_at));

        let rows: Vec<Value> = rmas
            .iter()
            .map(|r| hydrate_rma_json(r, &customers, ctx.members))
            .collect();
        Ok(json!({
            "company": company.as_str(),
            "total": rows.len(),
            "rmas": rows,
        }))
    }

    pub fn get_rma(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let rma = load_single_rma(db, ctx, company, id)?;
        let customers = load_customers_map(db, &rma.company)?;
        Ok(hydrate_rma_json(&rma, &customers, ctx.members))
    }

    pub fn create_rma(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        req: CreateRmaRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "create_rma")?;

        let so_opt = if let Some(so_id) = trim_opt(req.sales_order_id.as_deref()) {
            let found = db
                .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))?
                .filter(|s| s.data.company == company)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "sales order '{so_id}' was not found in company '{}'",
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
                ErpError::Validation(
                    "provide either 'sales_order_id' or 'customer_id' to open an RMA".into(),
                )
            })?;
        let customer = load_customer_for_company(db, &company, &resolved_customer_id, true)?.data;

        let reason = req.reason.trim().to_string();
        if reason.is_empty() {
            return Err(ErpError::Validation("RMA reason cannot be empty".into()));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation(
                "RMA requires at least one authorized return line".into(),
            ));
        }

        let currency = so_opt
            .as_ref()
            .map(|so| so.currency)
            .unwrap_or_else(|| load_company_currency(db, &company));

        let items_map = load_items_map(db, &company)?;
        let mut lines = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.into_iter().enumerate() {
            let item_id = line.item_id.trim().to_string();
            if item_id.is_empty() {
                return Err(ErpError::Validation(format!(
                    "RMA line {} item_id cannot be empty",
                    idx + 1
                )));
            }
            if lines.iter().any(|l: &RmaLine| l.item_id == item_id) {
                return Err(ErpError::Validation(format!(
                    "Return {item_id} on one line with its whole quantity."
                )));
            }
            if line.qty_authorized <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "RMA line {} qty_authorized must be greater than zero",
                    idx + 1
                )));
            }
            let destination = match trim_opt(line.destination.as_deref()) {
                Some(raw) => parse_destination(&raw, idx + 1)?,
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
                return Err(ErpError::Validation(format!(
                    "RMA line {} unit_price cannot be negative",
                    idx + 1
                )));
            }

            let description = trim_opt(line.description.as_deref())
                .or_else(|| so_line.map(|sl| sl.description.clone()))
                .or_else(|| master_item.map(|i| i.name.clone()))
                .unwrap_or_else(|| item_id.clone());

            let unit = match trim_opt(line.unit.as_deref()) {
                Some(raw) => Unit::parse(&raw)?,
                None => so_line
                    .map(|sl| sl.unit)
                    .or_else(|| master_item.map(|i| i.base_unit))
                    .unwrap_or(Unit::Ea),
            };

            lines.push(RmaLine {
                line_no: line.line_no.unwrap_or((idx as u32) + 1),
                item_id,
                description,
                qty_authorized: line.qty_authorized,
                unit_price: round_2dp(unit_price),
                unit,
                destination: destination.to_string(),
            });
        }

        let seq = db.next_sequence(&format!("RMA-{}", company.as_str()))?;
        let id = format!("RMA-{seq:05}");

        let payload = RmaCreated {
            id: id.clone(),
            customer_id: customer.id.as_str().to_string(),
            sales_order_id: so_opt.map(|so| so.id),
            currency: currency.as_str().to_string(),
            reason,
            notes: trim_opt(req.notes.as_deref()),
            lines,
            created_by: ctx.actor.id.clone(),
            created_by_display_name: Some(ctx.actor.display_name.clone()),
            created_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_RMA,
            &id,
            EV_RMA_CREATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        Self::get_rma(db, ctx, &id, Some(company.as_str()))
    }

    /// Puts the goods that came back on the shelf, all of them or part, through Books' one
    /// writer of returned goods.
    pub fn receive_rma(
        db: &Arc<TenantDb>,
        ctx: &CrmContext<'_>,
        tenant_dir: &Path,
        id: &str,
        req: ReceiveRmaRequest,
    ) -> ErpResult<Value> {
        let rma = load_single_rma(db, ctx, req.company.as_deref(), id)?;
        let company = rma.company.clone();
        if let Some(credit) = &rma.credit {
            return Err(ErpError::Validation(format!(
                "Return {} was credited on {}. Authorize a new return for more goods.",
                rma.id, credit.credit_id
            )));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation("Enter the quantity received.".into()));
        }
        let date = match trim_opt(req.posting_date.as_deref()) {
            Some(raw) => parse_naive_date(&raw, "posting_date")?,
            None => today_utc(),
        };

        let mut in_batch: BTreeMap<&str, Decimal> = BTreeMap::new();
        let mut goods = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.iter().enumerate() {
            let item_id = line.item_id.trim();
            let Some(authorized) = rma.lines.iter().find(|l| l.item_id == item_id) else {
                return Err(ErpError::Validation(format!(
                    "{item_id} is not on return {}.",
                    rma.id
                )));
            };
            if line.qty_received <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "Enter a quantity received on line {}.",
                    idx + 1
                )));
            }
            let earlier = in_batch.entry(&authorized.item_id).or_default();
            let remaining = authorized.qty_authorized - rma.received(item_id) - *earlier;
            if line.qty_received > remaining {
                return Err(ErpError::Validation(format!(
                    "Return {} expects {} more {item_id}.",
                    rma.id,
                    remaining.max(Decimal::ZERO).normalize()
                )));
            }
            *earlier += line.qty_received;
            let destination = match trim_opt(line.destination.as_deref()) {
                Some(raw) => parse_destination(&raw, idx + 1)?,
                None => parse_destination(&authorized.destination, idx + 1)?,
            };
            let location = match (
                trim_opt(line.plant.as_deref()),
                trim_opt(line.storage_location.as_deref()),
            ) {
                (Some(plant), Some(storage)) => Some(ReturnLocation {
                    plant: PlantId::new(plant),
                    storage_location: StorageLocation::new(storage),
                }),
                (None, None) => None,
                _ => {
                    return Err(ErpError::Validation(format!(
                        "Choose the plant and storage location for {item_id}."
                    )));
                }
            };
            goods.push(ReturnedGoods {
                item: RmaRestockInput {
                    part_id: authorized.item_id.clone(),
                    quantity: line.qty_received,
                    destination: destination.into(),
                    lot_id: trim_opt(line.lot_id.as_deref()),
                    serial_no: trim_opt(line.serial_no.as_deref()),
                    unit_cost: line.unit_cost,
                },
                location,
            });
        }

        let ws = open_books_workspace(db, tenant_dir, &company).map_err(books_error)?;
        let inspection_notes = trim_opt(req.inspection_notes.as_deref());
        let actor = ctx.actor;
        let shelved = receive_authorized_return(
            &ws,
            actor,
            &rma.id,
            date,
            rma.entries() + 1,
            &goods,
            |shelved| {
                Ok(EventEnvelope::new(
                    company.clone(),
                    None,
                    &actor.id,
                    CRM_WRITER_ID,
                    AGG_RMA,
                    &rma.id,
                    EV_RMA_RECEIVED,
                    serde_json::to_value(RmaReceived {
                        rma_id: rma.id.clone(),
                        posting_date: date,
                        inspection_notes,
                        goods: shelved.to_vec(),
                        received_by: actor.id.clone(),
                        received_at: Utc::now(),
                    })?,
                ))
            },
        )?;

        Ok(json!({
            "rma": Self::get_rma(db, ctx, &rma.id, Some(company.as_str()))?,
            "goods": shelved,
        }))
    }

    /// Credits or refunds the goods a return received through Books' one credit writer. The
    /// credit links to the return and shelves nothing again.
    pub fn credit_rma(
        db: &Arc<TenantDb>,
        ctx: &CrmContext<'_>,
        tenant_dir: &Path,
        id: &str,
        req: CreditRmaRequest,
    ) -> ErpResult<Value> {
        let rma = load_single_rma(db, ctx, req.company.as_deref(), id)?;
        let company = rma.company.clone();
        let credit_id = req.credit_id.trim().to_string();
        let ws = open_books_workspace(db, tenant_dir, &company).map_err(books_error)?;
        if let Some(credit) = &rma.credit {
            if credit.credit_id == credit_id {
                return Ok(json!({
                    "rma": Self::get_rma(db, ctx, &rma.id, Some(company.as_str()))?,
                    "credit": find_credit(&ws, &credit_id)?,
                }));
            }
            return Err(ErpError::Validation(format!(
                "Return {} was credited on {}.",
                rma.id, credit.credit_id
            )));
        }
        let goods: Vec<&ShelvedGoods> = rma.receipts.iter().flat_map(|r| &r.goods).collect();
        if goods.is_empty() {
            return Err(ErpError::Validation(format!(
                "Receive the goods on return {} before crediting it.",
                rma.id
            )));
        }
        let customer = load_customer_for_company(db, &company, rma.customer_id.as_str(), false)?.data;
        let date = match trim_opt(req.date.as_deref()) {
            Some(raw) => parse_naive_date(&raw, "date")?,
            None => today_utc(),
        };
        let part = goods[0].part_id.clone();
        let one_item = goods.iter().all(|g| g.part_id == part);
        let returned = AuthorizedReturn {
            rma_id: rma.id.clone(),
            part_id: one_item.then(|| part.clone()),
            quantity: if one_item { rma.received(&part) } else { Decimal::ONE },
        };
        let request = RecordCustomerCreditRequest {
            credit_id,
            date,
            customer_id: customer.id.as_str().to_string(),
            customer_name: customer.name.clone(),
            amount: req.amount.unwrap_or_else(|| rma.received_total()),
            tax_amount: req.tax_amount,
            description: trim_opt(req.description.as_deref())
                .unwrap_or_else(|| format!("Return {} · {}", rma.id, rma.reason)),
            apply_to_invoice_id: req.apply_to_invoice_id,
            refund_from_account: req.refund_from_account,
            revenue_account: req.revenue_account,
            ..Default::default()
        };
        let actor = ctx.actor;
        let credit = credit_authorized_return(&ws, actor, request, &returned, |credit| {
            Ok(EventEnvelope::new(
                company.clone(),
                None,
                &actor.id,
                CRM_WRITER_ID,
                AGG_RMA,
                &rma.id,
                EV_RMA_CREDITED,
                serde_json::to_value(RmaCredited {
                    rma_id: rma.id.clone(),
                    credit_id: credit.invoice_id.clone(),
                    credit_total: -credit.grand_total,
                    date: credit.date,
                    credited_by: actor.id.clone(),
                    credited_at: Utc::now(),
                })?,
            ))
        })?;

        Ok(json!({
            "rma": Self::get_rma(db, ctx, &rma.id, Some(company.as_str()))?,
            "credit": credit,
        }))
    }
}

fn find_credit(ws: &BooksWorkspace, credit_id: &str) -> ErpResult<BooksInvoice> {
    bomcad_books::list_customer_invoices(ws, NaiveDate::MAX)?
        .invoices
        .into_iter()
        .find(|i| i.invoice_id == credit_id)
        .ok_or_else(|| ErpError::NotFound(format!("Credit {credit_id} was not found")))
}

fn replay_rmas(events: Vec<EventEnvelope>) -> BTreeMap<String, RmaState> {
    let mut map: BTreeMap<String, RmaState> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_RMA_CREATED => {
                if let Ok(p) = serde_json::from_value::<RmaCreated>(ev.payload) {
                    let ccy = Currency::new(&p.currency).unwrap_or(Currency::USD);
                    map.insert(
                        p.id.clone(),
                        RmaState {
                            id: p.id,
                            company: ev.company,
                            customer_id: CustomerId::new(p.customer_id),
                            sales_order_id: p.sales_order_id,
                            currency: ccy,
                            reason: p.reason,
                            notes: p.notes,
                            lines: p.lines,
                            receipts: Vec::new(),
                            credit: None,
                            created_by: p.created_by,
                            created_by_display_name: p.created_by_display_name,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                        },
                    );
                }
            }
            EV_RMA_RECEIVED => {
                if let Ok(p) = serde_json::from_value::<RmaReceived>(ev.payload)
                    && let Some(st) = map.get_mut(&p.rma_id)
                {
                    st.updated_at = p.received_at;
                    st.receipts.push(p);
                }
            }
            EV_RMA_CREDITED => {
                if let Ok(p) = serde_json::from_value::<RmaCredited>(ev.payload)
                    && let Some(st) = map.get_mut(&p.rma_id)
                {
                    st.updated_at = p.credited_at;
                    st.credit = Some(p);
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_rmas(db: &TenantDb, company: &CompanyCode) -> ErpResult<BTreeMap<String, RmaState>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_RMA.to_string()),
        ..Default::default()
    })?;
    Ok(replay_rmas(events))
}

fn load_single_rma(
    db: &TenantDb,
    ctx: &CrmContext<'_>,
    requested_company: Option<&str>,
    id: &str,
) -> ErpResult<RmaState> {
    let trimmed = id.trim();
    let company = resolve_company(db, ctx.actor, requested_company)?;
    let events = db.query(&EventFilter {
        company: Some(company),
        aggregate_type: Some(AGG_RMA.to_string()),
        aggregate_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    let rma = replay_rmas(events)
        .remove(trimmed)
        .ok_or_else(|| ErpError::NotFound(format!("RMA '{trimmed}' was not found")))?;
    ensure_scope(ctx.actor, &rma.company, None, "read_rma")?;
    Ok(rma)
}

fn hydrate_rma_json(
    rma: &RmaState,
    customers: &BTreeMap<String, CustomerRecord>,
    members: &[MemberInfo],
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
            let received = rma.received(&l.item_id);
            let remaining = (l.qty_authorized - received).max(Decimal::ZERO);
            json!({
                "line_no": l.line_no,
                "item_id": l.item_id,
                "description": l.description,
                "qty_authorized": l.qty_authorized.normalize().to_string(),
                "qty_received": received.normalize().to_string(),
                "qty_remaining": remaining.normalize().to_string(),
                "unit_price": fmt_2dp(l.unit_price),
                "unit": l.unit,
                "destination": l.destination,
            })
        })
        .collect();

    json!({
        "id": rma.id,
        "company": rma.company.as_str(),
        "customer_id": rma.customer_id.as_str(),
        "customer_name": customer_name,
        "sales_order_id": rma.sales_order_id,
        "currency": rma.currency.as_str(),
        "status": rma.status(),
        "reason": rma.reason,
        "notes": rma.notes,
        "authorized_total": fmt_2dp(rma.authorized_total()),
        "received_total": fmt_2dp(rma.received_total()),
        "lines": lines_json,
        "receipts": rma.receipts,
        "credit_id": rma.credit.as_ref().map(|c| c.credit_id.as_str()),
        "credit_total": rma.credit.as_ref().map(|c| fmt_2dp(c.credit_total)),
        "created_by": rma.created_by,
        "created_by_name": created_by_name,
        "created_at": rma.created_at,
        "updated_at": rma.updated_at,
    })
}
